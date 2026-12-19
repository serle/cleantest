//! Property tests of the projections: meminfo's huge page lines parse back to the pool view, and
//! every door shows the same pool.

use proptest::prelude::*;

use super::ProcessView;
use crate::{
    capture::meminfo_value,
    machine::Machine,
    pools::{ObjectKey, PoolView},
    spec::{MachineSpec, NodeSpec, PageSize, PoolSpec},
};

const S: PageSize = PageSize::MIB2;

fn read(m: &Machine, path: &str) -> String {
    m.project(path, &ProcessView::default()).and_then(|p| p.text().map(str::to_owned)).unwrap_or_default()
}

fn number(text: &str) -> Option<u64> {
    text.trim_end().parse().ok()
}

fn parse_meminfo(text: &str) -> Option<PoolView> {
    Some(PoolView {
        nr: meminfo_value(text, "HugePages_Total")?,
        free: meminfo_value(text, "HugePages_Free")?,
        rsvd: meminfo_value(text, "HugePages_Rsvd")?,
        surplus: meminfo_value(text, "HugePages_Surp")?,
    })
}

proptest! {
    #[test]
    fn meminfo_huge_page_lines_parse_back_to_the_pool(nr0 in 0u64..2000, nr1 in 0u64..2000, used in 0u64..100, reserve in 0u64..3000, touch in 0u64..3000) {
        let mut spec = MachineSpec::default();
        spec.numa.push(NodeSpec { cpus: "4-7".parse().expect("a list"), ..NodeSpec::default() });
        spec.numa[0].hugepages.insert(S, PoolSpec { nr: nr0.max(used), allocatable: None, used });
        spec.numa[1].hugepages.insert(S, PoolSpec { nr: nr1, allocatable: None, used: 0 });
        let mut m = Machine::new(spec).expect("valid");
        let key = ObjectKey { dev: 30, ino: 1 };
        m.pools_mut().create_object(key, S, None, false).expect("created");
        let _ = m.pools_mut().reserve(key, reserve);
        let _ = m.pools_mut().touch(key, 0..touch);
        let view = m.pool(S, None).expect("the pool");
        prop_assert_eq!(parse_meminfo(&read(&m, "/proc/meminfo")), Some(view));
        let dir = "/sys/kernel/mm/hugepages/hugepages-2048kB";
        prop_assert_eq!(number(&read(&m, &format!("{dir}/nr_hugepages"))), Some(view.nr));
        prop_assert_eq!(number(&read(&m, &format!("{dir}/free_hugepages"))), Some(view.free));
        prop_assert_eq!(number(&read(&m, &format!("{dir}/resv_hugepages"))), Some(view.rsvd));
        let node_free: u64 = (0..2).filter_map(|n| number(&read(&m, &format!("/sys/devices/system/node/node{n}/hugepages/hugepages-2048kB/free_hugepages")))).sum();
        prop_assert_eq!(node_free, view.free);
        let node_total: u64 = (0..2).filter_map(|n| meminfo_value(&read(&m, &format!("/sys/devices/system/node/node{n}/meminfo")), "HugePages_Total")).sum();
        prop_assert_eq!(node_total, view.nr);
    }
}
