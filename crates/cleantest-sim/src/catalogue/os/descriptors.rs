//! Descriptors: `Os`'s duplicates, descriptor queries and `close`.

use crate::{__sim, catalogue};

catalogue! {
    gate: __sim,
    rows: pub(crate) DESCRIPTORS,
    os.dup: {
        sources: ["dup.2"],
        environmental: [EMFILE/1, ENOMEM/1],
        misuse: [EBADF/1],
        rest: "dup2's and dup3's: dup.2 documents all three",
    },
    os.dup_cloexec: {
        sources: ["F_DUPFD_CLOEXEC.2const", "fcntl.2"],
        environmental: [EINVAL/1, EMFILE/1],
        misuse: [EBADF/1],
        excluded: {
            EINVAL/2: "F_DUPFD_CLOEXEC is known to every kernel since Linux 2.6.24 (the host rule: Linux 7.0)",
        },
        rest: "another fcntl command's: fcntl.2's list holds every command's",
    },
    os.fcntl_getfl: {
        sources: ["F_GETFL.2const", "fcntl.2"],
        environmental: [],
        misuse: [EBADF/1],
        excluded: {
            EPERM/1: "F_SETFL's: F_GETFL changes no flag",
            EINVAL/1: "F_GETFL is known to every kernel",
        },
        rest: "another fcntl command's: fcntl.2's list holds every command's",
    },
    os.fcntl_setfl: {
        sources: ["F_GETFL.2const", "fcntl.2"],
        environmental: [],
        misuse: [EBADF/1, EPERM/1],
        excluded: { EINVAL/1: "F_SETFL is known to every kernel" },
        rest: "another fcntl command's: fcntl.2's list holds every command's",
    },
    os.fcntl_getfd: {
        sources: ["F_GETFD.2const", "fcntl.2"],
        environmental: [],
        excluded: {
            EBADF/1: "the descriptor is the world's own, open while the call borrows it: the contract lists no failure of this call",
            EINVAL/1: "F_GETFD is known to every kernel",
        },
        rest: "another fcntl command's: fcntl.2's list holds every command's",
    },
    os.kcmp_file: {
        sources: ["kcmp.2"],
        environmental: [],
        misuse: [EBADF/1],
        excluded: {
            EINVAL/1: "the method passes KCMP_FILE, a valid type",
            EPERM/1: "both pids are the caller's own, and a thread group may always inspect itself",
            ESRCH/1: "both pids are the caller's own, which exists",
        },
        rest: "KCMP_EPOLL_TFD's: the method passes KCMP_FILE",
        beyond: {
            ENOSYS: { class: environmental, source: "init/Kconfig: kcmp is built only with CONFIG_KCMP", what: "a kernel built without kcmp" },
        },
    },
    os.eventfd: {
        sources: ["eventfd.2"],
        environmental: [EMFILE/1, ENFILE/1, ENODEV/1, ENOMEM/1],
        excluded: {
            EINVAL/1: "the method passes only flags every kernel has",
        },
    },
    os.eventfd_read: {
        sources: ["eventfd.2"],
        environmental: [],
        rest: "the creation's: eventfd.2 lists `eventfd`'s errors",
    },
    os.eventfd_read_by: {
        sources: ["eventfd.2"],
        environmental: [],
        rest: "the creation's: eventfd.2 lists `eventfd`'s errors",
    },
    os.eventfd_write: {
        sources: ["eventfd.2"],
        environmental: [],
        rest: "the creation's: eventfd.2 lists `eventfd`'s errors",
    },
    os.eventfd_write_by: {
        sources: ["eventfd.2"],
        environmental: [],
        rest: "the creation's: eventfd.2 lists `eventfd`'s errors",
    },
}
