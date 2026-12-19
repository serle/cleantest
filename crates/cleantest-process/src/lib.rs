//! Starting a process of the test binary and hearing from it: the launcher, the re-exec, the
//! relay, the ring a started process reports through, the shared-memory blocks a world of several
//! processes maps, the run process with its entry, trap and listener, and the raw system calls
//! they make. It knows no world. Internal: no semver promise.

#![no_std]
#![cfg_attr(
    not(loom),
    expect(
        clippy::missing_errors_doc,
        clippy::too_long_first_doc_paragraph,
        reason = "an internal crate: its public items are the simulator's own machinery, documented for a reader of the source, and each fails as the system call it names fails"
    )
)]

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest builds on Linux only");

extern crate alloc;
extern crate std;

#[cfg(not(loom))]
pub mod clock_block;
pub mod commit;
#[cfg(not(loom))]
pub mod death;
pub mod gate;
#[cfg(not(loom))]
pub mod host_block;
// Its registry is a link section, which a binary built without `cleantest` (no `sites`) never
// holds.
#[cfg(all(feature = "sites", not(loom)))]
pub mod isolated;
#[cfg(not(loom))]
pub mod kernel;
#[cfg(not(loom))]
pub mod landing;
#[cfg(not(loom))]
pub mod launch;
#[cfg(not(loom))]
pub mod mapped;
#[cfg(not(loom))]
pub mod mutex;
#[cfg(not(loom))]
mod panic_text;
/// A plain function in a second process of this binary.
#[cfg(all(not(loom), target_arch = "x86_64"))]
pub mod plain;
#[cfg(not(loom))]
pub mod protect;
#[cfg(not(loom))]
mod record;
#[cfg(not(loom))]
pub mod ring;
// The trap reads x86-64's registers and instructions.
#[cfg(not(loom))]
mod ring_file;
#[cfg(all(not(loom), target_arch = "x86_64"))]
pub mod run;
pub mod seqlock;
pub mod sync;
#[cfg(not(loom))]
pub mod sys;

#[cfg(test)]
mod tests;

#[cfg(not(loom))]
pub use panic_text::panic_text;
#[cfg(not(loom))]
pub use record::{Record, WORLD_VAR};
#[cfg(not(loom))]
pub use ring_file::RingFile;
#[cfg(not(loom))]
pub use sys::{exit_now, exit_thread, kill_self};
