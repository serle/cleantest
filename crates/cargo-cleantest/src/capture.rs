//! `cargo cleantest capture-host`: a `world: host:` block from this machine's `/proc` and `/sys`.
//!
//! The reading ([`read_host`]) is the only I/O: it gathers file texts keyed by path, and
//! [`block`] turns them into the block, so the conversion is tested on any texts. The block goes
//! into a repository, so it is private and stable by rule: the names of the ports and the kernel
//! command line are left out unless they are asked for, an identity in a captured value is
//! replaced by a value derived from its place, and the volatile counters are written as their
//! declared defaults (a pool's pages all free).

use std::{collections::BTreeMap, fmt::Write as _, fs, path::Path};

use crate::cli::Asked;

/// The capabilities by bit number, as `world.host.user.caps` names them.
const CAPS: &[&str] = &[
    "CAP_CHOWN",
    "CAP_DAC_OVERRIDE",
    "CAP_DAC_READ_SEARCH",
    "CAP_FOWNER",
    "CAP_FSETID",
    "CAP_KILL",
    "CAP_SETGID",
    "CAP_SETUID",
    "CAP_SETPCAP",
    "CAP_LINUX_IMMUTABLE",
    "CAP_NET_BIND_SERVICE",
    "CAP_NET_BROADCAST",
    "CAP_NET_ADMIN",
    "CAP_NET_RAW",
    "CAP_IPC_LOCK",
    "CAP_IPC_OWNER",
    "CAP_SYS_MODULE",
    "CAP_SYS_RAWIO",
    "CAP_SYS_CHROOT",
    "CAP_SYS_PTRACE",
    "CAP_SYS_PACCT",
    "CAP_SYS_ADMIN",
    "CAP_SYS_BOOT",
    "CAP_SYS_NICE",
    "CAP_SYS_RESOURCE",
    "CAP_SYS_TIME",
    "CAP_SYS_TTY_CONFIG",
    "CAP_MKNOD",
    "CAP_LEASE",
    "CAP_AUDIT_WRITE",
    "CAP_AUDIT_CONTROL",
    "CAP_SETFCAP",
    "CAP_MAC_OVERRIDE",
    "CAP_MAC_ADMIN",
    "CAP_SYSLOG",
    "CAP_WAKE_ALARM",
    "CAP_BLOCK_SUSPEND",
    "CAP_AUDIT_READ",
    "CAP_PERFMON",
    "CAP_BPF",
    "CAP_CHECKPOINT_RESTORE",
];

/// The single files read, where the machine has them.
const FILES: &[&str] = &[
    "/proc/sys/kernel/osrelease",
    "/proc/version_signature",
    "/proc/cmdline",
    "/proc/sys/kernel/io_uring_disabled",
    "/sys/devices/system/node/online",
    "/sys/devices/system/cpu/online",
    "/sys/devices/system/cpu/isolated",
    "/sys/kernel/mm/transparent_hugepage/enabled",
    "/sys/kernel/mm/transparent_hugepage/defrag",
    "/sys/kernel/mm/transparent_hugepage/shmem_enabled",
    "/sys/kernel/mm/ksm/run",
    "/proc/self/limits",
    "/proc/self/status",
    "/proc/self/mounts",
];

/// What no capture holds, whatever the machine: printed after what this one left out.
const NEVER: &[&str] = &[
    "the host name, machine-id, product_uuid, serial numbers, MAC addresses and node GUIDs: they identify the machine",
    "how many huge pages are free, surplus or reserved, uptime, boot_id and load: they change from minute to minute",
    "the kernel's build options (`kernel.config:`): every option is on in the simulated machine unless a test says otherwise",
    "the cgroup: each test has its own",
    "the limits other than memlock, rtprio, nice, stack and nofile (`rlimits:`), and the files of /proc/sys/vm that hold no single number",
    "idle states and caches of the processors, interrupts, modules, and a device's firmware: a scenario cannot declare them",
];

/// A capture: the block's text, each identity it replaced, and what it left out.
#[derive(Debug)]
pub(crate) struct Capture {
    /// The `world: host:` block.
    pub(crate) yaml: String,
    /// `<field>: <what was replaced>`, for the reviewer to see what left the machine.
    pub(crate) replaced: Vec<String>,
    /// What the machine has and the block does not, one thing a line.
    pub(crate) left_out: Vec<String>,
}

/// Reads this machine's files the capture needs, keyed by path: each single file, the NUMA nodes,
/// the huge page pools, the `/proc/sys/vm` knobs and the PCI network and display devices (a
/// device's driver and interfaces under the pseudo-paths `<dev>/driver` and `<dev>/net`). A file
/// that cannot be read is left out, so its key keeps its default.
pub(crate) fn read_host() -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    let take = |files: &mut BTreeMap<String, String>, p: &Path| {
        if let Ok(t) = fs::read_to_string(p) {
            files.insert(p.display().to_string(), t);
        }
    };
    for f in FILES {
        take(&mut files, Path::new(f));
    }
    for node in entries("/sys/devices/system/node").into_iter().filter(|n| is_numbered(n, "node")) {
        let base = Path::new("/sys/devices/system/node").join(&node);
        for f in ["cpulist", "distance", "meminfo"] {
            take(&mut files, &base.join(f));
        }
        for pool in entries(base.join("hugepages")) {
            take(&mut files, &base.join("hugepages").join(pool).join("nr_hugepages"));
        }
    }
    for pool in entries("/sys/kernel/mm/hugepages") {
        take(&mut files, &Path::new("/sys/kernel/mm/hugepages").join(pool).join("nr_hugepages"));
    }
    for knob in entries("/proc/sys/vm") {
        take(&mut files, &Path::new("/proc/sys/vm").join(knob));
    }
    for dev in entries("/sys/bus/pci/devices") {
        let base = Path::new("/sys/bus/pci/devices").join(&dev);
        for f in ["class", "vendor", "device", "numa_node"] {
            take(&mut files, &base.join(f));
        }
        if let Some(driver) = fs::read_link(base.join("driver")).ok().and_then(|l| l.file_name().map(|n| n.to_string_lossy().into_owned())) {
            files.insert(base.join("driver").display().to_string(), driver);
        }
        let ports = entries(base.join("net"));
        if !ports.is_empty() {
            files.insert(base.join("net").display().to_string(), ports.join(" "));
        }
    }
    files
}

/// The names in directory `dir`, sorted; none when it cannot be read.
fn entries(dir: impl AsRef<Path>) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// Whether `name` is `<prefix><n>`.
fn is_numbered(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Returns a stable value for `field`: 16 hex digits of its FNV-1a hash, the same on every capture
/// and never the machine's own.
pub(crate) fn derived(field: &str) -> String {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for b in field.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Returns `text` as a YAML double-quoted scalar.
fn quoted(text: &str) -> String {
    let mut q = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => q.push_str("\\\""),
            '\\' => q.push_str("\\\\"),
            c if c.is_control() => {
                let _ = write!(q, "\\u{:04x}", u32::from(c));
            }
            c => q.push(c),
        }
    }
    q.push('"');
    q
}

/// Returns a huge page size's key (`2MiB`, `1GiB`) for its size in KiB.
fn page_key(kb: u64) -> Option<String> {
    match kb {
        0 => None,
        kb if kb % (1 << 20) == 0 => Some(format!("{}GiB", kb >> 20)),
        kb if kb % (1 << 10) == 0 => Some(format!("{}MiB", kb >> 10)),
        _ => None,
    }
}

/// Returns the selected mode of a THP file (`always [madvise] never` is `madvise`).
fn selected(text: &str) -> Option<&str> {
    text.split_whitespace().find_map(|w| w.strip_prefix('[').and_then(|w| w.strip_suffix(']')))
}

/// What precedes an identity on the kernel command line, lower-cased: a `UUID=` or
/// `PARTUUID=` value (`root=UUID=…`, `rd.luks.uuid=luks-…`) or a stable disk path's name.
const IDENTITY_MARKERS: [&str; 5] = ["partuuid=", "uuid=", "/dev/disk/by-uuid/", "/dev/disk/by-partuuid/", "/dev/disk/by-id/"];

/// Returns the kernel command line with each identity (a `UUID=` or `PARTUUID=` value in any
/// case, or the name under `/dev/disk/by-{uuid,partuuid,id}/`) replaced by a value derived from
/// its place, noting each replacement.
fn cmdline(text: &str, replaced: &mut Vec<String>) -> String {
    let mut words = Vec::new();
    for (i, w) in text.split_whitespace().enumerate() {
        let lower = w.to_ascii_lowercase();
        let id = IDENTITY_MARKERS.iter().filter_map(|k| lower.find(k).map(|at| (at, at + k.len()))).min();
        match id {
            Some((from, at)) if at < w.len() => {
                // The parameter's name when the identity is its value, else the disk path's
                // directory: never any of the identity itself.
                let key = match w[..from].split_once('=') {
                    Some((k, _)) => k,
                    None if lower[from..at].ends_with('=') => &w[..at - 1],
                    None => &lower[from..at],
                };
                replaced.push(format!("kernel.cmdline: the identity in `{key}…` (word {i})"));
                words.push(format!("{}{}", &w[..at], derived(&format!("kernel.cmdline.{i}"))));
            }
            _ => words.push(w.to_owned()),
        }
    }
    words.join(" ")
}

/// Returns the block of the machine whose file texts are `files` (as [`read_host`] gathers them),
/// with what was `asked` for.
pub(crate) fn block(asked: Asked, files: &BTreeMap<String, String>) -> Capture {
    let get = |p: &str| files.get(p).map(|t| t.trim());
    let mut replaced = Vec::new();
    let mut y = String::from("world:\n  host:\n");
    let out = &mut y;
    let mut kernel = Vec::new();
    if let Some(v) = get("/proc/sys/kernel/osrelease") {
        kernel.push(format!("version: {}", quoted(v)));
    }
    if let Some(v) = get("/proc/version_signature") {
        kernel.push(format!("version_signature: {}", quoted(v)));
    }
    if let Some(v) = get("/proc/cmdline").filter(|_| asked.cmdline) {
        kernel.push(format!("cmdline: {}", quoted(&cmdline(v, &mut replaced))));
    }
    if let Some(v) = get("/proc/sys/kernel/io_uring_disabled").and_then(|t| t.parse::<u8>().ok()) {
        kernel.push(format!("options: {{ io_uring_disabled: {v} }}"));
    }
    section(out, "kernel", &kernel);
    numa(out, files);
    let mut cpus = Vec::new();
    for key in ["online", "isolated"] {
        if let Some(v) = get(&format!("/sys/devices/system/cpu/{key}")).filter(|v| !v.is_empty()) {
            cpus.push(format!("{key}: {}", quoted(v)));
        }
    }
    section(out, "cpus", &cpus);
    let mut thp = Vec::new();
    for key in ["enabled", "defrag", "shmem_enabled"] {
        if let Some(m) = get(&format!("/sys/kernel/mm/transparent_hugepage/{key}")).and_then(selected) {
            thp.push(format!("{key}: {m}"));
        }
    }
    section(out, "thp", &thp);
    vm(out, files);
    user(out, get("/proc/self/status"));
    if let Some(limits) = get("/proc/self/limits") {
        section(out, "rlimits", &rlimits(limits));
    }
    if let Some(m) = get("/proc/self/mounts") {
        section(out, "mounts", &mounts(m));
    }
    devices(out, files, asked.port_names);
    Capture {
        yaml: y,
        replaced,
        left_out: left_out(asked, files),
    }
}

/// Returns what the machine has and the block does not: what was not `asked` for, what the block
/// has no key for, and what could not be read.
fn left_out(asked: Asked, files: &BTreeMap<String, String>) -> Vec<String> {
    let mut out = Vec::new();
    if !asked.cmdline && files.contains_key("/proc/cmdline") {
        out.push("the kernel command line: `--cmdline` writes it".to_owned());
    }
    let ports: usize = files.iter().filter(|(p, _)| p.ends_with("/net")).map(|(_, names)| names.split_whitespace().count()).sum();
    if !asked.port_names && ports > 0 {
        out.push(format!("the names of the network ports ({ports}): `--port-names` writes them"));
    }
    let others = files.iter().filter(|(p, class)| p.ends_with("/class") && device_kind(class).is_none()).count();
    if others > 0 {
        out.push(format!("the PCI devices that are no network card and no GPU ({others})"));
    }
    if let Some(all) = files.get("/proc/self/mounts") {
        let others = all.lines().count() - mounts(all).len();
        if others > 0 {
            out.push(format!("the mounts ({others}) that are no huge page file system, are not `/dev/shm`, or are hidden by a later one"));
        }
    }
    let unread: Vec<&str> = FILES.iter().copied().filter(|f| !files.contains_key(*f)).collect();
    if !unread.is_empty() {
        out.push(format!("what is in {}: not here, or not readable", unread.join(", ")));
    }
    out.extend(NEVER.iter().map(|&l| l.to_owned()));
    out
}

/// Writes `key:` and its lines under `host:`, when it has any.
fn section(out: &mut String, key: &str, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    let _ = writeln!(out, "    {key}:");
    for l in lines {
        let _ = writeln!(out, "      {l}");
    }
}

fn numa(out: &mut String, files: &BTreeMap<String, String>) {
    let mut nodes: Vec<(u32, String)> = Vec::new();
    for (path, text) in files.range("/sys/devices/system/node/node".to_owned()..) {
        let Some(rest) = path.strip_prefix("/sys/devices/system/node/node") else { break };
        let Some((n, "cpulist")) = rest.split_once('/') else { continue };
        let Ok(n) = n.parse::<u32>() else { continue };
        let base = format!("/sys/devices/system/node/node{n}");
        let mut node = format!("- cpus: {}", quoted(text.trim()));
        let memory = files.get(&format!("{base}/meminfo")).and_then(|m| {
            m.lines()
                .find(|l| l.contains("MemTotal:"))
                .and_then(|l| l.split_whitespace().rev().nth(1))
                .and_then(|kb| kb.parse::<u64>().ok())
        });
        if let Some(kb) = memory {
            let _ = write!(node, "\n        memory: {}", kb.saturating_mul(1024));
        }
        if let Some(d) = files.get(&format!("{base}/distance")) {
            let _ = write!(node, "\n        distances: [{}]", d.split_whitespace().collect::<Vec<_>>().join(", "));
        }
        let pools = pools(files, &format!("{base}/hugepages/"));
        if !pools.is_empty() {
            let _ = write!(node, "\n        hugepages: {{ {} }}", pools.join(", "));
        }
        nodes.push((n, node));
    }
    if nodes.is_empty() {
        return;
    }
    nodes.sort_by_key(|(n, _)| *n);
    if nodes.len() == 1 && !nodes[0].1.contains("hugepages:") {
        let global = pools(files, "/sys/kernel/mm/hugepages/");
        if !global.is_empty() {
            let _ = write!(nodes[0].1, "\n        hugepages: {{ {} }}", global.join(", "));
        }
    }
    let _ = writeln!(out, "    numa:");
    for (_, n) in nodes {
        let _ = writeln!(out, "      {n}");
    }
}

/// Returns the pools under `dir` (`hugepages-<kb>kB/nr_hugepages`), as `<size>: { nr: n }`: the
/// free count is volatile, so every page is written free.
fn pools(files: &BTreeMap<String, String>, dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (path, text) in files.range(dir.to_owned()..) {
        let Some(rest) = path.strip_prefix(dir) else { break };
        let Some(kb) = rest.strip_prefix("hugepages-").and_then(|r| r.strip_suffix("kB/nr_hugepages")).and_then(|k| k.parse().ok()) else {
            continue;
        };
        if let (Some(key), Ok(nr)) = (page_key(kb), text.trim().parse::<u64>()) {
            out.push(format!("{key}: {{ nr: {nr} }}"));
        }
    }
    out
}

fn vm(out: &mut String, files: &BTreeMap<String, String>) {
    let mut lines = Vec::new();
    for (path, text) in files.range("/proc/sys/vm/".to_owned()..) {
        let Some(knob) = path.strip_prefix("/proc/sys/vm/") else { break };
        // `nr_*` are the pools' counts and other volatile tallies, captured as pools or not at all.
        if knob.starts_with("nr_") {
            continue;
        }
        if let Ok(n) = text.trim().parse::<u64>() {
            lines.push(format!("{knob}: {n}"));
        }
    }
    if let Some(run) = files.get("/sys/kernel/mm/ksm/run").and_then(|t| t.trim().parse::<u8>().ok()) {
        lines.push(format!("ksm: {{ run: {run} }}"));
    }
    section(out, "vm", &lines);
}

fn user(out: &mut String, status: Option<&str>) {
    let Some(status) = status else { return };
    let field = |k: &str| status.lines().find_map(|l| l.strip_prefix(k).map(str::trim));
    let mut lines = Vec::new();
    if let Some(uid) = field("Uid:").and_then(|v| v.split_whitespace().nth(1)).and_then(|u| u.parse::<u32>().ok()) {
        lines.push(format!("uid: {uid}"));
    }
    if let Some(mask) = field("CapEff:").and_then(|v| u64::from_str_radix(v, 16).ok()) {
        let caps: Vec<&str> = CAPS.iter().enumerate().filter(|(bit, _)| mask >> bit & 1 == 1).map(|(_, c)| *c).collect();
        lines.push(format!("caps: [{}]", caps.join(", ")));
    }
    section(out, "user", &lines);
}

/// Returns the `rlimits:` lines of a `/proc/self/limits` text.
fn rlimits(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let name = line.get(..25).unwrap_or("").trim_end();
        let key = match name {
            "Max locked memory" => "memlock",
            "Max realtime priority" => "rtprio",
            "Max nice priority" => "nice",
            "Max stack size" => "stack",
            "Max open files" => "nofile",
            _ => continue,
        };
        let mut cells = line.get(25..).unwrap_or("").split_whitespace();
        if let (Some(soft), Some(hard)) = (cells.next(), cells.next()) {
            out.push(format!("{key}: {{ soft: {soft}, hard: {hard} }}"));
        }
    }
    out
}

/// Returns the `mounts:` lines of a `/proc/self/mounts` text: every hugetlbfs, and the tmpfs at
/// `/dev/shm`. Of mounts made one over another at a path, only the last is seen, and only it is
/// written.
fn mounts(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let [_, path, kind, opts, ..] = f[..] else { continue };
        // A path the kernel escaped (`\040` for a space) is no path a key can name plainly.
        if path.contains('\\') {
            continue;
        }
        out.retain(|line| !line.strip_prefix(path).is_some_and(|rest| rest.starts_with(": ")));
        let opt = |k: &str| opts.split(',').find_map(|o| o.strip_prefix(k));
        match kind {
            "hugetlbfs" => {
                let page = opt("pagesize=").and_then(|p| {
                    let (n, unit) = p.split_at(p.find(|c: char| !c.is_ascii_digit()).unwrap_or(p.len()));
                    let n: u64 = n.parse().ok()?;
                    page_key(match unit {
                        "K" | "k" => n,
                        "M" => n << 10,
                        "G" => n << 20,
                        _ => return None,
                    })
                });
                match page {
                    Some(p) => out.push(format!("{path}: {{ type: hugetlbfs, pagesize: {p} }}")),
                    None => out.push(format!("{path}: {{ type: hugetlbfs }}")),
                }
            }
            "tmpfs" if path == "/dev/shm" => out.push(format!("{path}: {{ type: tmpfs }}")),
            _ => {}
        }
    }
    out
}

/// Returns the key of a device whose PCI class is `class`, for the two kinds a capture writes.
fn device_kind(class: &str) -> Option<&'static str> {
    match class.trim().get(..4) {
        Some("0x02") => Some("nic"),
        Some("0x03") => Some("gpu"),
        _ => None,
    }
}

fn devices(out: &mut String, files: &BTreeMap<String, String>, port_names: bool) {
    let root = "/sys/bus/pci/devices/";
    let mut lines = Vec::new();
    for (path, class) in files.range(root.to_owned()..) {
        let Some(rest) = path.strip_prefix(root) else { break };
        let Some((pci, "class")) = rest.split_once('/') else { continue };
        let Some(kind) = device_kind(class) else { continue };
        let base = format!("{root}{pci}");
        let hex = |f: &str| files.get(&format!("{base}/{f}")).and_then(|t| u16::from_str_radix(t.trim().trim_start_matches("0x"), 16).ok());
        let mut e = vec![format!("pci: {}", quoted(pci))];
        if let (Some(v), Some(d)) = (hex("vendor"), hex("device")) {
            e.push(format!("pci_id: {{ vendor: {v}, device: {d} }}"));
        }
        if let Some(n) = files.get(&format!("{base}/numa_node")).and_then(|t| t.trim().parse::<u32>().ok()) {
            e.push(format!("numa: {n}"));
        }
        if let Some(d) = files.get(&format!("{base}/driver")) {
            e.push(format!("driver: {}", quoted(d)));
        }
        if let Some(ports) = files.get(&format!("{base}/net")).filter(|_| port_names) {
            let names: Vec<String> = ports.split_whitespace().map(|p| format!("{{ name: {} }}", quoted(p))).collect();
            e.push(format!("ports: [{}]", names.join(", ")));
        }
        lines.push(format!("- {kind}: {{ {} }}", e.join(", ")));
    }
    if !lines.is_empty() {
        let _ = writeln!(out, "    devices:");
        for l in lines {
            let _ = writeln!(out, "      {l}");
        }
    }
}
