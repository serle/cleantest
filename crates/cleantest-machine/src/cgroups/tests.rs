//! Tests of the visible cgroup tree and the effective cpuset.

use super::{Cgroups, MemoryFile};
use crate::{
    numa::CpuList,
    rlimits::Limit,
    spec::{CgroupLimits, CgroupSpec},
};

#[test]
fn the_tree_runs_from_the_root_to_the_sut() {
    let c = Cgroups::new(&CgroupSpec::default());
    let dirs = c.dirs();
    assert_eq!(dirs.iter().map(|d| d.visible.as_str()).collect::<Vec<_>>(), ["", "/test.slice", "/test.slice/cleantest"]);
    assert!(dirs[0].limits.is_none(), "the root has no limit files");
    assert_eq!(dirs[1].limits.as_ref().map(|l| l.memory_max), Some(Limit::Infinity));
    assert!(dirs[2].own);
    assert_eq!(c.self_path(), "/test.slice/cleantest");
}

#[test]
fn a_namespace_root_shows_slash_and_keeps_its_limits() {
    let spec = CgroupSpec {
        namespace_root: true,
        memory_max: Limit::Value(1 << 30),
        ..CgroupSpec::default()
    };
    let c = Cgroups::new(&spec);
    assert_eq!(c.self_path(), "/");
    let dirs = c.dirs();
    assert_eq!(dirs.len(), 1);
    assert_eq!(dirs[0].limits.as_ref().map(|l| l.memory_max), Some(Limit::Value(1 << 30)));
}

#[test]
fn the_effective_cpuset_narrows_down_the_tree() {
    let mut spec = CgroupSpec {
        cpuset: Some(CpuList::range(2, 9)),
        ..CgroupSpec::default()
    };
    spec.ancestors.insert(
        "/test.slice".into(),
        CgroupLimits {
            cpuset: Some(CpuList::range(0, 5)),
            ..CgroupLimits::default()
        },
    );
    let c = Cgroups::new(&spec);
    let online = CpuList::range(0, 15);
    assert_eq!(c.effective_cpus("", &online).map(|l| l.to_string()), Some("0-15".into()));
    assert_eq!(c.effective_cpus("/test.slice", &online).map(|l| l.to_string()), Some("0-5".into()));
    assert_eq!(c.own_effective_cpus(&online).to_string(), "2-5");
    assert_eq!(c.effective_cpus("/nowhere", &online), None);
}

#[test]
fn a_reset_restores_the_declared_limits() {
    let mut c = Cgroups::new(&CgroupSpec::default());
    c.set_memory(MemoryFile::Max, Limit::Value(4096));
    c.set_memory(MemoryFile::High, Limit::Value(8192));
    assert_eq!((c.own().memory_max, c.own().memory_high), (Limit::Value(4096), Limit::Value(8192)));
    c.reset();
    assert_eq!(c.own().memory_max, Limit::Infinity);
}
