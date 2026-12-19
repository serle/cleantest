//! A wait on words that the thread names: it is blocked, and the scheduler looks at them for it.
//!
//! ```text
//!   read the words ─► ask whether it is done ─► await_change(what was read)
//!                                                 a word differs already ─► at once
//!                                                 compared as a thread gives up the token, and
//!                                                 after each event ─► differs, or the deadline
//! ```

use super::{Wait, Woke, block_if, with_core};
use crate::{
    clock::RunTime,
    sched::{core::Core, words::Words},
};

/// Blocks the calling thread until one of the words holds another value than was `seen` there, or
/// `deadline` comes. They are to be read before the caller asks whether what it waits for is there:
/// then a store that its asking missed ends the wait at once.
pub(crate) fn await_change(seen: Words<'_>, deadline: RunTime, call: &str) -> Woke {
    struct Back;
    impl Drop for Back {
        fn drop(&mut self) {
            with_core(Core::unwatch);
        }
    }
    let _back = Back;
    // SAFETY: the words are borrowed for longer than this call, and `_back` ends the watch as it
    // returns or unwinds; a killed thread does neither, and its end drops them.
    block_if(Wait::Words, deadline, call, |core, me| unsafe { core.watch(me, seen) })
}
