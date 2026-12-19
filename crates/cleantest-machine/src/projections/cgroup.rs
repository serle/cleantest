//! `/sys/fs/cgroup`: the SUT's cgroup, each ancestor as a directory, and the root without limits.

use super::Projection;
use crate::{
    cgroups::CgroupDir,
    machine::Machine,
    numa::CpuList,
    rlimits::Limit,
    spec::{HugetlbLimit, PageSize},
};

const CONTROLLERS: &str = "cpuset cpu io memory hugetlb pids rdma misc\n";

/// Projects `rest`, the path below `/sys/fs/cgroup` (`""` or `/…`).
pub(super) fn project(m: &Machine, rest: &str) -> Option<Projection> {
    let dirs = m.cgroups().dirs();
    if let Some(i) = dirs.iter().position(|d| d.visible == rest) {
        let mut entries = files(m, &dirs[i]);
        if let Some(child) = dirs.get(i + 1) {
            entries.push(child.visible.rsplit('/').next().unwrap_or_default().to_owned());
        }
        return Some(Projection::dir(entries));
    }
    let (parent, file) = rest.rsplit_once('/')?;
    let dir = dirs.iter().find(|d| d.visible == parent)?;
    if !files(m, dir).iter().any(|f| f == file) {
        return None;
    }
    Some(Projection::proc(file_text(m, dir, file)?))
}

fn files(m: &Machine, dir: &CgroupDir) -> Vec<String> {
    let mut f: Vec<String> = ["cgroup.controllers", "cgroup.subtree_control", "cpuset.cpus.effective", "cpuset.mems.effective", "memory.stat"]
        .map(String::from)
        .to_vec();
    if dir.limits.is_some() {
        f.extend(["cpuset.cpus", "memory.current", "memory.events", "memory.high", "memory.max"].map(String::from));
        for size in m.pools().sizes() {
            let name = size.cgroup_name();
            f.extend(["max", "current", "rsvd.max", "rsvd.current", "events"].map(|k| format!("hugetlb.{name}.{k}")));
        }
    }
    f
}

fn limit(l: Limit) -> String {
    match l {
        Limit::Value(v) => format!("{v}\n"),
        Limit::Infinity => "max\n".to_owned(),
    }
}

fn file_text(m: &Machine, dir: &CgroupDir, file: &str) -> Option<String> {
    let nodes = m.nodes().len();
    let text = match file {
        "cgroup.controllers" | "cgroup.subtree_control" => CONTROLLERS.to_owned(),
        "cpuset.cpus.effective" => format!("{}\n", m.cgroups().effective_cpus(&dir.visible, m.online_cpus()).unwrap_or_default()),
        "cpuset.mems.effective" => format!("{}\n", (0..u32::try_from(nodes).unwrap_or(1)).collect::<CpuList>()),
        "memory.stat" => "anon 0\nfile 0\nkernel 0\nshmem 0\n".to_owned(),
        _ => {
            let l = dir.limits.as_ref()?;
            match file {
                "cpuset.cpus" => format!("{}\n", l.cpuset.clone().unwrap_or_default()),
                "memory.current" => "0\n".to_owned(),
                "memory.max" => limit(l.memory_max),
                "memory.high" => limit(l.memory_high),
                "memory.events" => {
                    let e = if dir.own { *m.events() } else { Default::default() };
                    format!(
                        "low 0\nhigh {}\nmax {}\noom {}\noom_kill {}\noom_group_kill 0\nsock_throttled 0\n",
                        e.memory_high, e.memory_max, e.oom, e.oom_kill
                    )
                }
                _ => hugetlb_file(m, dir, file)?,
            }
        }
    };
    Some(text)
}

fn hugetlb_file(m: &Machine, dir: &CgroupDir, file: &str) -> Option<String> {
    let rest = file.strip_prefix("hugetlb.")?;
    let size = m.pools().sizes().find(|s| rest.strip_prefix(&s.cgroup_name()).is_some_and(|r| r.starts_with('.')))?;
    let key = &rest[size.cgroup_name().len() + 1..];
    let l = dir.limits.as_ref()?.hugetlb.get(&size).copied().unwrap_or_default();
    let (touched, reserved) = charges(m, size);
    Some(match key {
        "max" => limit(l.max),
        "rsvd.max" => limit(l.rsvd_max),
        "current" => format!("{}\n", current(&l, touched)),
        "rsvd.current" => format!("{}\n", l.rsvd_current.saturating_add(reserved)),
        "events" => "max 0\n".to_owned(),
        _ => return None,
    })
}

fn current(l: &HugetlbLimit, touched: u64) -> u64 {
    l.current.saturating_add(touched)
}

/// Returns the bytes of `size` pages touched and reserved by every accounted object, which all
/// charge the SUT's cgroup and so every ancestor too.
fn charges(m: &Machine, size: PageSize) -> (u64, u64) {
    let pools = m.pools();
    pools.objects().filter_map(|k| pools.object(k)).filter(|o| o.page_size == size).fold((0u64, 0u64), |(t, r), o| {
        (t.saturating_add(o.touched.saturating_mul(size.bytes())), r.saturating_add(o.reserved.saturating_mul(size.bytes())))
    })
}
