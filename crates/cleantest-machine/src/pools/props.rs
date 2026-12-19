//! Property tests of the accounting over any sequence of operations: `Conserved`, no underflow,
//! `PagesReturn` (the properties the host block's model checks), and a second mapper reserving nothing.

use proptest::prelude::*;

use super::{ObjectKey, Pools, Slot, record::Record};
use crate::{
    errno::Errno,
    spec::{MachineSpec, NodeSpec, PageSize, PoolSpec},
};

const S: PageSize = PageSize::MIB2;

#[derive(Debug, Clone)]
enum Op {
    Create { obj: u64, node: Option<u32>, named: bool },
    Reserve { obj: u64, pages: u64 },
    Grant { obj: u64, pages: u64 },
    Touch { obj: u64, first: u64, count: u64 },
    Fallocate { obj: u64, first: u64, pages: u64 },
    Punch { obj: u64, first: u64, pages: u64 },
    Hold { obj: u64, slot: u8 },
    Release { obj: u64, slot: u8 },
    Unname { obj: u64 },
    Death { slot: u8 },
    SetNr { node: Option<u32>, nr: u64 },
}

fn op() -> impl Strategy<Value = Op> {
    let obj = 0u64..4;
    let node = prop::option::of(0u32..2);
    prop_oneof![
        (obj.clone(), node.clone(), any::<bool>()).prop_map(|(obj, node, named)| Op::Create { obj, node, named }),
        (obj.clone(), 0u64..12).prop_map(|(obj, pages)| Op::Reserve { obj, pages }),
        (obj.clone(), 0u64..12).prop_map(|(obj, pages)| Op::Grant { obj, pages }),
        (obj.clone(), 0u64..8, 0u64..10).prop_map(|(obj, first, count)| Op::Touch { obj, first, count }),
        (obj.clone(), 0u64..8, 0u64..6).prop_map(|(obj, first, pages)| Op::Fallocate { obj, first, pages }),
        (obj.clone(), 0u64..8, 0u64..6).prop_map(|(obj, first, pages)| Op::Punch { obj, first, pages }),
        (obj.clone(), 0u8..3).prop_map(|(obj, slot)| Op::Hold { obj, slot }),
        (obj.clone(), 0u8..3).prop_map(|(obj, slot)| Op::Release { obj, slot }),
        obj.prop_map(|obj| Op::Unname { obj }),
        (0u8..3).prop_map(|slot| Op::Death { slot }),
        (node, 0u64..30).prop_map(|(node, nr)| Op::SetNr { node, nr }),
    ]
}

fn key(obj: u64) -> ObjectKey {
    ObjectKey { dev: 30, ino: obj }
}

fn two_nodes(nr0: u64, used0: u64, nr1: u64) -> Pools {
    let mut spec = MachineSpec::default();
    spec.numa.push(NodeSpec {
        cpus: "4-7".parse().expect("a list"),
        ..NodeSpec::default()
    });
    spec.numa[0].hugepages.insert(
        S,
        PoolSpec {
            nr: nr0,
            allocatable: Some(40),
            used: used0,
        },
    );
    spec.numa[1].hugepages.insert(
        S,
        PoolSpec {
            nr: nr1,
            allocatable: Some(40),
            used: 0,
        },
    );
    Pools::new(&spec, S)
}

fn apply(p: &mut Pools, op: &Op) {
    // Refusals are part of the behaviour under test; the invariants must hold after them too.
    let _ = match *op {
        Op::Create { obj, node, named } => p.create_object(key(obj), S, node, named).map(|()| 0),
        Op::Reserve { obj, pages } => p.reserve(key(obj), pages),
        Op::Grant { obj, pages } => p.grant_noreserve(key(obj), pages),
        Op::Touch { obj, first, count } => p.touch(key(obj), first..first + count),
        Op::Fallocate { obj, first, pages } => p.fallocate(key(obj), first, pages),
        Op::Punch { obj, first, pages } => p.punch(key(obj), first, pages),
        Op::Hold { obj, slot } => p.hold(key(obj), Slot(slot)).map(|()| 0),
        Op::Release { obj, slot } => p.release(key(obj), Slot(slot)).map(u64::from),
        Op::Unname { obj } => p.unname(key(obj)).map(u64::from),
        Op::Death { slot } => Ok(u64::try_from(p.release_slot(Slot(slot)).len()).unwrap_or(0)),
        Op::SetNr { node, nr } => Ok(p.set_nr(S, node, nr).unwrap_or(0)),
    };
}

proptest! {
    #[test]
    fn every_sequence_conserves_pages(nr0 in 0u64..20, used in 0u64..5, nr1 in 0u64..20, ops in prop::collection::vec(op(), 0..60)) {
        let mut p = two_nodes(nr0.max(used), used, nr1);
        prop_assert_eq!(p.verify(), Ok(()));
        for op in &ops {
            apply(&mut p, op);
            prop_assert_eq!(p.verify(), Ok(()), "after {:?}", op);
        }
    }

    #[test]
    fn pages_return_when_every_holder_leaves_and_every_name_goes(nr0 in 0u64..20, nr1 in 0u64..20, ops in prop::collection::vec(op(), 0..60)) {
        let mut p = two_nodes(nr0, 0, nr1);
        for op in &ops {
            apply(&mut p, op);
        }
        for slot in 0..3 {
            p.release_slot(Slot(slot));
        }
        for obj in 0..4 {
            let _ = p.unname(key(obj));
        }
        prop_assert_eq!(p.objects().count(), 0);
        let v = p.pool(S, None).expect("the pool");
        prop_assert_eq!((v.free, v.rsvd), (v.nr, 0));
        prop_assert_eq!(p.available(S, None), Some(v.nr));
    }

    #[test]
    fn two_mappers_of_one_object_reserve_once(nr in 1u64..40, pages in 0u64..40) {
        let mut p = two_nodes(nr, 0, 0);
        p.create_object(key(0), S, Some(0), true).expect("created");
        let first = p.reserve(key(0), pages);
        let rsvd = p.pool(S, None).expect("the pool").rsvd;
        prop_assert_eq!(p.reserve(key(0), pages), first.map(|_| 0).or(Err(Errno::ENOMEM)));
        prop_assert_eq!(p.pool(S, None).expect("the pool").rsvd, rsvd);
    }
}

#[test]
fn a_record_never_draws_less_than_it_touched() {
    assert_eq!(Record::charge_with(2, 3, 9), 9);
    assert_eq!(Record::charge_with(8, 0, 3), 8);
}
