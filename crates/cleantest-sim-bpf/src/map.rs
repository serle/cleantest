//! The kernel's side of a map: what it holds, and what each call on it answers.

use std::{
    collections::{BTreeMap, VecDeque},
    io,
    num::NonZeroI32,
    os::fd::{AsRawFd as _, OwnedFd},
    sync::{Mutex, MutexGuard, PoisonError},
};

use cleantest_sim::XskId;
use devlib_bpf::{
    abi::{BPF_EXIST, BPF_NOEXIST, bpf_map_type},
    codes,
};

use crate::{object::MapSpec, shared::Shared};

pub(crate) type Refused = NonZeroI32;

const PAGE: usize = 4096;
/// The kernel's own `ENOTSUPP`, which no C header has.
const NOT_SUPPORTED: Refused = NonZeroI32::new(524).expect("not zero");
/// What a ring buffer keeps beside each record.
const RECORD_HEADER: usize = 8;

/// A created map. Programs, links and descriptors share it, and the last one ends it.
#[derive(Debug)]
pub(crate) struct Map {
    pub(crate) spec: MapSpec,
    file: OwnedFd,
    body: Body,
}

#[derive(Debug)]
enum Body {
    /// An array's values, each in whole words, or an arena's pages.
    Memory(Shared),
    Hash(Mutex<BTreeMap<Vec<u8>, Vec<u8>>>),
    Sockets(Mutex<Vec<Option<XskId>>>),
    Ring(Mutex<Ring>),
}

/// A ring buffer's records that no reader has taken yet.
#[derive(Debug, Default)]
struct Ring {
    records: VecDeque<Vec<u8>>,
    used: usize,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn no(e: &io::Error) -> Refused {
    e.raw_os_error().and_then(NonZeroI32::new).unwrap_or(codes::ENOMEM)
}

const fn taken(record: usize) -> usize {
    (RECORD_HEADER + record).next_multiple_of(8)
}

impl Map {
    /// Whether maps of `kind` are simulated.
    pub(crate) fn is_known(kind: u32) -> bool {
        [bpf_map_type::ARRAY, bpf_map_type::HASH, bpf_map_type::XSKMAP, bpf_map_type::RINGBUF, bpf_map_type::ARENA].contains(&bpf_map_type(kind))
    }

    /// Creates it: `EINVAL` for a declaration the kernel refuses.
    pub(crate) fn create(spec: &MapSpec) -> Result<Self, Refused> {
        let entries = spec.entries as usize;
        let (kind, sizes) = (bpf_map_type(spec.kind), (spec.key, spec.value));
        let fits = match kind {
            bpf_map_type::ARRAY => spec.key == 4 && spec.value > 0,
            bpf_map_type::HASH => spec.key > 0 && spec.value > 0,
            bpf_map_type::XSKMAP => sizes == (4, 4),
            bpf_map_type::RINGBUF => sizes == (0, 0) && entries.is_power_of_two() && entries >= PAGE,
            bpf_map_type::ARENA => sizes == (0, 0),
            _ => false,
        };
        if !fits || entries == 0 {
            return Err(codes::EINVAL);
        }
        let memory = match kind {
            bpf_map_type::ARRAY => (spec.value as usize).next_multiple_of(8).checked_mul(entries).and_then(|n| n.checked_next_multiple_of(PAGE)),
            bpf_map_type::ARENA => entries.checked_mul(PAGE),
            _ => Some(0),
        };
        let memory = memory.ok_or(codes::E2BIG)?;
        let file = crate::shared::file(memory).map_err(|e| no(&e))?;
        let body = match kind {
            bpf_map_type::HASH => Body::Hash(Mutex::default()),
            bpf_map_type::XSKMAP => Body::Sockets(Mutex::new(vec![None; entries])),
            bpf_map_type::RINGBUF => Body::Ring(Mutex::default()),
            _ => Body::Memory(Shared::of(&file, memory).map_err(|e| no(&e))?),
        };
        Ok(Self { spec: spec.clone(), file, body })
    }

    pub(crate) fn fd(&self) -> i32 {
        self.file.as_raw_fd()
    }

    pub(crate) const fn is_sockets(&self) -> bool {
        matches!(self.body, Body::Sockets(_))
    }

    pub(crate) const fn is_ring(&self) -> bool {
        matches!(self.body, Body::Ring(_))
    }

    /// The memory of an array or an arena.
    pub(crate) const fn memory(&self) -> Option<&Shared> {
        match &self.body {
            Body::Memory(m) => Some(m),
            _ => None,
        }
    }

    /// An arena's own mapping.
    pub(crate) fn arena(&self) -> Option<&Shared> {
        self.memory().filter(|_| self.spec.kind == bpf_map_type::ARENA.0)
    }

    /// The slot `key` names: its number, when it is in the map.
    fn slot(&self, key: &[u8]) -> Option<usize> {
        let index = u32::from_ne_bytes(*key.first_chunk()?);
        (index < self.spec.entries).then_some(index as usize)
    }

    fn at(&self, slot: usize) -> usize {
        slot * (self.spec.value as usize).next_multiple_of(8)
    }

    /// The value at `key`, if there is one.
    pub(crate) fn lookup(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Refused> {
        match &self.body {
            Body::Memory(_) if self.arena().is_some() => Err(codes::EINVAL),
            Body::Memory(m) => Ok(self.slot(key).map(|slot| {
                let mut value = vec![0; self.spec.value as usize];
                m.read(self.at(slot), &mut value);
                value
            })),
            Body::Hash(h) => Ok(held(h).get(key).cloned()),
            Body::Sockets(_) => Err(codes::EOPNOTSUPP),
            Body::Ring(_) => Err(NOT_SUPPORTED),
        }
    }

    /// Writes `value` at `key`, as `flags` allow.
    pub(crate) fn update(&self, key: &[u8], value: &[u8], flags: u64) -> Result<(), Refused> {
        match &self.body {
            Body::Memory(_) if self.arena().is_some() => Err(codes::EOPNOTSUPP),
            Body::Ring(_) => Err(NOT_SUPPORTED),
            _ if flags > BPF_EXIST => Err(codes::EINVAL),
            Body::Memory(m) => {
                let slot = self.slot(key).ok_or(codes::E2BIG)?;
                if flags == BPF_NOEXIST {
                    return Err(codes::EEXIST);
                }
                m.write(self.at(slot), value);
                Ok(())
            }
            Body::Hash(h) => {
                let mut h = held(h);
                match (h.contains_key(key), flags) {
                    (true, BPF_NOEXIST) => return Err(codes::EEXIST),
                    (false, BPF_EXIST) => return Err(codes::ENOENT),
                    (false, _) if h.len() == self.spec.entries as usize => return Err(codes::E2BIG),
                    _ => {}
                }
                h.insert(key.to_vec(), value.to_vec());
                Ok(())
            }
            // A socket comes through `put_socket`.
            Body::Sockets(_) => Err(codes::EOPNOTSUPP),
        }
    }

    /// Takes the value at `key` away.
    pub(crate) fn delete(&self, key: &[u8]) -> Result<(), Refused> {
        match &self.body {
            Body::Memory(_) if self.arena().is_some() => Err(codes::EOPNOTSUPP),
            Body::Memory(_) => Err(codes::EINVAL),
            Body::Ring(_) => Err(NOT_SUPPORTED),
            Body::Hash(h) => held(h).remove(key).map(|_| ()).ok_or(codes::ENOENT),
            Body::Sockets(s) => {
                let slot = self.slot(key).ok_or(codes::EINVAL)?;
                held(s)[slot] = None;
                Ok(())
            }
        }
    }

    /// The slot of a socket map that `key` names, for a write with `flags`.
    pub(crate) fn socket_slot(&self, key: &[u8], flags: u64) -> Result<usize, Refused> {
        if flags > BPF_EXIST {
            return Err(codes::EINVAL);
        }
        self.slot(key).ok_or(codes::E2BIG)
    }

    /// The socket in `slot`.
    pub(crate) fn socket(&self, slot: usize) -> Option<XskId> {
        match &self.body {
            Body::Sockets(s) => held(s).get(slot).copied().flatten(),
            _ => None,
        }
    }

    pub(crate) fn put_socket(&self, slot: usize, socket: XskId) {
        if let Body::Sockets(s) = &self.body {
            held(s)[slot] = Some(socket);
        }
    }

    /// Adds a record to a ring buffer; whether there was room.
    pub(crate) fn output(&self, record: &[u8]) -> bool {
        let Body::Ring(r) = &self.body else { return false };
        let mut r = held(r);
        // The kernel keeps one byte free, to tell a full ring from an empty one.
        let room = r.used + taken(record.len()) < self.spec.entries as usize;
        if room {
            r.used += taken(record.len());
            r.records.push_back(record.to_vec());
        }
        room
    }

    /// A ring buffer's oldest record, which stays until [`consumed`](Self::consumed).
    pub(crate) fn oldest(&self) -> Option<Vec<u8>> {
        match &self.body {
            Body::Ring(r) => held(r).records.front().cloned(),
            _ => None,
        }
    }

    pub(crate) fn consumed(&self) {
        if let Body::Ring(r) = &self.body {
            let mut r = held(r);
            let was = r.records.pop_front().map_or(0, |r| taken(r.len()));
            r.used -= was;
        }
    }
}
