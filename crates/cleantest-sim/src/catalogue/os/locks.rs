//! Locks: `Fs`'s `flock` and its open-file-description locks.

use crate::{__sim, catalogue};

catalogue! {
    gate: __sim,
    rows: pub(crate) LOCKS,
    fs.flock: {
        sources: ["flock.2"],
        environmental: [EINTR/1, ENOLCK/1, EWOULDBLOCK/1],
        misuse: [EBADF/1, EINVAL/1],
        needs: { EWOULDBLOCK: nonblocking, EINTR: waiting },
    },
    fs.ofd_lock: {
        sources: ["F_OFD_SETLK.2const", "fcntl.2"],
        environmental: [EACCES/1, EAGAIN/1, EINTR/2, ENOLCK/1],
        misuse: {
            EBADF/1: "the descriptor's open mode does not match the type of lock requested",
            EFAULT/1: "lock is outside your accessible address space",
            EINVAL/1: "l_pid was not specified as zero",
            EBADF/2: "fd is not an open file descriptor",
            EINVAL/2: "the value specified in op is not recognized by this kernel",
        },
        excluded: {
            EINTR/1: { what: "op is F_OFD_SETLKW and a signal interrupted the wait", why: "the world's ofd_lock is F_OFD_SETLK, which never waits" },
            EDEADLK/1: "F_SETLKW's: F_OFD_SETLK never waits, so it never deadlocks",
            EAGAIN/2: "mandatory locking, removed in Linux 5.15: the host runs Linux 7.0 or later",
        },
    },
    // EINVAL is not armable here: an errno is armable only when one of its
    // conditions is environmental, and both of EINVAL's are misuse. `l_pid` not zero (EINVAL/1)
    // cannot happen through the method, which zeroes it; `op` not recognised (EINVAL/2) is the
    // host rule's: every kernel this runs on knows F_OFD_GETLK. No observation shows the
    // call returning EINVAL to a correct program, so no `beyond:` entry adds one, and a fault
    // naming it is refused when the world is built (`ofd_querys_einval_is_refused_as_misuse`).
    fs.ofd_query: {
        sources: ["F_OFD_GETLK.2const", "fcntl.2"],
        environmental: [EINTR/2, ENOLCK/1],
        misuse: {
            EFAULT/1: "lock is outside your accessible address space",
            EINVAL/1: "l_pid was not specified as zero",
            EBADF/2: "fd is not an open file descriptor",
            EINVAL/2: "the value specified in op is not recognized by this kernel",
        },
        excluded: {
            EBADF/1: "F_SETLK's and F_SETLKW's: a query takes no lock, so the open mode is never checked",
            EDEADLK/1: "F_SETLKW's: F_OFD_GETLK never waits",
            EINTR/1: { what: "op is F_OFD_SETLKW and a signal interrupted the wait", why: "F_OFD_GETLK never waits" },
            EACCES/1: "a query answers a conflicting lock in its result, never as an error",
            EAGAIN/1: "a query answers a conflicting lock in its result, never as an error",
            EAGAIN/2: "mandatory locking, removed in Linux 5.15: the host runs Linux 7.0 or later",
        },
    },
}
