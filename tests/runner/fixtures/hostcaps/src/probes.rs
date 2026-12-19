//! Each probe looks at one place of the host: a device node, a class directory.

use std::fs;

use cleantest_sim::{__private::host_path, provider::library_fakes};

/// The names in a directory of the host; none when it is missing.
fn entries(dir: &str) -> Vec<String> {
    fs::read_dir(host_path(dir))
        .map(|d| d.filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default()
}

/// A GPU: NVIDIA's control node, or a DRM render node.
fn has_gpu() -> bool {
    host_path("/dev/nvidiactl").exists() || entries("/dev/dri").iter().any(|n| n.starts_with("renderD"))
}

/// An RDMA device of any kind.
fn has_rdma() -> bool {
    !entries("/sys/class/infiniband").is_empty()
}

/// A soft-RoCE device.
fn has_rxe() -> bool {
    entries("/sys/class/infiniband").iter().any(|n| n.starts_with("rxe"))
}

/// A network card that offers virtual functions.
fn has_sriov() -> bool {
    entries("/sys/class/net")
        .iter()
        .any(|n| fs::read_to_string(host_path(&format!("/sys/class/net/{n}/device/sriov_totalvfs"))).is_ok_and(|v| v.trim().parse::<u32>().is_ok_and(|k| k > 0)))
}

library_fakes! {
    /// The host's hardware.
    name: HARDWARE,
    probes: { gpu: has_gpu, rdma: has_rdma, sriov: has_sriov },
}

library_fakes! {
    /// Soft RoCE: the software device libibverbs runs over.
    name: RXE,
    "libibverbs.so.1": {},
    probes: { rxe: has_rxe },
}
