//! Memory: `Os`'s mappings, advice, residency and locking, NUMA policy and memory objects.

use crate::{__sim, catalogue};

catalogue! {
    gate: __sim,
    rows: pub(crate) MEMORY,
    os.mmap_anon: {
        sources: ["mmap.2"],
        environmental: [EAGAIN/1, ENFILE/1, ENOMEM/1, ENOMEM/2, ENOMEM/3, EPERM/3],
        misuse: [EINVAL/1, EINVAL/2, EINVAL/3, ENOMEM/4],
        excluded: {
            EEXIST/1: "mmap_anon never passes MAP_FIXED_NOREPLACE",
            EOVERFLOW/1: "32-bit architectures only",
            ETXTBSY/1: "mmap_anon never passes MAP_DENYWRITE, which the kernel ignores",
        },
        rest: "a file mapping's: mmap_anon passes MAP_ANONYMOUS and no descriptor",
    },
    os.mmap_anon_at: {
        sources: ["mmap.2"],
        environmental: [EAGAIN/1, EEXIST/1, ENFILE/1, ENOMEM/1, ENOMEM/2, ENOMEM/3, EPERM/3],
        misuse: [EINVAL/1, EINVAL/2, EINVAL/3, ENOMEM/4],
        excluded: {
            EOVERFLOW/1: "32-bit architectures only",
            ETXTBSY/1: "mmap_anon_at never passes MAP_DENYWRITE, which the kernel ignores",
        },
        rest: "a file mapping's: mmap_anon_at passes MAP_ANONYMOUS and no descriptor",
    },
    os.mmap_file: {
        sources: ["mmap.2"],
        environmental: [EACCES/4, EAGAIN/1, ENFILE/1, ENODEV/1, ENOMEM/1, ENOMEM/2, ENOMEM/3, EPERM/1, EPERM/2],
        misuse: [EACCES/1, EACCES/2, EACCES/3, EBADF/1, EINVAL/1, EINVAL/2, EINVAL/3, ENOMEM/4],
        excluded: {
            EEXIST/1: "mmap_file never passes MAP_FIXED_NOREPLACE",
            EOVERFLOW/1: "32-bit architectures only",
            EPERM/3: "MAP_HUGETLB with a descriptor of a file outside hugetlbfs is EINVAL, never this EPERM",
            ETXTBSY/1: "mmap_file never passes MAP_DENYWRITE, which the kernel ignores",
        },
    },
    os.munmap: {
        sources: ["munmap.2"],
        environmental: [ENOMEM/1, ENOMEM/2],
        misuse: [EINVAL/1, EINVAL/2],
        excluded: {
            ENOMEM/3: "mmap's: RLIMIT_DATA is charged when a mapping is made, never when one is removed",
            ENOMEM/4: "mmap's: munmap answers EINVAL for a range past the address space",
        },
        rest: "mmap's: mmap.2 documents mmap and munmap together",
        beyond: {
            EPERM: { class: misuse, source: "observed on Linux 7.0: a range holding an mseal(2)ed page; man-pages 6.17 has no mseal page", what: "a sealed range" },
        },
    },
    os.munmap_adjacent: {
        sources: ["munmap.2"],
        environmental: [ENOMEM/1, ENOMEM/2],
        misuse: [EINVAL/1, EINVAL/2],
        excluded: {
            ENOMEM/3: "mmap's: RLIMIT_DATA is charged when a mapping is made, never when one is removed",
            ENOMEM/4: "mmap's: munmap answers EINVAL for a range past the address space",
        },
        rest: "mmap's: mmap.2 documents mmap and munmap together",
        beyond: {
            EPERM: { class: misuse, source: "observed on Linux 7.0: a range holding an mseal(2)ed page; man-pages 6.17 has no mseal page", what: "a sealed range" },
        },
    },
    os.mmap_fixed: {
        sources: ["mmap.2"],
        environmental: [EACCES/4, EAGAIN/1, ENFILE/1, ENODEV/1, ENOMEM/1, ENOMEM/2, ENOMEM/3, EPERM/1, EPERM/2],
        misuse: [EACCES/1, EACCES/2, EACCES/3, EBADF/1, EINVAL/1, EINVAL/2, EINVAL/3, ENOMEM/4],
        excluded: {
            EEXIST/1: "MAP_FIXED replaces what is mapped; only MAP_FIXED_NOREPLACE answers EEXIST",
            EOVERFLOW/1: "32-bit architectures only",
            EPERM/3: "MAP_HUGETLB with a descriptor of a file outside hugetlbfs is EINVAL, never this EPERM",
            ETXTBSY/1: "mmap_fixed never passes MAP_DENYWRITE, which the kernel ignores",
        },
    },
    os.mprotect: {
        sources: ["mprotect.2"],
        environmental: [EACCES/1, ENOMEM/1, ENOMEM/3],
        misuse: [EINVAL/1, EINVAL/3, EINVAL/4, ENOMEM/2],
        excluded: {
            EINVAL/2: "pkey_mprotect's: mprotect takes no protection key",
            EINVAL/5: "PowerPC only: mprotect never passes PROT_SAO",
        },
        beyond: {
            EPERM: { class: misuse, source: "observed on Linux 7.0: a range holding an mseal(2)ed page; man-pages 6.17 has no mseal page", what: "a sealed range" },
        },
    },
    os.msync: {
        sources: ["msync.2"],
        environmental: [EBUSY/1],
        misuse: [EINVAL/1, ENOMEM/1],
        beyond: {
            EIO: { class: environmental, source: "kernel mm/msync.c: MS_SYNC returns vfs_fsync_range's writeback error", what: "the file's writeback failed" },
            ENOSPC: { class: environmental, source: "kernel mm/msync.c: MS_SYNC returns vfs_fsync_range's writeback error", what: "no space for the writeback" },
        },
    },
    os.mseal: {
        sources: ["-"],
        environmental: [],
        beyond: {
            EINVAL: { class: misuse, source: "kernel Documentation/userspace-api/mseal.rst", what: "start not page-aligned, start + len overflows, or flags not 0" },
            ENOMEM: {
                class: environmental,
                source: "kernel Documentation/userspace-api/mseal.rst; mm/mseal.c",
                what: "the range is not fully mapped, or sealing part of a mapping splits it past vm.max_map_count",
            },
        },
    },
    os.madvise: {
        sources: ["madvise.2"],
        environmental: [EAGAIN/1, EINVAL/5, EIO/1, ENOMEM/1],
        misuse: [EACCES/1, EBADF/1, EINVAL/1, EINVAL/2, EINVAL/3, EINVAL/4, EINVAL/6, EINVAL/8, ENOMEM/3],
        excluded: {
            EBUSY/1: "madvise_collapse's: madvise never passes MADV_COLLAPSE",
            EBUSY/2: "madvise never passes MADV_SOFT_OFFLINE",
            EFAULT/1: "madvise_populate's: madvise never passes MADV_POPULATE_READ or _WRITE",
            EINVAL/7: "madvise_populate's: madvise never passes MADV_POPULATE_READ or _WRITE",
            ENOMEM/2: "madvise_collapse's: madvise never passes MADV_COLLAPSE",
            ENOMEM/4: "madvise_populate's: madvise never passes MADV_POPULATE_READ or _WRITE",
            EPERM/1: "madvise never passes MADV_HWPOISON",
            EHWPOISON/1: "madvise_populate's: madvise never passes MADV_POPULATE_READ or _WRITE",
        },
        beyond: {
            EPERM: {
                class: misuse,
                source: "observed on Linux 7.0: a range holding an mseal(2)ed page; man-pages 6.17 has no mseal page",
                what: "discarding advice on a sealed range",
            },
        },
    },
    os.madvise_populate: {
        sources: ["madvise.2"],
        environmental: [EAGAIN/1, EFAULT/1, ENOMEM/4, EHWPOISON/1],
        misuse: [EINVAL/1, EINVAL/7, ENOMEM/3],
        rest: "another advice's: madvise_populate passes only MADV_POPULATE_READ or MADV_POPULATE_WRITE",
    },
    os.madvise_hugepage: {
        sources: ["madvise.2"],
        environmental: [EAGAIN/1, EINVAL/2],
        misuse: [EINVAL/1, ENOMEM/3],
        rest: "another advice's: madvise_hugepage passes only MADV_HUGEPAGE or MADV_NOHUGEPAGE",
    },
    os.madvise_collapse: {
        sources: ["madvise.2"],
        environmental: [EAGAIN/1, EBUSY/1, EINVAL/2, ENOMEM/2],
        misuse: [EINVAL/1, ENOMEM/3],
        rest: "another advice's: madvise_collapse passes only MADV_COLLAPSE",
    },
    os.madvise_guard_install: {
        sources: ["madvise.2"],
        environmental: [EAGAIN/1],
        misuse: [EINVAL/1, EINVAL/8, ENOMEM/3],
        rest: "another advice's: madvise_guard_install passes only MADV_GUARD_INSTALL, known since Linux 6.13",
        beyond: {
            EPERM: { class: misuse, source: "observed on Linux 7.0: a range holding an mseal(2)ed page; man-pages 6.17 has no mseal page", what: "a sealed range" },
        },
    },
    os.process_madvise: {
        sources: ["process_madvise.2"],
        environmental: [ENOMEM, EPERM, ESRCH],
        misuse: [EBADF, EFAULT, EINVAL],
    },
    os.process_madvise_discard: {
        sources: ["process_madvise.2"],
        environmental: [ENOMEM, EPERM, ESRCH],
        misuse: [EBADF, EFAULT, EINVAL],
    },
    os.mincore: {
        sources: ["mincore.2"],
        environmental: [],
        misuse: [EFAULT, EINVAL, ENOMEM],
        beyond: {
            EAGAIN: { class: environmental, source: "kernel mm/mincore.c: the page mincore allocates for its answer", what: "the kernel could not allocate that page" },
        },
    },
    os.pagemap_scan: {
        sources: ["PAGEMAP_SCAN.2const"],
        environmental: [ENOMEM/1],
        misuse: [EINVAL/1, EFAULT/1],
        excluded: {
            EINTR/1: "a fatal signal is pending: the process dies on the way back from the call, so no caller reads the errno",
        },
        beyond: {
            EMFILE: { class: environmental, source: "open(2) of /proc/self/pagemap, which the method makes for each scan", what: "the process's descriptor table is full" },
            ENFILE: { class: environmental, source: "open(2) of /proc/self/pagemap, which the method makes for each scan", what: "the system's file table is full" },
        },
    },
    os.pagemap_scan_addresses: {
        sources: ["PAGEMAP_SCAN.2const"],
        environmental: [ENOMEM/1],
        misuse: [EINVAL/1, EFAULT/1],
        excluded: {
            EINTR/1: "a fatal signal is pending: the process dies on the way back from the call, so no caller reads the errno",
        },
        beyond: {
            EMFILE: { class: environmental, source: "open(2) of /proc/self/pagemap, which the method makes for each scan", what: "the process's descriptor table is full" },
            ENFILE: { class: environmental, source: "open(2) of /proc/self/pagemap, which the method makes for each scan", what: "the system's file table is full" },
        },
    },
    os.mlock: {
        sources: ["mlock.2"],
        environmental: [EAGAIN/1, ENOMEM/2, ENOMEM/3, EPERM/1],
        misuse: [EINVAL/1, ENOMEM/1],
        excluded: {
            EINVAL/2: "mlock2's: mlock takes no flags",
            EINVAL/3: "mlockall's: mlock takes no flags",
            EINVAL/4: "not on Linux: Linux rounds addr down to a page",
            ENOMEM/4: "Linux 2.4 and earlier",
            EPERM/2: "munlockall's, and Linux 2.6.8 and earlier",
        },
    },
    os.mlock_stack: {
        sources: ["mlock.2"],
        environmental: [EAGAIN/1, ENOMEM/2, ENOMEM/3, EPERM/1],
        misuse: [EINVAL/1, ENOMEM/1],
        excluded: {
            EINVAL/2: "mlock2's: mlock takes no flags",
            EINVAL/3: "mlockall's: mlock takes no flags",
            EINVAL/4: "not on Linux: Linux rounds addr down to a page",
            ENOMEM/4: "Linux 2.4 and earlier",
            EPERM/2: "munlockall's, and Linux 2.6.8 and earlier",
        },
    },
    os.mlock2: {
        sources: ["mlock2.2"],
        environmental: [EAGAIN/1, ENOMEM/2, ENOMEM/3, EPERM/1],
        misuse: [EINVAL/1, EINVAL/2, ENOMEM/1],
        excluded: {
            EINVAL/3: "mlockall's: mlock2 takes MLOCK_ONFAULT, not MCL_ flags",
            EINVAL/4: "not on Linux: Linux rounds addr down to a page",
            ENOMEM/4: "Linux 2.4 and earlier",
            EPERM/2: "munlockall's, and Linux 2.6.8 and earlier",
        },
    },
    os.munlock: {
        sources: ["munlock.2"],
        environmental: [ENOMEM/2],
        misuse: [EINVAL/1, ENOMEM/1],
        excluded: {
            EAGAIN/1: "mlock's: munlock faults nothing in, so nothing fails to lock",
            EINVAL/2: "mlock2's: munlock takes no flags",
            EINVAL/3: "mlockall's: munlock takes no flags",
            EINVAL/4: "not on Linux: Linux rounds addr down to a page",
            ENOMEM/3: "mlock's: unlocking lowers the locked total, never past RLIMIT_MEMLOCK",
            ENOMEM/4: "Linux 2.4 and earlier",
            EPERM/1: "mlock's: unlocking needs no CAP_IPC_LOCK",
            EPERM/2: "munlockall's, and Linux 2.6.8 and earlier",
        },
    },
    os.munlock_stack: {
        sources: ["munlock.2"],
        environmental: [ENOMEM/2],
        misuse: [EINVAL/1, ENOMEM/1],
        excluded: {
            EAGAIN/1: "mlock's: munlock faults nothing in, so nothing fails to lock",
            EINVAL/2: "mlock2's: munlock takes no flags",
            EINVAL/3: "mlockall's: munlock takes no flags",
            EINVAL/4: "not on Linux: Linux rounds addr down to a page",
            ENOMEM/3: "mlock's: unlocking lowers the locked total, never past RLIMIT_MEMLOCK",
            ENOMEM/4: "Linux 2.4 and earlier",
            EPERM/1: "mlock's: unlocking needs no CAP_IPC_LOCK",
            EPERM/2: "munlockall's, and Linux 2.6.8 and earlier",
        },
    },
    os.mincore_stack: {
        sources: ["mincore.2"],
        environmental: [],
        misuse: [EFAULT, EINVAL, ENOMEM],
        beyond: {
            EAGAIN: { class: environmental, source: "kernel mm/mincore.c: the page mincore allocates for its answer", what: "the kernel could not allocate that page" },
        },
    },
    os.mlockall: {
        sources: ["mlockall.2"],
        environmental: [ENOMEM/3, EPERM/1],
        misuse: [EINVAL/3],
        excluded: {
            ENOMEM/4: "Linux 2.4 and earlier",
            EPERM/2: "munlockall's, and Linux 2.6.8 and earlier",
        },
        rest: "mlock's, mlock2's and munlock's: mlock.2 documents the five lock calls together",
    },
    os.munlockall: {
        sources: ["munlockall.2"],
        environmental: [],
        excluded: {
            EPERM/2: "Linux 2.6.8 and earlier",
        },
        rest: "the other lock calls': mlock.2 documents the five together, and munlockall returns only 0",
    },
    os.mbind: {
        sources: ["mbind.2"],
        environmental: [EINVAL/5, EIO/1, ENOMEM/1, EPERM/1],
        misuse: [EFAULT/1, EFAULT/2, EINVAL/1, EINVAL/2, EINVAL/3, EINVAL/4],
        excluded: {
            EINVAL/6: "mbind never passes MPOL_F_STATIC_NODES or MPOL_F_RELATIVE_NODES",
        },
        beyond: {
            ENOSYS: { class: environmental, source: "kernel kernel/sys_ni.c: a kernel built without CONFIG_NUMA", what: "the kernel has no NUMA calls" },
        },
    },
    os.set_mempolicy: {
        sources: ["set_mempolicy.2"],
        environmental: [EINVAL/5, ENOMEM/1],
        misuse: [EFAULT/1, EINVAL/1, EINVAL/2, EINVAL/3, EINVAL/4, EINVAL/6, EINVAL/7],
        beyond: {
            ENOSYS: { class: environmental, source: "kernel kernel/sys_ni.c: a kernel built without CONFIG_NUMA", what: "the kernel has no NUMA calls" },
        },
    },
    os.get_mempolicy: {
        sources: ["get_mempolicy.2"],
        environmental: [],
        misuse: [EFAULT/1, EINVAL/1],
        excluded: {
            EINVAL/2: "get_mempolicy passes flags 0 and a null addr",
            EINVAL/3: "get_mempolicy never passes MPOL_F_NODE",
            EINVAL/4: "get_mempolicy never passes MPOL_F_MEMS_ALLOWED",
        },
        beyond: {
            ENOSYS: { class: environmental, source: "kernel kernel/sys_ni.c: a kernel built without CONFIG_NUMA", what: "the kernel has no NUMA calls" },
        },
    },
    os.move_pages: {
        sources: ["move_pages.2"],
        environmental: [EACCES/1, ENODEV/1, EPERM/1, EPERM/2, ESRCH/1],
        misuse: [EFAULT/1, EINVAL/1],
        excluded: {
            E2BIG/1: "Linux 2.6.28 and earlier",
        },
        beyond: {
            ENOSYS: { class: environmental, source: "kernel kernel/sys_ni.c: a kernel built without CONFIG_NUMA or CONFIG_MIGRATION", what: "the kernel has no move_pages" },
        },
    },
    os.memfd_create: {
        sources: ["memfd_create.2"],
        environmental: [EMFILE, ENFILE, ENOMEM, EPERM],
        misuse: [EFAULT, EINVAL],
        beyond: {
            EACCES: { class: environmental, source: "kernel mm/memfd.c: vm.memfd_noexec = 2", what: "the sysctl refuses a memfd without MFD_NOEXEC_SEAL" },
        },
    },
    os.add_seals: {
        sources: ["F_ADD_SEALS.2const", "fcntl.2"],
        environmental: [EBUSY/1, EPERM/1],
        misuse: [EINVAL/1, EINVAL/2, EBADF/1],
        excluded: {
            EACCES/1: "a record lock's: F_ADD_SEALS takes no lock",
            EAGAIN/1: "a record lock's: F_ADD_SEALS takes no lock",
            EAGAIN/2: "a record lock's: F_ADD_SEALS takes no lock",
            EINVAL/3: "Linux 3.16 and earlier: F_ADD_SEALS is known since Linux 3.17",
        },
    },
    os.get_seals: {
        sources: ["F_GET_SEALS.2const", "fcntl.2"],
        environmental: [EINVAL/2],
        misuse: [EBADF/1],
        excluded: {
            EBUSY/1: "F_ADD_SEALS's: F_GET_SEALS adds no seal",
            EINVAL/1: "F_ADD_SEALS's: F_GET_SEALS adds no seal",
            EPERM/1: "F_ADD_SEALS's: F_GET_SEALS adds no seal",
            EACCES/1: "a record lock's: F_GET_SEALS takes no lock",
            EAGAIN/1: "a record lock's: F_GET_SEALS takes no lock",
            EAGAIN/2: "a record lock's: F_GET_SEALS takes no lock",
            EINVAL/3: "Linux 3.16 and earlier: F_GET_SEALS is known since Linux 3.17",
        },
    },
    os.memfd_secret: {
        sources: ["memfd_secret.2"],
        environmental: [EMFILE, ENOMEM, ENOSYS],
        misuse: [EINVAL],
    },
}
