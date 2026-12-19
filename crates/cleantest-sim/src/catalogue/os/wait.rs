//! Waits: futexes and the world's spin waits.

use crate::{__sim, catalogue};

catalogue! {
    gate: __sim,
    rows: pub(crate) WAIT,
    os.futex_wait_by: {
        sources: ["FUTEX_WAIT.2const", "futex.2"],
        environmental: [EAGAIN/1, EWOULDBLOCK/1, EINTR/1, ETIMEDOUT/1],
        misuse: [EFAULT/1, EINVAL/1, EACCES/1, EFAULT/2, EINVAL/2, EINVAL/3],
        excluded: {
            ENOSYS/1: "the method passes FUTEX_WAIT, a valid operation",
            ENOSYS/2: "the method never passes FUTEX_CLOCK_REALTIME",
        },
    },
    os.futex_wake: {
        sources: ["FUTEX_WAKE.2const", "futex.2"],
        environmental: [],
        misuse: [EINVAL/1, EACCES/1, EFAULT/1, EINVAL/2, EINVAL/3],
        excluded: {
            ENOSYS/1: "the method passes FUTEX_WAKE, a valid operation",
            ENOSYS/2: "the method never passes FUTEX_CLOCK_REALTIME",
        },
    },
    os.futex_wait_bitset_by: {
        sources: ["FUTEX_WAIT_BITSET.2const", "futex.2"],
        environmental: [EAGAIN/1, EWOULDBLOCK/1, EINTR/1, ETIMEDOUT/1],
        misuse: [EFAULT/1, EINVAL/1, EINVAL/2, EINVAL/3, EACCES/1, EFAULT/2, EINVAL/5, EINVAL/6],
        excluded: {
            EINVAL/4: "a wake's inconsistency with a PI waiter: the method is a wait",
            ENOSYS/1: "the method passes FUTEX_WAIT_BITSET, a valid operation",
            ENOSYS/2: "the method never passes FUTEX_CLOCK_REALTIME",
        },
    },
    os.futex_wake_bitset: {
        sources: ["FUTEX_WAKE_BITSET.2const", "futex.2"],
        environmental: [],
        misuse: [EINVAL/2, EINVAL/3, EINVAL/4, EACCES/1, EFAULT/2, EINVAL/5, EINVAL/6],
        excluded: {
            EAGAIN/1: "the wait's: a wake compares no value",
            EWOULDBLOCK/1: "the wait's: a wake compares no value",
            EFAULT/1: "the wait's: a wake takes no timeout",
            EINTR/1: "the wait's: a wake does not sleep",
            EINVAL/1: "the wait's: a wake takes no timeout",
            ETIMEDOUT/1: "the wait's: a wake does not sleep",
            ENOSYS/1: "the method passes FUTEX_WAKE_BITSET, a valid operation",
            ENOSYS/2: "the method never passes FUTEX_CLOCK_REALTIME",
        },
    },
    os.spin_wait_by: {
        sources: ["-"],
        environmental: [],
    },
    os.spin_wait64_by: {
        sources: ["-"],
        environmental: [],
    },
    os.spin_until_by: {
        sources: ["-"],
        environmental: [],
    },
    os.poll: {
        sources: ["poll.2"],
        environmental: [EINTR/1, ENOMEM/1],
        misuse: [EFAULT/1, EINVAL/1],
        excluded: {
            EINVAL/2: "the method builds the timeout from a deadline, never negative",
        },
    },
    os.poll_by: {
        sources: ["poll.2"],
        environmental: [EINTR/1, ENOMEM/1],
        misuse: [EFAULT/1, EINVAL/1],
        excluded: {
            EINVAL/2: "the method builds the timeout from a deadline, never negative",
        },
    },
    os.poller_create: {
        sources: ["epoll_create1.2"],
        environmental: [EMFILE/1, ENFILE/1, ENOMEM/1],
        misuse: [],
        excluded: {
            EINVAL/1: "epoll_create's: the method makes epoll_create1",
            EINVAL/2: "the method passes only EPOLL_CLOEXEC",
        },
    },
    os.poller_add: {
        sources: ["epoll_ctl.2"],
        environmental: [ENOMEM/1, ENOSPC/1],
        misuse: [EBADF/1, EEXIST/1, EINVAL/1, ELOOP/1, EPERM/1],
        excluded: {
            EINVAL/2: "the method never passes EPOLLEXCLUSIVE",
            EINVAL/3: "the method never passes EPOLLEXCLUSIVE",
            EINVAL/4: "the method never passes EPOLLEXCLUSIVE",
            EINVAL/5: "the method never passes EPOLLEXCLUSIVE",
            ENOENT/1: "a modify's or a delete's",
        },
    },
    os.poller_modify: {
        sources: ["epoll_ctl.2"],
        environmental: [ENOMEM/1],
        misuse: [EBADF/1, EINVAL/1, ENOENT/1],
        excluded: {
            EINVAL/2: "the method never passes EPOLLEXCLUSIVE",
            EINVAL/3: "the method never passes EPOLLEXCLUSIVE",
            EINVAL/4: "the method never passes EPOLLEXCLUSIVE",
            EINVAL/5: "the method never passes EPOLLEXCLUSIVE",
            EEXIST/1: "an add's",
            ELOOP/1: "an add's",
            ENOSPC/1: "an add's",
            EPERM/1: "an add's",
        },
    },
    os.poller_delete: {
        sources: ["epoll_ctl.2"],
        environmental: [ENOMEM/1],
        misuse: [EBADF/1, EINVAL/1, ENOENT/1],
        excluded: {
            EINVAL/2: "the method never passes EPOLLEXCLUSIVE",
            EINVAL/3: "the method never passes EPOLLEXCLUSIVE",
            EINVAL/4: "the method never passes EPOLLEXCLUSIVE",
            EINVAL/5: "the method never passes EPOLLEXCLUSIVE",
            EEXIST/1: "an add's",
            ELOOP/1: "an add's",
            ENOSPC/1: "an add's",
            EPERM/1: "an add's",
        },
    },
    os.poller_wait: {
        sources: ["epoll_wait.2"],
        environmental: [EINTR/1],
        misuse: [],
        excluded: {
            EBADF/1: "the method takes a poller the world made",
            EFAULT/1: "the method passes a slice",
            EINVAL/1: "the method takes a poller, and refuses an empty slice first",
        },
    },
    os.poller_wait_by: {
        sources: ["epoll_wait.2"],
        environmental: [EINTR/1],
        misuse: [],
        excluded: {
            EBADF/1: "the method takes a poller the world made",
            EFAULT/1: "the method passes a slice",
            EINVAL/1: "the method takes a poller, and refuses an empty slice first",
        },
    },
}
