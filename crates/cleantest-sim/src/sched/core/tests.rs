//! The scheduler's state driven by hand: each test plays the threads' calls and reads the
//! choices, the time and the reports.

use core::{
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use std::{
    boxed::Box,
    sync::{Arc, Mutex},
    vec,
    vec::Vec,
};

use super::{Config, Core, Events, Next, Point, Recording, Stalled, StopKind, Wait, Woke};
use crate::sched::{
    place::{Fired, Home, MachineId},
    rule::TimeRule,
    schedule::Rng,
    words::Words,
};
use cleantest_process::kernel::FutexKey;
use worldports::Watched;

/// A rule with small counts, so a test reaches each report in a few points.
fn small() -> TimeRule {
    TimeRule {
        idle_after: 2,
        force_after: 6,
        stuck_after: 10,
        max_unyielding: 200,
        horizon: Duration::from_secs(10),
        ..TimeRule::default()
    }
}

fn core(seed: u64, rule: TimeRule, replay: Option<Recording>) -> Core {
    let mut core = Core::new(Config {
        seed,
        rule,
        start: 0,
        cycles_fail: false,
        replay,
        machines: Vec::new(),
        real: false,
    });
    assert_eq!(core.spawn("main", Home::NONE), 0);
    core
}

fn running(next: Next) -> usize {
    match next {
        Next::Run(t) => t,
        Next::Idle | Next::Stop => panic!("the run stopped"),
    }
}

/// Three threads that each pass `points` plain points and end; returns the order they ran in.
fn three_workers(core: &mut Core, points: u32) -> Vec<usize> {
    let mut left = [points; 3];
    core.spawn("a", Home::NONE);
    core.spawn("b", Home::NONE);
    let mut order = Vec::new();
    let mut next = core.first();
    while let Next::Run(t) = next {
        order.push(t);
        next = if left[t] == 0 {
            core.end(t)
        } else {
            left[t] -= 1;
            core.point(t, Point::Plain)
        };
    }
    order
}

/// How many of `n` seeds run: a twentieth under Miri, which is a thousand times slower.
const fn runs(n: u64) -> u64 {
    if cfg!(miri) { n.div_ceil(20) } else { n }
}

/// The watchdog stops a run whose lock is waited for, and its holder lets go of it as it unwinds:
/// the hand-over is not recorded, so the recording is the same whenever it is read.
#[test]
fn a_stopped_run_records_no_more() {
    let mut run = core(7, small(), None);
    let reader = run.spawn("reader", Home::NONE);
    let mut at = running(run.first());
    run.locked(0, 0x10);
    while at != reader {
        at = running(run.point(at, Point::Plain));
    }
    assert_eq!(running(run.block(reader, Wait::Lock(0x10), u64::MAX)), 0);
    run.stall(Stalled::NoPoint, Duration::from_secs(3));
    let (choices, points) = (run.choices().to_vec(), run.points());
    run.unlock(0x10);
    assert_eq!((run.choices(), run.points()), (&choices[..], points));
}

#[test]
fn one_seed_makes_one_order_and_its_recording_replays_it() {
    let mut first = core(42, small(), None);
    let order = three_workers(&mut first, 4);
    let mut again = core(42, small(), None);
    assert_eq!(three_workers(&mut again, 4), order);
    let mut other = core(43, small(), None);
    assert_ne!(three_workers(&mut other, 4), order, "another seed, another order");

    // The replay's seed is not the recording's: every choice comes from the recording.
    let mut replay = core(0, small(), Some(Recording::of(first.choices().to_vec())));
    assert_eq!(three_workers(&mut replay, 4), order);
    assert_eq!(replay.choices(), first.choices());
    assert!(replay.stopped().is_none());
}

#[test]
fn a_replay_that_departs_or_outruns_its_recording_is_stopped_there() {
    let mut first = core(42, small(), None);
    three_workers(&mut first, 4);
    // One point more than was recorded.
    let mut longer = core(0, small(), Some(Recording::of(first.choices().to_vec())));
    three_workers(&mut longer, 5);
    assert_eq!(longer.stopped().map(|s| s.kind), Some(StopKind::RecordingEnded));
    // A recording that names a thread the replay never started.
    let mut departed = core(0, small(), Some(Recording::of(vec![9])));
    assert_eq!(departed.first(), Next::Stop);
    let stop = departed.stopped().expect("stopped");
    assert_eq!((stop.kind, stop.point), (StopKind::Departed, 0));
}

#[test]
fn a_thread_at_a_spin_point_gives_way_to_every_thread_that_can_run() {
    for seed in 0..runs(50) {
        let mut c = core(seed, small(), None);
        c.spawn("worker", Home::NONE);
        let mut t = running(c.first());
        // Whoever spins, the other runs next, however the seed falls.
        for _ in 0..20 {
            let next = running(c.point(t, Point::Spin));
            assert_ne!(next, t, "seed {seed}: a spinning thread ran twice in a row beside a runnable one");
            c.changed(Some(next), false);
            t = next;
        }
    }
}

/// `sim_same_instant`: every wait due at one instant is woken by one move, and an advance of
/// the clock to that instant is woken last, once the others have run.
#[test]
fn sim_same_instant() {
    let mut c = core(7, small(), None);
    for name in ["s1", "s2", "advancer"] {
        c.spawn(name, Home::NONE);
    }
    // Each thread blocks at its first turn: 1 and 2 sleep to 1000, 3 advances to 1000, and
    // the run's own thread joins the advancer.
    let mut next = c.first();
    for _ in 0..4 {
        let t = running(next);
        next = match t {
            0 => c.block(0, Wait::Join(3), u64::MAX),
            3 => c.block(3, Wait::Advance, 1000),
            t => c.block(t, Wait::Sleep, 1000),
        };
    }
    // All four are blocked: time moved to 1000 in one move, and a sleeper runs, not the advancer.
    assert_eq!(c.now(), 1000);
    let first = running(next);
    assert!(first == 1 || first == 2, "thread {first} ran first at the instant");
    assert_eq!(c.woke(first), Woke::TimedOut);
    let second = running(c.end(first));
    assert!(second == 1 || second == 2, "the advance was woken before the second sleeper ran");
    // With both sleepers gone, the advance is woken, at the same instant.
    assert_eq!(running(c.end(second)), 3);
    assert_eq!((c.now(), c.woke(3)), (1000, Woke::Granted));
    assert_eq!(running(c.end(3)), 0);
    assert_eq!(c.end(0), Next::Stop);
    assert!(c.stopped().is_none());
}

/// `sim_zero_move`: an advance of the clock by nothing ends by a move of no length, which is
/// not time moving: the budget's count goes on.
#[test]
fn sim_zero_move() {
    let rule = TimeRule { max_unyielding: 12, ..small() };
    let mut c = core(1, rule, None);
    assert_eq!(running(c.first()), 0);
    let mut stopped = false;
    for _ in 0..20 {
        match c.block(0, Wait::Advance, 0) {
            Next::Run(0) => assert_eq!((c.now(), c.woke(0)), (0, Woke::Granted)),
            Next::Run(t) => panic!("thread {t} ran"),
            Next::Idle => panic!("time is simulated: the token is never free"),
            Next::Stop => {
                stopped = true;
                break;
            }
        }
    }
    assert!(stopped, "twenty moves of no length passed a budget of twelve points");
    assert_eq!(c.stopped().map(|s| s.kind), Some(StopKind::Budget));
    assert_eq!(c.now(), 0);
}

#[test]
fn no_runnable_thread_and_nothing_pending_is_a_deadlock_naming_each_wait() {
    let mut c = core(1, small(), None);
    c.spawn("parked", Home::NONE);
    let mut next = c.first();
    for _ in 0..2 {
        next = match running(next) {
            0 => c.block(0, Wait::Join(1), u64::MAX),
            _ => c.block(1, Wait::Park, u64::MAX),
        };
    }
    assert_eq!(next, Next::Stop);
    let stop = c.stopped().expect("stopped");
    assert_eq!(stop.kind, StopKind::Deadlock);
    assert!(
        stop.report.contains("`main`") && stop.report.contains("the end of `parked`") && stop.report.contains("an unpark"),
        "{}",
        stop.report
    );
}

#[test]
fn a_cycle_of_waits_with_no_deadline_is_named_when_nothing_else_can_run() {
    let mut c = core(1, small(), None);
    c.spawn("other", Home::NONE);
    c.spawn("bystander", Home::NONE);
    c.locked(0, 0x10);
    c.locked(1, 0x20);
    // The bystander runs on after the cycle closes: the run ends when it has.
    let mut next = c.first();
    let mut blocked = [false; 2];
    let mut left = 5;
    while let Next::Run(t) = next {
        next = match t {
            2 if left == 0 => c.end(2),
            2 => {
                left -= 1;
                c.point(2, Point::Plain)
            }
            t => {
                blocked[t] = true;
                c.block(t, Wait::Lock(if t == 0 { 0x20 } else { 0x10 }), u64::MAX)
            }
        };
    }
    assert_eq!((blocked, left), ([true, true], 0));
    let stop = c.stopped().expect("stopped");
    assert_eq!(stop.kind, StopKind::Deadlock);
    assert!(
        stop.report.contains("cycle") && stop.report.contains("held by `main`") && stop.report.contains("held by `other`"),
        "{}",
        stop.report
    );
}

#[test]
fn a_cycle_a_deadline_breaks_is_noted_and_the_run_goes_on() {
    let mut c = core(1, small(), None);
    c.spawn("other", Home::NONE);
    c.locked(0, 0x10);
    c.locked(1, 0x20);
    let mut next = c.first();
    for _ in 0..2 {
        next = match running(next) {
            0 => c.block(0, Wait::Lock(0x20), 5_000),
            _ => c.block(1, Wait::Lock(0x10), u64::MAX),
        };
    }
    // The deadline broke the cycle: the run's own thread runs at 5000, timed out.
    assert_eq!((running(next), c.now(), c.woke(0)), (0, 5_000, Woke::TimedOut));
    assert!(c.stopped().is_none());
    assert_eq!(c.notes().len(), 1, "{:?}", c.notes());
    assert!(c.notes()[0].starts_with("cycle:"), "{:?}", c.notes());
}

#[test]
fn a_wait_past_the_horizon_with_nothing_else_to_run_ends_the_run_there() {
    let mut c = core(1, small(), None);
    assert_eq!(running(c.first()), 0);
    assert_eq!(c.block(0, Wait::Sleep, 11_000_000_000), Next::Stop);
    assert_eq!(c.stopped().map(|s| s.kind), Some(StopKind::Horizon));
}

#[test]
fn threads_that_only_spin_with_nothing_due_are_a_livelock() {
    let mut c = core(1, small(), None);
    c.spawn("other", Home::NONE);
    let mut next = c.first();
    let mut points = 0;
    while let Next::Run(t) = next {
        next = c.point(t, Point::Spin);
        points += 1;
        assert!(points < 200, "no livelock after {points} spin points");
    }
    assert_eq!(c.stopped().map(|s| s.kind), Some(StopKind::Livelock));
}

#[test]
fn a_loop_that_passes_no_spin_point_runs_out_the_budget() {
    let mut c = core(1, small(), None);
    let mut next = c.first();
    let mut points = 0_u64;
    while let Next::Run(t) = next {
        next = c.point(t, Point::Plain);
        points += 1;
        assert!(points < 1_000, "no report after {points} points");
    }
    let stop = c.stopped().expect("stopped");
    assert_eq!((stop.kind, points), (StopKind::Budget, 200));
    assert!(stop.report.contains("spin_hint"), "{}", stop.report);
}

#[test]
fn an_unlock_wakes_a_waiter_and_a_wake_wakes_as_many_as_it_names() {
    let mut c = core(5, small(), None);
    for name in ["w1", "w2", "w3"] {
        c.spawn(name, Home::NONE);
    }
    c.locked(0, 0x10);
    let mut next = c.first();
    // The three workers wait on one word; the run's own thread spins meanwhile.
    let mut waiting = 0;
    while waiting < 3 {
        next = match running(next) {
            0 => c.point(0, Point::Plain),
            t => {
                waiting += 1;
                c.block(t, Wait::Futex(FutexKey::Private(0x99)), u64::MAX)
            }
        };
    }
    assert_eq!(running(next), 0);
    assert_eq!(c.futex_wake(FutexKey::Private(0x99), 2, u32::MAX), 2);
    assert_eq!(c.futex_wake(FutexKey::Private(0x77), 1, u32::MAX), 0, "nobody waits on that word");
    let mut ran = Vec::new();
    let mut next = c.block(0, Wait::Park, u64::MAX);
    while let Next::Run(t) = next {
        ran.push(t);
        next = c.end(t);
    }
    assert_eq!(ran.len(), 2, "two of the three were woken: {ran:?}");
    assert_eq!(c.stopped().map(|s| s.kind), Some(StopKind::Deadlock));
}

#[test]
fn a_masked_wake_reaches_only_a_waiter_whose_mask_shares_a_bit() {
    let mut c = core(5, small(), None);
    for name in ["low", "high"] {
        c.spawn(name, Home::NONE);
    }
    let mut next = c.first();
    let mut waiting = 0;
    while waiting < 2 {
        next = match running(next) {
            0 => c.point(0, Point::Plain),
            t => {
                waiting += 1;
                c.futex_mask(t, if t == 1 { 0b01 } else { 0b10 });
                c.block(t, Wait::Futex(FutexKey::Private(0x99)), u64::MAX)
            }
        };
    }
    assert_eq!(running(next), 0);
    assert_eq!(c.futex_wake(FutexKey::Private(0x99), 2, 0b100), 0, "no waiter shares the bit");
    assert_eq!(c.futex_wake(FutexKey::Private(0x99), 2, 0b10), 1, "only `high` shares it");
    let mut ran = Vec::new();
    let mut next = c.block(0, Wait::Park, u64::MAX);
    while let Next::Run(t) = next {
        ran.push(t);
        next = c.end(t);
    }
    assert_eq!(ran, [2], "the wake reached `high` alone");
}

/// A part's events as a test registers them: the instants pending, and how many have fired.
struct Pending(Arc<Mutex<(Vec<u64>, u64)>>);

impl Events for Pending {
    fn next(&self) -> Option<u64> {
        self.0.lock().expect("the events").0.iter().copied().min()
    }
    fn fire(&mut self, now: u64) -> Fired {
        let mut pending = self.0.lock().expect("the events");
        let before = pending.0.len();
        pending.0.retain(|at| *at > now);
        let fired = (before - pending.0.len()) as u64;
        pending.1 += fired;
        Fired::on(MachineId::NONE, fired)
    }
}

/// `sim_event_for_now`: an event a thread's own call registers for the present instant (a
/// completion with no latency) is delivered at that call's end, by no move of time, while
/// another thread is still running; and it resets no count.
#[test]
fn sim_event_for_now() {
    let mut c = core(3, small(), None);
    c.spawn("worker", Home::NONE);
    let events = Arc::new(Mutex::new((Vec::new(), 0)));
    c.add_events(Box::new(Pending(Arc::clone(&events))), 0);
    let mut next = c.first();
    for _ in 0..3 {
        next = c.point(running(next), Point::Plain);
    }
    let before = c.since_move;
    // The running thread's call registers the event, and its point follows.
    events.lock().expect("the events").0.push(0);
    running(c.point(running(next), Point::Plain));
    assert_eq!(events.lock().expect("the events").1, 1, "delivered at the call's end");
    assert_eq!(c.now(), 0, "by no move of time");
    assert!(c.since_move > before, "the budget's count goes on");
}

/// A spin of two points a round, only one of which looks at the deadline, beside an event far
/// behind it: the spin ends at its deadline. Its glance alone could go to the other point.
#[test]
fn a_spin_of_two_points_ends_at_its_deadline() {
    for seed in 0..runs(20) {
        let mut c = core(seed, small(), None);
        let far = c.spawn("sleeper", Home::NONE);
        let mut at = running(c.first());
        while at != far {
            at = running(c.point(at, Point::Plain));
        }
        assert_eq!(running(c.block(far, Wait::Sleep, 1_000_000)), 0);
        c.spinning(0, Some(5_000));
        // Time moves as the fourth point in vain is passed: the loop looks at every odd one.
        let mut points = 0;
        while points % 2 == 0 || c.now() < 5_000 {
            assert_eq!(running(c.point(0, Point::Spin)), 0);
            points += 1;
        }
        assert_eq!(c.now(), 5_000, "seed {seed}");
    }
}

/// A card that writes a word of the program's when its event comes.
struct Writes(Option<u64>, Arc<AtomicU32>);

impl Events for Writes {
    fn next(&self) -> Option<u64> {
        self.0
    }
    fn fire(&mut self, now: u64) -> Fired {
        let due = self.0.take_if(|at| *at <= now).is_some();
        if due {
            self.1.store(1, Ordering::Release);
        }
        Fired::on(MachineId::NONE, u64::from(due))
    }
}

/// A machine's card, which has something to say at each thousandth tick until `last`.
struct Ticks {
    machine: MachineId,
    next: u64,
    last: u64,
}

impl Events for Ticks {
    fn next(&self) -> Option<u64> {
        (self.next <= self.last).then_some(self.next)
    }
    fn fire(&mut self, now: u64) -> Fired {
        let due = Events::next(self).is_some_and(|at| at <= now);
        if due {
            self.next += 1_000;
        }
        Fired::on(self.machine, u64::from(due))
    }
}

/// Both machines have a card, which is asked at each move of time, and one card has events: its
/// machine's poller counts afresh at each, and the other's has a glance.
#[test]
fn an_event_wakes_the_machine_it_reached_alone() {
    const EVENTS: u64 = 10;
    let mut c = core(1, small(), None);
    for (place, last) in [(0, EVENTS * 1_000), (1, 0)] {
        let machine = MachineId::at(place);
        c.spawn("poller", Home { process: 1, machine });
        c.add_events(Box::new(Ticks { machine, next: 1_000, last }), 0);
    }
    let mut at = running(c.first());
    let mut looks = [0; 3];
    while c.now() < EVENTS * 1_000 {
        if c.now() >= 1_000 {
            looks[at] += 1;
        }
        at = running(if at == 0 { c.block(0, Wait::Sleep, 1_000_000) } else { c.point(at, Point::Spin) });
    }
    assert_eq!(looks[2], EVENTS - 1, "a glance an event");
    assert!(looks[1] > 2 * looks[2], "{looks:?}");
}

/// Two pollers come to rest, one of them by the other's last look, while the thread of another
/// machine that had just given way to both waits for its turn: it has one all the same, beside a
/// neighbour that never gives way.
#[test]
fn a_machine_that_comes_to_rest_is_in_nobodys_way() {
    for seed in 0..runs(50) {
        let mut c = core(seed, small(), None);
        let home = |place| Home {
            process: 1,
            machine: MachineId::at(place),
        };
        c.spawn("poller", home(0));
        c.spawn("poller", home(0));
        let polite = c.spawn("polite", home(1));
        let busy = c.spawn("busy", home(1));
        let mut at = running(c.first());
        let mut waits = 0;
        for _ in 0..150 {
            waits = if at == polite { 0 } else { waits + 1 };
            assert!(waits < 60, "seed {seed}: no turn for {waits} points");
            at = running(match at {
                0 => c.block(0, Wait::Sleep, u64::MAX),
                _ if at == busy => c.point(at, Point::Plain),
                _ => c.point(at, Point::Spin),
            });
        }
    }
}

/// Threads of two machines work, poll, block and end at random, while either machine is made to stand
/// still and go on at random: whoever is chosen is on neither still machine, and the run ends.
#[test]
fn nobody_on_a_still_machine_is_chosen_and_somebody_always_is() {
    for seed in 0..runs(400) {
        let mut draws = Rng::new(seed);
        let mut c = core(seed, small(), None);
        let place = |t: usize| MachineId::at(t % 2);
        for t in 1..=4 {
            c.spawn("its", Home { process: 1, machine: place(t) });
        }
        let mut left = [60; 5];
        let mut next = c.first();
        let mut ends = [0; 2];
        while let Next::Run(me) = next {
            assert!(me == 0 || ends[me % 2] <= c.now(), "seed {seed}: thread {me} has a turn at {}", c.now());
            left[me] -= 1;
            if left[me] == 0 {
                next = c.end(me);
                continue;
            }
            let until = c.now() + draws.below(40) as u64;
            next = match draws.below(8) {
                0 => {
                    let which = draws.below(2);
                    c.stand_still(MachineId::at(which), Some(until));
                    ends[which] = until.max(ends[which]);
                    c.point(me, Point::Plain)
                }
                1 => {
                    let which = draws.below(2);
                    c.go_on(MachineId::at(which));
                    ends[which] = 0;
                    c.point(me, Point::ClockRead)
                }
                2 => c.block(me, Wait::Sleep, until),
                3 => c.block(me, Wait::Futex(FutexKey::Private(8)), until),
                4 => {
                    c.changed(Some(me), true);
                    c.point(me, Point::Plain)
                }
                _ => c.point(me, Point::Spin),
            };
        }
        assert!(c.stopped().is_none(), "seed {seed}: {:?}", c.stopped());
    }
}

/// Nobody gives up the token over the card's write, and the thread that waits on the word has it at
/// that instant.
#[test]
fn a_word_that_a_card_writes_wakes_who_waits_on_it() {
    let word = Arc::new(AtomicU32::new(0));
    let mut c = core(3, small(), None);
    c.add_events(Box::new(Writes(Some(4_000), Arc::clone(&word))), 0);
    let far = c.spawn("sleeper", Home::NONE);
    let mut at = running(c.first());
    while at != far {
        at = running(c.point(at, Point::Plain));
    }
    assert_eq!(running(c.block(far, Wait::Sleep, 1_000_000)), 0);
    let seen = Words::read(&[Watched::from(&*word)]).expect("a plain word");
    // SAFETY: the word outlives the scheduler's state, which is dropped first.
    assert!(unsafe { c.watch(0, seen) }, "nobody has written it yet");
    assert_eq!(running(c.block(0, Wait::Words, 900_000)), 0);
    assert_eq!((c.now(), c.woke(0)), (4_000, Woke::Granted));
}
