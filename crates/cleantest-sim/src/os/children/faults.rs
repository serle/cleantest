//! A bad access by a thread of a process inside a run ends that process, as the kernel's
//! `SIGSEGV` or `SIGBUS` ends a real one, and the run goes on. One by a thread of the test's own
//! process, or inside one of the world's calls, ends the test process.
//!
//! An address of another process is such an access, where the CPU can tell whose a page is: it
//! worked only because the two live in one address space. The test fails, naming both.

use core::{ffi::c_int, panic::Location};
use std::{eprintln, format, io, string::String};

use worldports::Signal;

use super::{ChildOutcome, signal_name};
use crate::{
    alloc_depth::world_depth,
    sched::run,
    world::{home, keys},
};
use cleantest_process::{
    landing::{Fell, land_faults},
    protect::SEGV_PKUERR,
};

/// The `si_code` of a fault on a page whose protection refuses the access: what is left where a
/// dead process had memory is such a page.
const SEGV_ACCERR: c_int = 2;

/// Puts the handler in force, once.
pub(super) fn watch() -> io::Result<()> {
    // SAFETY: `is_residents` reads thread-locals and counts of handles another holder keeps
    // above zero, and takes no lock. Where it answers `true` the thread is in the program's own
    // code, outside every call of the world, so it holds none of the world's locks; a resident's
    // end runs no destructor of its threads.
    unsafe { land_faults(is_programs, ends_its_process) }
}

/// Whether the program's own code fell, in a run that goes on, and there is more to say of it than
/// the signal: which process ends, or whose memory it touched.
fn is_programs(fell: Fell) -> bool {
    let in_a_run = world_depth() == 0 && run::over() == Some(false);
    in_a_run && (is_anothers(fell) || home::home().is_some_and(|w| w.process.participant.as_resident().is_some()))
}

/// Whether the page is one of another process.
fn is_anothers(fell: Fell) -> bool {
    fell.signal == libc::SIGSEGV && fell.code == SEGV_PKUERR
}

/// Ends the process whose thread this is.
#[expect(clippy::print_stderr, reason = "the test process ends here, with no world left to tell")]
fn ends_its_process(fell: Fell) {
    let world = home::home();
    let resident = world.as_ref().and_then(|w| w.process.participant.as_resident());
    let signal = Signal::from_raw(fell.signal);
    let at = if fell.code > 0 { format!(" at {:#x}", fell.addr) } else { String::new() };
    let owner = match (fell.signal, fell.code) {
        (libc::SIGSEGV, SEGV_PKUERR) => keys::owner_of(fell.addr),
        (libc::SIGSEGV, SEGV_ACCERR) => world.as_ref().and_then(|w| w.process.machine.dead_owner_of(fell.addr)),
        _ => None,
    };
    let touched = owner.map(|owner| {
        format!(
            "it followed an address of {owner}, a process with memory of its own: in two real processes the address means nothing here. Share an offset into the object, and map the object in each"
        )
    });
    let Some(resident) = resident else {
        let who = world.map_or_else(|| "the test".into(), |w| w.process.shown());
        let why = touched.unwrap_or_else(|| "it followed an address of another process".into());
        eprintln!("cleantest: {}{at} in {who}: {why}", signal_name(signal));
        return;
    };
    run::with_core(|core, me| core.enter(me, "a fault"));
    resident.journal().record_text("process", "fault", format!("{} {}{at}", resident.name(), signal_name(signal)));
    if let (Some(why), Some(world)) = (touched, &world) {
        world.process.journal.decline("memory", "an address of another process".into(), why, Location::caller());
    }
    drop(world);
    resident.dies(ChildOutcome::Signalled(signal));
}
