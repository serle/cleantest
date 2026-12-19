//! Each probe looks at one place of the host: a device node, a class directory, a driver's file.

use std::{fs, path::PathBuf};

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

/// Where a Vulkan driver's manifest is installed.
const ICD_DIRS: &[&str] = &["/etc/vulkan/icd.d", "/usr/share/vulkan/icd.d"];

/// Lavapipe's manifest, which the Vulkan loader is pointed at through `VK_ICD_FILENAMES`.
#[must_use]
pub fn lavapipe_icd() -> Option<PathBuf> {
    ICD_DIRS
        .iter()
        .find_map(|d| entries(d).into_iter().find(|n| n.starts_with("lvp_icd") && n.ends_with(".json")).map(|n| host_path(d).join(n)))
}

/// The folders a library is installed in.
const LIB_DIRS: &[&str] = &["/usr/lib/x86_64-linux-gnu", "/usr/lib64", "/usr/local/lib", "/usr/local/lib/x86_64-linux-gnu"];

/// Whether `soname` is installed. A driver's file alone does not say so: a machine may have Mesa's
/// drivers and no Vulkan loader.
fn installed(soname: &str) -> bool {
    LIB_DIRS.iter().any(|d| fs::metadata(host_path(&format!("{d}/{soname}"))).is_ok_and(|m| m.len() > 0))
}

/// The software Vulkan device, and the loader that runs over it.
fn has_lavapipe() -> bool {
    lavapipe_icd().is_some() && installed("libvulkan.so.1")
}

/// DPDK's null network driver, a virtual device, and DPDK itself.
fn has_dpdk_vdev() -> bool {
    let driver = ["/usr/lib/x86_64-linux-gnu/dpdk", "/usr/lib64/dpdk", "/usr/local/lib/x86_64-linux-gnu/dpdk"]
        .iter()
        .flat_map(|d| entries(d).into_iter().filter(|n| n.starts_with("pmds-")).map(move |p| format!("{d}/{p}")))
        .any(|p| entries(&p).iter().any(|n| n.starts_with("librte_net_null.so")));
    driver && installed("librte_eal.so.26") && installed("librte_ethdev.so.26")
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

library_fakes! {
    /// Lavapipe: the software device the Vulkan loader runs over.
    name: LAVAPIPE,
    "libvulkan.so.1": {},
    probes: { lavapipe: has_lavapipe },
}

library_fakes! {
    /// DPDK's virtual devices: what its libraries run over with no card.
    name: DPDK_VDEV,
    "librte_eal.so.26": {},
    "librte_ethdev.so.26": {},
    probes: { dpdk_vdev: has_dpdk_vdev },
}
