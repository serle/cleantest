//! Tests run on a simulated clock the test advances. Nothing here reads the wall.

// ---- SimClock
use std::{
    cell::{Cell, RefCell},
    future::pending,
    rc::Rc,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use cleantest::{Sim, SimClock, prelude::*, sim_test, sut};
use programs::{
    blotter::Blotter,
    gateway::{Gateway, GatewayConfig},
    session::Session,
};
use tokio::time;
use worldports::{Clock, Timestamp, prelude::*};
use worldports_host::TokioClock;

use crate::support::{
    caught,
    hang::{Outcome, watch},
};

#[test]
fn time_moves_only_when_advanced_and_clones_share_it() {
    let clock = SimClock::at("2026-12-04T20:59:00Z");
    let other = clock.clone();
    expect(&clock.wall_now().to_string()).eq("2026-12-04T20:59:00.000000000Z");
    clock.advance(Duration::from_secs(59));
    expect(&other.wall_now().to_string()).eq("2026-12-04T20:59:59.000000000Z");
    other.advance_to(Timestamp::ZERO + Duration::from_secs(60));
    expect(&clock.wall_now().to_string()).eq("2026-12-04T21:00:00.000000000Z");
    expect(&clock.now().to_string()).eq("t+60s");
    expect(&SimClock::at_zero().wall_now().to_string()).eq("1970-01-01T00:00:00.000000000Z");
}

#[test]
fn timers_fire_in_deadline_order_and_ties_in_registration_order() {
    Sim::run(SimClock::at_zero(), async |sim: Sim| {
        let log = Rc::new(RefCell::new(vec![]));
        for (name, ms) in [("b", 20), ("a", 10), ("c", 20)] {
            let (c, l) = (sim.clock(), log.clone());
            let _task = sim.spawn(async move {
                c.sleep_by_async(Timestamp::ZERO + Duration::from_millis(ms)).await;
                l.borrow_mut().push(format!("{name}@{}", c.now()));
            });
        }
        sim.advance(Duration::from_millis(30)).await;
        expect(&*log.borrow()).eq(vec!["a@t+0.01s", "b@t+0.02s", "c@t+0.02s"]);
    });
}

// ---- `#[sim_test]`

/// A `Sim` never judges whether its tasks can go on: a task that waits for something nothing
/// sends, or for a timer nothing advances to, waits, and the test runner's timeout ends it.
#[test]
#[cfg_attr(miri, ignore = "the watched run stays parked")]
fn a_sim_whose_tasks_wait_for_ever_waits() {
    let o = watch(1000, || {
        Sim::run(SimClock::at_zero(), async |_sim: Sim| pending::<()>().await);
        "returned".into()
    });
    assert_eq!(o, Outcome::Hung);
    let o = watch(1000, || {
        Sim::run(SimClock::at_zero(), async |sim: Sim| {
            let c = sim.clock();
            c.sleep_by_async(c.now() + Duration::from_secs(1)).await;
        });
        "returned".into()
    });
    assert_eq!(o, Outcome::Hung);
}

#[sim_test]
async fn a_task_woken_at_250ms_has_not_run_at_249ms_and_has_at_250ms(sim: Sim) {
    let s = Scenario::from_yaml("world: {}");
    let gw = Gateway::in_world(s.world(), GatewayConfig::default());
    let seller = gw.clone();
    let clock = sim.clock();
    let _task = sim.spawn(async move {
        clock.sleep_by_async(clock.now() + Duration::from_millis(250)).await;
        seller.place_sell(12.25, 3).await;
    });
    sim.advance(Duration::from_millis(249)).await;
    expect(&gw.best_ask()).none();
    sim.advance(Duration::from_millis(1)).await;
    expect(&gw.best_ask()).some(12.25);
}

#[sim_test(at = "2026-12-04T14:30:00Z")]
async fn async_polling_advances_through_the_sim(sim: Sim) {
    let s = Scenario::from_yaml("world: {}");
    let gw = Gateway::in_world(s.world(), GatewayConfig { latency: Duration::from_millis(250) });
    let seller = gw.clone();
    let _task = sim.spawn(async move {
        seller.place_sell(12.25, 3).await;
    });
    expect_eventually(&sim, async || gw.best_ask())
        .some(12.25)
        .within(Duration::from_secs(1))
        .every(Duration::from_millis(50))
        .await;
    expect(&sim.clock().now().to_string()).eq("t+0.25s");
}

// ---- Polling on the clock

#[test]
#[cfg_attr(miri, ignore = "asserts the label read from the source; under Miri the label is `file:line:col`")]
fn a_polled_check_that_cannot_decide_fails() {
    let clock = SimClock::at_zero();
    // A chain with no matcher fails.
    let msg = caught(|| {
        expect_eventually(&clock, || 1).within(Duration::from_secs(1));
    });
    expect(&msg).contains_substring("1: the polled check has no matcher, so it checks nothing");
    // No deadline is a failure, not a forever.
    let msg = caught(|| {
        expect_eventually(&clock, || 1).eq(2);
    });
    expect(&msg).contains_substring("`expect_eventually` needs a deadline: `.within(Duration)`");
    // `.within(0)` is a single sample.
    let msg = caught(|| {
        expect_eventually(&clock, || 1).eq(2).within(Duration::ZERO);
    });
    expect(&msg).contains_substring("1: expected == 2 within 0s, last got 1 after 1 sample (0s)");
    // A probe that panics fails at once with its panic, after one sample.
    let calls = Cell::new(0);
    let msg = caught(|| {
        expect_eventually(&clock, || {
            calls.set(calls.get() + 1);
            panic!("venue unreachable")
        })
        .eq(1)
        .within(Duration::from_secs(1));
    });
    expect(&msg).eq("venue unreachable");
    expect(&calls.get()).eq(1);
    // A probe slower than the deadline is reported as such.
    let msg = caught(|| {
        expect_eventually(&clock, || {
            clock.advance(Duration::from_secs(3));
            0
        })
        .eq(1)
        .within(Duration::from_secs(2));
    });
    expect(&msg).contains_substring("one sample took 3s, longer than the deadline 2s: the probe itself is too slow");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the label read from the source; under Miri the label is `file:line:col`")]
fn an_async_polled_check_never_awaited_fails_at_drop() {
    let clock = SimClock::at_zero();
    let msg = caught(|| {
        // The forgotten `.await`: the chain is dropped unawaited.
        expect_eventually(&clock, async || 1).eq(1).within(Duration::from_secs(1));
    });
    expect(&msg).contains_substring("1: the polled check was never awaited: an async probe's check runs at `.await`");
}

#[test]
fn eventually_samples_and_advances_until_the_simulated_deadline() {
    let s = Scenario::from_yaml("world: { clock: { at: 0 } }");
    let clock = s.world().clock();
    let session = Session::in_world(s.world(), Duration::from_secs(3));
    expect_eventually(&clock, || session.is_connected())
        .eq(false)
        .within(Duration::from_secs(5))
        .every(Duration::from_millis(100));
    // Disconnected at the first sample past the 3s gap: 3.1s, on the simulated clock.
    expect(&clock.now().to_string()).eq("t+3.1s");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the label read from the source; under Miri the label is `file:line:col`")]
fn eventually_fails_at_the_deadline_with_the_last_value_and_simulated_times() {
    let s = Scenario::from_yaml("world: { clock: { at: 0 } }");
    let clock = s.world().clock();
    let session = Session::in_world(s.world(), Duration::from_secs(3));
    let msg = caught(|| {
        expect_eventually(&clock, || session.is_connected())
            .eq(false)
            .within(Duration::from_secs(2))
            .every(Duration::from_millis(100));
    });
    expect(&msg).contains_substring("session.is_connected(): expected == false within 2s, last got true after 21 samples (2s)");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the label read from the source; under Miri the label is `file:line:col`")]
fn consistently_holds_over_the_window_and_fails_at_the_first_breaking_sample() {
    let s = Scenario::from_yaml("world: { clock: { at: 0 } }");
    let clock = s.world().clock();
    let session = Session::in_world(s.world(), Duration::from_secs(3));
    expect_consistently(&clock, || session.is_connected())
        .eq(true)
        .during(Duration::from_secs(2))
        .every(Duration::from_millis(500));
    let msg = caught(|| {
        expect_consistently(&clock, || session.is_connected())
            .eq(true)
            .during(Duration::from_secs(5))
            .every(Duration::from_millis(500));
    });
    // Started at 2s; the gap passes at 3s, so the sample at 3.5s (1.5s in, the 4th) breaks it.
    expect(&msg).contains_substring("session.is_connected(): expected == true during 5s, got false at sample 4 (1500ms in)");
}

// ---- Scenarios

/// The tokio adapter: `advance` is `tokio::time::advance`. Its caveat, proven: under paused
/// time tokio moves the clock by itself when the runtime is idle, so a sleep the test never
/// advanced still ends, an hour later on the clock.
#[tokio::test(start_paused = true)]
async fn the_tokio_clock_follows_tokios_paused_time_and_auto_advances_when_idle() {
    let clock = TokioClock::starting(Timestamp::ZERO);
    time::advance(Duration::from_millis(250)).await;
    expect(&clock.now().to_string()).eq("t+0.25s");
    let wall = Instant::now();
    clock.sleep_by_async(clock.now() + Duration::from_secs(3600)).await;
    expect(&clock.now().to_string()).eq("t+3600.25s");
    expect(&wall.elapsed().as_secs()).lt(1u64);
}

#[test]
fn a_day_order_expires_at_the_close_in_a_scenario() {
    Blotter::scenario(
        r"
        world: { clock: { at: 2026-12-04T20:59:00Z } }
        sut: { close: 2026-12-04T21:00:00Z }
        steps:
          - place: { price: 12.40, qty: 5, tif: day }
            out: 1
          - place: { price: 12.10, qty: 5, tif: gtc }
            out: 2
          - clock.advance: 59s
          - expect: { orders: [{ live: true, .. }, { live: true, .. }], .. }
          - clock.advance: 1s
          - expect: { orders: [{ live: false, .. }, { live: true, .. }], .. }
        ",
    )
    .run();
}

#[test]
fn a_polled_checkpoint_advances_the_scenario_clock() {
    Blotter::scenario(
        r"
        world: { clock: { at: 2026-12-04T20:58:00Z } }
        sut: { close: 2026-12-04T21:00:00Z }
        steps:
          - place: { price: 12.40, qty: 5, tif: day }
            out: 1
          - expect: { orders: [{ live: false, .. }], .. }
            eventually: { within: 5min, every: 30s }
          - expect: { orders: [{ live: false, .. }], .. }
            consistently: { during: 1min }
        ",
    )
    .run();
    let f = Blotter::scenario(
        r"
        world: { clock: { at: 2026-12-04T20:58:00Z } }
        sut: { close: 2026-12-04T21:00:00Z }
        steps:
          - place: { price: 12.40, qty: 5, tif: day }
            out: 1
          - expect: { orders: [{ live: false, .. }], .. }
            eventually: { within: 1min, every: 30s }
        ",
    )
    .try_run()
    .unwrap_err();
    expect(&f.to_string()).contains_substring("at steps[1] (checkpoint, eventually): steps[1].expect.orders[0].live: expected false within 1min");
}

#[test]
fn a_clock_key_the_world_cannot_honour_is_a_load_error() {
    let f = Blotter::scenario("sut: { close: 2026-12-04T21:00:00Z }\nsteps: [{ clock.advance: 1s }]").try_run().unwrap_err();
    expect(&f.to_string()).contains_substring("steps[0]: `clock.advance:` moves the scenario's clock, and the scenario's world declares no clock; add `world: { clock: { at: 0 } }`");
    let f = Blotter::scenario("sut: { close: 2026-12-04T21:00:00Z }\nsteps: [{ expect: {}, eventually: { within: 1s } }]")
        .try_run()
        .unwrap_err();
    expect(&f.to_string()).contains_substring("steps[0]: `eventually:` polls on the scenario's clock, and the scenario's world declares no clock");
    let f = programs::book::OrderBook::scenario("world: { clock: { at: 0 } }\nsteps: []").try_run().unwrap_err();
    expect(&f.to_string()).contains_substring("is not built in a world: a SUT that reads time takes its world, `W: World = Host`, and reads `w.clock()`");
    let f = Blotter::scenario("world: { clock: { at: 0 } }\nsut: { close: 2026-12-04T21:00:00Z }\nsteps: [{ clock.advance: 1.5ns }]")
        .try_run()
        .unwrap_err();
    expect(&f.to_string()).contains_substring("`1.5ns` is not a whole number of nanoseconds");
    let f = Blotter::scenario("world: { clock: { at: 0 } }\nsut: { close: 2026-12-04T21:00:00Z }\nsteps: [{ clock.advance: 2m }]")
        .try_run()
        .unwrap_err();
    expect(&f.to_string()).contains_substring("`2m` is not a duration: minutes are `min` (`m` is mebibytes)");
}

/// One clock across the parts of a composite; `relations:` hold after each advance.
#[sut]
#[derive(Debug)]
pub struct Desk {
    blotter: Blotter<SimWorld>,
    gw: Gateway<SimWorld>,
}

#[tokio::test]
async fn a_composite_shares_one_clock_and_checks_relations_after_each_advance() {
    let f = Desk::scenario(
        r"
        world: { clock: { at: 2026-12-04T20:59:30Z } }
        sut: { blotter: { close: 2026-12-04T21:00:00Z }, gw: {} }
        relations:
          blotter.orders: { $each: { live: true, .. } }
        steps:
          - blotter.place: { price: 12.40, qty: 5, tif: day }
            out: 1
          - clock.advance: 20s
          - clock.advance: 20s
        ",
    )
    .try_run()
    .await
    .unwrap_err();
    expect(&f.to_string()).contains_substring("at steps[2] `clock.advance` (relation): blotter.orders[0].live: expected true, got false");
    let desk: Desk = Desk::scenario(
        r"
        world: { clock: { at: 2026-12-04T20:59:30Z } }
        sut: { blotter: { close: 2026-12-04T21:00:00Z }, gw: {} }
        steps: [{ clock.advance: 20s }]
        ",
    )
    .run_into()
    .await;
    expect(&desk.gw.world().clock().wall_now().to_string()).eq("2026-12-04T20:59:50.000000000Z");
    desk.blotter.world().clock().advance(Duration::from_secs(10));
    expect(&desk.gw.world().clock().now()).eq(desk.blotter.world().clock().now());
}

#[each_file("tests/scenarios/sim")]
#[sim_test]
async fn every_sim_scenario_file_runs_in_the_sim(s: Scenario<Gateway<SimWorld>>, sim: Sim) {
    s.run_in(&sim).await;
}

#[test]
#[cfg_attr(miri, ignore = "asserts the label read from the source; under Miri the label is `file:line:col`")]
fn a_scenarios_expect_eventually_uses_the_scenario_clock_and_joins_its_report() {
    let s = Scenario::from_yaml(
        r"
        world: { clock: { at: 2026-12-04T14:30:00Z } }
        steps:
          - heartbeat
        ",
    );
    let mut session = Session::in_world(s.world(), Duration::from_secs(3));
    s.step("heartbeat", || session.on_heartbeat());
    s.expect_eventually(|| session.is_connected()).eq(false).within(Duration::from_secs(5)).every(Duration::from_secs(1));
    expect(&s.world().clock().wall_now().to_string()).eq("2026-12-04T14:30:04.000000000Z");
    let r = caught(|| {
        let s = Scenario::from_yaml("world: { clock: { at: 0 } }\nsteps: [heartbeat]");
        let mut session = Session::in_world(s.world(), Duration::from_secs(3));
        s.step("heartbeat", || session.on_heartbeat());
        s.expect_eventually(|| session.is_connected()).eq(false).within(Duration::from_secs(2)).every(Duration::from_secs(1));
    });
    expect(&r).contains_substring("after steps[0]: session.is_connected(): expected == false within 2s, last got true after 3 samples (2s)");
}

// ---- Threads and tasks, one file

/// Two counted threads with deadlines in one window: each runs at exactly its deadline, in
/// deadline order, and the advance returns only when both have parked again.
#[test]
fn threads_wake_in_deadline_order_each_at_its_deadline() {
    let clock = SimClock::at_zero();
    let log = Arc::new(Mutex::new(vec![]));
    let mut joins = vec![];
    for (name, ms) in [("b", 20u64), ("a", 10), ("c", 20)] {
        let (c, l) = (clock.clone(), log.clone());
        joins.push(clock.spawn(move || {
            c.sleep_by(Timestamp::ZERO + Duration::from_millis(ms));
            l.lock().unwrap().push(format!("{name}@{}", c.now()));
        }));
    }
    clock.advance(Duration::from_millis(30));
    expect(&*log.lock().unwrap()).eq(vec!["a@t+0.01s", "b@t+0.02s", "c@t+0.02s"]);
    for j in joins {
        j.join();
    }
}

/// A thread the SUT starts itself counts from its first `sleep_by`, and stops counting
/// when it exits.
#[test]
fn a_thread_counts_from_its_first_wait_on_the_clock() {
    let clock = SimClock::at_zero();
    let c = clock.clone();
    let (tx, rx) = mpsc::channel();
    let h = thread::spawn(move || {
        c.sleep_by(c.now() + Duration::from_millis(5));
        tx.send(c.now().to_string()).unwrap();
    });
    // The thread may not have reached its wait yet: poll the clock's deadlines, not the wall.
    while clock.pending().is_empty() {
        thread::yield_now();
    }
    clock.advance(Duration::from_millis(5));
    expect(&rx.recv().unwrap()).eq("t+0.005s");
    h.join().unwrap();
}

/// The test thread waiting on its own clock, with nothing to advance it, waits: in
/// `sleep_by`, and in a join of a worker parked on the clock.
#[test]
#[cfg_attr(miri, ignore = "the watched run stays parked on the clock")]
fn a_thread_waiting_on_a_clock_nothing_advances_waits() {
    let o = watch(1000, || {
        let clock = SimClock::at_zero();
        clock.sleep_by(clock.now() + Duration::from_secs(1));
        "woke".into()
    });
    assert_eq!(o, Outcome::Hung);
    let o = watch(1000, || {
        let clock = SimClock::at_zero();
        let c = clock.clone();
        let w = clock.spawn(move || c.sleep_by(c.now() + Duration::from_secs(2)));
        w.join();
        "joined".into()
    });
    assert_eq!(o, Outcome::Hung);
}

/// A counted thread blocked off the clock (here a channel another thread sends on 300 ms of
/// wall time later) is running as far as the clock knows: the advance waits for it, however
/// long, and never calls it a stall.
#[test]
#[cfg_attr(miri, ignore = "300 ms of wall time")]
fn a_thread_blocked_off_the_clock_is_waited_for() {
    let clock = SimClock::at_zero();
    let (tx, rx) = mpsc::channel::<()>();
    let c = clock.clone();
    let w = clock.spawn(move || {
        let _ = rx.recv();
        c.sleep_by(c.now() + Duration::from_secs(1));
    });
    let sender = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        let _ = tx.send(());
    });
    clock.advance(Duration::from_secs(1));
    sender.join().expect("the sender");
    w.join();
    expect(&clock.now()).eq(Timestamp::ZERO + Duration::from_secs(1));
}

#[test]
#[cfg_attr(miri, ignore = "asserts the label read from the source; under Miri the label is `file:line:col`")]
fn every_must_be_positive_and_a_window_is_bounded() {
    let clock = SimClock::at_zero();
    let msg = caught(|| {
        expect_eventually(&clock, || 1).eq(2).within(Duration::from_secs(1)).every(Duration::ZERO);
    });
    expect(&msg).contains_substring("1: `.every(..)` must be more than 0: it is the simulated time between samples");
    let msg = caught(|| {
        expect_consistently(&clock, || 1).eq(1).during(Duration::from_secs(10)).every(Duration::from_micros(1));
    });
    expect(&msg).contains_substring("1: 10s every 1us is more than 1000000 samples: raise `.every(..)`");
}

/// `sim.spawn` returns the task as a future of its output; a dropped handle's task still runs.
#[sim_test]
async fn a_spawned_tasks_value_is_awaited_and_a_dropped_handle_detaches(sim: Sim) {
    let c = sim.clock();
    let quote = sim.spawn(async move {
        c.sleep_by_async(Timestamp::ZERO + Duration::from_millis(5)).await;
        5800_u32
    });
    let ran = Rc::new(Cell::new(false));
    let r = ran.clone();
    drop(sim.spawn(async move { r.set(true) }));
    sim.advance(Duration::from_millis(5)).await;
    expect(&quote.await).eq(5800);
    expect(&ran.get()).eq(true);
}

/// A sync worker on a counted thread: its second dial is at 2000ms, not 1999ms.
#[test]
#[cfg_attr(miri, ignore = "the worker stays parked on the clock: the main thread terminated without waiting for all remaining threads")]
fn a_sync_worker_has_not_redialled_at_1999ms_and_has_at_2000ms() {
    let s = Scenario::from_yaml("world: { clock: { at: 0 } }");
    let clock = s.world().clock();
    let dialer = programs::reconnect::Reconnect::in_world(s.world(), Duration::from_secs(2));
    let worker = {
        let dialer = dialer.clone();
        clock.spawn(move || dialer.run(|| false))
    };
    clock.advance(Duration::from_millis(1999));
    expect(&dialer.tries()).eq(1);
    clock.advance(Duration::from_millis(1));
    expect(&dialer.tries()).eq(2);
    expect(&clock.pending()).eq(vec![Timestamp::ZERO + Duration::from_secs(6)]);
    drop(worker);
}

/// An async task on the `Sim`: the ack is at 250ms, not 249ms.
#[sim_test]
async fn an_async_task_has_no_ack_at_249ms_and_has_at_250ms(sim: Sim) {
    let s = Scenario::from_yaml("world: {}");
    let gw = Gateway::in_world(s.world(), GatewayConfig { latency: Duration::from_millis(250) });
    let seller = gw.clone();
    let _task = sim.spawn(async move {
        seller.place_sell(4.10, 3).await;
    });
    sim.advance(Duration::from_millis(249)).await;
    expect(&gw.best_ask()).none();
    sim.advance(Duration::from_millis(1)).await;
    expect(&gw.best_ask()).some(4.10);
}
