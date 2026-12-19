//! libtoycard's catalogue: one entry per C function, with its signature and how it fails.

use core::{ffi::c_int, num::NonZeroI32};

use libc::EINVAL;
use worldports::{Code, NegatedErrno, NullErrno};

const fn code(name: &'static str, errno: c_int) -> Code {
    match NonZeroI32::new(errno) {
        Some(code) => (name, code),
        None => panic!("an errno is not zero"),
    }
}

/// One function's entry: `Post: "toy.post", on u64 -> c_int, NegatedErrno`.
macro_rules! entries {
    ($($(#[$doc:meta])* $entry:ident: $name:literal, on $handle:ty => $returned:ty, $fails:ty;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug)]
            pub enum $entry {}
            impl worldports::Call for $entry {
                const ENTRY: &'static str = $name;
            }
            impl worldports::LibraryCall for $entry {
                type Handle = $handle;
                type Returned = $returned;
                type Fails = $fails;
                const CODES: &'static [Code] = &[code("EINVAL", EINVAL)];
                const MAY_WAIT: bool = false;
                const MOVES_OWNERSHIP: bool = false;
            }
        )*
        worldports::library_calls! {
            "libtoycard.so.1": [$($entry),*],
        }

        /// The table of the entries.
        pub use library_calls::TABLE as CALLS;
    };
}

entries! {
    /// `toy_open(name)`: the device's number, or a negated errno.
    Open: "toy.open", on () => c_int, NegatedErrno;
    /// `toy_create_queue(dev, queue, events)`: the queue's memory, its doorbell first.
    CreateQueue: "toy.create_queue", on () => *mut u64, NullErrno;
    /// `toy_destroy_queue(dev, queue)`.
    DestroyQueue: "toy.destroy_queue", on u64 => c_int, NegatedErrno;
    /// `toy_connect(dev, queue, peer_dev)`: what the queue sends lands on `peer_dev`.
    Connect: "toy.connect", on u64 => c_int, NegatedErrno;
    /// `toy_post(dev, queue, values, n)`: `n` values and one ring.
    Post: "toy.post", on u64 => c_int, NegatedErrno;
    /// `toy_poll(dev, queue, out)`: 1 with a completion taken, 0 with none.
    Poll: "toy.poll", on u64 => c_int, NegatedErrno;
    /// `toy_wait(dev, queue, timeout_ns, out)`: as `toy_poll`, waiting up to the timeout.
    Wait: "toy.wait", on u64 => c_int, NegatedErrno;
    /// `toy_serve(dev)`: two words, request and reply, answered by a program on the card.
    Serve: "toy.serve", on () => *mut u64, NullErrno;
    /// `toy_launch(dev, delay_ns, function, argument)`: the card runs `function(argument)` on the
    /// host after the delay, on the library's thread `toy-callbacks`.
    Launch: "toy.launch", on () => c_int, NegatedErrno;
}
