//! What a seed means to a program on one machine, held to recorded values: which thread runs at
//! each choice, when time moves, how the run ends, and what the parts drew. A change of the
//! scheduler, of the clock or of the links that is meant for several machines leaves them alone.
//!
//! A value that moves says that every schedule kept in anybody's scenario now names another run.

use std::{
    future::Future as _,
    io,
    net::SocketAddr,
    num::NonZeroUsize,
    pin::pin,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU32, Ordering},
    },
    task::{Context, Poll, Waker},
    thread,
    time::Duration,
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunReport, RunSettings, TimeRule},
    verb,
};
use regex::Regex;
use toycard::Toy;
use worldports::{Command, Event, EventfdFlags, Interest, NetAddr, PageSize, RingConfig, RingOp, Signal, Stdio, Timestamp, Token, Watched, prelude::*};

use super::cards::cards;
use crate::support::{NEVER, world_from};

const SEEDS: u64 = 20;
const PORTS: &str = "own_addresses: over_links, devices: [ { nic: { ports: [ { name: eth0, address: 10.0.0.1/24 }, { name: eth1, address: 10.0.0.2/24 } ] } } ]";
const ONE: &str = "10.0.0.1:7000";
const OTHER: &str = "10.0.0.2:7000";

type Count<V> = <<SimWorld as World>::Threads as Threads>::Atomic<V>;

static ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new("0x[0-9a-f]+").expect("a pattern"));

/// A program, the world it runs in, and what its seeds gave when they were recorded: the digest of
/// each run's choices, end and length, and that of its journal.
struct Program {
    name: &'static str,
    world: fn() -> SimWorld,
    steps: fn(SimWorld),
    recorded: (u64, u64),
}

fn plain() -> SimWorld {
    world_from("{}", "one-machine").expect("a world")
}

fn of(yaml: &str) -> SimWorld {
    world_from(yaml, "one-machine").expect("a world")
}

fn cable(link: &str) -> SimWorld {
    of(&format!("{{ host: {{ {PORTS} }}, links: [ {{ cable: [eth0, eth1]{link} }} ] }}"))
}

fn programs() -> Vec<Program> {
    let program = |name, world, steps, schedule, journal| Program {
        name,
        world,
        steps,
        recorded: (schedule, journal),
    };
    vec![
        program("atomics", plain, atomics, 0xbbb4_48b9_c2f0_243c, 0xcbf2_9ce4_8422_2325),
        program("a queue", plain, queue, 0x045e_cdb9_d1dc_ecfd, 0xcbf2_9ce4_8422_2325),
        program("a barrier", plain, barrier, 0x3c56_ae26_6798_ef42, 0xcbf2_9ce4_8422_2325),
        program("parks", plain, parks, 0x105f_4f77_d6ec_2887, 0xcbf2_9ce4_8422_2325),
        program("sleeps", plain, sleeps, 0xc5c7_049a_7d66_612d, 0xcbf2_9ce4_8422_2325),
        program("a flag, hinted", plain, flag_hinted, 0x1bc0_c0cc_62fc_5bc5, 0xcbf2_9ce4_8422_2325),
        program("a flag, by the clock", plain, flag_by_the_clock, 0xf66b_90fc_99e3_f325, 0xcbf2_9ce4_8422_2325),
        program("watched words", plain, watched_words, 0x1cfc_3c91_61ba_7cf1, 0x9b00_b428_f708_bf41),
        program("a futex", plain, futex, 0x25c3_7374_5a81_c4c0, 0x3d03_dd49_b5c0_d715),
        program("busy threads", plain, busy_threads, 0x1a5e_8f87_d1e5_3ae1, 0xcbf2_9ce4_8422_2325),
        program("a task's timers", plain, timers, 0x82cd_170e_55a9_0ff4, 0xcbf2_9ce4_8422_2325),
        program("a lock cycle", plain, lock_cycle, 0x3db6_3dcf_8e6a_3432, 0xcbf2_9ce4_8422_2325),
        program("a lock wanted twice", plain, lock_wanted_twice, 0xe240_b729_1417_1c29, 0x49f6_a4ef_1efc_e725),
        program("a polled ring", plain, polled_ring, 0x52da_2e1f_1556_365c, 0x4f74_6402_1d71_e944),
        program("a poller", plain, poller, 0x9075_9bc5_a395_afe0, 0xedc9_50a7_a6c5_bee5),
        program("files and draws", plain, files_and_draws, 0x49af_f8b3_9226_32b9, 0xb087_5bbc_3f40_d9e3),
        program("datagrams in the machine", plain, loopback, 0x0f2c_2a13_806e_fda5, 0x2bdd_7c08_9550_6ec5),
        program(
            "datagrams over a poor cable",
            || cable(", loss: 5%, datagram: { loss: 10%, reorder: 2, duplicate: 10% }"),
            datagrams,
            0x958b_f20e_8768_4125,
            0xdc2d_606a_1d29_ffde,
        ),
        program(
            "datagrams over a slow line",
            || cable(", latency: [1us, 5us], bandwidth: 1Gb/s, queue: 1000"),
            datagrams,
            0x84a8_dae5_13b7_7d22,
            0xb100_dcfd_7d19_5f5d,
        ),
        program("a connection", plain, connection, 0xd1d7_9f2e_23bb_83ec, 0xd63e_10eb_ce19_a899),
        program("a card, polled", || cards("", "one-machine"), card_polled, 0x695f_46c6_fc37_1c14, 0x6563_94eb_e18f_658f),
        program("a card, waited for", || cards("", "one-machine"), card_waited, 0x9e20_4772_6c15_40d8, 0x2a34_8c5f_4c9b_947a),
        program("a command", || of(COMMANDS), command, 0x63b4_a3b7_4d35_5009, 0x6d6c_79cc_9f50_43f5),
        program("a process killed anywhere", plain, processes, 0x21d6_1958_8939_990e, 0x6664_ea39_bb17_279b),
        program("a signal", plain, signal, 0xe708_7aa5_729b_c273, 0x8a5a_0157_84c3_1cde),
        program("a second world, joined by hand", plain, second_world, 0xdfad_bc67_c305_8c24, 0xcbf2_9ce4_8422_2325),
    ]
}

/// FNV-1a on from `h`, over `bytes`.
fn digest(h: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(h, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// The schedule without its header, which says where and under which settings the run was made.
fn choices_and_end(ran: &RunReport) -> &[u8] {
    let len = ran.schedule[8..12].try_into().map(u32::from_le_bytes).expect("a header's length");
    &ran.schedule[len as usize..]
}

/// The digests of `program` over its seeds, under `rule`.
fn digests(program: &Program, rule: TimeRule) -> (u64, u64) {
    let start = 0xcbf2_9ce4_8422_2325;
    (1..=SEEDS).fold((start, start), |(schedule, journal), seed| {
        let w = (program.world)();
        let mut settings = RunSettings::seeded(seed);
        settings.rule = rule;
        let ran = w.run_scheduled(&settings, program.steps);
        assert!(!matches!(ran.end, RunEnded::Panicked(_)), "{}, seed {seed}: {:?}", program.name, ran.end);
        let schedule = digest(digest(schedule, choices_and_end(&ran)), &ran.elapsed.as_nanos().to_le_bytes());
        // A word or a mapping is recorded at its real address, which no seed chooses.
        let lines = ADDRESS.replace_all(&w.journal().lines().join("\n"), "0x").into_owned();
        (schedule, digest(journal, lines.as_bytes()))
    })
}

/// Those of `programs` whose digests under `rule` are not the recorded ones, as they are now.
fn moved(programs: &[Program], rule: TimeRule) -> Vec<String> {
    // Its journal holds descriptors, which are the test process's own: nothing may run beside it.
    let (alone, beside): (Vec<_>, Vec<_>) = programs.iter().partition(|p| p.name == "a poller");
    let mut now: Vec<_> = thread::scope(|all| {
        let each: Vec<_> = beside.into_iter().map(|p| (p, all.spawn(move || digests(p, rule)))).collect();
        each.into_iter().map(|(p, digests)| (p, digests.join().expect("a run of each seed"))).collect()
    });
    now.extend(alone.into_iter().map(|p| (p, digests(p, rule))));
    let moved = now.into_iter().filter(|(p, now)| *now != p.recorded);
    moved.map(|(p, now)| format!("{}: {:#018x}, {:#018x}", p.name, now.0, now.1)).collect()
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_seed_of_one_machine_is_the_run_it_was() {
    let moved = moved(&programs(), TimeRule::default());
    assert!(moved.is_empty(), "these runs are no longer what their seeds meant:\n{}", moved.join("\n"));
}

/// The digests feel the rule of time: one look fewer before a thread counts as waiting, and every
/// program that polls is another run.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn the_recorded_runs_tell_one_rule_of_time_from_another() {
    let mut rule = TimeRule::default();
    rule.idle_after -= 1;
    let polls = ["a flag, hinted", "a flag, by the clock", "a task's timers", "a polled ring", "a card, polled"];
    let programs: Vec<Program> = programs().into_iter().filter(|p| polls.contains(&p.name)).collect();
    let moved = moved(&programs, rule);
    assert_eq!(moved.len(), polls.len(), "what moved:\n{}", moved.join("\n"));
}

/// The instant `d` from now, the clock read as a product reads it: at a scheduling point.
fn after(w: &SimWorld, d: Duration) -> Timestamp {
    Clock::now(&w.clock()) + d
}

const US: Duration = Duration::from_micros(1);
const MS: Duration = Duration::from_millis(1);

/// Runs `body` on a thread for each name, and joins them.
fn crew(w: &SimWorld, names: &[&'static str], body: impl Fn(&SimWorld, usize) + Clone + Send + 'static) {
    let mut crew: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(n, name)| {
            let (theirs, body) = (w.clone(), body.clone());
            w.threads().spawn(name, move || body(&theirs, n)).expect("a thread")
        })
        .collect();
    for one in &mut crew {
        w.threads().join_by(one, NEVER).expect("joined").expect("ended").expect("no panic");
    }
}

fn atomics(w: SimWorld) {
    let count = Arc::new(Count::<u64>::new(0));
    crew(&w, &["a", "b", "c"], move |_, n| {
        for _ in 0..3 {
            let seen = count.load(Ordering::SeqCst);
            count.store(seen + n as u64, Ordering::SeqCst);
        }
    });
}

/// Two producers and two consumers, under one lock.
fn queue(w: SimWorld) {
    let t = w.threads();
    let shared = Arc::new((t.mutex(Vec::new()), t.condvar()));
    crew(&w, &["put-0", "take-0", "put-1", "take-1"], move |w, n| {
        let t = w.threads();
        let (queue, filled) = &*shared;
        for round in 0..3 {
            let mut held = t.lock_by(queue, NEVER).expect("locked");
            if n % 2 == 0 {
                held.push((n, round));
                drop(held);
                t.condvar_notify_one(filled);
                continue;
            }
            while held.is_empty() {
                held = t.condvar_wait_by(filled, held, NEVER).expect("notified");
            }
            held.pop();
        }
    });
}

fn barrier(w: SimWorld) {
    let gate = Arc::new(w.threads().barrier(NonZeroUsize::new(3).expect("three")));
    crew(&w, &["x", "y", "z"], move |w, _| {
        for _ in 0..3 {
            w.threads().barrier_wait_by(&gate, NEVER).expect("all came");
        }
    });
}

fn parks(w: SimWorld) {
    let theirs = w.clone();
    let mut parked = w
        .threads()
        .spawn("parked", move || {
            let times = [US, MS, MS * 3].map(|d| theirs.threads().park_by(after(&theirs, d)));
            assert!(times.iter().any(Option::is_some) || times.iter().all(Option::is_none));
        })
        .expect("a thread");
    let handle = w.threads().thread_of(&parked);
    w.clock().sleep_by(after(&w, US * 400));
    w.threads().unpark(&handle);
    w.threads().join_by(&mut parked, NEVER).expect("joined").expect("ended").expect("no panic");
}

fn sleeps(w: SimWorld) {
    crew(&w, &["fast", "slow", "tied", "tied-too"], |w, n| {
        for round in 1..4_u32 {
            let nap = [US * 3, MS * 2, MS, MS][n];
            w.clock().sleep_by(after(w, nap * round));
            w.threads().yield_now();
        }
    });
}

/// `watch` waits for a flag that another thread sets after 2 ms.
fn flag(w: &SimWorld, watch: fn(&SimWorld, &Count<u32>)) {
    let up = Arc::new(Count::<u32>::new(0));
    crew(w, &["setter", "watcher", "watcher-too"], move |w, n| {
        if n == 0 {
            w.clock().sleep_by(after(w, MS * 2));
            up.store(1, Ordering::Release);
        } else {
            watch(w, &up);
        }
    });
}

fn flag_hinted(w: SimWorld) {
    flag(&w, |w, up| {
        while up.load(Ordering::Acquire) == 0 {
            w.threads().spin_hint();
        }
    });
}

fn flag_by_the_clock(w: SimWorld) {
    flag(&w, |w, up| {
        let by = after(w, MS * 5);
        while up.load(Ordering::Acquire) == 0 && Clock::now(&w.clock()) < by {
            w.threads().spin_hint();
        }
    });
}

fn watched_words(w: SimWorld) {
    let (word, wide) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
    crew(&w, &["storer", "until", "wait"], move |w, n| match n {
        0 => {
            for (word, nap) in [(&word, US * 30), (&wide, US * 900)] {
                w.clock().sleep_by(after(w, nap));
                word.store(1, Ordering::Release);
                w.threads().yield_now();
            }
        }
        1 => {
            let both = || (word.load(Ordering::Acquire) + wide.load(Ordering::Acquire) == 2).then_some(());
            let watched = [Watched::from(&*word), Watched::from(&*wide)];
            assert!(w.os().spin_until_by(&watched, after(w, MS * 4), both).is_some());
        }
        _ => {
            let _ = w.os().spin_wait_by(&word, 0, after(w, US * 10));
            assert_eq!(w.os().spin_wait_by(&word, 0, NEVER), Some(1));
        }
    });
}

fn futex(w: SimWorld) {
    let word = Arc::new(AtomicU32::new(0));
    crew(&w, &["waker", "sleeper", "sleeper-too"], move |w, n| {
        if n == 0 {
            w.clock().sleep_by(after(w, US * 500));
            word.store(1, Ordering::Release);
            w.os().futex_wake(&word, 2);
            return;
        }
        while word.load(Ordering::Acquire) == 0 {
            let _ = w.os().futex_wait_by(&word, 0, after(w, US * 200));
        }
    });
}

/// Two threads that answer each other for ever, as a third's deadline comes: time is forced.
fn busy_threads(w: SimWorld) {
    let (ball, over) = (Arc::new(Count::<u32>::new(0)), Arc::new(Count::<u32>::new(0)));
    crew(&w, &["ping", "pong", "sleeper"], move |w, n| {
        if n == 2 {
            w.clock().sleep_by(after(w, US * 700));
            over.store(1, Ordering::Release);
            return;
        }
        while over.load(Ordering::Acquire) == 0 {
            if ball.load(Ordering::Acquire) as usize == n {
                ball.store(1 - u32::try_from(n).expect("two players"), Ordering::Release);
            }
            w.threads().spin_hint();
        }
    });
}

fn timers(w: SimWorld) {
    crew(&w, &["task", "task-too"], |w, n| {
        for nap in [US * 70, MS] {
            let mut slept = pin!(w.clock().sleep_by_async(after(w, nap * if n == 0 { 1 } else { 2 })));
            while slept.as_mut().poll(&mut Context::from_waker(Waker::noop())) == Poll::Pending {
                w.threads().spin_hint();
            }
        }
    });
}

/// Two locks taken in opposite orders: some seeds end in a deadlock, whose report is in the end.
fn lock_cycle(w: SimWorld) {
    let locks = Arc::new([w.threads().mutex(0_u32), w.threads().mutex(0_u32)]);
    crew(&w, &["there", "back"], move |w, n| {
        let _first = w.threads().lock_by(&locks[n], NEVER);
        let _second = w.threads().lock_by(&locks[1 - n], NEVER);
    });
}

/// A thread that waits for a lock it holds, after waits that ended at their deadlines.
fn lock_wanted_twice(w: SimWorld) {
    let word = AtomicU32::new(0);
    for _ in 0..3 {
        assert!(w.os().spin_wait_by(&word, 0, after(&w, MS)).is_none());
    }
    let lock = w.threads().mutex(());
    let _held = w.threads().lock(&lock);
    let _never = w.threads().lock_by(&lock, NEVER);
}

fn polled_ring(w: SimWorld) {
    let config = || RingConfig {
        entries: 8,
        recv_slots: 0,
        send_slots: 0,
        slot_len: 0,
        files: 1,
        ..RingConfig::default()
    };
    crew(&w, &["ring", "ring-too"], move |w, n| {
        let os = w.os();
        let mut ring = os.ring_setup(config()).expect("a ring");
        for token in 0..3 {
            let op = if token == n as u64 {
                RingOp::timeout(after(w, US * 300), Token(token))
            } else {
                RingOp::nop(Token(token))
            };
            os.ring_push(&mut ring, op).map_err(|e| e.error).expect("pushed");
        }
        os.ring_submit(&mut ring).expect("submitted");
        let mut left = 3;
        while left > 0 {
            left -= u32::from(os.ring_next(&mut ring).expect("a look").is_some());
        }
    });
}

fn poller(w: SimWorld) {
    let count = Arc::new(w.os().eventfd(0, EventfdFlags::empty()).expect("an eventfd"));
    crew(&w, &["adder", "poller"], move |w, n| {
        let os = w.os();
        if n == 0 {
            for nap in [US, MS * 2, US * 40] {
                w.clock().sleep_by(after(w, nap));
                os.eventfd_write(&*count, 1).expect("added").expect("room");
            }
            return;
        }
        let poller = os.poller_create().expect("a poller");
        os.poller_add(&poller, &*count, Interest::READABLE, Token(1)).expect("watched");
        let (mut events, mut seen) = ([Event::default(); 2], 0);
        while seen < 3 {
            if os.poller_wait_by(&poller, &mut events, after(w, US * 900)).expect("waited").is_some() {
                seen += os.eventfd_read(&*count).expect("read").map_or(0, |n| n.get());
            }
        }
    });
}

fn files_and_draws(w: SimWorld) {
    crew(&w, &["bid", "ask"], |w, n| {
        for round in 0..3_u32 {
            let mut drawn = [0; 2];
            w.random().fill(&mut drawn).expect("a draw");
            w.fs().write(format!("/quote-{n}"), drawn).expect("written");
            let _ = w.fs().read(format!("/quote-{}", 1 - n));
            w.clock().sleep_by(after(w, US * (u32::from(drawn[0]) + round)));
        }
    });
}

fn at(text: &str) -> SocketAddr {
    text.parse().expect("an address")
}

/// Ten datagrams from one address to another, answered one by one.
fn echoed(w: &SimWorld, one: &'static str, other: &'static str) {
    crew(w, &["sender", "echo"], move |w, n| {
        let net = w.net();
        let socket = net.udp_bind(at([one, other][n]), &[]).expect("bound");
        let (until, mut buf) = (after(w, MS * 3), [0; 128]);
        if n == 0 {
            for quote in 0..10 {
                net.send_to(&socket, &[quote; 100], at(other)).expect("sent");
            }
        }
        while net.poll_by(&socket, Interest::READABLE, until).expect("waited").is_some() {
            if let Some(len) = net.recv(&socket, &mut buf).expect("received")
                && n == 1
            {
                net.send_to(&socket, &buf[..len], at(one)).expect("sent");
            }
        }
    });
}

fn loopback(w: SimWorld) {
    echoed(&w, "127.0.0.1:7000", "127.0.0.1:7001");
}

fn datagrams(w: SimWorld) {
    echoed(&w, ONE, OTHER);
}

fn connection(w: SimWorld) {
    let listener = Arc::new(w.net().tcp_listen(at("127.0.0.1:0"), 4, &[]).expect("listening"));
    let NetAddr::Ip(to) = w.net().local_addr(&*listener).expect("its address") else {
        panic!("an IP address")
    };
    crew(&w, &["client", "server"], move |w, n| {
        let net = w.net();
        let mut buf = [0; 64];
        if n == 0 {
            let stream = net.tcp_connect_start(to, &[]).expect("started");
            for quote in [&b"SPX"[..], b"NDX", b"RUT"] {
                net.send(&stream, quote).expect("sent");
                net.poll_by(&stream, Interest::READABLE, NEVER).expect("waited");
                net.recv(&stream, &mut buf).expect("received");
            }
            return;
        }
        net.poll_by(&*listener, Interest::READABLE, NEVER).expect("waited");
        let (stream, _) = net.tcp_accept(&listener).expect("accepted").expect("a connection");
        loop {
            net.poll_by(&stream, Interest::READABLE, NEVER).expect("waited");
            match net.recv(&stream, &mut buf).expect("received") {
                Some(0) => return,
                Some(len) => drop(net.send(&stream, &buf[..len]).expect("sent")),
                None => {}
            }
        }
    });
}

/// Values from one card to another, taken from the queue by `next`.
fn card(w: &SimWorld, next: fn(&SimWorld, &Toy, u64) -> Option<(u64, u32)>) {
    let toy = Toy::load(w);
    let (near, far) = (toy.open(c"toy0").expect("toy0"), toy.open(c"toy1").expect("toy1"));
    toy.queue(near, 1);
    toy.connect(near, 1, far);
    toy.post(near, 1, &[5900, 5905, 5910]);
    let mut left = 3;
    while left > 0 {
        left -= u32::from(next(w, &toy, near).is_some());
    }
}

fn card_polled(w: SimWorld) {
    card(&w, |w, toy, dev| {
        let done = toy.poll(dev, 1);
        w.threads().spin_hint();
        done
    });
}

fn card_waited(w: SimWorld) {
    card(&w, |_, toy, dev| toy.wait(dev, 1, MS * 10));
}

const COMMANDS: &str = r#"host: { commands: { spx-snapshot: [ { after: 20ms, stdout: "6050.25\n" } ] } }"#;

fn command(w: SimWorld) {
    let p = w.processes();
    let piped = Command {
        stdout: Stdio::Pipe,
        ..Command::new("spx-snapshot")
    };
    let (child, pipes) = p.spawn(&piped, &[]).expect("spawned");
    let (out, mut buf) = (pipes.stdout.expect("piped"), [0; 32]);
    while p.read(&out, &mut buf).expect("a read").is_none() {}
    p.wait_by(&child, NEVER).expect("waited").expect("ended");
}

/// Publishes four quotes on a page the test made.
#[verb]
fn publishes(w: SimWorld) -> io::Result<()> {
    let page = w.shm().open("/quotes")?;
    for quote in 1..=4 {
        word(&page).store(quote, Ordering::Release);
        w.os().futex_wake(word(&page), u32::MAX);
        w.clock().sleep_by(after(&w, US * 10));
    }
    Ok(())
}

fn word(page: &<<SimWorld as World>::Shm as Shm>::Region) -> &AtomicU32 {
    // SAFETY: the first four bytes of a page, aligned, touched as this atomic alone.
    unsafe { AtomicU32::from_ptr(page.as_ptr().cast()) }
}

fn processes(w: SimWorld) {
    let page = w.shm().create("/quotes", 4096, PageSize::Base).expect("a page");
    let child = w.child("publisher").kill_anywhere().spawn(publishes);
    let until = after(&w, MS);
    loop {
        let seen = word(&page).load(Ordering::Acquire);
        if seen == 4 || w.os().futex_wait_by(word(&page), seen, until).is_none() {
            break;
        }
    }
    let _ = child.wait();
}

fn signal(w: SimWorld) {
    let stop = w.signals().subscribe(Signal::TERM).expect("subscribed");
    let operator = w.clone();
    let mut sent = w
        .threads()
        .spawn("operator", move || {
            operator.clock().sleep_by(after(&operator, MS * 3));
            operator.signals().kill(operator.os().getpid(), Signal::TERM)
        })
        .expect("a thread");
    while w.signals().recv_by(&stop, after(&w, MS)).expect("a look").is_none() {}
    w.threads().join_by(&mut sent, NEVER).expect("joined").expect("ended").expect("no panic").expect("sent");
}

/// A world the steps join to the run themselves is no second machine of a declared cluster.
fn second_world(w: SimWorld) {
    let other = cable(", latency: 20us");
    other.attach_scheduled();
    let theirs = w.clone();
    let mut here = w
        .threads()
        .spawn("here", move || {
            for _ in 0..3 {
                theirs.clock().sleep_by(after(&theirs, US * 150));
            }
        })
        .expect("a thread");
    echoed(&other, ONE, OTHER);
    w.threads().join_by(&mut here, NEVER).expect("joined").expect("ended").expect("no panic");
}
