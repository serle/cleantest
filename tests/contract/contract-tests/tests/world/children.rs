//! Children and `fork_with`: a `#[verb]` run in a second process joined to the
//! test's world, its outcome read from its ring, parked at a point and released or killed there,
//! and the arm word re-armed by epoch.

use std::{io, panic};

use cleantest_contract::{__private::verb_test_name, ChildOutcome, ChildState, SimWorld, Verb, isolated_test, verb};
use worldports::{Fs as _, Signal, World as _};

use crate::support::expect;

#[verb]
fn quote(w: SimWorld) -> u32 {
    w.fs().write("/spx", "4800").expect("the child writes its file");
    3
}

#[verb]
fn quote_twice(w: SimWorld) -> u32 {
    w.fs().write("/spx", "4800").expect("the first write");
    w.fs().write("/spx", "4801").expect("the second write");
    2
}

#[verb]
fn broken(_w: SimWorld) -> u32 {
    panic!("the book is crossed");
}

/// A verb's entry is libtest's name for its hidden test: the module path without the crate's.
#[test]
fn a_verbs_entry_is_its_hidden_tests_name_without_the_crates() {
    expect(&<quote as Verb>::ENTRY).eq("world::children::__verb_quote");
    expect(&verb_test_name("board::__verb_create")).eq("__verb_create");
}

#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_spawned_verb_runs_in_a_second_process_and_its_value_comes_back() {
    let w = SimWorld::new();
    let c = w.child("quoter").spawn(quote);
    let out = c.wait();
    expect(&matches!(out, ChildOutcome::Exited(_))).eq(true);
    expect(&c.value().as_i64()).eq(Some(3));
    expect(&w.fs().read_to_string("/spx").ok()).eq(Some("4800".to_owned()));
    expect(&c.pid().as_raw()).gt(0);
    expect(&w.journal().lines().iter().any(|l| l.contains("process.spawned"))).eq(true);
}

#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_panicking_verb_ends_as_panicked_with_its_message_never_as_an_exit_status() {
    let w = SimWorld::new();
    let c = w.child("broken").spawn(broken);
    match c.wait() {
        ChildOutcome::Panicked(m) => expect(&m.as_str()).contains_substring("the book is crossed"),
        other => panic!("not panicked: {other:?}"),
    }
    expect(&c.state()).eq(ChildState::Panicked);
}

#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_child_armed_at_a_point_parks_there_until_released() {
    let w = SimWorld::new();
    let c = w.child("quoter").park_at("fs.write").spawn(quote);
    expect(&matches!(c.state(), ChildState::Parked { .. })).eq(true);
    c.release();
    expect(&c.value().as_i64()).eq(Some(3));
}

#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_parked_child_killed_ends_by_the_signal() {
    let w = SimWorld::new();
    let c = w.child("quoter").park_at("fs.write").spawn(quote);
    c.kill();
    expect(&c.wait()).eq(ChildOutcome::Signalled(Signal::KILL));
}

#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_released_child_re_armed_by_a_new_epoch_parks_at_its_next_arrival() {
    let w = SimWorld::new();
    let c = w.child("quoter").park_at("fs.write").spawn(quote_twice);
    c.park_at("fs.write");
    c.release();
    expect(&matches!(c.state(), ChildState::Parked { .. })).eq(true);
    c.release();
    expect(&c.value().as_i64()).eq(Some(2));
}

#[isolated_test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_forked_child_reports_its_whole_value_and_its_panic() {
    let w = SimWorld::new();
    let three = w.fork_with(|_w| 3);
    expect(&three.value().as_i64()).eq(Some(3));
    let wide = w.fork_with(|_w| 256);
    expect(&wide.value().as_i64()).eq(Some(256));
    let panicked = w.fork_with(|_w| panic!("crossed"));
    match panicked.wait() {
        ChildOutcome::Panicked(m) => expect(&m.as_str()).contains_substring("crossed"),
        other => panic!("not panicked: {other:?}"),
    }
    let typed = w.fork_with(|_w| panic::panic_any(io::Error::other("the SPX book is crossed")));
    match typed.wait() {
        ChildOutcome::Panicked(m) => expect(&m.as_str()).eq("the SPX book is crossed"),
        other => panic!("not panicked: {other:?}"),
    }
    let negative = w.fork_with(|_w| -2);
    expect(&negative.value().as_i64()).eq(Some(-2));
}

#[isolated_test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_forked_child_writes_through_the_joined_world() {
    let w = SimWorld::new();
    let c = w.fork_with(|cw| i32::from(cw.fs().write("/spx", "4800").is_err()));
    expect(&c.value().as_i64()).eq(Some(0));
    expect(&w.fs().read_to_string("/spx").ok()).eq(Some("4800".to_owned()));
}

/// A fork beside a thread other than the caller and the main thread is refused,
/// naming the thread, before anything is forked; here a sibling arriving at points (it takes `L`,
/// then the journal's buffer), which a forked child would inherit held. The test runs isolated, so
/// the sibling is the one other thread.
#[isolated_test]
#[cfg_attr(miri, ignore = "starts a thread beside a fork")]
fn a_fork_beside_another_thread_is_refused_naming_it() {
    use std::{
        panic::{AssertUnwindSafe, catch_unwind},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
    };

    let w = SimWorld::new();
    let stop = Arc::new(AtomicBool::new(false));
    let sibling = {
        let (w, stop) = (w.clone(), Arc::clone(&stop));
        thread::Builder::new()
            .name("spx-sibling".into())
            .spawn(move || {
                let mut n = 0_u64;
                while !stop.load(Ordering::Relaxed) {
                    w.fs().write("/sibling", n.to_string()).expect("the sibling's write");
                    n += 1;
                }
            })
            .expect("the sibling")
    };
    let refused = catch_unwind(AssertUnwindSafe(|| drop(w.fork_with(|cw| i32::from(cw.fs().write("/child", "x").is_err())))));
    stop.store(true, Ordering::Relaxed);
    sibling.join().expect("the sibling ends");
    let Err(p) = refused else { panic!("the fork beside a sibling was made") };
    let m = p.downcast_ref::<String>().cloned().unwrap_or_default();
    expect(&m.as_str()).contains_substring("`fork_with` refused: 1 other thread(s) run beside the caller and the main thread");
    expect(&m.as_str()).contains_substring("\"spx-sibling\"");
    expect(&m.as_str()).contains_substring("Run the test as `#[isolated_test]` (or under nextest, a process per test), and start no thread before the fork");
    expect(&w.journal().lines().iter().any(|l| l.contains("process.forked"))).eq(false);
}

/// The parent's world in a forked child: its first use panics there, naming the door, before it
/// takes any lock another parent thread may have held at the fork. The child's world is the one
/// its closure is given.
#[isolated_test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_forked_child_that_uses_the_parents_world_panics_naming_the_door() {
    let w = SimWorld::new();
    let through_a_door = w.fork_with(|_cw| i32::from(w.fs().write("/spx", "4800").is_err()));
    match through_a_door.wait() {
        ChildOutcome::Panicked(m) => expect(&m.as_str()).contains_substring("`w.fs()` on the parent's world, in a child `fork_with` forked"),
        other => panic!("the parent's world was used in the child: {other:?}"),
    }
    let journal = w.journal();
    let through_its_journal = w.fork_with(move |_cw| i32::try_from(journal.lines().len()).unwrap_or(i32::MAX));
    match through_its_journal.wait() {
        ChildOutcome::Panicked(m) => expect(&m.as_str()).contains_substring("`journal` on the parent's world"),
        other => panic!("the parent's journal was read in the child: {other:?}"),
    }
    expect(&w.fs().read_to_string("/spx").is_err()).eq(true);
}

/// A handle outlives its child, never its slot: `park_at` and `release` on an ended child fail
/// the test naming its state, and write nothing to the slot, which may hold a next child.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn park_at_and_release_on_an_ended_child_fail_naming_its_state() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let w = SimWorld::new();
    let c = w.child("quoter").spawn(quote);
    let _ = c.wait();
    for (call, attempt) in [("park_at", &(|| c.park_at("fs.write")) as &dyn Fn()), ("release", &|| c.release())] {
        let Err(p) = catch_unwind(AssertUnwindSafe(attempt)) else {
            panic!("`child.{call}()` on an ended child did not fail")
        };
        let m = p.downcast_ref::<String>().cloned().unwrap_or_default();
        expect(&m.as_str()).contains_substring(&format!("`child.{call}()` on `quoter`, which has ended: exited"));
    }
}

/// A forked child makes worlds of its own, in a process directory of its own, which no parent
/// world's end removes under it.
#[isolated_test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_forked_child_makes_worlds_of_its_own() {
    use std::{thread, time::Duration};

    let w = SimWorld::new();
    for _ in 0..5 {
        let c = w.fork_with(|_cw| {
            // A world that lives a while, its journal on disk in its directory, so a parent world
            // that took the same directory would remove it under the child.
            let own = SimWorld::new();
            let made = own.fs().write("/spx", "4800").is_ok();
            thread::sleep(Duration::from_millis(20));
            let kept = own.fs().read_to_string("/spx").is_ok_and(|q| q == "4800");
            let ended_clean = own.take_declined().is_empty();
            drop(own);
            i32::from(!(made && kept && ended_clean))
        });
        drop(SimWorld::new());
        expect(&c.value().as_i64()).eq(Some(0));
    }
}

#[verb]
fn named(_w: SimWorld) -> String {
    "SPX".to_owned()
}

#[verb]
fn priced(_w: SimWorld) -> Result<u32, io::Error> {
    Ok(4800)
}

#[verb]
fn unpriced(_w: SimWorld) -> Result<u32, io::Error> {
    Err(io::Error::from_raw_os_error(libc::EIO))
}

/// A child's value reads back through its typed accessors, each `None` for a value of another
/// shape, and a `Result`'s side through `ok()` and `err()`.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_childs_value_reads_back_through_its_typed_accessors() {
    let w = SimWorld::new();
    let three = w.child("three").spawn(quote).value();
    expect(&(three.as_i64(), three.as_u64(), three.as_str(), three.as_bool())).eq((Some(3), Some(3), None, None));
    let name = w.child("name").spawn(named).value();
    expect(&(name.as_str(), name.as_i64())).eq((Some("SPX"), None));
    let ok = w.child("priced").spawn(priced).value();
    expect(&(ok.as_u64(), ok.ok().and_then(|v| v.as_u64()), ok.err().is_some())).eq((None, Some(4800), false));
    let err = w.child("unpriced").spawn(unpriced).value();
    expect(&(err.ok().is_some(), err.err().is_some_and(|e| e.as_i64().is_none()))).eq((false, true));
}

fn one_thread_of_its_own() {
    let threads = std::fs::read_dir("/proc/self/task").expect("this process's threads").count();
    assert_eq!(threads, 1, "no harness runs beside it");
    println!("a plain function in {}", std::process::id());
}

fn crossed() {
    panic!("the book is crossed");
}

#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_plain_function_runs_in_a_process_of_its_own() {
    let w = SimWorld::new();
    let child = w.child("plain").run(one_thread_of_its_own);
    assert!(matches!(child.wait(), ChildOutcome::Exited(_)), "it returned");
    // A closure that captures nothing is one too, and several run side by side.
    let both = ["left", "right"].map(|name| w.child(name).run(|| assert!(std::env::var_os("CLEANTEST_PLAIN").is_none(), "the request is forgotten")));
    for child in &both {
        assert!(matches!(child.wait(), ChildOutcome::Exited(_)), "it returned");
    }
    let refused = panic::catch_unwind(panic::AssertUnwindSafe(|| w.child("armed").park_at("fs.write").run(crossed))).expect_err("it arrives nowhere");
    expect(&refused.downcast_ref::<String>().map_or("", String::as_str)).contains_substring("a plain function has no world");
}

#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_plain_function_that_panics_or_is_killed_says_so() {
    let w = SimWorld::new();
    let said = w.child("crossed").run(crossed).wait();
    expect(&matches!(&said, ChildOutcome::Panicked(why) if why.contains("the book is crossed"))).eq(true);
    let stuck = w.child("stuck").run(std::thread::park);
    stuck.kill();
    expect(&stuck.wait()).eq(ChildOutcome::Signalled(Signal::KILL));
}
