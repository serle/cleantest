# Time

A test of a two-second timeout that waits two seconds is slow, and one that waits a little less fails
on a busy machine. In a world, time is a value that the test moves. This page shows how, in threads,
in async tasks and in scenarios.

## A clock

`w.clock()` is the program's clock. It answers three questions:

<!-- diagram -->
```text
   now()                what time is it?        a Timestamp, shown as t+12.5s
   sleep_by(t)          wake me at t            blocks the thread
   sleep_by_async(t)    wake me at t            a future, for async code

                 on Host                         in a plain test
   now           the machine's clock             the time the test set
   sleep_by      the thread sleeps               the thread waits until the test moves time past t
```

A `Timestamp` is the time since the clock's start. The calendar's time is another question,
`clock.wall_now()`. In a test the clock is a `SimClock`. It starts at 0 and moves in two ways only:
`advance(d)` and `advance_to(t)`. Its clones share one time.

This is a clock that the *test* moves. In a [sweep](10-finding-races.md#time-in-a-sweep) cleantest
moves it instead.

## A thread that waits

This dialer waits before it tries again, and doubles the wait each time. It reads the clock of its world:

<!-- file: tests/runner/fixtures/programs/src/reconnect.rs -->
```rust
//! A reconnecting dialer for an SPX market-data line: it dials, and while the line is down it
//! waits `base`, then twice that, then twice again, up to a minute, between tries. A
//! synchronous worker: it blocks its thread between tries, on its world's clock.
use core::time::Duration;
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use worldports::{Clock, World};
use worldports_host::Host;

/// The longest wait between tries, however long the line stays down.
pub const MAX_WAIT: Duration = Duration::from_secs(60);

/// The dialer. Clones share one count of tries, so a test can watch a worker's progress.
#[derive(Clone, Debug)]
pub struct Reconnect<W: World = Host> {
    w: W,
    base: Duration,
    tries: Arc<AtomicU32>,
}

impl Reconnect {
    /// Creates a dialer on the real machine, first waiting `base` between tries.
    #[must_use]
    pub fn new(base: Duration) -> Self {
        Self::in_world(Host, base)
    }
}

impl<W: World> Reconnect<W> {
    /// Creates a dialer in world `w`, first waiting `base` between tries.
    #[must_use]
    pub fn in_world(w: W, base: Duration) -> Self {
        Self { w, base, tries: Arc::default() }
    }
    /// Returns the tries so far.
    #[must_use]
    pub fn tries(&self) -> u32 {
        // A progress count: it publishes no other data, so no ordering is needed.
        self.tries.load(Ordering::Relaxed)
    }
    /// Dials until `dial` connects, backing off between tries, and returns the number of tries it took.
    pub fn run(&self, mut dial: impl FnMut() -> bool) -> u32 {
        let mut wait = self.base.min(MAX_WAIT);
        loop {
            let n = self.tries.fetch_add(1, Ordering::Relaxed) + 1;
            if dial() {
                return n;
            }
            let clock = self.w.clock();
            clock.sleep_by(clock.now() + wait);
            wait = wait.saturating_mul(2).min(MAX_WAIT);
        }
    }
}
```

<!-- file: tests/runner/runner-tests/tests/guide_time_backoff.rs -->
```rust
//! A synchronous worker on a simulated clock. The worker blocks its
//! thread on the clock, and `advance` runs it until it waits on the clock again.
use core::time::Duration;

use cleantest::prelude::*;
use programs::reconnect::Reconnect;
use worldports::prelude::*;

#[test]
fn the_second_dial_waits_the_whole_backoff() {
    let w = SimWorld::new();
    let clock = w.clock();
    let dialer = Reconnect::in_world(w, Duration::from_secs(2));
    let worker = {
        let dialer = dialer.clone();
        let mut up = 0;
        clock.spawn(move || {
            dialer.run(|| {
                up += 1;
                up == 3
            })
        })
    };

    clock.advance(Duration::from_millis(1999));
    expect(&dialer.tries()).eq(1);
    clock.advance(Duration::from_millis(1));
    expect(&dialer.tries()).eq(2);

    clock.advance(Duration::from_secs(4));
    expect(&worker.join()).eq(3);
}
```

`advance(d)` does not jump over anything. It goes to each instant at which some thread wants to wake,
in order, wakes it, and waits until that thread sleeps on the clock again or ends:

<!-- diagram -->
```text
   a first wait of 2 s:     dial            dial                              dial
                            t+0 ─────────── t+2s ──────────────────────────── t+6s
   advance(1999ms)          ├─────────────►  nobody to wake
   advance(1ms)                           ├► wakes the dialer, waits until it sleeps again
   advance(4s)                              ├────────────────────────────────► wakes it; it connects
```

`clock.spawn(|| ..)` starts a thread that the clock counts from the beginning. Any other thread counts
from its first `sleep_by`.

## An async task

`#[cleantest::sim_test]` runs an async test on `Sim`, an executor with one thread whose time is a
`SimClock`. `sim.world()` is a world on that clock:

<!-- file: tests/runner/runner-tests/tests/guide_time_sim.rs -->
```rust
//! Async tasks on a simulated clock. `sim.advance(d).await` fires every
//! timer due by then and runs every task it wakes before it returns.
use core::time::Duration;

use cleantest::prelude::*;
use programs::gateway::{Gateway, GatewayConfig};

#[cleantest::sim_test]
async fn the_ack_arrives_after_the_venue_latency(sim: Sim) {
    let gw = Gateway::in_world(sim.world(), GatewayConfig { latency: Duration::from_millis(250) });
    let seller = gw.clone();
    let sell = sim.spawn(async move { seller.place_sell(4.10, 3).await });

    sim.advance(Duration::from_millis(249)).await;
    expect(&gw.best_ask()).none();
    sim.advance(Duration::from_millis(1)).await;
    expect(&gw.best_ask()).some(4.10);
    expect(&sell.await.qty).eq(3); // the task's output: the ask it placed
}
```

`sim.spawn(f)` starts a task, and what it returns is a future of the task's result.
`sim.advance(d).await` fires each timer that is due, in order, and runs the tasks it wakes until none
can go on.

## A scenario

`world: { clock: { at: .. } }` gives the scenario a clock that moves, and `clock.advance: 250ms` is a
step that moves it. `at` is 0 or a date and time, `2026-12-04T14:30:00Z`.

`Blotter` rests orders. An order for the `day` is live until the market closes:

<!-- file: tests/runner/runner-tests/tests/guide_time_scenario.rs -->
```rust
//! A scenario's clock. `world: { clock: }` starts it, `clock.advance:` moves it, and a
//! checkpoint with `eventually:` samples the SUT while advancing it.
use cleantest::prelude::*;
use programs::blotter::Blotter;

#[test]
fn day_orders_stop_at_the_close() {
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
          - expect: { orders: [{ live: false, .. }, { live: true, .. }], .. }
            eventually: { within: 5s, every: 1s }
        ",
    )
    .run();
}
```

An expectation can poll. `eventually: { within: 5s, every: 1s }` moves time on until the check holds
or the five seconds are over. `consistently: { during: 1s, every: 250ms }` wants it to hold at every
look.

A duration is a number and one unit: `ns`, `us`, `ms`, `s`, `min` or `h`. `m` is refused, because in a
size it means mebibytes. A type's own configuration reads the same grammar with
`#[serde(with = "cleantest_contract::duration")]`.

Without `world.clock` the scenario's clock stands at 0, and a step that would move it or poll on it is
refused when the file is loaded.

## Two steps at once

An order takes 250 ms to reach the venue. What if a cancel is sent in that time? A step that waits on
the clock is *in flight*, and the steps after it run:

<!-- diagram -->
```text
   t+0                t+250ms                             t+500ms
   place_sell ───────►│ the sell rests, with id 1
   clock.advance ────►│
                      │ buy ─────────────────────────────►│ filled: it was sent first
                      │ cancel ──────────────────────────►│ refused: the sell is gone
                      │ expect: the sell still rests      │
                      │ clock.advance ───────────────────►│
```

<!-- file: tests/runner/runner-tests/tests/guide_time_in_flight.rs -->
```rust
//! Steps in flight. Each gateway verb waits 250ms on the scenario's clock
//! for the venue, so it goes in flight, and the steps after it run while it waits. A step is
//! named (`as:`) only where a later step reads it: `ask`, for its id. The buy and the cancel
//! race; the buy was sent first, so it wins. The `await: ask` follows the `clock.advance:` that
//! completes the sell, so it states the order for the reader and checks nothing; a closing
//! `await:` is optional too: the scenario's end waits for a step still in flight.
use cleantest::prelude::*;
use programs::gateway::Gateway;

#[tokio::test]
async fn a_cancel_that_races_a_fill_is_refused() {
    Gateway::scenario(
        r"
        world: { clock: { at: 2026-12-04T14:30:00Z } }
        sut: { latency: 250ms }
        steps:
          - place_sell: { price: 4.10, qty: 3 }
            as: ask
          - clock.advance: 250ms
          - await: ask
          - buy: { qty: 3, limit: 4.10 }
            out: [{ price: 4.10, qty: 3, .. }]
          - cancel: { $ref: ask.id }
            expect_error: { UnknownOrder: { id: 1 } }
          - expect: { asks: [{ id: 1, .. }], fills: [] }
          - clock.advance: 250ms
        expect: { asks: [], fills: [{ qty: 3, .. }] }
        ",
    )
    .run()
    .await;
}
```

- `as: ask` names a step, so that a later one can speak of it: `$ref: ask.id` is the id it returned.
- `await: ask` waits until that step is done. The end of the scenario waits for all of them.
- Two steps that are due at the same instant end in the order they were sent.

Only an `async fn(&self)` can share the type with the steps after it. A step that needs the type
while an `async fn(&mut self)` holds it fails, and the report names the holder.

The gateway's `latency` is read from `sut:`. It is configuration and not state, so its `Report`
leaves it out:

<!-- file: tests/runner/fixtures/programs/src/gateway.rs lines 106-111 -->
```rust
    async fn venue(&self) {
        if !self.latency.is_zero() {
            let clock = self.w.clock();
            clock.sleep_by_async(clock.now() + self.latency).await;
        }
    }
```

<!-- file: tests/runner/fixtures/programs/src/gateway.rs lines 137-176 -->
```rust
    /// Buys up to `qty` at `limit` or better and returns the fills, best price first.
    ///
    /// # Errors
    ///
    /// [`Reject::NoLiquidity`] when nothing rests at or under `limit`.
    #[verb]
    pub async fn buy(&self, qty: u32, limit: f64) -> Result<Vec<Fill>, Reject> {
        self.venue().await;
        let mut b = self.book.borrow_mut();
        let mut left = qty;
        let mut fills = vec![];
        while left > 0 && b.asks.first().is_some_and(|a| a.price <= limit) {
            let a = &mut b.asks[0];
            let take = left.min(a.qty);
            fills.push(Fill { price: a.price, qty: take, seq: a.id });
            a.qty -= take;
            left -= take;
            if a.qty == 0 {
                b.asks.remove(0);
            }
        }
        if fills.is_empty() {
            return Err(Reject::NoLiquidity { limit });
        }
        b.fills.extend(fills.iter().copied());
        Ok(fills)
    }
    /// Cancels a resting sell.
    ///
    /// # Errors
    ///
    /// [`Reject::UnknownOrder`] when no resting sell has `id`.
    #[verb]
    pub async fn cancel(&self, id: u64) -> Result<(), Reject> {
        self.venue().await;
        let mut b = self.book.borrow_mut();
        let before = b.asks.len();
        b.asks.retain(|a| a.id != id);
        if b.asks.len() == before { Err(Reject::UnknownOrder { id }) } else { Ok(()) }
    }
```

Inside a `sim_test`, `s.run_in(&sim).await` runs a scenario on the test's own clock.

## Wait for something to happen

A heartbeat is late. When does the session notice? `expect_eventually` takes the clock and a closure,
and looks every 10 ms, or every `.every(d)`, moving the clock between two looks:

<!-- file: tests/runner/runner-tests/tests/guide_time_heartbeat.rs -->
```rust
//! Wait for something to happen. Each sample advances the simulated
//! clock by `every`, so five simulated seconds take no wall time.
use core::time::Duration;

use cleantest::prelude::*;
use programs::session::Session;
use worldports::prelude::*;

#[test]
fn the_session_drops_after_a_heartbeat_gap() {
    let w = SimWorld::new();
    let clock = w.clock();
    let mut session = Session::in_world(w, Duration::from_secs(3));
    clock.advance(Duration::from_secs(2));
    session.on_heartbeat();

    expect_consistently(&clock, || session.is_connected()).eq(true).during(Duration::from_secs(3));
    expect_eventually(&clock, || session.is_connected())
        .eq(false)
        .within(Duration::from_secs(2))
        .every(Duration::from_millis(100));
    expect(&clock.now().to_string()).eq("t+5.1s");
}
```

`.within(d)` is required. `expect_consistently` with `.during(d)` is the opposite: the check must hold
at every look. A failure says what the last look saw:

<!-- output: the failing line of `eventually_fails_at_the_deadline_with_the_last_value_and_simulated_times` in `tests/runner/runner-tests/tests/time/sim_time.rs`, which asserts it -->
```text
session.is_connected(): expected == false within 2s, last got true after 21 samples (2s)
```

In a scenario whose steps are code, `s.expect_eventually(..)` does the same on the scenario's clock.

## In production

<!-- file: tests/runner/fixtures/programs/src/session.rs -->
```rust
//! A market-data session that drops when the venue's heartbeats stop: connected while the last
//! heartbeat is within `gap` of now. Time comes only from its world's clock.
use core::time::Duration;

use worldports::{Clock, Timestamp, World};
use worldports_host::Host;

/// A heartbeat-watched session. Production writes `Session::new(gap)` and runs on the real
/// machine (`Host`); a test writes `Session::in_world(w, gap)` with its world.
#[derive(Debug)]
pub struct Session<W: World = Host> {
    w: W,
    gap: Duration,
    last: Timestamp,
}

impl Session {
    /// Creates a session on the real machine that has just heard from the venue, dropping after `gap`
    /// of silence.
    #[must_use]
    pub fn new(gap: Duration) -> Self {
        Self::in_world(Host, gap)
    }
}

impl<W: World> Session<W> {
    /// Creates a session in world `w` that has just heard from the venue, dropping after `gap` of
    /// silence.
    #[must_use]
    pub fn in_world(w: W, gap: Duration) -> Self {
        let last = w.clock().now();
        Self { w, gap, last }
    }
    /// Records a heartbeat from the venue.
    pub fn on_heartbeat(&mut self) {
        self.last = self.w.clock().now();
    }
    /// Returns `true` while the last heartbeat is within `gap` of now.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.w.clock().now() - self.last <= self.gap
    }
}
```

<!-- file: tests/runner/runner-tests/tests/guide_time_production.rs -->
```rust
//! The production side. `Session::new` reads the system clock; the code
//! never names a clock.
use core::time::Duration;

use cleantest::prelude::*;
use programs::session::Session;

#[test]
fn production_code_names_no_clock() {
    let session = Session::new(Duration::from_secs(3));
    expect(&session.is_connected()).eq(true);
}
```

`Session::new(gap)` names no clock and no world. On `Host` a read of the clock compiles to the same
code as one written by hand.

## Keep the wall clock out

One `std::time::Instant::now()` in the program and the test's clock is no longer the only one. clippy
can find such calls. Give it a list of the functions that reach the machine, each with what to use
instead:

<!-- file: tests/runner/runner-tests/tests/guide_clippy.toml -->
```toml
# The crate under test reaches the machine only through its world (`W: World`). An excerpt of
# cleantest's generated list: the wall clock, real sleeps, and the common doors to
# files, the environment, processes and the network, so a test's world sees every read.
disallowed-methods = [
    { path = "std::time::Instant::now", reason = "read time through the type's world: `w.clock()`" },
    { path = "std::time::SystemTime::now", reason = "read time through the type's world: `w.clock()`" },
    { path = "std::thread::sleep", reason = "wait through the type's world: `w.clock()` (`sleep_by`, `sleep_by_async`)" },
    { path = "tokio::time::sleep", reason = "wait through the type's world: `w.clock()` (`sleep_by_async`)" },
    { path = "tokio::time::interval", reason = "wait through the type's world: `w.clock()` (`sleep_by_async`)" },
    { path = "tokio::time::Instant::now", reason = "read time through the type's world: `w.clock()`" },
    { path = "std::fs::read", reason = "read files through the type's world: `w.fs()`" },
    { path = "std::fs::read_to_string", reason = "read files through the type's world: `w.fs()`" },
    { path = "std::fs::write", reason = "write files through the type's world: `w.fs()`" },
    { path = "std::fs::read_dir", reason = "read a directory through the type's world: `w.fs()`" },
    { path = "std::fs::metadata", reason = "read files through the type's world: `w.fs()`" },
    { path = "std::fs::create_dir_all", reason = "make directories through the type's world: `w.fs()`" },
    { path = "std::fs::remove_file", reason = "remove files through the type's world: `w.fs()`" },
    { path = "std::fs::rename", reason = "rename files through the type's world: `w.fs()`" },
    { path = "std::fs::File::open", reason = "open files through the type's world: `w.fs()`" },
    { path = "std::fs::File::create", reason = "open files through the type's world: `w.fs()`" },
    { path = "std::fs::OpenOptions::open", reason = "open files through the type's world: `w.fs()`" },
    { path = "std::env::var", reason = "read the environment through the type's world: `w.env()`" },
    { path = "std::env::var_os", reason = "read the environment through the type's world: `w.env()`" },
    { path = "std::env::vars", reason = "read the environment through the type's world: `w.env()`" },
    { path = "std::env::temp_dir", reason = "find the temporary directory through the type's world: `w.env().temp_dir()`" },
    { path = "std::process::Command::new", reason = "start a program through the type's world: `w.os().spawn(..)`; a verb of the test's own in a second process is a child (`w.child(name)`)" },
    { path = "std::net::TcpStream::connect", reason = "reach a service through the type's world: `w.endpoint(Port, addr)`" },
    { path = "std::net::UdpSocket::bind", reason = "reach a service through the type's world: `w.endpoint(Port, addr)`" },
    { path = "libc::shm_open", reason = "map shared memory through the type's world: `w.shm()`" },
    { path = "libc::memfd_create", reason = "map shared memory through the type's world: `w.shm()`" },
    { path = "libc::mmap", reason = "map shared memory through the type's world: `w.shm()`" },
    { path = "libc::open", reason = "open files through the type's world: `w.fs()`" },
    { path = "libc::dlopen", reason = "open a library through the type's world: `w.loader()`" },
    { path = "libc::dlsym", reason = "find a symbol through the type's world: `w.loader()`" },
    { path = "libc::syscall", reason = "make the system call through the type's world: `w.os()`" },
]
```

With that file beside `Cargo.toml`, `cargo clippy -- -D warnings` stops at a planted
`std::fs::read(..)` with "use of a disallowed method". These are the common ones.
The list of this guide's programs, `tests/runner/fixtures/programs/clippy.toml`, has 47.
`xtask/world-lint/clippy.toml` has every function of `std`, `libc`, `rustix` and `nix` that makes a
system call.

## On tokio

A program on tokio runs in `Host<TokioClock>`, the real machine with tokio's timers. `Host` alone is
`Host<SystemClock>`. Both come from `worldports-host`, the first with its feature `tokio`.

<!-- file: tests/runner/runner-tests/tests/guide_time_tokio.rs -->
```rust
//! Tokio's clock, for a SUT on tokio. Its caveat, shown: under paused
//! time tokio moves the clock by itself when every task waits.
use core::time::Duration;

use cleantest::prelude::*;
use worldports::{Timestamp, prelude::*};
use worldports_host::TokioClock;

#[tokio::test(start_paused = true)]
async fn tokio_advances_by_itself_when_idle() {
    let clock = TokioClock::starting(Timestamp::ZERO);
    tokio::time::advance(Duration::from_millis(250)).await;
    expect(&clock.now().to_string()).eq("t+0.25s");

    // Nobody advanced the clock an hour; tokio did, because the test was idle.
    clock.sleep_by_async(clock.now() + Duration::from_secs(3600)).await;
    expect(&clock.now().to_string()).eq("t+3600.25s");
}
```

`start_paused` is tokio's own simulated time. It differs in one way: when every task waits, tokio
moves time on by itself. Use `sim_test` and `sim.world()` when the test must decide.

## Limits

- **The clock sees only waits on the clock.** A thread that blocks on a channel or a `std` mutex looks
  busy, so `advance` waits for it, however long that takes. Let a worker idle on the clock, or run
  the test as a sweep, where locks and channels of the world are seen too.
- **One thread moves the clock:** the one that made it. An `advance` from another panics.
- **A wait that nothing ends hangs,** as in any test. Run under nextest with a limit
  ([In CI](20-in-ci.md#the-nextest-file)): the test is then ended and named.

## Next

[Async](08-async.md): the same checks and scenarios, with `.await`.
