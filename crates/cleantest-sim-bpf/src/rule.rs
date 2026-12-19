//! What an XDP program does, as a test declares it: the [`Rule`], and the [`Frame`] it is given.

use core::{fmt, mem};
use std::{collections::BTreeMap, sync::Arc};

use cleantest_sim::{Arrival, PortProgram, SimWorld, Way, XskId};
use devlib_bpf::abi::BPF_ANY;

use crate::{library, map::Map};

/// The maps of one loaded object, by name.
pub(crate) type Maps = BTreeMap<String, Arc<Map>>;

/// What a program answers for a frame, by the kernel's names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Verdict {
    /// `XDP_ABORTED`: dropped, as an error of the program.
    Aborted,
    /// `XDP_DROP`.
    Drop,
    /// `XDP_PASS`: on to the kernel's stack.
    Pass,
    /// `XDP_TX`: back out of the port it came in by.
    Tx,
    /// `XDP_REDIRECT`, to the socket [`Frame::redirect`] found.
    Redirect(Socket),
}

/// An open `AF_XDP` socket in a map of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Socket(XskId);

type Decide = dyn Fn(&mut Frame<'_>) -> Verdict + Send + Sync;

#[derive(Clone)]
pub(crate) enum Says {
    Decides(Arc<Decide>),
    /// The verifier refuses the program, with this in its log.
    Refused(Arc<str>),
}

/// What the XDP program of one name does with each frame.
///
/// It holds for every object of the world that has a program of that name, from the program's
/// load (a refusal) or attach (a verdict) on. A program attached with no rule fails the test.
#[derive(Clone)]
pub struct Rule {
    pub(crate) name: String,
    pub(crate) says: Says,
}

impl fmt::Debug for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rule").field("name", &self.name).finish_non_exhaustive()
    }
}

impl Rule {
    /// The rule of the program `name`: `decide` is called for each frame that arrives at a port
    /// the program is attached to, in order.
    ///
    /// It runs while the world's network is held, as the program runs in the kernel: it reaches
    /// the frame and the maps, and calls nothing of the world.
    #[must_use]
    pub fn of(name: &str, decide: impl Fn(&mut Frame<'_>) -> Verdict + Send + Sync + 'static) -> Self {
        Self {
            name: name.to_owned(),
            says: Says::Decides(Arc::new(decide)),
        }
    }

    /// The program `name` does not pass the kernel's verifier, whose log is `why`: the load of
    /// its object fails with `EACCES`.
    #[must_use]
    pub fn refused(name: &str, why: &str) -> Self {
        Self {
            name: name.to_owned(),
            says: Says::Refused(why.into()),
        }
    }

    /// Gives the rule to `world`; it replaces one of the same name.
    ///
    /// # Panics
    ///
    /// When the world does not simulate `libbpf.so.1`.
    #[track_caller]
    pub fn register(self, world: &SimWorld) {
        let Some(e) = world.provider(library::FILE) else {
            panic!("the world does not simulate `{}`: declare it under `libraries:`", library::FILE);
        };
        library::learn(&e, self);
    }
}

/// A frame, as a rule is given it: its bytes, where it arrived, and the maps of the program's
/// object.
///
/// Each call on a map panics for a map the object does not have, and for one of another kind:
/// the rule is not that program's.
pub struct Frame<'a> {
    bytes: Vec<u8>,
    arrival: &'a Arrival<'a>,
    maps: &'a Maps,
}

impl fmt::Debug for Frame<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Frame").field("len", &self.bytes.len()).field("queue", &self.queue()).finish_non_exhaustive()
    }
}

impl Frame<'_> {
    /// The frame, from its Ethernet header on.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    /// The frame, to change: what is here when the rule answers is what goes on.
    pub const fn bytes_mut(&mut self) -> &mut Vec<u8> {
        &mut self.bytes
    }
    /// The receive queue it arrived on (`rx_queue_index`).
    #[must_use]
    pub const fn queue(&self) -> u32 {
        self.arrival.queue
    }
    /// The interface it arrived on (`ingress_ifindex`).
    #[must_use]
    pub const fn ifindex(&self) -> u32 {
        self.arrival.ifindex
    }

    #[track_caller]
    fn map(&self, name: &str) -> &Map {
        self.maps.get(name).unwrap_or_else(|| panic!("the rule names a map `{name}`, which the program's object does not have"))
    }

    /// The value at `key` of an array or a hash (`bpf_map_lookup_elem`).
    ///
    /// # Panics
    ///
    /// For a map the object lacks or another kind of map, or a key of another size.
    #[must_use]
    #[track_caller]
    pub fn lookup(&self, map: &str, key: &[u8]) -> Option<Vec<u8>> {
        let m = self.map(map);
        assert_eq!(key.len(), m.spec.key as usize, "the size of a key of `{map}`");
        m.lookup(key).unwrap_or_else(|e| panic!("a program reads no value of `{map}`: {e}"))
    }

    /// Writes `value` at `key` of an array or a hash (`bpf_map_update_elem` with `BPF_ANY`);
    /// whether there was room.
    ///
    /// # Panics
    ///
    /// As [`lookup`](Self::lookup), and for a value of another size.
    #[track_caller]
    pub fn update(&self, map: &str, key: &[u8], value: &[u8]) -> bool {
        let m = self.map(map);
        assert_eq!((key.len(), value.len()), (m.spec.key as usize, m.spec.value as usize), "the sizes of a key and a value of `{map}`");
        assert!(!m.is_sockets() && !m.is_ring(), "a program writes no value of `{map}`");
        m.update(key, value, BPF_ANY).is_ok()
    }

    /// Adds `n` to the first eight bytes of the value at `index` of an array, at once for every
    /// reader (`__sync_fetch_and_add`); nothing past the array's end.
    ///
    /// # Panics
    ///
    /// For a map the object lacks, or one that is no array of values of eight bytes or more.
    #[track_caller]
    pub fn add(&self, map: &str, index: u32, n: u64) {
        let m = self.map(map);
        let memory = m.memory().filter(|_| m.spec.value >= 8).unwrap_or_else(|| panic!("`{map}` is no array of counters"));
        if index < m.spec.entries {
            memory.add(index as usize * (m.spec.value as usize).next_multiple_of(8), n);
        }
    }

    /// Writes `bytes` into an arena from its byte `at` on, as a program's stores do.
    ///
    /// # Panics
    ///
    /// For a map the object lacks or one that is no arena, or past its end.
    #[track_caller]
    pub fn store(&self, arena: &str, at: usize, bytes: &[u8]) {
        self.arena(arena).write(at, bytes);
    }

    /// Reads `into.len()` bytes of an arena from its byte `at` on.
    ///
    /// # Panics
    ///
    /// As [`store`](Self::store).
    #[track_caller]
    pub fn load(&self, arena: &str, at: usize, into: &mut [u8]) {
        self.arena(arena).read(at, into);
    }

    #[track_caller]
    fn arena(&self, name: &str) -> &crate::shared::Shared {
        self.map(name).arena().unwrap_or_else(|| panic!("`{name}` is no arena"))
    }

    /// Writes one record to a ring buffer (`bpf_ringbuf_output`); whether there was room.
    ///
    /// # Panics
    ///
    /// For a map the object lacks, or one that is no ring buffer.
    #[track_caller]
    pub fn output(&self, ring: &str, record: &[u8]) -> bool {
        let m = self.map(ring);
        assert!(m.is_ring(), "`{ring}` is no ring buffer");
        m.output(record)
    }

    /// The answer that hands the frame to the socket at `index` of a map of them, or `otherwise`
    /// where there is none (`bpf_redirect_map`). The frame is lost if that socket is bound to
    /// another queue than the one it arrived on.
    ///
    /// # Panics
    ///
    /// For a map the object lacks, or one that is no socket map.
    #[must_use]
    #[track_caller]
    pub fn redirect(&self, map: &str, index: u32, otherwise: Verdict) -> Verdict {
        let m = self.map(map);
        assert!(m.is_sockets(), "`{map}` is no map of sockets");
        let found = m.socket(index as usize).filter(|s| self.arrival.is_open(*s));
        found.map_or(otherwise, |s| Verdict::Redirect(Socket(s)))
    }
}

/// A rule on a port.
pub(crate) struct Attached {
    pub(crate) decide: Arc<Decide>,
    pub(crate) maps: Arc<Maps>,
}

impl PortProgram for Attached {
    fn decide(&mut self, arrival: &mut Arrival<'_>) -> Way {
        let mut frame = Frame {
            bytes: mem::take(arrival.bytes),
            arrival,
            maps: &self.maps,
        };
        let verdict = (self.decide)(&mut frame);
        *arrival.bytes = frame.bytes;
        match verdict {
            Verdict::Aborted | Verdict::Drop => Way::Lost,
            Verdict::Pass => Way::Stack,
            Verdict::Tx => Way::Back,
            Verdict::Redirect(Socket(s)) => Way::Socket(s),
        }
    }
}
