//! A machine that loses its power: what is gone, what is left, and what its next life is like.

use core::{net::SocketAddr, time::Duration};
use std::{
    format,
    io::Write as _,
    string::{String, ToString as _},
    sync::{Arc, Mutex},
    vec,
    vec::Vec,
};

use worldports::{Clock as _, Fs as _, Interest, Net as _, NetAddr, OpenOptions, Random as _, Signal, Threads as _, Timestamp, WallTime, World as _, WorldCell};

use super::{built, cluster, machine, run_one, run_over};
use crate::{
    ChildOutcome, SimWorld,
    scheduled::{RunEnded, RunSettings, Stopped},
    several::{ClusterDecl, Drift, PowerOff, SimCluster},
};

const US: Duration = Duration::from_micros(1);
const MS: Duration = Duration::from_millis(1);
/// What a product keeps for the life of its process.
static PRICE: WorldCell<u32> = WorldCell::new();

fn at(machine: u8, port: u16) -> SocketAddr {
    SocketAddr::from(([10, 0, 0, machine], port))
}

fn two(links: &str) -> ClusterDecl {
    cluster(vec![machine("a", "{}"), machine("b", "{}")], links)
}

fn body(run: impl FnOnce(&SimWorld) + Send + 'static) -> impl FnOnce(SimWorld) + Send {
    move |w| run(&w)
}

/// Waits without an end: the program is there until something ends it.
fn stays(w: &SimWorld) {
    w.threads().park_by(Timestamp::MAX);
}

/// The thread that drives the machines waits on the clock of `a`, which stays up.
fn wait(m: &SimCluster, d: Duration) {
    let clock = m.machine("a").world().clock();
    clock.sleep_by(clock.now() + d);
}

/// Makes the name of `/<name>` durable, and what it holds when `synced`.
fn written(w: &SimWorld, name: &str, synced: bool) {
    let fs = w.fs();
    let mut file = fs.open(name, OpenOptions::new().write(true).create(true)).expect("a file");
    fs.sync_all(&file).expect("durable, and empty");
    fs.sync_all(&fs.open_dir("/").expect("the root")).expect("its name durable");
    file.write_all(b"6000").expect("written");
    if synced {
        fs.sync_data(&file).expect("durable");
    }
}

fn read(w: &SimWorld, path: &str) -> Option<String> {
    w.fs().read_to_string(path).ok()
}

/// Says goodbye to the disk as it goes, as no dead machine does.
struct Goodbye(SimWorld);

impl Drop for Goodbye {
    fn drop(&mut self) {
        written(&self.0, "/clean", true);
    }
}

/// What was made durable is there after the boot, and nothing else: no unsynced write, no word of
/// a destructor, no file in memory. The programs have ended by SIGKILL.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_machine_keeps_what_it_made_durable_and_nothing_else() {
    let ran = run_over(1, two("[]"), |m| {
        let program = m.start(
            "b",
            "writer",
            body(|w| {
                let _goodbye = Goodbye(w.clone());
                written(w, "/synced", true);
                written(w, "/lost", false);
                w.fs().write("/dev/shm/board", "6000").expect("written");
                stays(w);
            }),
        );
        let program = program;
        wait(m, MS);
        assert_eq!(program.ended(), None);
        m.power_off("b", PowerOff::default());
        assert_eq!(program.ended(), Some(ChildOutcome::Signalled(Signal::KILL)));
        assert_eq!(program.wait(), ChildOutcome::Signalled(Signal::KILL));
        m.boot("b");
        let b = m.machine("b").world();
        let files = ["/synced", "/lost", "/clean", "/dev/shm/board"].map(|path| read(b, path));
        assert_eq!(files, [Some("6000".to_string()), Some(String::new()), None, None]);
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

/// After the boot its time counts from 0, its date goes on, and the boot, the PIDs and the values
/// kept for a life are new. A wait ends when the new time reaches it.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_boot_begins_another_life() {
    let mut decl = two("[]");
    decl.machines[1].clock.drift = Drift::ppm(100.0);
    let ran = run_over(1, decl, |m| {
        let (a, b) = (m.machine("a").world(), m.machine("b").world());
        let first = m.start("b", "counter", body(stays));
        let kept = *b.cached(&PRICE, || 1).expect("made");
        let boot = b.machine().boot_id();
        wait(m, 20 * MS);
        assert_eq!(b.clock().now(), Timestamp::ZERO + 20 * MS + 2 * US);
        m.power_off("b", PowerOff::default());
        wait(m, 10 * MS);
        assert_eq!(b.clock().now(), Timestamp::ZERO + 20 * MS + 2 * US, "its clock stands still");
        m.boot("b");
        assert_eq!(b.clock().now(), Timestamp::ZERO);
        assert_eq!(b.clock().wall_now(), WallTime::EPOCH + 30 * MS + 3 * US);
        assert_ne!(b.machine().boot_id(), boot);
        assert_eq!((kept, *b.cached(&PRICE, || 2).expect("made")), (1, 2));
        let sleeps = body(|w| w.clock().sleep_by(Timestamp::ZERO + 10 * MS));
        let second = m.start("b", "counter", sleeps);
        assert!(second.pid().as_raw() > first.pid().as_raw(), "{:?} after {:?}", second.pid(), first.pid());
        assert!(matches!(second.wait(), ChildOutcome::Exited(_)));
        // 10 ms of a clock 100 ppm fast.
        assert_eq!(a.clock().now(), Timestamp::ZERO + 40 * MS - Duration::from_nanos(1000) + Duration::from_nanos(1));
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

/// A program that nobody holds a handle of ends with its machine all the same.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_program_nobody_holds_ends_with_its_machine() {
    let ran = run_over(1, two("[]"), |m| {
        drop(m.start("b", "counter", body(stays)));
        wait(m, MS);
        m.power_off("b", PowerOff::default());
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

/// What `b` draws first in each of three lives, after `drawn` numbers of the first, and what a
/// program draws at its first start and its second.
fn draws(seed: u64, drawn: usize) -> [u64; 5] {
    let out = Arc::new(Mutex::new([0; 5]));
    let put = Arc::clone(&out);
    let ran = run_over(seed, two("[]"), move |m| {
        let b = m.machine("b").world();
        let of_program = || {
            let its = Arc::new(Mutex::new(0));
            let put = Arc::clone(&its);
            let draws = body(move |w| *put.lock().expect("whole") = w.random().next_u64().expect("drawn"));
            let ended = m.start("b", "counter", draws).wait();
            assert!(matches!(ended, ChildOutcome::Exited(_)), "{ended:?}");
            *its.lock().expect("whole")
        };
        let (first, second) = (of_program(), of_program());
        let before: Vec<_> = (0..drawn).map(|_| b.random().next_u64().expect("drawn")).collect();
        let next_life = || {
            m.power_off("b", PowerOff::default());
            m.boot("b");
            b.random().next_u64().expect("drawn")
        };
        *put.lock().expect("whole") = [before[0], next_life(), next_life(), first, second];
    });
    assert_eq!(ran.end, RunEnded::Finished);
    *out.lock().expect("whole")
}

/// A life draws other numbers than the one before, and so does a program started again; and what a
/// life draws does not hang on how much was drawn before it.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn each_life_and_each_start_has_draws_of_its_own() {
    let all = draws(1, 1);
    assert_eq!(draws(1, 5), all);
    let mut each = all.to_vec();
    each.extend(draws(2, 1));
    each.sort_unstable();
    each.dedup();
    assert_eq!(each.len(), 10, "two alike");
}

/// The words of `n` datagrams of 1000 bytes that `b` sends at once, of which `a` had `came` by the
/// end. The line takes 10 us for each, and the power goes after 35.
fn cut_short(stop: impl FnOnce(&SimCluster) + Send + 'static) -> Vec<u8> {
    let out = Arc::new(Mutex::new(Vec::new()));
    let put = Arc::clone(&out);
    let link = "[ { cable: [a, b], latency: 20us, bandwidth: 840Mb/s } ]";
    let ran = run_over(1, two(link), move |m| {
        let a = m.machine("a").world();
        let rx = a.net().udp_bind(at(1, 7000), &[]).expect("bound");
        let sends = body(|w| {
            let tx = w.net().udp_bind(at(2, 7000), &[]).expect("bound");
            for n in 0..8 {
                w.net().send_to(&tx, &[n; 1000], at(1, 7000)).expect("sent");
            }
            stays(w);
        });
        let _sender = m.start("b", "feed", sends);
        wait(m, 35 * US);
        stop(m);
        wait(m, MS);
        let mut buf = [0; 1000];
        while a.net().recv(&rx, &mut buf).expect("received").is_some() {
            put.lock().expect("whole").push(buf[0]);
        }
    });
    assert_eq!(ran.end, RunEnded::Finished);
    out.lock().expect("whole").clone()
}

/// What was whole on the line when the power went arrives, and what was not is lost. A machine that
/// is shut down sends all of it first.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn what_had_left_arrives_and_the_rest_does_not() {
    assert_eq!(cut_short(|m| m.power_off("b", PowerOff::default())), [0, 1, 2]);
    // Were it up again at once, what was lost would still be.
    let up_again = |m: &SimCluster| {
        m.power_off("b", PowerOff::default());
        m.boot("b");
    };
    assert_eq!(cut_short(up_again), [0, 1, 2]);
    assert_eq!(cut_short(|m| m.shut_down("b")), [0, 1, 2, 3, 4, 5, 6, 7]);
}

/// What reaches a machine without power is lost, and what reaches it after its boot is not, though it
/// was sent while it was down.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_dead_machine_takes_nothing() {
    let ran = run_over(1, two("[ { cable: [a, b], latency: 20us } ]"), |m| {
        let (a, b) = (m.machine("a").world(), m.machine("b").world());
        let tx = a.net().udp_bind(at(1, 7000), &[]).expect("bound");
        let send = |n: u8| a.net().send_to(&tx, &[n], at(2, 7000)).expect("sent");
        let counts = || m.links().traffic("b.eth0").expect("an end").arrived;
        let before = counts();
        send(1);
        wait(m, 10 * US);
        m.power_off("b", PowerOff::default());
        wait(m, 5 * US);
        send(2);
        wait(m, 10 * US);
        assert_eq!(counts(), before, "the first came to a dead machine");
        let told = m.journal().into_iter().filter(|t| t.line.contains("the machine it was for has no power"));
        assert_eq!(told.map(|t| t.machine).collect::<Vec<_>>(), ["a"]);
        m.boot("b");
        let rx = b.net().udp_bind(at(2, 7000), &[]).expect("bound");
        wait(m, 20 * US);
        let mut buf = [0; 8];
        assert!(b.net().recv(&rx, &mut buf).expect("received").is_some());
        assert_eq!(buf[0], 2);
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

/// A port the kernel picked before a crash is not the one it picks first after it, nor the one
/// another machine's does: what a peer still sends there is lost on the next life.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_port_from_before_a_crash_reaches_nobody() {
    for seed in 1..=20 {
        let ran = run_over(seed, two("[ { cable: [a, b] } ]"), move |m| {
            let [a, b] = ["a", "b"].map(|name| m.machine(name).world());
            let picks = |w: &SimWorld, machine| {
                let socket = w.net().udp_bind(at(machine, 0), &[]).expect("bound");
                let NetAddr::Ip(its) = w.net().local_addr(&socket).expect("an address") else {
                    panic!("a UDP socket's")
                };
                let port = its.port();
                assert!((32768..=60999).contains(&port), "{port}");
                (socket, port)
            };
            let (tx, its) = picks(a, 1);
            let (rx, old) = picks(b, 2);
            drop(rx);
            m.power_off("b", PowerOff::default());
            m.boot("b");
            let (rx, new) = picks(b, 2);
            a.net().send_to(&tx, b"stale", at(2, old)).expect("sent");
            wait(m, MS);
            assert!(b.net().recv(&rx, &mut [0; 8]).expect("a look").is_none(), "seed {seed}: port {old} is the new socket's");
            assert!(its != old && old != new, "seed {seed}: {its}, {old} and {new}");
            a.net().send_to(&tx, b"fresh", at(2, new)).expect("sent");
            wait(m, MS);
            assert_eq!(b.net().recv(&rx, &mut [0; 8]).expect("a look"), Some(5));
        });
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    }
}

/// A machine that is shut down writes its files back first, and loses what was in memory alone.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_machine_that_is_shut_down_has_written_its_files() {
    let ran = run_over(1, two("[]"), |m| {
        let writes = body(|w| {
            w.fs().write("/book", "6000").expect("written");
            w.fs().write("/dev/shm/board", "6000").expect("written");
        });
        assert!(matches!(m.start("b", "writer", writes).wait(), ChildOutcome::Exited(_)));
        m.shut_down("b");
        m.boot("b");
        assert_eq!(["/book", "/dev/shm/board"].map(|path| read(m.machine("b").world(), path)), [Some("6000".to_string()), None]);
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

/// What a run of ten crashes leaves: its schedule and the record of both machines.
fn crashes(seed: u64) -> (Vec<u8>, Vec<String>) {
    let mut decl = two("[ { cable: [a, b], loss: 5%, latency: [5us, 40us] } ]");
    for m in &mut decl.machines {
        m.clock.drift = Drift::between(-200.0..=200.0);
    }
    let machines = Arc::new(built(decl));
    let driven = Arc::clone(&machines);
    let ran = run_one(&RunSettings::seeded(seed), machines.names(), move || {
        driven.attach();
        let answers = || {
            let answers = body(|w| {
                let socket = w.net().udp_bind(at(2, 7000), &[]).expect("bound");
                let mut buf = [0; 8];
                loop {
                    w.net().poll_by(&socket, Interest::READABLE, Timestamp::MAX).expect("waited");
                    while let Some(n) = w.net().recv(&socket, &mut buf).expect("received") {
                        w.net().send_to(&socket, &buf[..n], at(1, 7000)).expect("answered");
                    }
                }
            });
            driven.start("b", "counter", answers)
        };
        let asks = body(|w| {
            let socket = w.net().udp_bind(at(1, 7000), &[]).expect("bound");
            let mut buf = [0; 8];
            for quote in 0..20_u8 {
                while buf[0] != quote + 1 {
                    w.net().send_to(&socket, &[quote + 1], at(2, 7000)).expect("sent");
                    w.net().poll_by(&socket, Interest::READABLE, w.clock().now() + 100 * US).expect("waited");
                    while w.net().recv(&socket, &mut buf).expect("received").is_some() {}
                }
            }
        });
        let mut server = answers();
        let client = driven.start("a", "adder", asks);
        for life in 0..10 {
            wait(&driven, (30 + 17 * life) * US);
            driven.power_off("b", PowerOff::default());
            assert!(server.ended().is_some());
            wait(&driven, 50 * US);
            driven.boot("b");
            server = answers();
        }
        assert!(matches!(client.wait(), ChildOutcome::Exited(_)));
        server.kill();
    });
    assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    assert_eq!(machines.end(false), [], "seed {seed}");
    (
        ran.schedule,
        machines.journal().into_iter().map(|t| format!("{} {} {}", t.machine, t.run_at.as_nanos(), t.line)).collect(),
    )
}

/// A program that asks until it is answered is, though the machine that answers dies ten times, and
/// each seed is the same run again.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn ten_crashes_in_one_run_replay() {
    for seed in 1..=30 {
        assert!(crashes(seed) == crashes(seed), "seed {seed} went another way the second time");
    }
}

/// How a run ended in which `body` panicked.
fn panicked(body: impl FnOnce(&SimCluster) + Send + 'static) -> String {
    let ran = run_over(1, two("[]"), body);
    let RunEnded::Panicked(why) = ran.end else { panic!("{:?}", ran.end) };
    why
}

/// A machine's power is cut by the thread that drives it, which holds nothing of it, and a machine
/// that is down does nothing for anybody.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn what_cannot_be_asked_of_a_dead_machine_is_refused() {
    let held = panicked(|m| {
        let file = m.machine("b").world().fs().open("/book", OpenOptions::new().write(true).create(true)).expect("a file");
        m.power_off("b", PowerOff::default());
        drop(file);
    });
    assert!(held.contains("`machine.power_off`: the test process still holds") && held.contains("power.rs"), "{held}");
    let called = panicked(|m| {
        m.power_off("b", PowerOff::default());
        let _ = m.machine("b").world().fs().read("/book");
    });
    assert!(called.contains("`fs.read` of `b`: the machine is down"), "{called}");
    let twice = panicked(|m| {
        m.power_off("b", PowerOff::default());
        m.shut_down("b");
    });
    assert!(twice.contains("`shut_down` of `b`, which is down already"), "{twice}");
    let up = panicked(|m| m.boot("b"));
    assert!(up.contains("`boot` of `b`, which is not down"), "{up}");
    let ran = run_over(1, two("[]"), |m| {
        m.power_off("b", PowerOff::default());
        let why = m.try_start("b", "counter", body(stays)).expect_err("no machine to start it on").to_string();
        assert!(why.contains("the machine is down"), "{why}");
        // The other machine is as it was.
        assert_eq!(read(m.machine("a").world(), "/book"), None);
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

/// A program cuts no power: it would end half way through.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_program_does_not_cut_its_own_power() {
    let machines = Arc::new(built(two("[]")));
    let driven = Arc::clone(&machines);
    let ran = run_one(&RunSettings::seeded(1), machines.names(), move || {
        driven.attach();
        let its = Arc::clone(&driven);
        let program = driven.start("b", "counter", body(move |_| its.power_off("b", PowerOff::default())));
        let ChildOutcome::Panicked(why) = program.wait() else { panic!("it went on") };
        assert!(why.contains("`power_off` of `b` on a thread of a program"), "{why}");
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

/// A run stuck on a machine that nothing boots says that it has no power, and since when.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_deadlock_names_the_machine_that_is_down() {
    let ran = run_over(1, two("[ { cable: [a, b] } ]"), |m| {
        wait(m, MS);
        m.power_off("b", PowerOff::default());
        let waits = body(|w| {
            let socket = w.net().udp_bind(at(1, 7000), &[]).expect("bound");
            w.net().poll_by(&socket, Interest::READABLE, Timestamp::MAX).expect("waited");
        });
        let _ = m.start("a", "adder", waits).wait();
    });
    let RunEnded::Stopped { kind: Stopped::Deadlock, report, .. } = ran.end else {
        panic!("no deadlock: {:?}", ran.end)
    };
    assert!(report.contains("machine `b`, without power since 1ms"), "{report}");
}
