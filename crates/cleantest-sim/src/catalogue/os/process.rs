//! Processes: identities, per-process flags, limits, capabilities and scheduling.

use crate::{__sim, catalogue};

catalogue! {
    gate: __sim,
    rows: pub(crate) PROCESS,
    os.getpid: {
        sources: ["getpid.2"],
        environmental: [],
    },
    os.getppid: {
        sources: ["getppid.2"],
        environmental: [],
    },
    os.gettid: {
        sources: ["gettid.2"],
        environmental: [],
    },
    os.pidfd_open: {
        sources: ["pidfd_open.2"],
        environmental: [EMFILE/1, ENFILE/1, ENOMEM/1, ESRCH/1],
        misuse: [EINVAL/2],
        excluded: {
            EINVAL/1: "the method passes flags 0",
            ENODEV/1: "pidfds live in pidfs, always built in since Linux 6.9 (the host rule: Linux 7.0)",
        },
    },
    signals.kill: {
        sources: ["kill.2"],
        environmental: [EPERM/1, ESRCH/1],
        misuse: [EINVAL/1],
    },
    os.prctl_set_memory_merge: {
        sources: ["prctl.2"],
        environmental: [EINVAL/1],
        excluded: {
            EINVAL/2: "the method passes zero in every unused argument",
        },
        beyond: {
            ENOMEM: { class: environmental, source: "mm/ksm.c: enabling allocates the process's KSM slot; disabling unmerges merged pages", what: "no memory" },
        },
    },
    os.prctl_get_memory_merge: {
        sources: ["prctl.2"],
        environmental: [EINVAL/1],
        excluded: {
            EINVAL/2: "the method passes zero in every unused argument",
        },
    },
    os.prctl_set_thp_disable: {
        sources: ["PR_SET_THP_DISABLE.2const", "prctl.2"],
        environmental: [],
        excluded: {
            EINVAL/1: "PR_SET_THP_DISABLE is known to every kernel since Linux 3.15, whatever its configuration",
            EINVAL/2: "the method passes zero in every unused argument",
        },
    },
    os.prctl_get_thp_disable: {
        sources: ["PR_GET_THP_DISABLE.2const", "prctl.2"],
        environmental: [],
        excluded: {
            EINVAL/1: "PR_GET_THP_DISABLE is known to every kernel since Linux 3.15, whatever its configuration",
            EINVAL/2: "the method passes zero in every unused argument",
        },
    },
    os.pthread_getattr_np: {
        sources: ["pthread_getattr_np.3"],
        environmental: [ENOMEM/1],
    },
    os.pthread_self: {
        sources: ["pthread_self.3"],
        environmental: [],
    },
    os.clone_vm: {
        sources: ["clone.2"],
        environmental: [EAGAIN/1, ENOMEM/1],
        rest: "a flag, argument or tracer the method never brings: it passes CLONE_VM with only CLONE_VFORK, CLONE_FILES, CLONE_FS and an exit signal, through glibc's wrapper with a body and a stack rounded down to 16 bytes, and no namespace, cgroup or set_tid",
    },
    os.waitpid_wall: {
        sources: ["waitpid.2"],
        environmental: [ECHILD/2],
        excluded: {
            EAGAIN/1: "a nonblocking pidfd's: the method waits on a PID",
            ECHILD/1: "wait()'s",
            EINTR/1: "the method retries a wait a signal interrupted",
            EINVAL/1: "the method passes __WALL alone, which every kernel takes",
            ESRCH/1: "a helper's PID is positive, never INT_MIN",
        },
    },
    os.waitpid_wall_by: {
        sources: ["waitpid.2"],
        environmental: [ECHILD/2],
        excluded: {
            EAGAIN/1: "a nonblocking pidfd's: the method waits on a PID",
            ECHILD/1: "wait()'s",
            EINTR/1: "the method retries a wait a signal interrupted",
            EINVAL/1: "the method passes __WALL alone, which every kernel takes",
            ESRCH/1: "a helper's PID is positive, never INT_MIN",
        },
    },
    os.uname: {
        sources: ["uname.2"],
        environmental: [],
        misuse: [EFAULT/1],
    },
    os.getrlimit: {
        sources: ["getrlimit.2"],
        environmental: [],
        misuse: [EFAULT/1, EINVAL/1],
        rest: "setrlimit's and prlimit's: getrlimit.2 documents all three",
    },
    os.setrlimit: {
        sources: ["setrlimit.2"],
        environmental: [EPERM/1, EPERM/2],
        misuse: [EFAULT/1, EINVAL/1],
        rest: "prlimit's: setrlimit sets the caller's own limits",
    },
    os.geteuid: {
        sources: ["geteuid.2"],
        environmental: [],
    },
    os.getuid: {
        sources: ["getuid.2"],
        environmental: [],
    },
    os.capget: {
        sources: ["capget.2"],
        environmental: [],
        misuse: [EFAULT/1],
        excluded: {
            EINVAL/1: "the method passes _LINUX_CAPABILITY_VERSION_3 and pid 0",
            ESRCH/1: "pid 0 is the calling thread",
        },
        rest: "capset's: capget.2 documents both",
    },
    os.sched_setaffinity: {
        sources: ["sched_setaffinity.2"],
        environmental: [EINVAL/1, EPERM/1, ESRCH/1],
        misuse: [EFAULT/1],
        excluded: {
            EINVAL/2: "sched_getaffinity's: sched_setaffinity accepts a short mask since Linux 2.6.9",
        },
    },
    os.sched_getaffinity: {
        sources: ["sched_getaffinity.2"],
        environmental: [EINVAL/2, ESRCH/1],
        misuse: [EFAULT/1],
        excluded: {
            EINVAL/1: "sched_setaffinity's: only a mask being set is checked for usable CPUs",
            EPERM/1: "sched_setaffinity's: reading a thread's mask needs no privilege",
        },
    },
    os.sched_setscheduler: {
        sources: ["sched_setscheduler.2"],
        environmental: [EPERM/1, ESRCH/1],
        misuse: [EINVAL/1, EINVAL/2, EINVAL/3],
    },
    os.sched_getscheduler: {
        sources: ["sched_getscheduler.2"],
        environmental: [EPERM/1, ESRCH/1],
        misuse: [EINVAL/1],
        excluded: {
            EINVAL/2: "sched_setscheduler's: no policy is passed",
            EINVAL/3: "sched_setscheduler's: no param is passed",
        },
    },
    os.sched_getcpu: {
        sources: ["sched_getcpu.3"],
        environmental: [],
        excluded: {
            ENOSYS/1: "getcpu exists in every kernel since Linux 2.6.19 (the host rule: Linux 7.0)",
        },
    },
    os.setpriority: {
        sources: ["setpriority.2"],
        environmental: [EACCES/1, EPERM/1, ESRCH/1],
        excluded: {
            EINVAL/1: "the method passes PRIO_PROCESS",
        },
    },
}
