//! The device inventory's views: `/sys/bus/pci/devices/<bdf>`, `/sys/class/net/<if>`, each
//! GPU's declared render node under `/dev/dri` and `/sys/dev/char`, and the `udmabuf` driver's node and parameters.

use crate::{
    projections::Projection,
    spec::{DeviceKind, DeviceSpec, UdmabufSpec},
};

/// The first render node's minor number, for a declared name with no trailing digits.
pub(crate) const FIRST_RENDER_MINOR: u32 = 128;

/// The render nodes the inventory declares (`render_node:` of a GPU): each one's name, its
/// minor number (the name's trailing digits, else one counted from [`FIRST_RENDER_MINOR`]) and
/// its GPU's index in the inventory.
pub(crate) fn render_nodes(devices: &[DeviceSpec]) -> impl Iterator<Item = (String, u32, usize)> + '_ {
    devices
        .iter()
        .enumerate()
        .filter(|(_, d)| d.kind == DeviceKind::Gpu)
        .zip(FIRST_RENDER_MINOR..)
        .filter_map(|((i, d), counted)| {
            let name = d.render_node.clone()?;
            let digits = name.trim_start_matches(|c: char| !c.is_ascii_digit());
            Some((name.clone(), digits.parse().unwrap_or(counted), i))
        })
}

/// Projects `rest`, the path below `/dev/dri` (`""` or `/…`): a directory of the render nodes,
/// present only on a machine with a GPU, each node an empty file.
pub(crate) fn project_dri(devices: &[DeviceSpec], rest: &str) -> Option<Projection> {
    let mut nodes = render_nodes(devices).map(|(name, ..)| name).peekable();
    nodes.peek()?;
    match rest.strip_prefix('/') {
        None => Some(Projection::dir(nodes)),
        Some(name) => nodes.any(|n| n == name).then(|| Projection::File { text: String::new(), size: 0 }),
    }
}

/// The major device number of the kernel's graphics nodes.
const DRM_MAJOR: u32 = 226;

/// Projects `rest`, the path below `/sys/dev/char` (`""` or `/…`): each render node by its device
/// number, as far as a program goes to find the node of a number (`226:128/device/drm`).
pub(crate) fn project_dev_char(devices: &[DeviceSpec], rest: &str) -> Option<Projection> {
    let mut nodes = render_nodes(devices).map(|(name, minor, _)| (name, format!("{DRM_MAJOR}:{minor}"))).peekable();
    nodes.peek()?;
    let Some(rest) = rest.strip_prefix('/') else {
        return Some(Projection::dir(nodes.map(|(_, number)| number)));
    };
    let (number, below) = rest.split_once('/').unwrap_or((rest, ""));
    let (name, _) = nodes.find(|(_, n)| n == number)?;
    match below {
        "" => Some(Projection::dir(["device"])),
        "device" => Some(Projection::dir(["drm"])),
        "device/drm" => Some(Projection::dir([name])),
        _ => None,
    }
}

/// Projects `/dev/udmabuf` (`rest` `""`) and `/sys/module/udmabuf` (`rest` below it) for a
/// kernel with the driver.
pub(crate) fn project_udmabuf(spec: Option<&UdmabufSpec>, module: bool, rest: &str) -> Option<Projection> {
    let u = spec?;
    if !module {
        return rest.is_empty().then(|| Projection::File { text: String::new(), size: 0 });
    }
    match rest {
        "" => Some(Projection::dir(["parameters"])),
        "/parameters" => Some(Projection::dir(["list_limit", "size_limit_mb"])),
        "/parameters/size_limit_mb" => Some(Projection::sys(format!("{}\n", u.size_limit_mb))),
        "/parameters/list_limit" => Some(Projection::sys(format!("{}\n", u.list_limit))),
        _ => None,
    }
}

/// Projects `rest`, the path below `/sys/bus/pci/devices` (`""` or `/…`).
pub(crate) fn project_pci(devices: &[DeviceSpec], rest: &str) -> Option<Projection> {
    if rest.is_empty() {
        return Some(Projection::dir(devices.iter().map(|d| d.pci.clone())));
    }
    let rest = rest.strip_prefix('/')?;
    let (bdf, file) = rest.split_once('/').unwrap_or((rest, ""));
    let d = devices.iter().find(|d| d.pci == bdf)?;
    let line = |t: String| Some(Projection::sys(format!("{t}\n")));
    match file {
        "" => {
            let mut entries = vec!["device", "numa_node", "vendor"];
            if d.driver.is_some() {
                entries.push("driver");
            }
            if !d.interfaces.is_empty() {
                entries.push("net");
            }
            Some(Projection::dir(entries))
        }
        "vendor" => line(format!("{:#06x}", d.vendor)),
        "device" => line(format!("{:#06x}", d.device)),
        "numa_node" => line(d.numa.map_or_else(|| "-1".to_owned(), |n| n.to_string())),
        "driver" => d.driver.as_ref().map(|drv| Projection::Link(format!("../../../bus/pci/drivers/{drv}"))),
        "net" if !d.interfaces.is_empty() => Some(Projection::dir(d.interfaces.iter().cloned())),
        _ => None,
    }
}

/// Projects `rest`, the path below `/sys/class/net` (`""` or `/…`).
pub(crate) fn project_net(devices: &[DeviceSpec], rest: &str) -> Option<Projection> {
    if rest.is_empty() {
        return Some(Projection::dir(devices.iter().flat_map(|d| d.interfaces.iter().cloned()).chain(["lo".to_owned()])));
    }
    let rest = rest.strip_prefix('/')?;
    let (name, file) = rest.split_once('/').unwrap_or((rest, ""));
    if name == "lo" {
        return (file.is_empty()).then(|| Projection::dir(Vec::<String>::new()));
    }
    let d = devices.iter().find(|d| d.interfaces.iter().any(|i| i == name))?;
    match file {
        "" => Some(Projection::dir(["device"])),
        "device" => Some(Projection::Link(format!("../../../{}", d.pci))),
        _ => None,
    }
}
