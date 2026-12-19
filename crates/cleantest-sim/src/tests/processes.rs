//! Two worlds on one machine: what they share, what is each one's own, and whose a thread is.

use core::time::Duration;
use std::{
    collections::BTreeSet,
    format,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    string::{String, ToString},
    thread,
    vec::Vec,
};

use worldports::{Fs as _, MapFlags, Os as _, Prot, Random as _, Rlimit, RlimitResource, Threads as _, Timestamp, World as _, WorldCell};

use crate::{
    RunnerWorld as _, SimClock, SimWorld, TestId, WorldDecl, machine_seed,
    scheduled::{RunEnded, RunSettings},
};

fn world() -> SimWorld {
    SimWorld::build(WorldDecl::default(), SimClock::at_zero(), TestId::new("processes", None)).expect("a world")
}

fn draw(w: &SimWorld) -> [u8; 8] {
    let mut drawn = [0; 8];
    w.random().fill(&mut drawn).expect("a draw");
    drawn
}

fn panic_of(f: impl FnOnce()) -> String {
    let payload = catch_unwind(AssertUnwindSafe(f)).expect_err("it was let through");
    payload.downcast_ref::<String>().expect("a message").clone()
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn two_processes_share_the_files_and_the_clock_of_their_machine() {
    let desk = world();
    let writer = desk.beside("writer").expect("a second process");
    for path in ["/quote", "/dev/shm/quote"] {
        writer.fs().write(Path::new(path), "4800").expect("written");
        assert_eq!(desk.fs().read_to_string(Path::new(path)).expect("read"), "4800");
    }
    desk.clock().advance(Duration::from_secs(3));
    assert_eq!(writer.clock().now(), desk.clock().now());
    let lines = desk.journal().lines();
    assert!(lines.iter().any(|l| l.starts_with("writer.fs.write")), "{lines:?}");
    assert!(lines.iter().any(|l| l.starts_with("fs.read")), "{lines:?}");
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_process_has_its_own_pid_limits_and_cached_values() {
    static PRICE: WorldCell<u32> = WorldCell::new();
    let desk = world();
    let writer = desk.beside("writer").expect("a second process");
    let third = desk.beside("third").expect("a third process");
    let worlds = [&desk, &writer, &third];
    let pids: BTreeSet<i32> = worlds.iter().map(|w| w.os().getpid().as_raw()).collect();
    let tids: BTreeSet<i32> = worlds.iter().map(|w| w.os().gettid().as_raw()).collect();
    assert_eq!((pids.len(), tids.len()), (3, 3), "{pids:?} {tids:?}");

    let before = desk.os().getrlimit(RlimitResource::Nofile).expect("read");
    writer.os().setrlimit(RlimitResource::Nofile, Rlimit { soft: Some(64), hard: before.hard }).expect("set");
    assert_eq!(writer.os().getrlimit(RlimitResource::Nofile).expect("read").soft, Some(64));
    assert_eq!(desk.os().getrlimit(RlimitResource::Nofile).expect("read").soft, before.soft);

    assert_eq!(*desk.cached(&PRICE, || 1).expect("made"), 1);
    assert_eq!(*writer.cached(&PRICE, || 2).expect("made"), 2);
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn one_more_process_changes_no_draw_of_the_others() {
    let alone = draw(&world());
    let desk = world();
    let writer = desk.beside("writer").expect("a second process");
    let of_writer = draw(&writer);
    assert_eq!(draw(&desk), alone);
    assert_ne!(of_writer, alone);
    let again = world();
    let _third = again.beside("third").expect("a process");
    assert_eq!(draw(&again.beside("writer").expect("a process")), of_writer, "keyed by the name, not by the order");
}

#[test]
fn a_machine_with_no_name_draws_as_its_test_does() {
    assert_eq!(machine_seed(7, ""), 7);
    assert_ne!(machine_seed(7, "a"), 7);
    assert_ne!(machine_seed(7, "a"), machine_seed(7, "b"));
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_processs_end_finds_its_own_leaks_and_the_machine_runs_on() {
    let desk = world();
    let writer = desk.beside("writer").expect("a second process");
    let held = writer.os().mmap_anon(4096, Prot::READ | Prot::WRITE, MapFlags::PRIVATE).expect("mapped");
    let found = panic_of(|| drop(writer));
    assert!(found.contains("the process `writer` found, at its end") && found.contains("is still mapped"), "{found}");
    drop(held);
    desk.fs().write(Path::new("/after"), "up").expect("the machine runs on");
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_machine_another_process_runs_on_is_not_crashed() {
    let desk = world();
    let writer = desk.beside("writer").expect("a second process");
    let refused = panic_of(|| desk.machine().crash());
    assert!(refused.contains("`writer`"), "{refused}");
    assert_eq!(desk.take_declined().len(), 1);
    drop(writer);
    desk.machine().crash();
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_thread_reaches_only_the_world_it_is_at_home_in() {
    let desk = world();
    let writer = desk.beside("writer").expect("a second process");
    let (at_home, abroad) = (writer.clone(), desk.clone());
    // Started by the test's own thread, which has no home: at home where it was started.
    let mut first = writer
        .threads()
        .spawn("first", move || {
            at_home.fs().write(Path::new("/own"), "1").expect("its own world's");
            let (inner, beyond) = (at_home.clone(), abroad.clone());
            // Started through std by nobody's world: it has no home, so it may reach both.
            thread::spawn(move || beyond.fs().read(Path::new("/own")).expect("read")).join().expect("no home");
            // Started by a thread at home: at home there too.
            let mut second = at_home
                .threads()
                .spawn("second", move || {
                    inner.fs().write(Path::new("/own"), "2").expect("its own world's");
                    abroad.fs().read(Path::new("/own")).map(drop)
                })
                .expect("a thread");
            let ended = at_home.threads().join_by(&mut second, Timestamp::MAX).expect("joined").expect("ended");
            let payload = ended.expect_err("a call of another process's world was let through");
            payload.downcast_ref::<String>().expect("a message").clone()
        })
        .expect("a thread");
    let why = writer.threads().join_by(&mut first, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
    assert!(why.contains("at home in `writer` of"), "{why}");
    let declined = desk.take_declined();
    assert_eq!(declined.len(), 1, "{declined:?}");
    assert_eq!(declined[0].part(), "world");
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_thread_starts_none_in_another_world() {
    let desk = world();
    let writer = desk.beside("writer").expect("a second process");
    let abroad = desk.clone();
    let mut t = writer.threads().spawn("stray", move || abroad.threads().spawn("lost", || ()).map(drop)).expect("a thread");
    let ended = writer.threads().join_by(&mut t, Timestamp::MAX).expect("joined").expect("ended");
    ended.expect_err("a thread was started in another process's world").downcast_ref::<String>().expect("a message");
    assert_eq!(desk.take_declined()[0].call(), "threads.spawn");
}

/// Two processes of one machine in one scheduled run: what `steps` journalled, under `seed`.
fn scheduled(seed: u64) -> Vec<String> {
    let w = world();
    let ran = w.run_scheduled(&RunSettings::seeded(seed), |desk| {
        let writer = desk.beside("writer").expect("a second process");
        let mut threads = Vec::new();
        for (at, name) in [(&desk, "reader"), (&writer, "quoter")] {
            let theirs = at.clone();
            let body = move || {
                for round in 0..5 {
                    theirs.fs().write(Path::new(&format!("/{name}")), round.to_string()).expect("written");
                    theirs.threads().yield_now();
                }
            };
            threads.push((at.clone(), at.threads().spawn(name, body).expect("a thread")));
        }
        for (at, t) in &mut threads {
            at.threads().join_by(t, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
        }
    });
    assert_eq!(ran.end, RunEnded::Finished, "{:?}", ran.end);
    w.journal().lines()
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_seed_orders_two_processes_the_same_way_again() {
    assert_eq!(scheduled(5), scheduled(5));
    assert!((6..30).any(|seed| scheduled(seed) != scheduled(5)), "no seed changes the order");
}
