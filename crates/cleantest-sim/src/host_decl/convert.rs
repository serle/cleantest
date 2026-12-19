//! `world.host:` to the host model's machine: each key read, checked and named in its error.

use std::{
    collections::BTreeMap,
    format,
    string::{String, ToString},
    vec::Vec,
};

use cleantest_machine::{Cap, CapSet, CgroupLimits, CpuList, CrashSpec, DeviceKind, DeviceSpec, HugetlbLimit, Limit, Machine, MachineSpec, NodeSpec, PageSize, PoolSpec, Rlimit, ThpMode};
use cleantest_report::__private::{SIZE_FORMS, parse_size};
use thiserror::Error;

use super::{
    AncestorDecl, DeviceDecl, HostDecl, HugetlbDecl, Knob, LATER_HOST_KEYS, LimitDecl, MemoryDecl, NodeDecl, SizeDecl,
    block::{block, mount},
};
use crate::machine_seed;

/// The PCI IDs a device's `model:` names, for an entry with no `pci_id:`.
const MODELS: &[(&str, u16, u16)] = &[
    ("ConnectX-6 Lx", 0x15b3, 0x101f),
    ("ConnectX-6 Dx", 0x15b3, 0x101d),
    ("ConnectX-7", 0x15b3, 0x1021),
    ("BlueField-3", 0x15b3, 0xa2dc),
    ("E810-XXV", 0x8086, 0x159b),
    ("X710", 0x8086, 0x15ff),
    ("H100", 0x10de, 0x2330),
    ("A100", 0x10de, 0x20b0),
    ("L4", 0x10de, 0x27b8),
    ("U55C", 0x10ee, 0x505c),
];

/// Why a `world.host:` declaration is refused, naming its key under `world.host`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum HostDeclError {
    /// A key of something the host model does not have: refused, because it would be ignored.
    #[error("`world.host.{key}` is not read: it {what}, and the simulated machine does not have them; leave it out")]
    NotProjected {
        /// The key, under `world.host`.
        key: &'static str,
        /// What the key would do.
        what: &'static str,
    },
    /// A key cleantest keeps and does not read: refused, because it would be ignored.
    #[error("`world.host.{key}` is not read: it {what}; write the keys of the machine itself, and leave this one out")]
    Later {
        /// The key, under `world.host`.
        key: &'static str,
        /// What the key would do.
        what: &'static str,
    },
    /// A value that does not parse, or is out of its range.
    #[error("world.host.{key}: {why}")]
    Value {
        /// The key, under `world.host`.
        key: String,
        /// What is wrong with the value.
        why: String,
    },
    /// The machine the keys describe breaks one of the host model's rules, in the model's words.
    #[error("world.host: {0}")]
    Model(String),
}

/// A refused value under `world.host.<key>`.
pub(super) fn value(key: impl Into<String>, why: impl Into<String>) -> HostDeclError {
    HostDeclError::Value { key: key.into(), why: why.into() }
}

impl HostDecl {
    /// The machine this declaration describes; an undeclared key takes the default host's value.
    ///
    /// # Errors
    ///
    /// Returns a [`HostDeclError`], naming its key under `world.host`, when a key is one the host
    /// model does not read, or a value does not parse or breaks the model's rules.
    pub(crate) fn machine(&self) -> Result<Machine, HostDeclError> {
        let spec = self.spec()?;
        Machine::new(spec).map_err(|e| HostDeclError::Model(e.to_string()))
    }

    /// The same machine, its identities (the boot id, the machine id) drawn for the name `name`;
    /// an empty name's are [`machine`](Self::machine)'s.
    ///
    /// # Errors
    ///
    /// As [`HostDecl::machine`].
    pub(crate) fn machine_named(&self, name: &str) -> Result<Machine, HostDeclError> {
        let mut spec = self.spec()?;
        spec.seed = machine_seed(spec.seed, name);
        Machine::new(spec).map_err(|e| HostDeclError::Model(e.to_string()))
    }

    /// Checks the declaration's own errors, without building.
    ///
    /// # Errors
    ///
    /// As [`HostDecl::machine`].
    pub fn check(&self) -> Result<(), HostDeclError> {
        self.machine().map(drop)
    }

    fn later(&self) -> Result<(), HostDeclError> {
        let unbuilt = [
            ("cpus.idle", "sets the cpuidle states", self.cpus.as_ref().is_some_and(|c| c.idle.is_some())),
            ("cpus.caches", "sets the processors' caches", self.cpus.as_ref().is_some_and(|c| c.caches.is_some())),
            ("thp.sizes", "sets the mTHP sizes", self.thp.as_ref().is_some_and(|t| t.sizes.is_some())),
            (
                "cgroup.memory.stat",
                "starts `memory.stat`'s charges",
                self.cgroup.as_ref().is_some_and(|c| c.memory.as_ref().is_some_and(|m| m.stat.is_some())),
            ),
            (
                "cgroup.memory_hugetlb_accounting",
                "charges huge pages to the cgroup's `memory.current`",
                self.cgroup.as_ref().is_some_and(|c| c.memory_hugetlb_accounting.is_some()),
            ),
        ];
        if let Some((key, what, _)) = unbuilt.iter().find(|u| u.2) {
            return Err(HostDeclError::NotProjected { key, what });
        }
        let set = [
            ("preset", self.preset.is_some()),
            ("irqs", self.irqs.is_some()),
            ("modules", self.modules.is_some()),
            ("address", self.address.is_some()),
        ];
        for (key, given) in set {
            if given && let Some(&(_, what)) = LATER_HOST_KEYS.iter().find(|e| e.0 == key) {
                return Err(HostDeclError::Later { key, what });
            }
        }
        Ok(())
    }

    fn spec(&self) -> Result<MachineSpec, HostDeclError> {
        self.later()?;
        let mut s = MachineSpec::default();
        if let Some(k) = &self.kernel {
            if let Some(v) = &k.version {
                s.kernel.release.clone_from(v);
            }
            s.kernel.version_signature.clone_from(&k.version_signature);
            if let Some(c) = &k.cmdline {
                s.kernel.cmdline.clone_from(c);
            }
            if let Some(b) = k.options.secretmem {
                s.kernel.secretmem = b;
            }
            if let Some(n) = k.options.io_uring_disabled {
                if n > 2 {
                    return Err(value("kernel.options.io_uring_disabled", format!("{n} is not 0, 1 or 2")));
                }
                s.kernel.io_uring_disabled = n;
            }
            for (opt, v) in &k.config {
                let c = match v.as_str() {
                    "y" | "m" | "n" => v.chars().next().unwrap_or('y'),
                    _ => return Err(value(format!("kernel.config.{opt}"), format!("`{v}` is not y, m or n"))),
                };
                s.kernel.config.insert(opt.clone(), c);
            }
        }
        if let Some(nodes) = &self.numa {
            s.numa = nodes.iter().enumerate().map(|(i, n)| node(i, n)).collect::<Result<_, _>>()?;
        }
        if let Some(c) = &self.cpus {
            if let Some(l) = &c.isolated {
                s.cpus.isolated = cpus(l, "cpus.isolated")?;
            }
            if let Some(l) = &c.online {
                s.cpus.online = Some(cpus(l, "cpus.online")?);
            }
            if let Some(f) = c.tsc_freq_khz {
                s.cpus.tsc_freq_khz = f;
            }
        }
        if let Some(t) = &self.thp {
            for (v, slot, key) in [
                (&t.enabled, &mut s.thp.enabled, "enabled"),
                (&t.defrag, &mut s.thp.defrag, "defrag"),
                (&t.shmem_enabled, &mut s.thp.shmem_enabled, "shmem_enabled"),
            ] {
                if let Some(v) = v {
                    *slot = v.parse::<ThpMode>().map_err(|e| value(format!("thp.{key}"), e.to_string()))?;
                }
            }
        }
        if let Some(vm) = &self.vm {
            vm_keys(vm, &mut s)?;
        }
        if let Some(u) = &self.user {
            if let Some(uid) = u.uid {
                s.user.uid = uid;
            }
            if let Some(caps) = &u.caps {
                let mut mask = 0_u64;
                for c in caps {
                    let cap: Cap = c.parse::<Cap>().map_err(|e| value("user.caps", e.to_string()))?;
                    mask |= 1 << cap.bit();
                }
                s.user.caps = CapSet::from_mask(mask);
            }
            s.user.userns_root = u.userns_root;
        }
        if let Some(r) = &self.rlimits {
            for (v, slot, key) in [
                (&r.memlock, &mut s.rlimits.memlock, "memlock"),
                (&r.rtprio, &mut s.rlimits.rtprio, "rtprio"),
                (&r.nice, &mut s.rlimits.nice, "nice"),
                (&r.stack, &mut s.rlimits.stack, "stack"),
                (&r.nofile, &mut s.rlimits.nofile, "nofile"),
            ] {
                if let Some(v) = v {
                    *slot = rlimit(v, &format!("rlimits.{key}"))?;
                }
            }
        }
        if let Some(c) = &self.cgroup {
            if let Some(p) = &c.path {
                if !p.starts_with('/') {
                    return Err(value("cgroup.path", format!("`{p}` is not absolute")));
                }
                s.cgroup.path = Some(p.clone());
            }
            s.cgroup.namespace_root = c.namespace_root;
            let own = limits(c.memory.as_ref(), &c.hugetlb, c.cpuset.as_deref(), "cgroup")?;
            s.cgroup.cpuset = own.cpuset;
            s.cgroup.memory_max = own.memory_max;
            s.cgroup.memory_high = own.memory_high;
            s.cgroup.hugetlb = own.hugetlb;
            for (path, a) in &c.ancestors {
                s.cgroup.ancestors.insert(path.clone(), ancestor(path, a)?);
            }
        }
        if let Some(m) = &self.mounts {
            s.mounts = m.iter().map(|(path, d)| mount(path, d)).collect::<Result<_, _>>()?;
        }
        if let Some(b) = &self.block {
            s.block = b.iter().enumerate().map(|(i, d)| block(i, d)).collect::<Result<_, _>>()?;
        }
        if let Some(devs) = &self.devices {
            s.devices = devs.iter().enumerate().map(|(i, d)| device(i, d)).collect::<Result<_, _>>()?;
        }
        if let Some(c) = &self.crash {
            if c.torn_prefix.is_some() && !c.torn {
                return Err(value("crash.torn_prefix", "a prefix is kept only of a torn write: declare `torn: true` beside it, or remove it"));
            }
            s.crash = CrashSpec {
                torn: c.torn,
                torn_prefix: c.torn_prefix.as_ref().map(|b| count(b, "crash.torn_prefix")).transpose()?,
            };
        }
        Ok(s)
    }
}

fn node(i: usize, n: &NodeDecl) -> Result<NodeSpec, HostDeclError> {
    let mut s = NodeSpec::default();
    if let Some(c) = &n.cpus {
        s.cpus = cpus(c, &format!("numa[{i}].cpus"))?;
    }
    if let Some(m) = &n.memory {
        s.memory = count(m, &format!("numa[{i}].memory"))?;
    }
    s.distances.clone_from(&n.distances);
    for (size, p) in &n.hugepages {
        let page = page_size(size, &format!("numa[{i}].hugepages"))?;
        let pool = PoolSpec {
            nr: p.nr,
            allocatable: p.allocatable,
            used: p.used,
        };
        if s.hugepages.insert(page, pool).is_some() {
            return Err(twice(page, &format!("numa[{i}].hugepages")));
        }
    }
    Ok(s)
}

fn vm_keys(vm: &BTreeMap<String, Knob>, s: &mut MachineSpec) -> Result<(), HostDeclError> {
    for (k, v) in vm {
        if k == "ksm" {
            let Knob::Map(m) = v else {
                return Err(value("vm.ksm", "a map of `run`, `pages_to_scan`, `merge_any`"));
            };
            for (kk, vv) in m {
                match (kk.as_str(), vv) {
                    ("run", Knob::Number(n)) if *n <= 2 => s.vm.ksm_run = u8::try_from(*n).unwrap_or(0),
                    ("merge_any", Knob::Flag(b)) => s.vm.ksm_merge_any = *b,
                    ("run" | "merge_any", _) => return Err(value(format!("vm.ksm.{kk}"), "`run` is 0, 1 or 2; `merge_any` is a bool")),
                    (_, Knob::Number(n)) => {
                        s.vm.knobs.insert(format!("ksm/{kk}"), n.to_string());
                    }
                    _ => return Err(value(format!("vm.ksm.{kk}"), "a number")),
                }
            }
            continue;
        }
        let text = match v {
            Knob::Number(n) => n.to_string(),
            Knob::Text(t) => t.clone(),
            Knob::Flag(b) => u8::from(*b).to_string(),
            Knob::Map(_) => return Err(value(format!("vm.{k}"), "a `/proc/sys/vm` knob takes one value")),
        };
        s.vm.knobs.insert(k.clone(), text);
    }
    Ok(())
}

fn ancestor(path: &str, a: &AncestorDecl) -> Result<CgroupLimits, HostDeclError> {
    if !path.starts_with('/') {
        return Err(value("cgroup.ancestors", format!("`{path}` is not absolute")));
    }
    limits(a.memory.as_ref(), &a.hugetlb, a.cpuset.as_deref(), &format!("cgroup.ancestors.{path}"))
}

fn limits(memory: Option<&MemoryDecl>, hugetlb: &BTreeMap<String, HugetlbDecl>, cpuset: Option<&str>, key: &str) -> Result<CgroupLimits, HostDeclError> {
    let mut l = CgroupLimits::default();
    if let Some(c) = cpuset {
        l.cpuset = Some(cpus(c, &format!("{key}.cpuset"))?);
    }
    if let Some(m) = memory {
        if let Some(b) = &m.max {
            l.memory_max = limit(b, &format!("{key}.memory.max"))?;
        }
        if let Some(b) = &m.high {
            l.memory_high = limit(b, &format!("{key}.memory.high"))?;
        }
    }
    for (size, h) in hugetlb {
        let k = format!("{key}.hugetlb.{size}");
        let page = page_size(size, &format!("{key}.hugetlb"))?;
        let mut v = HugetlbLimit::default();
        if let Some(b) = &h.max {
            v.max = limit(b, &format!("{k}.max"))?;
        }
        if let Some(b) = &h.current {
            v.current = count(b, &format!("{k}.current"))?;
        }
        if let Some(r) = &h.rsvd {
            if let Some(b) = &r.max {
                v.rsvd_max = limit(b, &format!("{k}.rsvd.max"))?;
            }
            if let Some(b) = &r.current {
                v.rsvd_current = count(b, &format!("{k}.rsvd.current"))?;
            }
        }
        if l.hugetlb.insert(page, v).is_some() {
            return Err(twice(page, &format!("{key}.hugetlb")));
        }
    }
    Ok(l)
}

fn device(i: usize, d: &BTreeMap<String, DeviceDecl>) -> Result<DeviceSpec, HostDeclError> {
    let key = format!("devices[{i}]");
    let mut it = d.iter();
    let (Some((kind, e)), None) = (it.next(), it.next()) else {
        return Err(value(&key, "one entry, `gpu`, `nic`, `fpga`, `dpu` or `nvme`"));
    };
    let kind = match kind.as_str() {
        "gpu" => DeviceKind::Gpu,
        "nic" => DeviceKind::Nic,
        "fpga" => DeviceKind::Fpga,
        "dpu" => DeviceKind::Dpu,
        "nvme" => DeviceKind::Nvme,
        k => return Err(value(&key, format!("`{k}` is not gpu, nic, fpga, dpu or nvme"))),
    };
    let (vendor, dev) = match (&e.pci_id, &e.model) {
        (Some(id), _) => (id.vendor, id.device),
        (None, Some(m)) => MODELS
            .iter()
            .find(|x| x.0 == m)
            .map(|x| (x.1, x.2))
            .ok_or_else(|| value(format!("{key}.model"), format!("`{m}` is not in the model table; give `pci_id: {{ vendor, device }}`")))?,
        (None, None) => (0, 0),
    };
    Ok(DeviceSpec {
        kind,
        pci: e.pci.clone().unwrap_or_else(|| format!("0000:{:02x}:00.0", 0x10 + i)),
        vendor,
        device: dev,
        numa: e.numa,
        driver: e.driver.clone(),
        interfaces: e.ports.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
        render_node: e.render_node.clone(),
        uuid: e.uuid.clone(),
    })
}

fn cpus(text: &str, key: &str) -> Result<CpuList, HostDeclError> {
    text.parse::<CpuList>().map_err(|e| value(key, e.to_string()))
}

pub(super) fn page_size(text: &str, key: &str) -> Result<PageSize, HostDeclError> {
    let bytes = count(&SizeDecl::Text(String::from(text)), key)?;
    PageSize::new(bytes).ok_or_else(|| value(key, format!("`{text}` is not a huge page size, a power of two above 4KiB (`2MiB`, `1GiB`)")))
}

/// The refusal of a map that spells one page size two ways (`2m` and `2MiB`).
fn twice(page: PageSize, key: &str) -> HostDeclError {
    value(key, format!("{page} is declared twice, in two spellings"))
}

fn rlimit(v: &LimitDecl, key: &str) -> Result<Rlimit, HostDeclError> {
    Ok(match v {
        LimitDecl::Both(b) => {
            let l = limit(b, key)?;
            Rlimit { soft: l, hard: l }
        }
        LimitDecl::Pair { soft, hard } => Rlimit {
            soft: limit(soft, &format!("{key}.soft"))?,
            hard: limit(hard, &format!("{key}.hard"))?,
        },
    })
}

/// A limit: a count, or none (`max`, `unlimited`, `infinity`).
fn limit(b: &SizeDecl, key: &str) -> Result<Limit, HostDeclError> {
    match b {
        SizeDecl::Text(t) if matches!(t.as_str(), "max" | "unlimited" | "infinity") => Ok(Limit::Infinity),
        _ => count(b, key).map(Limit::Value),
    }
}

/// Returns a count or a size: a number, or text in the one grammar of sizes (`4k`, `3GiB`).
///
/// # Errors
///
/// [`HostDeclError::Value`] naming `key`: text that is no size, or a size past `u64::MAX`.
pub(crate) fn count(b: &SizeDecl, key: &str) -> Result<u64, HostDeclError> {
    match b {
        SizeDecl::Number(n) => Ok(*n),
        SizeDecl::Text(t) => parse_size(t).ok_or_else(|| value(key, format!("`{t}` is not a size: {SIZE_FORMS}"))),
    }
}
