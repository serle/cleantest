//! A simulated card from outside this workspace's crates (`toycard`), driven through its C
//! library: one program in a world whose threads run free and in scheduled runs, the faults a
//! scenario arms on it, work that waits for a word, and a second crate that extends it.

use std::{
    ffi::c_int,
    os::fd::AsFd as _,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::NonNull,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunReport, RunSettings, Stopped, Sweep, TimeRule},
};
#[cfg(miri)]
use cleantest_sim::provider::hand_over;
use toycard::{FLUSHED, RETRY_EXCEEDED, Toy, ToyNic, symbol};
use toycard_more::{Half, Left, LeftPoint, Right, RightPoint};
use worldports::{EventfdFlags, Interest, PollEntry, Timestamp, prelude::*};

use crate::support::{expect, world_from};

type Count = extern "C" fn(u64) -> c_int;

/// Two cards and the two libraries, with `faults` armed.
pub(super) fn cards(faults: &str, name: &str) -> SimWorld {
    // Miri reads no link section: the blocks are handed over.
    #[cfg(miri)]
    hand_over(&[&toycard::PROVIDERS, &toycard_more::PROVIDERS]);
    let yaml = format!(
        "{{ host: {{ devices: [ {{ nic: {{ name: toy0, driver: toy_nic, latency: [1us, 5us] }} }}, {{ nic: {{ name: toy1, driver: toy_nic }} }} ] }}, \
           libraries: {{ libtoycard.so.1: {{}}, libtoymore.so.1: {{}} }}, faults: {{ {faults} }} }}"
    );
    world_from(&yaml, name).expect("two toy cards")
}

const SENT: [u64; 8] = [5900, 5905, 5910, 5915, 5920, 5925, 5930, 5935];
const LONG: Duration = Duration::from_millis(10);

/// Sends [`SENT`] from `toy0` to `toy1` in two posts, and waits for every completion.
fn send_all(w: &SimWorld) -> Vec<(u64, u32)> {
    let toy = Toy::load(w);
    let (near, far) = (toy.open(c"toy0").expect("toy0"), toy.open(c"toy1").expect("toy1"));
    toy.queue(near, 1);
    toy.connect(near, 1, far);
    toy.post(near, 1, &SENT[..3]);
    toy.post(near, 1, &SENT[3..]);
    (0..SENT.len()).map_while(|_| toy.wait(near, 1, LONG)).collect()
}

/// What landed on `toy1`.
fn landed(w: &SimWorld) -> Vec<u64> {
    let (_, far) = w.cards::<ToyNic>().into_iter().find(|(n, _)| n == "toy1").expect("toy1");
    w.on_card(far, |c, _| c.got.clone())
}

/// Runs `program` as one scheduled run in `w`, and answers its result and the run's report.
pub(super) fn scheduled<T: Send + 'static>(w: &SimWorld, seed: u64, program: fn(&SimWorld) -> T) -> (Option<T>, RunReport) {
    let out = Arc::new(Mutex::new(None));
    let put = Arc::clone(&out);
    let ran = w.run_scheduled(&RunSettings::seeded(seed), move |w| {
        let r = program(&w);
        *put.lock().expect("not poisoned") = Some(r);
    });
    let got = out.lock().expect("not poisoned").take();
    (got, ran)
}

fn ok(values: &[u64]) -> Vec<(u64, u32)> {
    values.iter().map(|v| (*v, 0)).collect()
}

#[test]
fn a_card_lands_and_completes_in_order_in_a_free_world() {
    let w = cards("", "cards-free");
    expect(&send_all(&w)).eq(ok(&SENT));
    expect(&landed(&w)).eq(SENT.to_vec());
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn the_same_program_is_in_order_in_every_scheduled_run_with_seeded_times() {
    let mut took = Vec::new();
    for seed in 1..=20 {
        let w = cards("", &format!("cards-seeded-{seed}"));
        let (got, ran) = scheduled(&w, seed, send_all);
        expect(&ran.end).eq(RunEnded::Finished);
        expect(&got).eq(Some(ok(&SENT)));
        expect(&landed(&w)).eq(SENT.to_vec());
        took.push(ran.elapsed);
    }
    let again = scheduled(&cards("", "cards-seeded-again"), 1, send_all).1.elapsed;
    expect(&again).eq(took[0]);
    took.sort();
    took.dedup();
    assert!(took.len() > 5, "twenty seeds draw different times: {took:?}");
}

#[test]
fn a_fault_armed_on_a_card_fires_once_and_the_rest_are_flushed() {
    let w = cards("toy0.cqe: { nth: 2, retry_exceeded: true }", "cards-fault");
    let got = send_all(&w);
    expect(&got[..2].to_vec()).eq(vec![(SENT[0], 0), (SENT[1], RETRY_EXCEEDED)]);
    expect(&got[2..].iter().all(|(_, s)| *s == FLUSHED)).eq(true);
    let told: Vec<_> = w.journal().lines().into_iter().filter(|l| l.contains("toy0.cqe")).collect();
    assert_eq!(told.len(), 1, "{:?}", w.journal().lines());
    assert!(told[0].contains("toy0.cqe → retry_exceeded (world.faults)"), "{told:?}");
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_delayed_completion_holds_back_those_behind_it() {
    let w = cards("toy0.cqe: { nth: 1, delay: 1ms }", "cards-delay");
    let (got, ran) = scheduled(&w, 3, send_all);
    expect(&got).eq(Some(ok(&SENT)));
    assert!(ran.elapsed >= Duration::from_millis(1), "{:?}", ran.elapsed);
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_completion_that_never_comes_is_a_wait_that_times_out() {
    let w = cards("toy0.cqe: { nth: 8, drop: true }", "cards-drop");
    let (got, ran) = scheduled(&w, 3, send_all);
    expect(&got).eq(Some(ok(&SENT[..7])));
    assert!(ran.elapsed >= LONG, "{:?}", ran.elapsed);
}

#[test]
fn a_link_that_goes_down_shows_in_its_state_file() {
    let w = cards("toy0.link: { nth: 1, down: true }", "cards-link");
    expect(&send_all(&w)[0]).eq((SENT[0], RETRY_EXCEEDED));
    let state = w.fs().read_to_string("/sys/class/toy/toy0/state").expect("the state file");
    expect(&state).eq("1: DOWN\n".to_owned());
    expect(&Toy::load(&w).open(c"toy0")).eq(Err(-libc::EINVAL));
    expect(&landed(&w)).eq(Vec::<u64>::new());
}

#[test]
fn a_second_crate_s_library_works_on_the_same_card() {
    let w = cards("", "cards-more");
    send_all(&w);
    // SAFETY: `Count` is its signature.
    let count: Count = unsafe { symbol(&w, c"libtoymore.so.1", c"toy_more_count") };
    expect(&count(1)).eq(8);
    expect(&count(0)).eq(0);
    expect(&count(7)).eq(-libc::ENODEV);
}

/// The refusal of `devices: [ { nic: <entry> } ]` with `faults`.
fn refused(entry: &str, faults: &str) -> String {
    let yaml = format!("{{ host: {{ devices: [ {{ nic: {entry} }} ] }}, faults: {{ {faults} }} }}");
    world_from(&yaml, "cards-refused").expect_err("refused").to_string()
}

#[test]
fn an_entry_or_a_fault_the_card_cannot_take_is_refused_by_its_key() {
    for (entry, faults, says) in [
        ("{ driver: toy_nic, latency: [1us, 2us] }", "", ["devices[0].nic.name", "needs a name"]),
        ("{ name: toy0, driver: toy_nic, latency: [5us, 1us] }", "", ["devices[0].nic.latency", "its most is below its least"]),
        ("{ name: toy0, driver: toy_nic, speed: 25 }", "", ["devices[0].nic", "unknown field `speed`"]),
        ("{ name: toy0, driver: other, latency: [1us, 2us] }", "", ["no engine reads", "toy_nic"]),
        ("{ name: os, driver: toy_nic }", "", ["devices[0].nic.name", "`os`"]),
        ("{ name: toy0, driver: toy_nic }", "toy0.cqe: { nth: 1, explode: true }", ["world.faults.toy0.cqe", "explode"]),
        (
            "{ name: toy0, driver: toy_nic }",
            "toy0.port: { nth: 1, down: true }",
            ["world.faults.toy0.port", "no point of card `toy0`"],
        ),
    ] {
        let text = refused(entry, faults);
        for part in says {
            assert!(text.contains(part), "`{entry}` with `{faults}`: {text}");
        }
    }
}

#[test]
fn one_entry_is_a_card_of_each_engine_that_serves_it() {
    let yaml = "{ host: { devices: [ { nic: { name: both, driver: toy_pair, right: 2, left: 1 } } ] }, faults: { both.right: { nth: 1, stop: true } } }";
    let w = world_from(yaml, "cards-both").expect("one entry, two engines");
    let (left, right) = (w.cards::<Half<Left>>(), w.cards::<Half<Right>>());
    let [(left_name, left)] = left.as_slice() else { panic!("{left:?}") };
    let [(right_name, right)] = right.as_slice() else { panic!("{right:?}") };
    expect(&(left_name.as_str(), right_name.as_str())).eq(("both", "both"));
    let (one, drawn) = w.on_card(*left, |c, out| {
        assert_eq!(out.reach::<LeftPoint>(), None);
        (c.key, c.drawn)
    });
    let (two, other) = w.on_card(*right, |c, out| {
        assert_eq!(out.reach::<RightPoint>(), Some(RightPoint));
        (c.key, c.drawn)
    });
    expect(&(one, two)).eq((1, 2));
    assert_ne!(drawn, other, "each draws from a stream of its own");
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_card_signals_a_sync_file_the_program_polls_and_another_card_waits_for() {
    let yaml = "{ host: { devices: [ { nic: { name: both, driver: toy_pair } } ] } }";
    let w = world_from(yaml, "cards-fence").expect("one entry, two engines");
    let (fence, fd) = w.memories().new_sync_file("frame").expect("a sync file");
    let file = w.os().adopt_fd(fd).expect("the program's");
    let ready = || w.os().poll(&mut [PollEntry::new(&file, Interest::READABLE)]).expect("polled").is_some();
    expect(&ready()).eq(false);

    let right = w.cards::<Half<Right>>()[0].1;
    let theirs = w.memories().sync_file(file.as_fd()).expect("the same fence");
    w.on_card(right, |_, out| out.when(theirs.watch(), ()));
    expect(&w.on_card(right, |c, _| c.ran)).eq(0);

    w.on_card(w.cards::<Half<Left>>()[0].1, |_, _| fence.signal());
    expect(&w.on_card(right, |c, _| c.ran)).eq(1);
    expect(&(ready(), theirs.is_signalled())).eq((true, true));
    let plain = w.memories().export_shared(&w.memories().map_memory("ring", 1)).expect("no sync file");
    expect(&w.memories().sync_file(plain.as_fd()).is_none()).eq(true);
}

#[test]
fn engines_of_one_entry_that_name_one_thing_are_refused() {
    for (entry, faults, says) in [
        ("{ name: both, driver: toy_one_key }", "", ["devices[0].nic", "both read the key `left`"]),
        ("{ name: both, driver: toy_one_point }", "", ["devices[0].nic", "both have the fault point `left`"]),
        ("{ name: both, driver: toy_pair, up: 1 }", "", ["devices[0].nic", "no engine of it reads the key `up`"]),
        ("{ name: both, driver: toy_pair }", "both.up: { stop: true }", ["world.faults.both.up", "it has [\"left\", \"right\"]"]),
    ] {
        let text = refused(entry, faults);
        for part in says {
            assert!(text.contains(part), "`{entry}` with `{faults}`: {text}");
        }
    }
}

#[test]
#[should_panic(expected = "the fault never fired")]
fn a_fault_that_never_fired_fails_the_test() {
    let w = cards("toy0.cqe: { nth: 99, drop: true }", "cards-unfired");
    send_all(&w);
}

/// Word `i` of `memory`, which `toy_create_queue` or `toy_serve` answered.
fn word(memory: NonNull<u64>, i: usize) -> &'static AtomicU64 {
    // SAFETY: the memory is mapped until the world ends, which no test here outlives, it holds
    // more than `i` words, and the card and the tests touch it through atomics only.
    unsafe { AtomicU64::from_ptr(memory.as_ptr().wrapping_add(i)) }
}

/// A program on the card answers a word the host writes: the host spins, with no call to the
/// card's library between its store and the answer.
fn ask_the_card(w: &SimWorld) -> Vec<u64> {
    let toy = Toy::load(w);
    let dev = toy.open(c"toy0").expect("toy0");
    let words = toy.serve(dev);
    let (request, reply) = (word(words, 0), word(words, 1));
    (1..=3)
        .map(|n| {
            request.store(n, Ordering::Release);
            while reply.load(Ordering::Acquire) != n * 2 {
                w.threads().spin_hint();
            }
            reply.load(Ordering::Acquire)
        })
        .collect()
}

#[test]
fn a_program_on_the_card_answers_at_a_spin_in_a_free_world() {
    expect(&ask_the_card(&cards("", "cards-serve"))).eq(vec![2, 4, 6]);
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_program_on_the_card_answers_in_a_scheduled_run() {
    let (got, ran) = scheduled(&cards("", "cards-serve-scheduled"), 11, ask_the_card);
    expect(&ran.end).eq(RunEnded::Finished);
    expect(&got).eq(Some(vec![2, 4, 6]));
}

#[test]
fn a_doorbell_rung_by_a_store_is_read_when_the_program_polls() {
    let w = cards("", "cards-bell");
    let toy = Toy::load(&w);
    let dev = toy.open(c"toy0").expect("toy0");
    let memory = toy.queue(dev, 1);
    let (bell, slot) = (word(memory, 0), word(memory, 512));
    slot.store(6000, Ordering::Relaxed);
    bell.store(1, Ordering::Release);
    w.threads().idle_hint();
    expect(&toy.poll(dev, 1)).eq(Some((6000, 0)));
}

/// A program on the card waits for a word the host counts up: it never runs early, and time jumps
/// to the host's sleeps while it waits.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_program_on_the_card_waits_for_its_word_while_the_host_sleeps() {
    for seed in 1..=50 {
        let (took, ran) = scheduled(&cards("", "cards-resident"), seed, |w| {
            let toy = Toy::load(w);
            let dev = toy.open(c"toy0").expect("toy0");
            let words = toy.serve(dev);
            let start = w.clock().now();
            w.clock().sleep_by(start + Duration::from_secs(1));
            assert_eq!(word(words, 1).load(Ordering::Acquire), 0, "answered before it was asked");
            word(words, 0).store(1, Ordering::Release);
            while word(words, 1).load(Ordering::Acquire) != 2 {
                w.threads().spin_hint();
            }
            w.clock().now() - start
        });
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
        assert!(took.expect("the steps ended") < Duration::from_millis(1_001), "seed {seed}: {took:?}");
    }
}

/// A card draws from a stream of its own and has no thread: a second card beside the first
/// changes nothing the program sees.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_second_card_changes_nothing_of_a_run() {
    let alone = || {
        let yaml = "{ host: { devices: [ { nic: { name: toy0, driver: toy_nic, latency: [1us, 5us] } } ] }, libraries: { libtoycard.so.1: {}, libtoymore.so.1: {} } }";
        world_from(yaml, "cards-alone").expect("one toy card")
    };
    let program = |w: &SimWorld| {
        let toy = Toy::load(w);
        let dev = toy.open(c"toy0").expect("toy0");
        toy.queue(dev, 1);
        toy.post(dev, 1, &SENT);
        let polled = w.clone();
        let mut poller = w.threads().spawn("poller", move || SENT.map(|_| (toy.wait(dev, 1, LONG), polled.clock().now()))).expect("a thread");
        w.threads().join_by(&mut poller, Timestamp::MAX).expect("joined").expect("ended").expect("no panic")
    };
    for seed in 1..=20 {
        // One world at a time: two that live at once leave a raw call with no world.
        let one = scheduled(&alone(), seed, program);
        let two = scheduled(&cards("", "cards-beside"), seed, program);
        assert_eq!((one.0, one.1.end, one.1.points), (two.0, two.1.end, two.1.points), "seed {seed}");
    }
}

/// Two queues post at one time, each completion's delay drawn from the card's window: both
/// orders across the queues occur, and each queue completes in its own order in every run.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn two_queues_complete_in_either_order_and_each_in_its_own() {
    let mut first = [0; 2];
    for seed in 1..=64 {
        let (got, ran) = scheduled(&cards("", "cards-windows"), seed, |w| {
            let toy = Toy::load(w);
            let dev = toy.open(c"toy0").expect("toy0");
            for n in [1, 2] {
                toy.queue(dev, n);
            }
            for n in [1, 2] {
                toy.post(dev, n, &SENT[..3]);
            }
            let mut got = Vec::new();
            while got.len() < 6 {
                got.extend([1, 2].into_iter().filter_map(|n| toy.poll(dev, n).map(|(value, _)| (n, value))));
                w.clock().sleep_by(w.clock().now() + Duration::from_nanos(50));
            }
            got
        });
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
        let got = got.expect("the steps ended");
        for n in [1, 2] {
            let its: Vec<_> = got.iter().filter(|(q, _)| *q == n).map(|(_, v)| *v).collect();
            assert_eq!(its, &SENT[..3], "seed {seed}, queue {n}");
        }
        first[usize::from(got[0].0 == 2)] += 1;
    }
    assert!(first.iter().all(|n| *n > 0), "the first completion was always one queue's: {first:?}");
}

/// Waits for four completions through the queue's event descriptor, clearing it before it polls.
fn wait_by_events(w: &SimWorld) {
    let toy = Toy::load(w);
    let dev = toy.open(c"toy0").expect("toy0");
    let events = w.os().eventfd(0, EventfdFlags::empty()).expect("an event descriptor");
    toy.queue_with(dev, 1, &events);
    toy.post(dev, 1, &SENT[..4]);
    let mut got = 0;
    while got < 4 {
        w.os().poll_by(&mut [PollEntry::new(&events, Interest::READABLE)], Timestamp::MAX).expect("waited");
        w.os().eventfd_read(&events).expect("cleared");
        while toy.poll(dev, 1).is_some() {
            got += 1;
        }
    }
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_completion_wakes_a_wait_on_the_queue_s_events() {
    SimWorld::sweep(&Sweep::seeds(100), || cards("", "cards-events"), |w| wait_by_events(&w));
}

/// One thread polls four completions off the card and counts each in a word it wakes; this one
/// sleeps on the word. It reads the value it sleeps on after it has seen that the count is
/// short, so a completion counted between the two is never waited for again.
fn sleep_on_a_stale_count(w: &SimWorld) {
    let toy = Toy::load(w);
    let dev = toy.open(c"toy0").expect("toy0");
    toy.queue(dev, 1);
    toy.post(dev, 1, &SENT[..4]);
    let count = Arc::new(AtomicU32::new(0));
    let (theirs, counted) = (w.clone(), Arc::clone(&count));
    let polling = move || {
        for _ in 0..4 {
            toy.wait(dev, 1, LONG).expect("a completion");
            theirs.threads().yield_now();
            counted.fetch_add(1, Ordering::Release);
            theirs.os().futex_wake(&counted, 1);
        }
    };
    let mut poller = w.threads().spawn("poller", polling).expect("a thread");
    while count.load(Ordering::Acquire) < 4 {
        w.threads().yield_now();
        let seen = count.load(Ordering::Acquire);
        w.os().futex_wait_by(&count, seen, Timestamp::MAX);
    }
    w.threads().join_by(&mut poller, Timestamp::MAX).expect("joined");
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_lost_wake_is_found_within_a_thousand_seeds_and_replayed() {
    let run = |seed| cards("", "cards-lost").run_scheduled(&RunSettings::seeded(seed), |w| sleep_on_a_stale_count(&w));
    let (seed, found) = (1..=1_000).map(|s| (s, run(s))).find(|(_, r)| r.end != RunEnded::Finished).expect("a seed that loses the wake");
    let RunEnded::Stopped { kind, report, .. } = &found.end else {
        panic!("seed {seed}: {:?}", found.end)
    };
    assert!(*kind == Stopped::Deadlock && report.contains("os.futex_wait_by"), "seed {seed}: {report}");
    let again = cards("", "cards-lost").replay_scheduled(&found.schedule, &TimeRule::default(), |w| sleep_on_a_stale_count(&w));
    expect(&again.expect("the same rule").end).eq(found.end);
}

/// What the test of a world whose card was sent `values` fails with.
fn failure_of(values: &[u64], name: &str) -> String {
    let sent = catch_unwind(AssertUnwindSafe(|| {
        let w = cards("", name);
        let toy = Toy::load(&w);
        let dev = toy.open(c"toy0").expect("toy0");
        toy.queue(dev, 1);
        toy.post(dev, 1, values);
        // A stopped card is never stepped again, and its library still answers.
        assert_eq!(toy.poll(dev, 1), None);
    }));
    let failed = sent.expect_err("the test fails");
    failed.downcast::<String>().map_or_else(|_| "no text".into(), |text| *text)
}

#[test]
fn an_engine_that_panics_fails_the_test_and_nothing_else() {
    let text = failure_of(&[1; 65], "cards-panic-look");
    assert!(text.contains("toy0: its engine panicked in `look`: queue 1 was rung for more than 64 requests"), "{text}");
    let text = failure_of(&[u64::MAX], "cards-panic-run");
    assert!(text.contains("toy0: its engine panicked in `run`"), "{text}");
    expect(&send_all(&cards("", "cards-panic-after"))).eq(ok(&SENT));
}

#[test]
fn two_free_threads_ring_one_card() {
    let w = cards("", "cards-two-threads");
    let toy = Toy::load(&w);
    let dev = toy.open(c"toy0").expect("toy0");
    for n in 1..=2 {
        toy.queue(dev, n);
        toy.connect(dev, n, dev);
    }
    let ring = |n: u64| {
        let sent: Vec<u64> = (0..8).map(|i| n * 100 + i).collect();
        let mut got = Vec::new();
        for v in &sent {
            toy.post(dev, n, &[*v]);
            while got.last() != Some(&(*v, 0)) {
                got.extend(toy.poll(dev, n));
                w.threads().idle_hint();
            }
        }
        assert_eq!(got, ok(&sent), "queue {n}");
    };
    thread::scope(|s| {
        s.spawn(|| ring(1));
        ring(2);
    });
    let (_, near) = w.cards::<ToyNic>().swap_remove(0);
    expect(&w.on_card(near, |c, _| c.got.len())).eq(16);
}

#[test]
fn the_next_call_of_an_entry_is_refused_once() {
    let w = cards("", "cards-refuse");
    let toy = Toy::load(&w);
    w.refuse_next("toy.open", "EINVAL");
    expect(&toy.open(c"toy0").is_err()).eq(true);
    expect(&toy.open(c"toy0").is_ok()).eq(true);
    let refused = w.journal().lines().iter().filter(|l| l.contains("→ EINVAL (world.faults)")).count();
    expect(&refused).eq(1);
}

#[test]
fn a_refusal_no_call_came_for_fails_the_test_at_the_worlds_end() {
    let ended = catch_unwind(AssertUnwindSafe(|| cards("", "cards-refuse-unused").refuse_next("toy.post", "EINVAL")));
    let text = *ended.expect_err("the test fails").downcast::<String>().expect("its text");
    assert!(text.contains(r#"w.refuse_next("toy.post", "EINVAL"): no call of it came after it was armed"#), "{text}");
}

#[test]
fn a_refusal_names_an_entry_and_one_of_its_codes() {
    let panics = |entry: &str, reason: &str| {
        let w = cards("", "cards-refuse-names");
        let refused = catch_unwind(AssertUnwindSafe(|| w.refuse_next(entry, reason)));
        *refused.expect_err("it panics").downcast::<String>().expect("its text")
    };
    let text = panics("toy.pots", "EINVAL");
    assert!(text.contains("`toy.pots` is in no table of calls"), "{text}");
    let text = panics("toy.post", "ENOMEM");
    assert!(text.contains("`toy.post` does not fail with `ENOMEM`; it lists EINVAL"), "{text}");
}
