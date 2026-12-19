//! The cases and their order ([`all`]), and what each is given ([`Bench`]).

mod frames;
mod maps;
mod objects;
mod rings;
mod sockets;

use core::ffi::CStr;

use cleantest_conformance::{Armed, Stop};
use devlib_bpf::{Bound, Link, LinkSpec, Object, ObjectSpec};
use worldports::World as _;

use super::{Cable, Judged, Rig};

/// `programs.bpf.c`.
pub(super) const PROGRAMS: &[u8] = include_bytes!("../programs.bpf.o");
/// Its one program that the verifier refuses.
pub(super) const REFUSED: &[u8] = include_bytes!("../refused.bpf.o");

#[expect(non_snake_case, reason = "libbpf's names have a double underscore")]
#[devlib::table(library = devlib_bpf::Bpf)]
pub(crate) struct Library {
    libbpf_set_print: _,
    bpf_object__open_mem: _,
    bpf_object__load: _,
    bpf_object__close: _,
    bpf_object__find_program_by_name: _,
    bpf_object__find_map_by_name: _,
    bpf_map__set_max_entries: _,
    bpf_map__fd: _,
    bpf_map__type: _,
    bpf_map__map_flags: _,
    bpf_map__initial_value: _,
    bpf_map__key_size: _,
    bpf_map__value_size: _,
    bpf_map__max_entries: _,
    bpf_map__update_elem: _,
    bpf_map__lookup_elem: _,
    bpf_map__delete_elem: _,
    bpf_program__attach_xdp: _,
    bpf_link__destroy: _,
    bpf_xdp_query: _,
    ring_buffer__new: _,
    ring_buffer__free: _,
    ring_buffer__poll: _,
    ring_buffer__consume: _,
}

pub(super) type Lib<A> = Bound<<A as Armed>::World, &'static Library>;
type Loaded<A> = Object<<A as Armed>::World>;

/// What every case is given.
pub(crate) struct Bench<'r, A: Judged> {
    armed: &'r A,
    rig: &'r Rig,
    lib: Lib<A>,
    cable: &'r mut dyn Cable,
    port: u32,
    far: Option<u32>,
    /// The last frame's number: each has its own, in every case.
    number: u64,
}

type Case<A> = fn(&mut Bench<'_, A>) -> Result<(), Stop>;

/// Every case in the order it runs.
pub(crate) fn all<A: Judged>() -> [(&'static str, Case<A>); 19] {
    [
        ("bpf_object_holds_what_it_declares", objects::declared),
        ("bpf_before_a_load", objects::before_a_load),
        ("bpf_bytes_that_are_no_object", objects::no_object),
        ("bpf_one_load", objects::one_load),
        ("bpf_verifier_refuses", objects::verifier_refuses),
        ("bpf_array", maps::array),
        ("bpf_hash", maps::hash),
        ("bpf_maps_without_entries", maps::without_entries),
        ("bpf_shared_memory", maps::shared_memory),
        ("bpf_socket_map", sockets::map),
        ("bpf_attach_and_detach", frames::attach_and_detach),
        ("bpf_no_program_passes_all", frames::no_program),
        ("bpf_verdict_decides", frames::verdicts),
        ("bpf_redirect_to_a_socket", sockets::redirect),
        ("bpf_socket_of_another_queue", sockets::other_queue),
        ("bpf_closed_socket_leaves_its_map", sockets::closed),
        ("bpf_ring_buffer", rings::records),
        ("bpf_ring_buffer_full", rings::full),
        ("bpf_refused_calls", objects::refused_calls),
    ]
}

/// Checks `holds`, or the case failed for the reason `why` gives.
fn require(holds: bool, why: impl FnOnce() -> String) -> Result<(), Stop> {
    if holds { Ok(()) } else { Err(Stop::Failed(why())) }
}

/// Checks that `what` answered `wanted`.
fn same<T: PartialEq + core::fmt::Debug>(what: &str, got: &T, wanted: &T) -> Result<(), Stop> {
    require(got == wanted, || format!("{what}: {got:?}, not {wanted:?}"))
}

/// A step that had to succeed, and did not.
fn failed(what: &str) -> impl FnOnce(&dyn core::error::Error) -> Stop {
    move |e| Stop::Failed(format!("{what}: {}", chain(e)))
}

/// An error with its causes.
fn chain(e: &dyn core::error::Error) -> String {
    let causes = core::iter::successors(e.source(), |e| e.source());
    causes.fold(e.to_string(), |said, e| format!("{said}: {e}"))
}

fn code(e: &std::io::Error) -> i32 {
    e.raw_os_error().unwrap_or(0)
}

fn errno() -> i32 {
    code(&std::io::Error::last_os_error())
}

impl<'r, A: Judged> Bench<'r, A> {
    pub(crate) fn open(armed: &'r A, rig: &'r Rig, cable: &'r mut dyn Cable) -> Result<Self, Stop> {
        use worldports::Net as _;
        let lib = Library::resolve(armed.world()).map_err(|e| Stop::Environment(format!("libbpf does not bind: {e}")))?;
        let index = |name: &str| armed.world().net().if_nametoindex(name).map_err(|e| Stop::Environment(format!("{name}: {e}")));
        let (port, far) = (index(&rig.port)?, rig.far.as_deref().map(index).transpose()?);
        Ok(Self {
            armed,
            rig,
            lib,
            cable,
            port,
            far,
            number: 0,
        })
    }

    /// The suite's object, loaded.
    fn loaded(&self) -> Result<Loaded<A>, Stop> {
        let spec = ObjectSpec {
            bytes: PROGRAMS,
            name: Some(c"cleantest"),
            sizes: &[],
            log: None,
        };
        // SAFETY: an object of this crate's own.
        unsafe { Object::new(&self.lib, spec) }.map_err(|e| failed("the object loads")(&e))
    }

    /// Attaches the program `name` to the port, and `pass` to the other end where the rig has it.
    fn attached(&mut self, object: &Loaded<A>, name: &CStr) -> Result<OnPort<A>, Stop> {
        let far = self.far.map(|far| self.link(object, c"pass", far)).transpose()?;
        let near = self.link(object, name, self.port)?;
        self.cable.ready();
        // What came while the port was rebuilt is none of the case's.
        let _ = (self.cable.stack(0), self.cable.back(0));
        Ok(OnPort { near, far })
    }

    fn link(&self, object: &Loaded<A>, name: &CStr, ifindex: u32) -> Result<Link<A::World>, Stop> {
        let program = object.program(&self.lib, name).map_err(|e| failed("the program")(&e))?;
        // SAFETY: the port is the one the rig gave the suite.
        unsafe { Link::new(&self.lib, LinkSpec { program, ifindex }) }.map_err(|e| failed("the attach")(&e))
    }

    /// Takes the programs off, and waits for the port.
    fn detached(&mut self, on: OnPort<A>) -> Result<(), Stop> {
        on.near.detach().map_err(|e| failed("the detach")(&e))?;
        if let Some(far) = on.far {
            far.detach().map_err(|e| failed("the detach")(&e))?;
        }
        self.cable.ready();
        Ok(())
    }

    /// Sends one frame that asks for `ask`; its number.
    fn send(&mut self, ask: super::frame::Ask) -> u64 {
        self.number += 1;
        self.cable.send(&super::frame::frame(ask, self.number));
        self.number
    }
}

/// A program on the port, and one on the other end of its cable.
struct OnPort<A: Judged> {
    near: Link<A::World>,
    far: Option<Link<A::World>>,
}
