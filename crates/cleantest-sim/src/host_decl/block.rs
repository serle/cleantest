//! `world.host.block:` and the on-disk forms of `world.host.mounts:`, as a scenario declares
//! them, to the host model's block devices and mounts.

use std::{
    borrow::ToOwned,
    format,
    string::{String, ToString},
    vec::Vec,
};

use cleantest_machine::{BlockSpec, DmSpec, DmTarget, MountKind, MountSpec, NvmeSpec, PartitionSpec, WriteCache};
use serde::Deserialize;

use super::{
    MountDecl, SizeDecl,
    convert::{HostDeclError, count, page_size, value},
};

/// One entry of `world.host.block:`: a drive, or a device-mapper device over others.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BlockDecl {
    name: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    firmware: Option<String>,
    #[serde(default)]
    size: Option<SizeDecl>,
    #[serde(default)]
    write_cache: Option<String>,
    #[serde(default)]
    fua: Option<bool>,
    #[serde(default)]
    logical_block: Option<SizeDecl>,
    #[serde(default)]
    physical_block: Option<SizeDecl>,
    #[serde(default)]
    atomic_write_max: Option<SizeDecl>,
    #[serde(default)]
    partitions: Vec<PartitionDecl>,
    #[serde(default)]
    dm: Option<DmDecl>,
    #[serde(default)]
    nvme: Option<NvmeDecl>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartitionDecl {
    #[serde(default)]
    name: Option<String>,
    size: SizeDecl,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DmDecl {
    target: String,
    over: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct NvmeDecl {
    #[serde(default)]
    poll_queues: Option<u32>,
    #[serde(default)]
    queue_count: Option<u32>,
    #[serde(default)]
    numa: Option<u32>,
    #[serde(default)]
    metadata: Option<u16>,
    #[serde(default)]
    complete_out_of_order: Option<bool>,
}

/// A block size or an atomic unit, which the model holds in 32 bits.
fn bytes32(b: &SizeDecl, key: &str) -> Result<u32, HostDeclError> {
    let n = count(b, key)?;
    u32::try_from(n).map_err(|_| value(key, format!("{n} bytes is past what a block device states (4 GiB)")))
}

/// The block device entry `i` declares.
pub(super) fn block(i: usize, d: &BlockDecl) -> Result<BlockSpec, HostDeclError> {
    let key = |k: &str| format!("block[{i}].{k}");
    let mut s = BlockSpec::named(d.name.clone());
    if let Some(dm) = &d.dm {
        // A stacked device shows its leaves' facts: one declared here would be ignored.
        let own = [
            ("model", d.model.is_some()),
            ("firmware", d.firmware.is_some()),
            ("write_cache", d.write_cache.is_some()),
            ("fua", d.fua.is_some()),
            ("logical_block", d.logical_block.is_some()),
            ("physical_block", d.physical_block.is_some()),
            ("atomic_write_max", d.atomic_write_max.is_some()),
            ("nvme", d.nvme.is_some()),
        ];
        if let Some((k, _)) = own.iter().find(|o| o.1) {
            return Err(value(
                key(k),
                format!("`{}` is a device-mapper device, which shows the facts of the devices under it; declare `{k}` on those", d.name),
            ));
        }
        let target = match dm.target.as_str() {
            "crypt" => DmTarget::Crypt,
            "linear" => DmTarget::Linear,
            t => return Err(value(key("dm.target"), format!("`{t}` is not crypt or linear"))),
        };
        s.dm = Some(DmSpec { target, over: dm.over.clone() });
    }
    s.model.clone_from(&d.model);
    s.firmware.clone_from(&d.firmware);
    s.size = d.size.as_ref().map(|b| count(b, &key("size"))).transpose()?;
    if let Some(w) = &d.write_cache {
        s.write_cache = match w.as_str() {
            "write_back" => WriteCache::WriteBack,
            "write_through" => WriteCache::WriteThrough,
            w => return Err(value(key("write_cache"), format!("`{w}` is not write_back or write_through"))),
        };
    }
    s.fua = d.fua.unwrap_or(false);
    if let Some(b) = &d.logical_block {
        s.logical_block = bytes32(b, &key("logical_block"))?;
        s.physical_block = s.logical_block;
    }
    if let Some(b) = &d.physical_block {
        s.physical_block = bytes32(b, &key("physical_block"))?;
    }
    if let Some(b) = &d.atomic_write_max {
        s.atomic_write_max = bytes32(b, &key("atomic_write_max"))?;
    }
    for (p, part) in d.partitions.iter().enumerate() {
        s.partitions.push(PartitionSpec {
            name: part.name.clone(),
            size: count(&part.size, &key(&format!("partitions[{p}].size")))?,
        });
    }
    if let Some(n) = &d.nvme {
        if s.controller().is_none() {
            return Err(value(key("nvme"), format!("`{}` is not an NVMe namespace's name (`nvme0n1`)", d.name)));
        }
        s.nvme = NvmeSpec {
            poll_queues: n.poll_queues.unwrap_or(0),
            queue_count: n.queue_count,
            numa: n.numa,
            metadata: n.metadata.unwrap_or(0),
            complete_out_of_order: n.complete_out_of_order.unwrap_or(false),
        };
    }
    Ok(s)
}

/// The model mount `d` declares at `path`: a RAM-backed one by `type:`, or a filesystem on a
/// declared block device by `fs:`.
pub(super) fn mount(path: &str, d: &MountDecl) -> Result<MountSpec, HostDeclError> {
    let key = format!("mounts.{path}");
    if !path.starts_with('/') {
        return Err(value(&key, "the mount point is not absolute"));
    }
    let kind = match (d.kind.as_deref(), d.fs.as_deref()) {
        (Some("tmpfs"), None) => MountKind::Tmpfs,
        (Some("hugetlbfs"), None) => MountKind::Hugetlbfs,
        (Some(k), None) => {
            return Err(value(
                format!("{key}.type"),
                format!("`{k}` is not tmpfs or hugetlbfs; a filesystem on a block device is `fs: ext4`, `xfs` or `btrfs` with its `device:`"),
            ));
        }
        (None, Some("ext4")) => MountKind::Ext4,
        (None, Some("xfs")) => MountKind::Xfs,
        (None, Some("btrfs")) => MountKind::Btrfs,
        (None, Some(f)) => {
            return Err(value(
                format!("{key}.fs"),
                format!("`{f}` is not ext4, xfs or btrfs; a RAM-backed mount is `type: tmpfs` or `hugetlbfs`"),
            ));
        }
        (Some(_), Some(_)) => return Err(value(&key, "`type:` names a RAM-backed mount and `fs:` one on a block device; keep one")),
        (None, None) => return Err(value(&key, "a mount says what it is: `type: tmpfs` or `hugetlbfs`, or `fs: ext4`, `xfs` or `btrfs` with its `device:`")),
    };
    if kind != MountKind::Hugetlbfs && d.pagesize.is_some() {
        return Err(value(format!("{key}.pagesize"), format!("a {} has no page size", kind.name())));
    }
    if !kind.is_on_disk()
        && let Some((k, _)) = [("device", d.device.is_some()), ("options", d.options.is_some())].iter().find(|o| o.1)
    {
        return Err(value(format!("{key}.{k}"), format!("a {} is on no block device and takes its options from its `type:`", kind.name())));
    }
    if let Some(dir) = d.dirs.iter().find(|dir| dir.starts_with('/') || dir.split('/').any(|p| p.is_empty() || p == "." || p == "..")) {
        return Err(value(format!("{key}.dirs"), format!("`{dir}` is not a path below the mount point (`spx-ticks`, `a/b`)")));
    }
    Ok(MountSpec {
        pagesize: d.pagesize.as_deref().map(|p| page_size(p, &key)).transpose()?,
        size: d.size.as_ref().map(|b| count(b, &format!("{key}.size"))).transpose()?,
        device: d.device.clone(),
        options: d.options.as_ref().map(ToString::to_string),
        dirs: d.dirs.iter().map(ToOwned::to_owned).collect(),
        ..MountSpec::at(path, kind)
    })
}
