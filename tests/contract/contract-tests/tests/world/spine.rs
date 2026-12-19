//! The world's spine: one value per test, its journal, its cache of process facts (`cached`),
//! and the resources a SUT keeps on purpose (`Leak`).

use std::{
    sync::{
        Barrier,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::Duration,
};

use cleantest_contract::SimWorld;
use worldports::{Leak, OpenOptions, PageSize, ShmRegion, Timestamp, WorldCell, prelude::*};
use worldports_host::Host;

use crate::support::{caught, expect};

static BOOT_TAG: WorldCell<String> = WorldCell::new();
static TABLE: WorldCell<usize> = WorldCell::new();
static CELL: WorldCell<String> = WorldCell::new();

/// devlib's shape: the table's `init` opens the bind cell, another static, through the world.
/// A thread that arrives while another makes the table waits for it (`cached_by`); a plain
/// look would answer nothing yet.
fn table<W: World>(w: &W, runs: &AtomicU32) -> usize {
    *w.cached_by(&TABLE, Timestamp::MAX, || {
        runs.fetch_add(1, Ordering::Relaxed);
        w.cached(&CELL, || "bound".to_owned()).expect("only the table's maker opens it").len()
    })
    .expect("made before the deadline")
}

#[test]
fn a_cached_fact_is_one_per_world_and_one_per_process_on_system() {
    let (a, b) = (SimWorld::new(), SimWorld::new());
    let n = AtomicU32::new(0);
    expect(&a.cached(&BOOT_TAG, || "a".to_owned()).expect("made").as_str()).eq("a");
    expect(&b.cached(&BOOT_TAG, || "b".to_owned()).expect("made").as_str()).eq("b");
    expect(&a.cached(&BOOT_TAG, || "again".to_owned()).expect("made").as_str()).eq("a");
    // A nested call for another static does not deadlock, and each `init` runs once per world,
    // however many threads race for it.
    thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| table(&a, &n));
        }
    });
    expect(&table(&a, &n)).eq(5);
    expect(&n.load(Ordering::Relaxed)).eq(1);
    expect(&table(&b, &n)).eq(5);
    expect(&n.load(Ordering::Relaxed)).eq(2);
    expect(&Host.cached(&BOOT_TAG, || "system".to_owned()).expect("made").as_str()).eq("system");
    expect(&Host.cached(&BOOT_TAG, || "again".to_owned()).expect("made").as_str()).eq("system");
}

/// `w`'s journal lines of futex call `call`.
fn futex_lines(w: &SimWorld, call: &str) -> usize {
    w.journal().lines().iter().filter(|l| l.starts_with(&format!("os.{call}"))).count()
}

/// A value no thread waited for is published without a wake: the world's futex is not called,
/// so the journal of a test that only reads its cells has no `futex_wake` line.
#[test]
fn a_cached_value_no_thread_waits_for_wakes_nobody() {
    static LOT: WorldCell<u32> = WorldCell::new();
    static MULTIPLIER: WorldCell<u32> = WorldCell::new();
    let w = SimWorld::new();
    expect(w.cached(&LOT, || 100).expect("made")).eq(100);
    expect(w.cached(&LOT, || 1).expect("made")).eq(100);
    expect(w.install(&MULTIPLIER, 50)).eq(50);
    expect(&futex_lines(&w, "futex_wake")).eq(0);
}

/// While one thread makes a value, a look from another answers nothing yet, and a look with a
/// deadline waits on the world's futex and is woken with the value: one wake, made only
/// because a thread was waiting.
#[test]
#[cfg_attr(miri, ignore = "real futex waits")]
fn a_look_while_another_thread_makes_the_value_answers_nothing_and_a_wait_is_woken() {
    static STRIKE: WorldCell<u32> = WorldCell::new();
    let w = SimWorld::new();
    let (making, made) = (Barrier::new(2), Barrier::new(2));
    thread::scope(|s| {
        let maker = s.spawn(|| {
            *w.cached(&STRIKE, || {
                making.wait();
                made.wait();
                4_800
            })
            .expect("the maker's own look")
        });
        making.wait();
        expect(&w.cached(&STRIKE, || 1).copied()).eq(None);
        let waiter = s.spawn(|| w.cached_by(&STRIKE, Timestamp::MAX, || 2).copied());
        // Real time for the waiter to reach its wait; one that has not yet finds the value
        // made, which the last line allows for.
        thread::sleep(Duration::from_millis(100));
        made.wait();
        expect(&maker.join().expect("the maker")).eq(4_800);
        expect(&waiter.join().expect("the waiter")).eq(Some(4_800));
    });
    expect(&w.cached(&STRIKE, || 3).copied()).eq(Some(4_800));
    // A wake is made exactly when a thread waited.
    expect(&futex_lines(&w, "futex_wake")).eq(futex_lines(&w, "futex_wait_by"));
}

/// A SUT's block that keeps its region for the rest of the process when dropped: its `Drop` has no
/// world in scope.
struct Owner<R: ShmRegion> {
    region: Option<R>,
}
impl<R: ShmRegion> Drop for Owner<R> {
    fn drop(&mut self) {
        if let Some(r) = self.region.take() {
            r.leak();
        }
    }
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn a_region_kept_on_purpose_is_journaled_and_no_leak() {
    let w = SimWorld::new();
    let owner = Owner {
        region: Some(w.shm().create("orders", 4096, PageSize::Base).expect("a region")),
    };
    drop(owner);
    expect(&w.journal().lines().join("\n")).contains_substring("shm.leak region orders @0s");
    drop(w);
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn a_region_dropped_unkept_after_the_end_is_still_a_leak() {
    let mut kept = None;
    let end = caught(|| {
        let w = SimWorld::new();
        kept = Some(w.shm().create("orders", 4096, PageSize::Base).expect("a region"));
        drop(w);
    });
    expect(&end).contains_substring("region `orders` is still mapped when its world ends (a leak)");
    drop(kept);
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn a_file_and_a_directory_kept_on_purpose_are_journaled() {
    let w = SimWorld::new();
    w.fs().create_dir_all("/var/lib/desk").expect("a directory");
    w.fs().write("/var/lib/desk/state", "1").expect("a file");
    let f = w.fs().open("/var/lib/desk/state", OpenOptions::new().read(true)).expect("a file");
    f.leak();
    let d = w.fs().open_dir("/var/lib/desk").expect("a directory");
    d.leak();
    expect(&w.journal().lines().join("\n")).contains_substring("fs.leak file /var/lib/desk/state @0s");
    expect(&w.journal().lines().join("\n")).contains_substring("fs.leak dir /var/lib/desk @0s");
}
