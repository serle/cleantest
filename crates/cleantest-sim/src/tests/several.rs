//! Two machines in one run: what the run says of them.

mod links;
mod pause;
#[cfg(not(miri))]
mod polling;
mod power;
mod steps;
mod tcp;

use core::time::Duration;
use std::{ffi::OsStr, format, panic::Location, path::Path, string::String, string::ToString as _, sync::Arc, vec, vec::Vec};

use worldports::{Clock as _, Fs as _, Interest, Net as _, Os as _, Threads as _, Timestamp, WallClockId, WallTime, World as _};

use crate::{
    ChildOutcome, RunnerWorld as _, SimClock, SimWorld, TestId,
    device::Health,
    scheduled::{self, RunEnded, RunReport, RunSettings, Stopped},
    several::{ClockDecl, ClusterDecl, Drift, MachineDecl, SimCluster},
};

/// The machine `name` whose world `decl` declares, its clock a perfect one.
fn machine(name: &str, decl: &str) -> MachineDecl {
    MachineDecl {
        name: name.into(),
        world: serde_yaml_ng::from_str(decl).expect("a declaration"),
        clock: ClockDecl::default(),
    }
}

/// `machines` joined by `links`, which YAML says.
fn cluster(machines: Vec<MachineDecl>, links: &str) -> ClusterDecl {
    ClusterDecl {
        machines,
        links: serde_yaml_ng::from_str(links).expect("links"),
        ..ClusterDecl::default()
    }
}

#[track_caller]
fn built(decl: ClusterDecl) -> SimCluster {
    SimCluster::build(decl, &TestId::made_at(Location::caller())).expect("the machines")
}

/// One scheduled run of `body` over `machines`.
fn run_one(settings: &RunSettings, machines: &[String], body: impl FnOnce() + Send + 'static) -> RunReport {
    scheduled::run_one(settings, machines, None, 0, &[], body)
}

/// One run of `body` over machines that have joined it.
#[track_caller]
fn run_over(seed: u64, decl: ClusterDecl, body: impl FnOnce(&SimCluster) + Send + 'static) -> RunReport {
    let machines = built(decl);
    let names = machines.names().to_vec();
    run_one(&RunSettings::seeded(seed), &names, move || {
        machines.attach();
        body(&machines);
    })
}

/// A run over machines `a` and `b`, alike and not joined.
#[track_caller]
fn over_two(seed: u64, decl: &str, body: impl FnOnce(&SimWorld, &SimWorld) + Send + 'static) -> RunReport {
    let two = cluster(vec![machine("a", decl), machine("b", decl)], "[]");
    run_over(seed, two, |machines| body(machines.machine("a").world(), machines.machine("b").world()))
}

/// A thread is named after its machine, and so is one it starts; the run's own thread is of none.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_report_names_each_threads_machine() {
    let ran = over_two(1, "{}", |a, b| {
        let waits = |w: &SimWorld| {
            let theirs = w.clone();
            let outer = move || {
                let inner = theirs.clone();
                let mut inner = theirs.threads().spawn("inner", move || inner.threads().park_by(Timestamp::MAX)).expect("a thread");
                theirs.threads().join_by(&mut inner, Timestamp::MAX).expect("joined");
            };
            w.threads().spawn("outer", outer).expect("a thread")
        };
        let (_a, mut b_outer) = (waits(a), waits(b));
        b.threads().join_by(&mut b_outer, Timestamp::MAX).expect("joined");
    });
    let RunEnded::Stopped {
        kind: Stopped::Deadlock,
        report,
        threads,
    } = ran.end
    else {
        panic!("no deadlock: {:?}", ran.end)
    };
    let mut named: Vec<_> = threads.iter().map(|(name, _)| name.as_str()).collect();
    named.sort_unstable();
    assert_eq!(named, ["a/inner", "a/outer", "b/inner", "b/outer", "main"], "{report}");
    for said in [
        "`main`: in `threads.join_by`, waiting for the end of `b/outer`",
        "`a/outer`: in `threads.join_by`, waiting for the end of `a/inner`",
    ] {
        assert!(report.contains(said), "{said} is not in: {report}");
    }
}

/// A wall clock and the health of a GPU that has faulted tell the time: who asks until the answer
/// changes sees the change when it comes, and not with the run's next event.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn what_tells_the_time_counts_as_a_look_at_the_clock() {
    const GPU: &str = "GPU-5e8f0d1c-0000-0000-0000-000000000001";
    let ms = Duration::from_millis;
    let polls: [fn(&SimWorld) -> bool; 2] = [
        |w| w.os().clock_gettime(WallClockId::Realtime) >= WallTime::EPOCH + Duration::from_millis(5),
        |w| w.memories().health(GPU) == Health::Lost,
    ];
    for over in polls {
        let with_gpu = format!("host: {{ devices: [ {{ gpu: {{ model: L4, uuid: {GPU} }} }} ] }}");
        let ran = over_two(1, &with_gpu, move |a, b| {
            a.memories().fault(GPU, ms(5));
            let later = b.clone();
            b.threads().spawn("later", move || later.clock().sleep_by(Timestamp::ZERO + ms(100))).expect("a thread");
            while !over(a) {
                a.threads().spin_hint();
            }
            let seen = a.clock().now();
            assert!(seen >= Timestamp::ZERO + ms(5) && seen < Timestamp::ZERO + ms(6), "seen at {seen}");
        });
        assert_eq!(ran.end, RunEnded::Finished);
    }
}

/// The window of a fault opens once in a run, whatever boots in it.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_boot_does_not_start_a_faults_window_again() {
    let decl = serde_yaml_ng::from_str("faults: { fs.read: { fail: EIO, after: 30ms } }").expect("a declaration");
    let clock = SimClock::at_zero();
    let w = SimWorld::build(decl, clock.clone(), TestId::new("window", None)).expect("a world");
    w.fs().write(Path::new("/a"), b"SPX").expect("written");
    let read = || w.fs().read(Path::new("/a")).map_err(|e| e.raw_os_error());
    assert_eq!(read(), Ok(b"SPX".to_vec()));
    clock.pace(0, clock.run_time(Timestamp::ZERO + Duration::from_millis(40)));
    assert_eq!(clock.now(), Timestamp::ZERO);
    assert_eq!(read(), Err(Some(libc::EIO)), "40 ms into the run");
}

/// A fault of one program strikes it, and none of the same name on another machine.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_fault_of_a_program_strikes_it_on_its_own_machine() {
    let failing = machine("a", "{ faults: { fs.read: { of: reader, fail: EIO } } }");
    let ran = run_over(1, cluster(vec![failing, machine("b", "{}")], "[]"), |machines| {
        for (name, read) in [("a", -i64::from(libc::EIO)), ("b", 3)] {
            let body = |w: SimWorld| {
                w.fs().write(Path::new("/a"), b"SPX").expect("written");
                let read = w.fs().read(Path::new("/a"));
                read.map_or_else(|e| -i64::from(e.raw_os_error().expect("an errno")), |b| b.len().cast_signed() as i64)
            };
            let program = machines.start(name, "reader", body);
            let ChildOutcome::Exited(value) = program.wait() else { panic!("{name}") };
            assert_eq!(value.as_i64(), Some(read), "{name}");
        }
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

/// Two machines that wait for each other over a cut link are stuck: the report says where each
/// clock stands, what each program waits for, and what is cut.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_deadlock_names_the_machines_and_the_cut() {
    let mut decl = cluster(vec![machine("a", "{}"), machine("b", "{}")], "[ { cable: [a, b] } ]");
    decl.machines[1].clock.drift = Drift::ppm(1000.0);
    let ran = run_over(1, decl, |machines| {
        let hears = |name: &str| {
            let body = |w: SimWorld| {
                let socket = w.net().udp_bind("0.0.0.0:7000".parse().expect("an address"), &[]).expect("bound");
                w.net().poll_by(&socket, Interest::READABLE, Timestamp::MAX).expect("waited");
            };
            machines.start(name, "hears", body)
        };
        let [a, _b] = ["a", "b"].map(hears);
        let clock = machines.machine("a").world().clock();
        clock.sleep_by(Timestamp::ZERO + Duration::from_millis(1));
        machines.links().cut_one_way("a.eth0", "b.eth0").expect("cut");
        clock.sleep_by(Timestamp::ZERO + Duration::from_millis(5));
        let _ = a.wait();
    });
    let RunEnded::Stopped { kind: Stopped::Deadlock, report, .. } = ran.end else {
        panic!("no deadlock: {:?}", ran.end)
    };
    let lines: Vec<&str> = report.lines().collect();
    let expected = [
        "deadlock: ",
        "  `main`: in `child.wait`",
        "  machine `a`, at 5ms of its clock",
        "  `a/hears`: in `",
        "  machine `b`, at 5005us of its clock",
        "  `b/hears`: in `",
        "  links: nothing is on its way; a.eth0 to b.eth0 is cut since 1ms",
        "  clock: t+5000000 ns; ",
    ];
    assert_eq!(lines.len(), expected.len(), "{report}");
    for (line, begins) in lines.iter().zip(expected) {
        assert!(line.starts_with(begins), "{begins} does not begin {line}");
    }
}

/// The journals of two machines whose clocks differ are one record in the run's time, and a replay
/// over other machines is refused with both lists.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn the_record_of_several_machines_is_one() {
    let mut decl = cluster(vec![machine("a", "{}"), machine("b", "{}")], "[]");
    decl.machines[0].clock.drift = Drift::ppm(1000.0);
    decl.machines[1].clock.drift = Drift::ppm(-1000.0);
    let machines = Arc::new(built(decl));
    let (names, driven) = (machines.names().to_vec(), Arc::clone(&machines));
    let settings = RunSettings::seeded(1);
    let ran = run_one(&settings, &names, move || {
        driven.attach();
        for n in 0..6_u64 {
            let name = ["a", "b"][usize::from(n % 2 == 1)];
            driven.machine(name).world().fs().write(Path::new("/n"), format!("{n}").as_bytes()).expect("written");
            if n == 2 {
                let clock = driven.machine("a").world().clock();
                clock.sleep_by(clock.now() + Duration::from_millis(1001));
            }
        }
    });
    assert_eq!(ran.end, RunEnded::Finished);
    let wrote: Vec<_> = machines.journal().into_iter().filter(|t| t.line.contains("fs.write")).collect();
    let order: Vec<_> = wrote.iter().map(|t| t.line.split('"').nth(1).expect("what was written")).collect();
    assert_eq!(order, ["0", "1", "2", "3", "4", "5"]);
    // `a` runs fast, so its 1001 ms are 1 s of the run; `b` shows 999 ms then.
    assert_eq!((wrote[4].machine.as_str(), wrote[4].run_at), ("a", Duration::from_secs(1)), "{:?}", wrote[4]);
    assert!(wrote[4].line.ends_with("@1001ms") && wrote[5].line.ends_with("@999ms"), "{wrote:?}");
    let replayed = scheduled::replay_one(&ran.schedule, &settings.rule, &names[..1], None, None, || {}).expect_err("other machines");
    assert_eq!(replayed.to_string(), "the schedule was recorded over the machines [a, b], and this replay is over [a]");
    assert_eq!(machines.end(false), []);
}

/// The evidence of a run that failed is one directory, with a folder for each machine.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn each_machine_keeps_its_evidence_in_a_folder() {
    let machines = built(cluster(vec![machine("a", "{}"), machine("b", "{}")], "[]"));
    for name in ["a", "b"] {
        machines.machine(name).world().fs().write(Path::new("/who"), name.as_bytes()).expect("written");
    }
    assert_eq!(machines.end(true), []);
    let [a, b] = ["a", "b"].map(|name| machines.machine(name).world().process().machine.dirs.kept().to_path_buf());
    assert_eq!(a.parent(), b.parent());
    for (dir, name) in [(a, "a"), (b, "b")] {
        assert_eq!(dir.file_name(), Some(OsStr::new(name)));
        let journal = std::fs::read_to_string(dir.join("journal.txt")).expect("a journal");
        assert!(journal.contains("fs.write /who"), "{journal}");
    }
}
