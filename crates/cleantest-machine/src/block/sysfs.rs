//! The block devices' sysfs views: `/sys/block`, `/sys/class/block`, `/sys/dev/block`,
//! `/sys/class/nvme` and the nvme driver's parameters.

use super::{Blocks, Entry, Node};
use crate::{projections::Projection, spec::DmTarget};

/// The files of a `queue/` directory.
const QUEUE_FILES: [&str; 10] = [
    "atomic_write_max_bytes",
    "atomic_write_unit_max_bytes",
    "atomic_write_unit_min_bytes",
    "dma_alignment",
    "fua",
    "io_poll",
    "logical_block_size",
    "physical_block_size",
    "rotational",
    "write_cache",
];

fn line(t: impl core::fmt::Display) -> Option<Projection> {
    Some(Projection::sys(format!("{t}\n")))
}

/// Splits `rest` (`""` or `/a/b`) into its first name and what follows it.
fn first(rest: &str) -> Option<(&str, &str)> {
    let rest = rest.strip_prefix('/')?;
    Some(rest.split_once('/').unwrap_or((rest, "")))
}

impl Blocks {
    /// The node a whole device is: a drive or a device-mapper device, never a partition.
    fn whole(&self, name: &str) -> Option<usize> {
        self.index(name).filter(|&i| !matches!(self.entries[i].node, Node::Partition { .. }))
    }

    /// The path of node `i` below `/sys/block`: `nvme0n1`, or `nvme0n1/nvme0n1p1` for a partition.
    fn sys_path(&self, i: usize) -> String {
        let e = &self.entries[i];
        match e.node {
            Node::Partition { disk, .. } => format!("{}/{}", self.entries[disk].facts.name, e.facts.name),
            _ => e.facts.name.clone(),
        }
    }

    /// The partitions of drive `i`, by index.
    fn partitions(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        self.entries
            .iter()
            .enumerate()
            .filter(move |(_, e)| matches!(e.node, Node::Partition { disk, .. } if disk == i))
            .map(|(p, _)| p)
    }

    /// The nvme controllers, each once, with the first drive of each.
    fn controllers(&self) -> Vec<(&str, &Entry)> {
        let mut out: Vec<(&str, &Entry)> = Vec::new();
        for e in &self.entries {
            if let Node::Disk { controller: Some(c) } = &e.node
                && !out.iter().any(|(n, _)| n == c)
            {
                out.push((c, e));
            }
        }
        out
    }

    /// Projects the files of node `i` at `tail` (`""`, `dev`, `queue/fua`, a partition's files).
    fn node(&self, i: usize, tail: &str) -> Option<Projection> {
        let e = &self.entries[i];
        let f = &e.facts;
        let (file, rest) = tail.split_once('/').unwrap_or((tail, ""));
        let plain = rest.is_empty();
        match (&e.node, file) {
            (_, "dev") if plain => line(format!("{}:{}", f.dev.0, f.dev.1)),
            (_, "size") if plain => line(f.size / 512),
            (_, "ro") if plain => line(0),
            (_, "holders") if plain => Some(Projection::dir(self.holders(i))),
            (node, "holders") => {
                // A partition's directory is one below its drive's.
                let up = if matches!(node, Node::Partition { .. }) { "../../.." } else { "../.." };
                self.holders(i).contains(&rest).then(|| Projection::Link(format!("{up}/{rest}")))
            }
            (Node::Partition { .. }, "") => Some(Projection::dir(["dev", "holders", "partition", "ro", "size", "start"])),
            (Node::Partition { number, .. }, "partition") if plain => line(number),
            (Node::Partition { start, .. }, "start") if plain => line(start / 512),
            (Node::Partition { .. }, _) => None,
            (node, "") => {
                let mut entries: Vec<String> = ["dev", "holders", "queue", "removable", "ro", "size", "slaves"].map(String::from).to_vec();
                entries.extend(self.partitions(i).map(|p| self.entries[p].facts.name.clone()));
                match node {
                    Node::Disk { controller: Some(_) } => entries.push("device".to_owned()),
                    Node::Dm { .. } => entries.push("dm".to_owned()),
                    _ => {}
                }
                Some(Projection::dir(entries))
            }
            (_, "removable") if plain => line(0),
            (_, "queue") if plain => Some(Projection::dir(QUEUE_FILES)),
            (_, "queue") => self.queue(i, rest),
            (Node::Dm { over, .. }, "slaves") if plain => Some(Projection::dir(over.iter().map(|&o| self.entries[o].facts.name.clone()))),
            (Node::Dm { over, .. }, "slaves") => {
                let o = over.iter().copied().find(|&o| self.entries[o].facts.name == rest)?;
                Some(Projection::Link(format!("../../{}", self.sys_path(o))))
            }
            (_, "slaves") if plain => Some(Projection::dir(Vec::<String>::new())),
            (Node::Disk { controller: Some(c) }, "device") if plain => Some(Projection::Link(format!("../../class/nvme/{c}"))),
            (Node::Dm { .. }, "dm") if plain => Some(Projection::dir(["name", "suspended", "uuid"])),
            (Node::Dm { target, .. }, "dm") => match rest {
                "name" => line(&f.name),
                "suspended" => line(0),
                "uuid" => {
                    let prefix = match target {
                        DmTarget::Crypt => "CRYPT-LUKS2",
                        DmTarget::Linear => "LVM",
                    };
                    line(format!("{prefix}-{:032x}-{}", u64::from(f.dev.1) + 1, f.name))
                }
                _ => None,
            },
            (Node::Disk { .. } | Node::Dm { .. }, part) => {
                let p = self.partitions(i).find(|&p| self.entries[p].facts.name == part)?;
                self.node(p, rest)
            }
        }
    }

    fn queue(&self, i: usize, file: &str) -> Option<Projection> {
        let f = &self.entries[i].facts;
        match file {
            "logical_block_size" => line(f.logical_block),
            "physical_block_size" => line(f.physical_block),
            "write_cache" => line(f.write_cache.sysfs()),
            "fua" => line(u8::from(f.fua)),
            "io_poll" => line(u8::from(f.polled)),
            "rotational" => line(0),
            "dma_alignment" => line(f.logical_block.saturating_sub(1)),
            "atomic_write_max_bytes" | "atomic_write_unit_max_bytes" => line(f.atomic_write_max),
            "atomic_write_unit_min_bytes" => line(if f.atomic_write_max == 0 { 0 } else { f.logical_block }),
            _ => None,
        }
    }
}

/// Projects `rest`, the path below `/sys/block` (`""` or `/…`).
pub(crate) fn project_block(b: &Blocks, rest: &str) -> Option<Projection> {
    if rest.is_empty() {
        let whole = b.entries.iter().filter(|e| !matches!(e.node, Node::Partition { .. }));
        return Some(Projection::dir(whole.map(|e| e.facts.name.clone())));
    }
    let (name, tail) = first(rest)?;
    b.node(b.whole(name)?, tail)
}

/// Projects `rest`, the path below `/sys/class/block`: every device and partition by name, each
/// a link to its place under `/sys/block`.
pub(crate) fn project_class_block(b: &Blocks, rest: &str) -> Option<Projection> {
    if rest.is_empty() {
        return Some(Projection::dir(b.names()));
    }
    let (name, tail) = first(rest)?;
    let i = b.index(name)?;
    if tail.is_empty() {
        return Some(Projection::Link(format!("../../block/{}", b.sys_path(i))));
    }
    b.node(i, tail)
}

/// Projects `rest`, the path below `/sys/dev/block`: each device number, a link to its device.
pub(crate) fn project_dev_block(b: &Blocks, rest: &str) -> Option<Projection> {
    if rest.is_empty() {
        return Some(Projection::dir(b.entries.iter().map(|e| format!("{}:{}", e.facts.dev.0, e.facts.dev.1))));
    }
    let (number, tail) = first(rest)?;
    let i = b.entries.iter().position(|e| format!("{}:{}", e.facts.dev.0, e.facts.dev.1) == number)?;
    if tail.is_empty() {
        return Some(Projection::Link(format!("../../block/{}", b.sys_path(i))));
    }
    b.node(i, tail)
}

/// Projects `rest`, the path below `/sys/class/nvme`: each controller with its model, firmware
/// revision, queue count, transport and NUMA node.
pub(crate) fn project_nvme(b: &Blocks, rest: &str) -> Option<Projection> {
    let controllers = b.controllers();
    if rest.is_empty() {
        return Some(Projection::dir(controllers.iter().map(|(c, _)| (*c).to_owned())));
    }
    let (name, tail) = first(rest)?;
    let (_, e) = controllers.iter().find(|(c, _)| *c == name)?;
    let spec = &b.specs[e.spec];
    match tail {
        "" => {
            let mut entries = vec!["device", "queue_count", "transport"];
            if spec.model.is_some() {
                entries.push("model");
            }
            if spec.firmware.is_some() {
                entries.push("firmware_rev");
            }
            Some(Projection::dir(entries))
        }
        // The controller reports both as fixed fields padded with spaces, and the driver shows
        // the whole field.
        "model" => spec.model.as_ref().and_then(|m| line(format!("{m:<40.40}"))),
        "firmware_rev" => spec.firmware.as_ref().and_then(|f| line(format!("{f:<8.8}"))),
        "queue_count" => line(spec.nvme.queue_count.unwrap_or(b.cpus + 1)),
        "transport" => line("pcie"),
        "device" => Some(Projection::dir(["numa_node"])),
        "device/numa_node" => line(spec.nvme.numa.map_or_else(|| "-1".to_owned(), |n| n.to_string())),
        _ => None,
    }
}

/// Projects `rest`, the path below `/sys/module/nvme`, on a machine with an nvme drive.
pub(crate) fn project_module_nvme(b: &Blocks, rest: &str) -> Option<Projection> {
    let (_, e) = *b.controllers().first()?;
    match rest {
        "" => Some(Projection::dir(["parameters"])),
        "/parameters" => Some(Projection::dir(["poll_queues"])),
        "/parameters/poll_queues" => line(b.specs[e.spec].nvme.poll_queues),
        _ => None,
    }
}
