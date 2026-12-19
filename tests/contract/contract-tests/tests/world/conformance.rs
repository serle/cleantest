//! worldports' conformance suite, run on `SimWorld`: every case the suite lists, against what
//! the test world declares it serves (`crates/cleantest-sim/served.yaml`, which the
//! `world-lint` lane holds to the source). No case is named here, so a case a later release
//! adds is run, or reported as unserved or not run, with no change to this file. The two cases
//! that look at a library are given one the world serves from its fakes, and a set it opens.
//! Every case has a world whose card has two ports with a cable between them, for the cases
//! that move frames over a link. The cases that fork do so in a process of the test's own (under
//! nextest), and their child goes on with a copy of the world.

use std::{
    any::Any,
    env,
    ffi::CStr,
    fs, panic,
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use serde::Deserialize;
use worldports::{
    Env as _, ExitStatus, Fs as _, LoadFlags, Loader as _, Part, World as _,
    conformance::{self as cases, Breach, ChildEnd, Forker, LoaderProbe, LoaderSet, NotRun, Outcome, Served, XdpLink},
};

use crate::support::world_from;

/// The test world's declaration, as the file words it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Declared {
    absent: Vec<Absent>,
    clock_moves: bool,
    unserved: Vec<Group>,
    /// The calls served with no case of their own: the lane's concern, not this run's.
    #[serde(rename = "uncovered")]
    _uncovered: Vec<Group>,
}

/// A part the world does not have.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Absent {
    part: String,
    #[serde(rename = "why")]
    _why: String,
}

/// Calls named one by one, with the reason they share.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    #[serde(rename = "why")]
    _why: String,
    #[serde(default, rename = "suite")]
    _suite: Vec<String>,
    doors: Vec<String>,
}

fn declared() -> Declared {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../crates/cleantest-sim/served.yaml");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_yaml_ng::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A world with the temporary directory every machine has; a test world starts with no files.
fn world(name: &str) -> SimWorld {
    let w = world_from(LINKED, &format!("conformance-{name}")).expect("world");
    w.fs().create_dir_all(w.env().temp_dir()).expect("the temporary directory");
    w
}

/// The programs the suite's children run, as scripts; a card with a cable between its two ports,
/// whose interface indices follow the loopback's; and rings whose operations of one class
/// complete in the order they were submitted, as no-ops do.
const LINKED: &str = r#"
host:
  devices: [ { nic: { ports: [ { name: eth0, cable: eth1 }, { name: eth1 } ] } } ]
  kernel: { io_uring: { exec: 0us, latency: { nop: 1us } } }
  commands:
    sleep: [ { args: ['30'], after: 30s } ]
    sh:
      - { args: [-c, exit 0] }
      - { args: [-c, exit 3], exit: 3 }
      - { args: [-c, sleep 0.1], after: 100ms }
      - { args: [-c, sleep 0.05; exit 3], after: 50ms, exit: 3 }
      - { args: [-c, sleep 2; echo late], after: 2s, stdout: "late\n" }
      - { args: [-c, exec sleep 30], after: 30s }
      - { args: [-c, exec cat], until: stdin_ends }
"#;
const PORTS: [(u32, &str); 2] = [(2, "eth0"), (3, "eth1")];

fn port_name(ifindex: u32) -> &'static str {
    PORTS.iter().find(|(i, _)| *i == ifindex).expect("an end of the link").1
}

/// The library a probed world serves, a symbol its object defines, and the two files a set is
/// opened from.
const SONAME: &CStr = c"libctquote.so.1";
const DEFINED: &CStr = c"cq_post";
const MEMBERS: [&CStr; 2] = [c"libcttwin_b.so.1", c"libcttwin_a.so.1"];

/// What the world serves, as a run's own thread can be handed it.
#[derive(Clone, Copy)]
struct Serving {
    parts: &'static [Part],
    except: &'static [&'static str],
    clock_moves: bool,
    own_process: bool,
}

impl Serving {
    fn served(self) -> Served<'static> {
        let mut served = Served::parts(self.parts);
        served.except = self.except;
        served.clock_moves = self.clock_moves;
        served.own_process = self.own_process;
        served
    }
}

/// Runs `case` on `w` as the steps of a scheduled run, so its waits park on the world's time
/// and a deadline nothing wakes is reached; `Err` with the report when the run does not finish.
fn scheduled(serving: Serving, w: &SimWorld, case: cases::ListedCase<SimWorld>) -> Result<Outcome, String> {
    let said = Arc::new(Mutex::new(None));
    let theirs = Arc::clone(&said);
    let ran = w.run_scheduled(&RunSettings::seeded(1), move |w| {
        let steer = |_: u32, _: u32, rx: &dyn Any| w.network().steer(rx.downcast_ref().expect("the world's own receive half"));
        let set_up = |ifindex: u32, up: bool| w.network().set_up(port_name(ifindex), up);
        let mut served = serving.served();
        served.xdp_link = Some(XdpLink {
            ifindex: PORTS[0].0,
            peer: PORTS[1].0,
            steer: &steer,
            set_up: &set_up,
        });
        let outcome = served.outcome(&w, &case);
        // A case that reports a leak names it so, and leaks nothing.
        let leaks = w.take_leaks();
        assert!(leaks.iter().all(|leak| leak.what() == "conformance probe"), "{leaks:?}");
        *theirs.lock().expect("the outcome's slot") = Some(outcome);
    });
    match ran.end {
        RunEnded::Finished => said.lock().expect("the outcome's slot").take().ok_or_else(|| String::from("the run finished with no outcome")),
        RunEnded::Panicked(payload) => Err(format!("the case panicked: {payload}")),
        RunEnded::Stopped { report, .. } => Err(format!("the run was stopped: {report}")),
        other => Err(format!("the run ended {other:?}")),
    }
}

/// Forks for a case: the child goes on with a copy of the case's own world.
struct Forks<'a>(&'a SimWorld);

impl Forker for Forks<'_> {
    fn run_in_child(&self, check: &mut dyn FnMut() -> Result<(), Breach>) -> ChildEnd {
        let ended = self.0.fork_copy(&mut || match check() {
            Ok(()) => 0,
            Err(breach) => {
                eprintln!("in the forked child: {breach}");
                1
            }
        });
        match ended.expect("the fork") {
            ExitStatus::Exited(0) => ChildEnd::Passed,
            ExitStatus::Exited(1) => ChildEnd::Breached,
            ExitStatus::Exited(101) => ChildEnd::Panicked,
            _ => ChildEnd::Other,
        }
    }
}

/// Runs a case that forks: off a scheduled run, which forks nothing, on a thread beside the
/// test's, which moves the clock.
fn forked(serving: Serving, w: &SimWorld, case: &cases::ListedCase<SimWorld>) -> Outcome {
    thread::scope(|s| {
        let case = s.spawn(|| {
            let mut served = serving.served();
            let forks = Forks(w);
            served.forker = Some(&forks);
            served.outcome(w, case)
        });
        while !case.is_finished() {
            // Time alone moves: `advance` would wait for every thread of the case to park on
            // the clock, and one held in a futex wait until after the fork does not.
            let clock = w.clock();
            clock.begin_advance();
            clock.end_advance(clock.now() + Duration::from_millis(1));
            thread::sleep(Duration::from_micros(200));
        }
        case.join().unwrap_or_else(|payload| panic::resume_unwind(payload))
    })
}

/// Runs a case that looks at a library: on a world that serves one, with the library opened and
/// the set opened on that world's own loader, since a loader's token is its world's alone.
fn probed(served: &Served<'_>, case: &cases::ListedCase<SimWorld>) -> Outcome {
    let w = world_from("libraries: { libctquote.so.1: {} }", &format!("conformance-{}", case.name())).expect("world");
    // SAFETY: a test world's synthetic library runs no code when it is opened.
    let library = unsafe { w.loader().open(SONAME, LoadFlags::standard()) }.expect("the served library");
    // SAFETY: as above, for each member of the set.
    let set = unsafe { w.loader().open_set(&MEMBERS, LoadFlags::standard()) }.expect("the set");
    let mut with = *served;
    with.loader_probe = Some(LoaderProbe {
        library,
        defined: DEFINED,
        version: None,
        soname: Some(SONAME),
    });
    with.loader_set = Some(LoaderSet { library: set, members: &MEMBERS });
    let outcome = with.outcome(&w, case);
    // The coherence checks hand the loader another world's token, which a test world declines
    // and keeps for its end: those declines are the rule kept, and no other call may be one.
    let declined = w.take_declined();
    assert!(
        declined.iter().all(|call| call.to_string().contains("of another world")),
        "{}: declined otherwise than for another world's token: {declined:?}",
        case.name()
    );
    outcome
}

/// Every listed case passes, answers "unserved" for a call the declaration names, or is not run
/// for a reason the suite gives; the table of outcomes is printed. Each case gets a world of its
/// own, so one case's files and journal are not another's.
#[test]
#[cfg_attr(miri, ignore = "real files, threads and system calls")]
fn every_listed_case_ends_as_the_world_declares() {
    let declared = declared();
    let absent: Vec<Part> = declared
        .absent
        .iter()
        .map(|a| Part::named(&a.part).unwrap_or_else(|| panic!("`{}` is no part of the contract", a.part)))
        .collect();
    let parts: &'static [Part] = Vec::leak(Part::ALL.into_iter().filter(|part| !absent.contains(part)).collect());
    let except: &'static [&'static str] = Vec::leak(declared.unserved.iter().flat_map(|group| &group.doors).map(|door| &*String::leak(door.clone())).collect());
    // Each test is a process of its own under nextest, and one of many threads under the
    // standard harness, where a case that raises a signal in the process is not run.
    let serving = Serving {
        parts,
        except,
        clock_moves: declared.clock_moves,
        own_process: env::var_os("NEXTEST").is_some(),
    };
    let served = serving.served();

    // A case that looks at a library runs on the test's thread, as its probe is made there;
    // every other case is the steps of a scheduled run, where the clock moves.
    let mut stopped = Vec::new();
    let outcomes: Vec<(&str, Outcome)> = cases::cases::<SimWorld>()
        .chain(cases::fork_cases::<SimWorld>())
        .chain(cases::probe_cases::<SimWorld>())
        .chain(cases::link_cases::<SimWorld>())
        .filter_map(|case| {
            let name = case.name();
            let on_link = cases::link_cases::<SimWorld>().any(|link| link.name() == name);
            if case.takes_probe() && !on_link {
                return Some((name, probed(&served, &case)));
            }
            if case.forks() && serving.own_process {
                return Some((name, forked(serving, &world(name), &case)));
            }
            match scheduled(serving, &world(name), case) {
                Ok(outcome) => Some((name, outcome)),
                Err(why) => {
                    stopped.push(format!("{name}: {why}"));
                    None
                }
            }
        })
        .collect();
    let count = |is: fn(&Outcome) -> bool| outcomes.iter().filter(|(_, outcome)| is(outcome)).count();
    println!(
        "conformance on SimWorld: {} cases: {} passed, {} unserved as declared, {} not run (clock), {} not run (shared process), {} not run (no forker), {} not run (no link), {} failed",
        outcomes.len(),
        count(|o| matches!(o, Outcome::Passed)),
        count(|o| matches!(o, Outcome::Unserved(_))),
        count(|o| matches!(o, Outcome::NotRun(NotRun::ClockDoesNotMove))),
        count(|o| matches!(o, Outcome::NotRun(NotRun::SharedProcess))),
        count(|o| matches!(o, Outcome::NotRun(NotRun::NoForker))),
        count(|o| matches!(o, Outcome::NotRun(NotRun::NoXdpLink))),
        count(Outcome::is_failure),
    );
    for (name, outcome) in &outcomes {
        println!("  {name}: {outcome}");
    }
    let failed: Vec<String> = outcomes
        .iter()
        .filter(|(_, outcome)| outcome.is_failure())
        .map(|(name, outcome)| format!("{name}: {outcome}"))
        .collect();
    for line in &stopped {
        println!("  {line}");
    }
    assert!(failed.is_empty() && stopped.is_empty(), "{}\n{}", failed.join("\n"), stopped.join("\n"));
    assert!(count(|o| matches!(o, Outcome::Passed)) > 0, "no case passed: the list or the declaration is not read");
}

/// The descriptor-crossing case, which the list leaves out as it needs `ShareFds`: a test
/// world's descriptor lends its real number, is given away (the `Os` descriptor) and is adopted
/// back; a world file lends and is refused as an `OwnedFd`, handed back whole.
///
/// Doors: `os.adopt_fd`, `os.memfd_create`, `os.fcntl_getfd`, `fs.open`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_descriptor_crosses_to_a_library_and_back() {
    use std::{
        io::Write as _,
        os::fd::{AsFd as _, AsRawFd as _},
    };

    use worldports::{Fs as _, IntoOwnedFd as _, LendFd as _, OpenOptions};

    let w = world("descriptor_crossing");
    cases::descriptor_crossing(&w).unwrap_or_else(|breach| panic!("{breach}"));
    let mut file = w.fs().open(Path::new("crossing.txt"), OpenOptions::new().write(true).create(true)).expect("a world file");
    file.write_all(b"kept").expect("the write");
    let number = file.as_fd().as_raw_fd();
    assert_eq!(file.lend_fd().expect("a world file lends").as_raw_fd(), number);
    let refused = file.into_owned_fd().expect_err("a world file stays in the world");
    assert_eq!(refused.into_inner().lend_fd().expect("handed back").as_raw_fd(), number);
}

/// The two descriptor-number cases, which the list leaves out as they need `ShareFds`: a number
/// given up and adopted back, and a duplicate at or above a floor.
///
/// Doors: `os.kcmp_file_number`, `os.adopt_fd_number`, `os.dup_cloexec_from`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn descriptor_numbers_are_looked_at_and_adopted() {
    let w = world("descriptor_given_up");
    cases::descriptor_given_up(&w).unwrap_or_else(|breach| panic!("{breach}"));
    let w = world("descriptor_duplicated_high");
    cases::descriptor_duplicated_high(&w).unwrap_or_else(|breach| panic!("{breach}"));
}

/// The syncobj case on a machine with a GPU, so its render node is listed and every request of
/// the case is answered by the modelled syncobj, not only the refusal a GPU-less world gives.
///
/// Doors: `os.syncobj_create`, `os.syncobj_wait_by`, `os.syncobj_transfer`, `os.syncobj_import`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors and threads")]
fn the_syncobj_case_runs_on_a_render_node() {
    let w = world_from("host: { devices: [ { gpu: { model: L4, render_node: renderD128 } } ] }", "conformance-syncobj-gpu").expect("world");
    let names: Vec<_> = w.fs().read_dir("/dev/dri").expect("the render nodes").into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["renderD128"], "one GPU, one render node");
    let serving = Serving {
        parts: &Part::ALL,
        except: &[],
        clock_moves: true,
        own_process: false,
    };
    let case = cases::cases::<SimWorld>().find(|c| c.name() == "syncobj_timeline").expect("the listed case");
    let outcome = scheduled(serving, &w, case).expect("the run finishes");
    assert!(matches!(outcome, Outcome::Passed), "{outcome}");
}
