//! Tests of the per-object accounting, each against numbers worked by hand.

use super::{ObjectKey, PoolView, Pools, Slot, UNACCOUNTED_PAGES, invariants::PoolInvariant};
use crate::{
    errno::Errno,
    spec::{MachineSpec, NodeSpec, PageSize, PoolSpec},
};

const S: PageSize = PageSize::MIB2;
const A: ObjectKey = ObjectKey { dev: 30, ino: 1 };
const B: ObjectKey = ObjectKey { dev: 30, ino: 2 };

fn pools_of(nr: u64, used: u64) -> Pools {
    let mut spec = MachineSpec::default();
    spec.numa[0].hugepages.insert(S, PoolSpec { nr, allocatable: Some(nr * 4), used });
    Pools::new(&spec, S)
}

fn view(p: &Pools) -> PoolView {
    p.pool(S, None).expect("the 2 MiB pool")
}

#[test]
fn a_reserving_mmap_shows_rsvd_and_keeps_free() {
    let mut p = pools_of(10, 0);
    p.create_object(A, S, None, false).expect("created");
    assert_eq!(p.reserve(A, 8), Ok(8));
    assert_eq!(
        view(&p),
        PoolView {
            nr: 10,
            free: 10,
            rsvd: 8,
            surplus: 0
        }
    );
    assert_eq!(p.available(S, None), Some(2));
}

#[test]
fn a_reservation_past_available_is_enomem() {
    let mut p = pools_of(10, 5);
    p.create_object(A, S, None, false).expect("created");
    assert_eq!(p.reserve(A, 8), Err(Errno::ENOMEM));
    assert_eq!(view(&p), PoolView { nr: 10, free: 5, rsvd: 0, surplus: 0 });
}

#[test]
fn a_second_mapper_reserves_nothing() {
    let mut p = pools_of(10, 0);
    p.create_object(A, S, None, true).expect("created");
    assert_eq!(p.reserve(A, 4), Ok(4));
    assert_eq!(p.reserve(A, 4), Ok(0));
    assert_eq!(view(&p).rsvd, 4);
    assert_eq!(p.reserve(A, 6), Ok(2), "a longer mapping reserves only the rest");
}

#[test]
fn touches_move_pages_from_rsvd_to_used() {
    let mut p = pools_of(10, 0);
    p.create_object(A, S, None, false).expect("created");
    p.reserve(A, 8).expect("reserved");
    assert_eq!(p.touch(A, 0..3), Ok(3));
    assert_eq!(view(&p), PoolView { nr: 10, free: 7, rsvd: 5, surplus: 0 });
    assert_eq!(p.available(S, None), Some(2));
}

#[test]
fn noreserve_grants_draw_from_available_in_mmap_order() {
    let mut p = pools_of(5, 0);
    p.create_object(A, S, None, false).expect("created");
    p.create_object(B, S, None, false).expect("created");
    assert_eq!(p.grant_noreserve(A, 8), Ok(5));
    assert_eq!(p.grant_noreserve(B, 8), Ok(0));
    assert_eq!(view(&p), PoolView { nr: 5, free: 5, rsvd: 0, surplus: 0 }, "a grant shows nothing until touched");
    assert_eq!(p.touch(A, 0..5), Ok(5));
    assert_eq!(view(&p).free, 0);
    assert_eq!(p.touch(B, 0..1), Err(Errno::EFAULT), "past the grant is a SIGBUS");
}

#[test]
fn fallocate_takes_pages_and_reserves_none() {
    let mut p = pools_of(4, 0);
    p.create_object(A, S, None, true).expect("created");
    assert_eq!(p.fallocate(A, 0, 3), Ok(3));
    assert_eq!(view(&p), PoolView { nr: 4, free: 1, rsvd: 0, surplus: 0 });
    assert_eq!(p.fallocate(A, 2, 2), Ok(1), "an allocated window is not taken twice");
    assert_eq!(p.fallocate(A, 4, 1), Err(Errno::ENOSPC));
    assert_eq!(p.touch(A, [0]), Ok(4), "fallocated windows stay counted through a touch");
}

#[test]
fn a_punch_returns_pages_and_ends_their_reservation() {
    let mut p = pools_of(10, 0);
    p.create_object(A, S, None, true).expect("created");
    p.reserve(A, 8).expect("reserved");
    p.touch(A, 0..5).expect("touched");
    assert_eq!(view(&p), PoolView { nr: 10, free: 5, rsvd: 3, surplus: 0 });
    assert_eq!(p.punch(A, 0, 2), Ok(2));
    assert_eq!(view(&p), PoolView { nr: 10, free: 7, rsvd: 3, surplus: 0 });
    assert_eq!(p.available(S, None), Some(4));
}

#[test]
fn pages_return_when_the_last_holder_leaves_an_unnamed_object() {
    let mut p = pools_of(10, 0);
    p.create_object(A, S, None, false).expect("created");
    p.hold(A, Slot(1)).expect("held");
    p.hold(A, Slot(2)).expect("held");
    p.reserve(A, 4).expect("reserved");
    p.touch(A, 0..4).expect("touched");
    assert_eq!(p.release(A, Slot(1)), Ok(false));
    assert_eq!(view(&p).free, 6, "a still-held object keeps its pages");
    assert_eq!(p.release(A, Slot(2)), Ok(true));
    assert_eq!(view(&p).free, 10);
    assert_eq!(p.object(A), None);
}

#[test]
fn a_named_object_outlives_its_holders_until_unlinked() {
    let mut p = pools_of(10, 0);
    p.create_object(A, S, None, true).expect("created");
    p.hold(A, Slot(1)).expect("held");
    p.fallocate(A, 0, 2).expect("allocated");
    assert_eq!(p.release(A, Slot(1)), Ok(false));
    assert_eq!(view(&p).free, 8);
    assert_eq!(p.unname(A), Ok(true));
    assert_eq!(view(&p).free, 10);
}

#[test]
fn a_death_releases_only_what_the_slot_alone_held() {
    let mut p = pools_of(10, 0);
    p.create_object(A, S, None, false).expect("created");
    p.create_object(B, S, None, false).expect("created");
    p.hold(A, Slot(3)).expect("held");
    p.hold(B, Slot(3)).expect("held");
    p.hold(B, Slot(4)).expect("held");
    p.fallocate(A, 0, 1).expect("allocated");
    p.fallocate(B, 0, 1).expect("allocated");
    assert_eq!(p.release_slot(Slot(3)), vec![A]);
    assert_eq!(view(&p).free, 9);
    assert_eq!(p.object(B).map(|o| o.holders), Some(1));
}

#[test]
fn used_pages_count_as_touched_from_the_start() {
    let p = pools_of(10, 3);
    assert_eq!(view(&p), PoolView { nr: 10, free: 7, rsvd: 0, surplus: 0 });
    assert_eq!(p.available(S, None), Some(7));
}

#[test]
fn bad_calls_are_refused() {
    let mut p = pools_of(10, 0);
    assert_eq!(p.create_object(A, PageSize::GIB1, None, false), Err(Errno::EINVAL));
    assert_eq!(p.create_object(A, S, Some(1), false), Err(Errno::EINVAL));
    p.create_object(A, S, None, false).expect("created");
    assert_eq!(p.create_object(A, S, None, false), Err(Errno::EEXIST));
    assert_eq!(p.reserve(B, 1), Err(Errno::ENOENT));
    assert_eq!(p.hold(B, Slot(0)), Err(Errno::ENOENT));
}

#[test]
fn an_unaccounted_machine_counts_nothing() {
    let mut p = Pools::new(&MachineSpec::default(), S);
    assert!(!p.is_accounted());
    assert_eq!(p.sizes().collect::<Vec<_>>(), [PageSize::MIB2, PageSize::GIB1]);
    p.create_object(A, S, None, false).expect("always succeeds");
    assert_eq!(p.reserve(A, 1 << 40), Ok(1 << 40));
    assert_eq!(p.touch(A, 0..10), Ok(0));
    assert_eq!(
        view(&p),
        PoolView {
            nr: UNACCOUNTED_PAGES,
            free: UNACCOUNTED_PAGES,
            rsvd: 0,
            surplus: 0
        }
    );
    assert_eq!(p.set_nr(S, None, 5), Some(UNACCOUNTED_PAGES));
}

#[test]
fn nr_writes_succeed_partially_up_to_allocatable() {
    let mut spec = MachineSpec::default();
    spec.numa[0].hugepages.insert(
        S,
        PoolSpec {
            nr: 0,
            allocatable: Some(128),
            used: 0,
        },
    );
    let mut p = Pools::new(&spec, S);
    assert_eq!(p.set_nr(S, None, 512), Some(128));
    assert_eq!(p.set_nr(S, None, 64), Some(64));
}

#[test]
fn nr_writes_never_shrink_below_the_pages_in_use() {
    let mut p = pools_of(10, 2);
    p.create_object(A, S, None, false).expect("created");
    p.reserve(A, 3).expect("reserved");
    assert_eq!(p.set_nr(S, None, 0), Some(5));
    assert_eq!(view(&p), PoolView { nr: 5, free: 3, rsvd: 3, surplus: 0 });
}

#[test]
fn global_nr_writes_spread_over_nodes_and_node_writes_stay_local() {
    let mut spec = MachineSpec::default();
    spec.numa.push(NodeSpec {
        cpus: "4-7".parse().expect("a list"),
        ..NodeSpec::default()
    });
    spec.numa[0].hugepages.insert(S, PoolSpec { nr: 0, allocatable: Some(3), used: 0 });
    spec.numa[1].hugepages.insert(
        S,
        PoolSpec {
            nr: 0,
            allocatable: Some(100),
            used: 0,
        },
    );
    let mut p = Pools::new(&spec, S);
    assert_eq!(p.set_nr(S, None, 10), Some(10));
    assert_eq!(p.pool(S, Some(0)).map(|v| v.nr), Some(3));
    assert_eq!(p.pool(S, Some(1)).map(|v| v.nr), Some(7));
    assert_eq!(p.set_nr(S, Some(1), 1), Some(1));
    assert_eq!(p.pool(S, None).map(|v| v.nr), Some(4));
}

#[test]
fn an_unbound_object_draws_from_the_node_with_most_available() {
    let mut spec = MachineSpec::default();
    spec.numa.push(NodeSpec {
        cpus: "4-7".parse().expect("a list"),
        ..NodeSpec::default()
    });
    spec.numa[0].hugepages.insert(S, PoolSpec { nr: 2, allocatable: None, used: 0 });
    spec.numa[1].hugepages.insert(S, PoolSpec { nr: 6, allocatable: None, used: 0 });
    let mut p = Pools::new(&spec, S);
    p.create_object(A, S, None, false).expect("created");
    p.reserve(A, 4).expect("reserved");
    assert_eq!(p.object(A).and_then(|o| o.node), Some(1));
    p.create_object(B, S, Some(0), false).expect("created");
    assert_eq!(p.reserve(B, 3), Err(Errno::ENOMEM), "a bound object draws from its node alone");
}

#[test]
fn a_reset_returns_the_declared_state() {
    let mut p = pools_of(10, 1);
    p.create_object(A, S, None, true).expect("created");
    p.fallocate(A, 0, 4).expect("allocated");
    p.set_nr(S, None, 20);
    p.reset();
    assert_eq!(view(&p), PoolView { nr: 10, free: 9, rsvd: 0, surplus: 0 });
    assert_eq!(p.objects().count(), 0);
}

#[test]
fn verify_names_a_pool_that_gave_out_more_than_it_holds() {
    let mut p = pools_of(10, 0);
    assert_eq!(p.verify(), Ok(()));
    if let Some(pool) = p.pools.get_mut(&(S, 0)) {
        pool.used = 11;
    }
    assert_eq!(p.verify(), Err(PoolInvariant::Overdrawn { size: S, node: 0, drawn: 11, nr: 10 }));
}
