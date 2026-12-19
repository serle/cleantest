//! Devices and randomness.

use crate::{__sim, catalogue};

catalogue! {
    gate: __sim,
    rows: pub(crate) DEVICES,
    net.ethtool_drvinfo: {
        sources: ["socket.2", "ioctl.2"],
        environmental: [EACCES/1, EAFNOSUPPORT/1, EMFILE/1, ENFILE/1, ENOBUFS/1, ENOMEM/1],
        misuse: [EFAULT/1],
        excluded: {
            EINVAL/1: "the method passes AF_INET with protocol 0, which the kernel knows",
            EINVAL/2: "the method passes only SOCK_CLOEXEC in type",
            EPROTONOSUPPORT/1: "protocol 0 is AF_INET SOCK_DGRAM's default",
            EBADF/1: "the ioctl is made on the socket the method just made",
            EINVAL/3: "the method passes SIOCETHTOOL with a well-formed ifreq",
            ENOTTY/1: "SIOCETHTOOL applies to every socket, not only to character devices",
            ENOTTY/2: "SIOCETHTOOL applies to every socket",
        },
        beyond: {
            ENODEV: { class: environmental, source: "net/core/dev_ioctl.c: SIOCETHTOOL finds no interface of that name", what: "no such interface" },
            EOPNOTSUPP: { class: environmental, source: "net/ethtool/ioctl.c: ETHTOOL_GDRVINFO on a driver that gives no driver info", what: "the driver does not support it" },
        },
    },
    random.fill: {
        sources: ["getrandom.2"],
        environmental: [EAGAIN/1, EINTR/1],
        misuse: [EFAULT/1, EINVAL/1],
        excluded: {
            ENOSYS/1: "getrandom exists in every kernel since Linux 3.17 (the host rule: Linux 7.0)",
        },
    },
    os.iommufd_option: {
        sources: ["-"],
        environmental: [],
        beyond: {
            EOPNOTSUPP: { class: misuse, source: "drivers/iommu/iommufd/main.c: iommufd_option, an option_id or op the kernel does not know", what: "no such option" },
            EINVAL: { class: misuse, source: "drivers/iommu/iommufd/main.c: iommufd_option_rlimit_mode, a value other than 0 or 1, or a set after a map", what: "a value the option does not take now" },
            ENOENT: { class: misuse, source: "drivers/iommu/iommufd/ioas.c: iommufd_ioas_option, an object_id that names no IOAS", what: "no such IOAS" },
            EPERM: { class: environmental, source: "drivers/iommu/iommufd/main.c: iommufd_option_rlimit_mode, a set without CAP_SYS_RESOURCE", what: "setting the accounting mode is privileged" },
        },
    },
    os.iommufd_iova_ranges: {
        sources: ["-"],
        environmental: [],
        beyond: {
            ENOENT: { class: misuse, source: "drivers/iommu/iommufd/ioas.c: iommufd_ioas_iova_ranges, an ioas_id that names no IOAS", what: "no such IOAS" },
        },
    },
    os.iommufd_map: {
        sources: ["-"],
        environmental: [],
        beyond: {
            ENOMEM: { class: environmental, source: "drivers/iommu/iommufd/pages.c: incr_user_locked_vm, pinning past RLIMIT_MEMLOCK without CAP_IPC_LOCK", what: "the pinned pages pass the memlock limit" },
            EEXIST: { class: misuse, source: "drivers/iommu/iommufd/io_pagetable.c: iopt_alloc_iova, a FIXED_IOVA range already mapped", what: "the IOVA is in use" },
            EINVAL: { class: misuse, source: "drivers/iommu/iommufd/ioas.c: iommufd_ioas_map, no READABLE or WRITEABLE flag, or an unaligned IOVA or length", what: "a map the IOAS cannot make" },
            ENOENT: { class: misuse, source: "drivers/iommu/iommufd/ioas.c: iommufd_ioas_map, an ioas_id that names no IOAS", what: "no such IOAS" },
        },
    },
    os.iommufd_unmap: {
        sources: ["-"],
        environmental: [],
        beyond: {
            ENOENT: { class: misuse, source: "drivers/iommu/iommufd/io_pagetable.c: iopt_unmap_iova_range, a range with nothing mapped", what: "nothing is mapped there" },
        },
    },
    os.dfl_port_dma_map: {
        sources: ["-"],
        environmental: [],
        beyond: {
            ENOMEM: { class: environmental, source: "drivers/fpga/dfl-afu-dma-region.c: afu_dma_pin_pages, account_locked_vm past RLIMIT_MEMLOCK", what: "the pinned pages pass the memlock limit" },
            EINVAL: { class: misuse, source: "drivers/fpga/dfl-afu-dma-region.c: afu_dma_map_region, a length or address not page-aligned, or a zero length", what: "a range the port cannot map" },
        },
    },
    os.dfl_port_dma_unmap: {
        sources: ["-"],
        environmental: [],
        beyond: {
            EINVAL: { class: misuse, source: "drivers/fpga/dfl-afu-dma-region.c: afu_dma_unmap_region, an iova no map starts at", what: "nothing is mapped at the IOVA" },
        },
    },
}
