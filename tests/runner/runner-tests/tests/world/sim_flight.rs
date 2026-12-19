//! Steps in flight, sync and async, on the scenario's clock; and the silent-pass
//! rules of a mode-1 run. A step in
//! flight is waited for at its `await:` and at the end of the script, never failed for being
//! in flight: a wait nothing ends hangs, and is watched here.
use core::time::Duration;
use std::{
    future::poll_fn,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    task::{Context, Poll, Waker},
};

use cleantest::{Run, prelude::*, sim_test, sut};
use hang::{Outcome, watch};
use programs::gateway::Gateway;
use serde::Deserialize;
use worldports::{Clock, World};
use worldports_host::Host;

use crate::support::hang;

fn caught(f: impl FnOnce()) -> String {
    let e = catch_unwind(AssertUnwindSafe(f)).expect_err("the run must fail");
    e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| (*s).to_owned())).unwrap_or_default()
}

async fn failure(yaml: &str) -> String {
    match Gateway::scenario(yaml).try_run().await {
        Err(f) => f.to_string(),
        Ok(()) => panic!("the run must fail"),
    }
}

// ---------------------------------------------------------------- async steps in flight

const RACE: &str = r"
world: { clock: { at: 2026-12-04T14:30:00Z } }
sut: { latency: 250ms }
steps:
  - place_sell: { price: 4.10, qty: 3 }
    as: ask
  - clock.advance: 250ms
  - await: ask
";

#[tokio::test]
async fn the_step_sent_first_wins_a_tie() {
    // Swapped: the cancel is sent first, so it wins and the buy finds nothing.
    let f = failure(&format!(
        "{RACE}  - cancel: 1\n    as: cancel\n  - buy: {{ qty: 3, limit: 4.10 }}\n    as: bought\n    out: [{{ price: 4.10, qty: 3, .. }}]\n  - clock.advance: 250ms\n  - await: cancel\n  - await: bought\n"
    ))
    .await;
    expect(&f).contains_substring("at steps[4] `buy` (completed at t+0.5s): refused with NoLiquidity { limit: 4.1 }");
}

/// A gateway scenario run to its end on a thread of its own, watched for one second.
fn watched(yaml: String) -> Outcome {
    watch(1000, move || format!("{:?}", pollster::block_on(Gateway::scenario(&yaml).try_run()).map_err(|f| f.to_string())))
}

/// An `await:` blocks until its step completes, without moving the clock: before the deadline,
/// with no advance left to reach it, it waits. After the advance, it passes.
#[test]
#[cfg_attr(miri, ignore = "the watched run stays parked on the clock")]
fn await_before_the_deadline_waits() {
    let o = watched(format!(
        "{RACE}  - buy: {{ qty: 3, limit: 4.10 }}\n    as: bought\n  - clock.advance: 249ms\n  - await: bought\n  - clock.advance: 1ms\n"
    ));
    assert_eq!(o, Outcome::Hung);
    let o = watched(format!(
        "{RACE}    out: {{ id: 1, .. }}\n  - buy: {{ qty: 3, limit: 4.10 }}\n    as: bought\n    out: [{{ qty: 3, .. }}]\n  - clock.advance: 249ms\n  - clock.advance: 1ms\n  - await: bought\n"
    ));
    assert_eq!(o, Outcome::Returned("Ok(())".into()));
}

/// The end of the script waits for every step in flight; one whose deadline nothing reaches
/// waits for ever, and the test runner's timeout ends it.
#[test]
#[cfg_attr(miri, ignore = "the watched run stays parked on the clock")]
fn a_scenario_that_ends_with_a_step_in_flight_waits_for_it() {
    let o = watched(format!("{RACE}  - buy: {{ qty: 3, limit: 4.10 }}\n    as: bought\n    out: [{{ qty: 3, .. }}]\n"));
    assert_eq!(o, Outcome::Hung);
}

/// A step in flight needs no name: nothing reads it, and a report names it by index and verb.
#[tokio::test]
async fn a_step_in_flight_needs_no_name() {
    Gateway::scenario(
        "world: { clock: { at: 2026-12-04T14:30:00Z } }\nsut: { latency: 250ms }\nsteps:\n  - place_sell: { price: 4.10, qty: 3 }\n    out: { id: 1, .. }\n  - cancel: 1\n  - clock.advance: 250ms\nexpect: { asks: [], .. }\n",
    )
    .run()
    .await;
}

#[tokio::test]
async fn a_mut_verb_cannot_run_beside_a_step_in_flight() {
    let f = failure(&format!(
        "{RACE}  - buy: {{ qty: 3, limit: 4.10 }}\n    as: bought\n  - clear_fills\n  - clock.advance: 250ms\n  - await: bought\n"
    ))
    .await;
    expect(&f).contains_substring("at steps[4] `clear_fills`: the step needs the sut alone (`&mut self`), while steps[3] `buy` (in flight) uses it");
}

#[tokio::test]
async fn an_unknown_await_name_fails() {
    let f = failure(&format!("{RACE}  - await: nobody\n")).await;
    expect(&f).contains_substring("steps[3] `await: nobody`: no earlier step is named `nobody` (`as: nobody`); an `await:` comes after the step it names");
}

// ---------------------------------------------------------------- sync steps in flight

/// A sync SUT whose verb blocks its thread on the clock: a pacer that sends after 100ms.
#[derive(Debug, Report)]
pub struct Pacer<W: World = Host> {
    #[report(skip)]
    w: W,
    sent: u32,
}

/// A pacer's configuration: what it has sent so far.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PacerConfig {
    sent: u32,
}

#[sut]
impl<W: World> Pacer<W> {
    /// A pacer in world `w` that has sent `cfg.sent`.
    pub fn in_world(w: W, cfg: PacerConfig) -> Self {
        Self { w, sent: cfg.sent }
    }
    /// Wait 100ms, then send `n`; the total sent.
    #[verb]
    pub fn send(&mut self, n: u32) -> u32 {
        let c = self.w.clock();
        c.sleep_by(c.now() + Duration::from_millis(100));
        self.sent += n;
        self.sent
    }
    /// Send at once.
    #[verb]
    pub fn flush(&mut self) {}
}

/// Returns how `Pacer`'s scenario `yaml` failed, or `<passed>`.
fn pacer(yaml: &str) -> String {
    Pacer::scenario(yaml).try_run().map_or_else(|f| f.to_string(), |()| String::from("<passed>"))
}

#[test]
fn a_sync_step_that_waits_on_the_clock_goes_in_flight() {
    let r = pacer(
        r"
        world: { clock: { at: 0 } }
        sut: { sent: 0 }
        steps:
          - send: 2
            as: first
            out: 2
          - clock.advance: 99ms
          - clock.advance: 1ms
          - await: first
        expect: { sent: 2 }
        ",
    );
    expect(&r).eq("<passed>");
}

#[test]
fn a_sync_step_in_flight_holds_the_sut() {
    let f = pacer("world: { clock: { at: 0 } }\nsut: { sent: 0 }\nsteps:\n  - send: 2\n    as: first\n    out: 2\n  - clock.advance: 99ms\n  - flush\n  - clock.advance: 1ms\n  - await: first\n");
    expect(&f).contains_substring("at steps[2] `flush`: it needs the sut, which steps[0] `send` holds while it waits on the clock (in flight)");
}

/// A sync step in flight is waited for too: at an `await:` before its deadline, and at the end
/// of the script, the runner's thread blocks in the step's own wait.
#[test]
#[cfg_attr(miri, ignore = "the watched run stays parked on the clock")]
fn a_sync_step_in_flight_is_waited_for() {
    let run = |y: &'static str| watch(1000, move || pacer(y));
    assert_eq!(
        run("world: { clock: { at: 0 } }\nsut: { sent: 0 }\nsteps:\n  - send: 2\n    as: first\n    out: 2\n  - clock.advance: 99ms\n  - await: first\n  - clock.advance: 1ms\n"),
        Outcome::Hung
    );
    assert_eq!(
        run("world: { clock: { at: 0 } }\nsut: { sent: 0 }\nsteps:\n  - send: 2\n    as: first\n    out: 2\n  - clock.advance: 50ms\n"),
        Outcome::Hung
    );
}

#[test]
fn a_sync_step_in_flight_needs_no_name() {
    expect(&pacer("world: { clock: { at: 0 } }\nsut: { sent: 0 }\nsteps:\n  - send: 2\n    out: 2\n  - clock.advance: 100ms\n")).eq("<passed>");
}

#[sim_test]
async fn a_sync_step_that_blocks_under_run_in_is_refused(sim: Sim) {
    let f = Pacer::scenario("sut: { sent: 0 }\nsteps:\n  - send: 2\n    as: first\n    out: 2\n").run_in(&sim);
    let r = AssertUnwindSafe(f);
    let msg = futures_catch(r).await;
    expect(&msg).contains_substring("at steps[0] `send`: the step blocks its thread (it waits on the clock until t+0.1s) under `run_in(&sim)`");
}

async fn futures_catch(f: AssertUnwindSafe<Run<()>>) -> String {
    let mut f = f;
    poll_fn(|cx| match catch_unwind(AssertUnwindSafe(|| Pin::new(&mut f.0).poll(cx))) {
        Ok(Poll::Ready(())) => Poll::Ready(String::from("passed")),
        Ok(Poll::Pending) => Poll::Pending,
        Err(e) => Poll::Ready(e.downcast_ref::<String>().cloned().unwrap_or_default()),
    })
    .await
}

// ---------------------------------------------------------------- silent passes

#[test]
fn a_scenario_that_checks_nothing_fails() {
    for yaml in [
        "sut: { sent: 0 }",
        "sut: { sent: 0 }\nexpect: { .. }",
        "world: { clock: { at: 0 } }\nsut: { sent: 0 }\nsteps:\n  - flush\nexpect: { .. }",
    ] {
        let f = pacer(yaml);
        expect(&f).contains_substring("this scenario checks nothing: give it an `expect:`");
    }
}

#[test]
fn an_unchecked_step_output_fails_and_await_checks_completion_only() {
    let f = pacer("world: { clock: { at: 0 } }\nsut: { sent: 0 }\nsteps:\n  - send: 2\n  - clock.advance: 100ms\nexpect: { sent: 2 }");
    expect(&f).contains_substring("at steps[0] `send`: returned 2, and nothing checks it: add `out:`");
    let f = pacer("world: { clock: { at: 0 } }\nsut: { sent: 0 }\nsteps:\n  - send: 2\n    as: first\n  - clock.advance: 100ms\n  - await: first\nexpect: { sent: 2 }");
    expect(&f).contains_substring("`await: first` checks that the step completed, not its value");
    expect(&pacer(
        "world: { clock: { at: 0 } }\nsut: { sent: 0 }\nsteps:\n  - send: 2\n    as: first\n  - clock.advance: 100ms\n  - await: first\n    out: 2\nexpect: { sent: 2 }",
    ))
    .eq("<passed>");
}

#[test]
fn an_as_name_may_not_hide_a_path_of_the_report_or_a_word_of_the_language() {
    let f = pacer("world: { clock: { at: 0 } }\nsut: { sent: 0 }\nsteps:\n  - send: 2\n    as: sent\n  - clock.advance: 100ms\nexpect: { sent: 2 }");
    expect(&f).contains_substring("steps[0].as: `sent` is also the sut's `sent`, and `$ref: sent…` would read the step's output instead of it");
    // Every load error of a scenario of steps arrives from the run (`try_run`'s `Err`).
    let f = Pacer::scenario("world: { clock: { at: 0 } }\nsteps:\n  - send: 2\n    as: await\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("steps[0].as: `await` is a word of the scenario language");
    let f = Pacer::scenario("world: { clock: { at: 0 } }\nsteps:\n  - send: 2\n    as: a\n  - send: 3\n    as: a\n")
        .try_run()
        .unwrap_err()
        .to_string();
    expect(&f).contains_substring("steps[1].as: `a` is already the name of steps[0]");
}

#[sim_test]
async fn a_run_dropped_after_a_poll_fails(sim: Sim) {
    // Under `run_in`, `clock.advance:` awaits the sim, so the run pends part-way.
    let mut run =
        Gateway::scenario("steps:\n  - place_sell: { price: 4.10, qty: 3 }\n    as: ask\n    out: { id: 1, .. }\n  - clock.advance: 1s\nexpect: { asks: [{ id: 1, .. }], .. }\n").run_in(&sim);
    let w = Waker::noop();
    expect(&Pin::new(&mut run).poll(&mut Context::from_waker(w)).is_pending()).eq(true);
    let msg = caught(|| drop(run));
    expect(&msg).contains_substring("the scenario's run was dropped at steps[1] before it finished (a `select!` or a `timeout` that dropped it?)");
}

#[sim_test]
async fn a_file_clock_positions_the_sim_under_run_in(sim: Sim) {
    Gateway::scenario("world: { clock: { at: 2026-12-04T14:30:00Z } }\nsteps:\n  - place_sell: { price: 4.10, qty: 3 }\n    out: { id: 1, .. }\n")
        .run_in(&sim)
        .await;
    expect(&sim.clock().wall_now().to_string()).eq("2026-12-04T14:30:00.000000000Z");
    let r = futures_catch(AssertUnwindSafe(
        Gateway::scenario("world: { clock: { at: 0 } }\nsteps:\n  - place_sell: { price: 4.10, qty: 3 }\n    out: { id: 1, .. }\n").run_in(&sim),
    ))
    .await;
    expect(&r).contains_substring("clock: at: 1970-01-01T00:00:00.000000000Z is earlier than the sim's clock (2026-12-04T14:30:00.000000000Z)");
}
