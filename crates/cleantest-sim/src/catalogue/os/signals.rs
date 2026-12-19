//! Signals: subscriptions, dispositions, masks, actions and the sends (`signals.kill` is with
//! the processes).

use crate::{__sim, catalogue};

catalogue! {
    gate: __sim,
    rows: pub(crate) SIGNALS,
    signals.subscribe: {
        sources: ["eventfd.2", "sigaction.2"],
        environmental: [EMFILE/1, ENFILE/1, ENOMEM/1],
        misuse: [EINVAL/2],
        excluded: {
            EINVAL/1: "the method passes no flag the kernel lacks",
            ENODEV/1: "anonymous inodes are always mounted on a running system",
            EFAULT/1: "the method passes an action of the method's own, or none",
        },
        beyond: {
            ENOSPC: { class: environmental, source: "worldports: the table of subscriptions", what: "every signal subscription slot is taken" },
            EEXIST: { class: misuse, source: "worldports: a subscription never replaces a handler", what: "a handler not of the world owns the signal" },
        },
    },
    signals.recv: {
        sources: ["-"],
        environmental: [],
    },
    signals.recv_by: {
        sources: ["-"],
        environmental: [],
    },
    signals.disposition: {
        sources: ["sigaction.2"],
        environmental: [],
        misuse: [EINVAL/1],
        excluded: {
            EFAULT/1: "the method passes an action of the method's own, or none",
        },
    },
    signals.ignore: {
        sources: ["sigaction.2"],
        environmental: [],
        misuse: [EINVAL/1],
        excluded: {
            EFAULT/1: "the method passes an action of the method's own, or none",
        },
    },
    signals.killpg: {
        sources: ["killpg.3", "kill.2"],
        environmental: [EPERM/1, EPERM/2, ESRCH/1, ESRCH/3],
        misuse: [EINVAL/1, EINVAL/2],
        excluded: {
            ESRCH/2: "a `Pgid` is never 0",
        },
    },
    signals.pidfd_send_signal: {
        sources: ["pidfd_send_signal.2"],
        environmental: [EINVAL/2, EPERM/1, ESRCH/1],
        misuse: [EBADF/1, EINVAL/1],
        excluded: {
            EINVAL/3: "the method passes flags 0",
            EPERM/2: "the method passes no `siginfo`",
        },
    },
    signals.tgkill: {
        sources: ["tgkill.2"],
        environmental: [EAGAIN/1, EAGAIN/2, EPERM/1, ESRCH/1],
        misuse: [EINVAL/1],
    },
    signals.raise: {
        sources: ["tgkill.2"],
        environmental: [EAGAIN/1, EAGAIN/2],
        misuse: [EINVAL/1],
        excluded: {
            EPERM/1: "a thread may always signal itself",
            ESRCH/1: "the calling thread exists",
        },
    },
    signals.pthread_sigmask: {
        sources: ["pthread_sigmask.3", "sigprocmask.2"],
        environmental: [],
        excluded: {
            EFAULT/1: "the method passes a set of its own",
            EINVAL/1: "`MaskHow` is one of the three and the set is the kernel's size",
        },
    },
    signals.sigaction: {
        sources: ["sigaction.2"],
        environmental: [],
        misuse: [EINVAL/1],
        excluded: {
            EFAULT/1: "the method passes an action of the method's own, or none",
        },
    },
    signals.sigaltstack: {
        sources: ["sigaltstack.2"],
        environmental: [EPERM/1],
        misuse: [ENOMEM/1],
        excluded: {
            EFAULT/1: "the method passes a structure of its own",
            EINVAL/1: "the method passes no flag, or the one that disables",
        },
    },
}
