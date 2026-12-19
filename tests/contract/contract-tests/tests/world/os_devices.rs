//! The device control doors on `Host`: IOMMUFD on `/dev/iommu` and a DFL FPGA port.
//! A test world declines them until the inventory models the devices, so each case is `Host`'s
//! alone, and each needs the device: `/dev/iommu` is root's on a default install, and a DFL port
//! needs an FPGA card.

use std::{io, os::fd::AsRawFd};

use worldports::{MapFlags, OpenOptions, Prot, prelude::*};
use worldports_host::Host;

const MAP: usize = 2 << 20;

/// `IOMMU_IOAS_ALLOC` (`_IO(';', 0x81)`): a new IOAS, which no door makes (a test's own setup).
fn ioas_alloc(iommufd: &impl AsRawFd) -> u32 {
    #[repr(C)]
    struct IoasAlloc {
        size: u32,
        flags: u32,
        out_ioas_id: u32,
    }
    let mut a = IoasAlloc { size: 12, flags: 0, out_ioas_id: 0 };
    // SAFETY: `iommufd` is `/dev/iommu`, whose `IOMMU_IOAS_ALLOC` writes `struct iommu_ioas_alloc`.
    let r = unsafe { libc::ioctl(iommufd.as_raw_fd(), 0x3B81, &raw mut a) };
    assert_eq!(r, 0, "IOMMU_IOAS_ALLOC: {}", io::Error::last_os_error());
    a.out_ioas_id
}

/// Doors: `os.iommufd_option`, `os.iommufd_iova_ranges`, `os.iommufd_map`, `os.iommufd_unmap`.
#[test]
#[ignore = "hardware: needs /dev/iommu readable and writable by this user (root's on a default install)"]
fn iommufd_reads_its_option_and_ranges_and_refuses_a_flagless_map() {
    let os = Host.os();
    let iommu = Host.fs().open("/dev/iommu", OpenOptions::new().read(true).write(true)).expect("/dev/iommu");
    // SAFETY: `iommu` is a descriptor of `/dev/iommu`.
    let mode = unsafe { os.iommufd_option(&iommu, Default::default(), 0, None) };
    assert!(matches!(mode, Ok(0 | 1)), "IOMMU_OPTION_RLIMIT_MODE: {mode:?}");
    let ioas = ioas_alloc(&iommu);
    // SAFETY: as above.
    let ranges = unsafe { os.iommufd_iova_ranges(&iommu, ioas) }.expect("IOMMU_IOAS_IOVA_RANGES");
    assert!(!ranges.ranges.is_empty() && ranges.alignment.is_power_of_two(), "{ranges:?}");
    let m = os.mmap_anon(MAP, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    // SAFETY: `iommu` is `/dev/iommu`; with no READABLE or WRITEABLE flag the kernel refuses the map
    // before it pins a page, so no device reaches the run.
    let refused = unsafe { os.iommufd_map(&iommu, ioas, &m, 0..MAP, 0, Default::default()) };
    assert_eq!(refused.map_err(|e| e.raw_os_error()), Err(Some(libc::EINVAL)));
    // SAFETY: as above; nothing is mapped, so nothing is unmapped.
    let nothing = unsafe { os.iommufd_unmap(&iommu, ioas, 0, MAP as u64) };
    assert_eq!(nothing.map_err(|e| e.raw_os_error()), Err(Some(libc::ENOENT)));
}

/// Doors: `os.dfl_port_dma_map`, `os.dfl_port_dma_unmap`.
#[test]
#[ignore = "hardware: needs a DFL FPGA card's port, /dev/dfl-port.0, open to this user"]
fn a_dfl_port_maps_and_unmaps_a_run() {
    let os = Host.os();
    let port = Host.fs().open("/dev/dfl-port.0", OpenOptions::new().read(true).write(true)).expect("/dev/dfl-port.0");
    let m = os.mmap_anon(MAP, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    // SAFETY: `port` is a DFL port; the accelerator is idle (this test starts no work on it), so it
    // touches the run only between the map and the unmap below, while no reference points into it.
    let iova = unsafe { os.dfl_port_dma_map(&port, &m, 0..MAP) }.expect("DFL_FPGA_PORT_DMA_MAP");
    // SAFETY: as above.
    unsafe { os.dfl_port_dma_unmap(&port, iova) }.expect("DFL_FPGA_PORT_DMA_UNMAP");
}
