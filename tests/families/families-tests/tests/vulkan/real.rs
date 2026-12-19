//! The cases on a real GPU, in the host's world with an observer that refuses what a case asks
//! it to. Each part has a process to itself, which is ended if it takes too long.
//!
//! They run where `CLEANTEST_VULKAN_RIG` holds a rig (the YAML of `Rig`); without it each test
//! says so and passes.

use std::{
    env,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use cleantest_conformance::{Armed, Told};
use cleantest_sim_vulkan::conformance::{Rig, Suite};
use devlib::test_util::absent;
use worldports::World;
use worldports_host::observed;

use crate::support::Counted;

const RIG: &str = "CLEANTEST_VULKAN_RIG";
const PART: &str = "CLEANTEST_VULKAN_PART";
const SOCKET: &str = "CLEANTEST_VULKAN_SOCKET";
/// More than any part takes.
const LIMIT: Duration = Duration::from_secs(60);

/// The host's world and the observer it tells.
struct Card<W> {
    world: W,
    watch: Arc<Counted>,
}

impl<W: World> Armed for Card<W> {
    type World = W;

    fn world(&self) -> &W {
        &self.world
    }

    fn refuse_next(&self, entry: &'static str, reason: &'static str) {
        self.watch.refuse_next(entry, reason);
    }

    fn told(&self, entry: &'static str) -> Told {
        self.watch.told(entry)
    }
}

/// What a child process runs: the part its parent names.
#[test]
#[ignore = "run by the others, each part in a process of its own"]
fn part() {
    let suite = Suite::new(Rig::from_yaml(&env::var(RIG).expect("a rig")).expect("the rig reads"));
    let watch = Counted::new();
    let card = Card {
        world: observed! { observer: watch.clone() },
        watch,
    };
    let socket = env::var(SOCKET).unwrap_or_default();
    let part = env::var(PART).expect("a part");
    if part == "descriptors" {
        return super::leaves_no_descriptor(|| suite.run(&card).assert_passed());
    }
    let report = match part.as_str() {
        "suite" => suite.run(&card),
        "lend" => suite.lend_memory(&card, Path::new(&socket)),
        "borrow" => suite.borrow_memory(&card, Path::new(&socket)),
        _ => panic!("no part {part}"),
    };
    println!("{report}");
    report.assert_passed();
}

fn start(part: &str, socket: &Path) -> Child {
    let mut own = Command::new(env::current_exe().expect("this test's program"));
    own.args(["--exact", "vulkan::real::part", "--ignored", "--nocapture"]).env(PART, part).env(SOCKET, socket);
    own.spawn().expect("a process")
}

/// Waits for each part to end, and ends what has not within the limit.
fn all_end_well(mut parts: Vec<(&str, Child)>) {
    let until = Instant::now() + LIMIT;
    for (part, child) in &mut parts {
        let status = loop {
            match child.try_wait().expect("a child's status") {
                Some(status) => break Some(status),
                None if Instant::now() >= until => break None,
                None => thread::sleep(Duration::from_millis(10)),
            }
        };
        if status.is_none() {
            child.kill().expect("the child is ended");
            child.wait().expect("the child is reaped");
        }
        assert!(status.is_some_and(|s| s.success()), "`{part}` ended with {status:?}");
    }
}

fn run(parts: &[&'static str], socket: &Path) {
    if env::var_os(RIG).is_none() {
        return absent("no rig is named in CLEANTEST_VULKAN_RIG");
    }
    all_end_well(parts.iter().map(|part| (*part, start(part, socket))).collect());
}

#[test]
fn a_real_gpu_passes_the_suite() {
    run(&["suite"], Path::new(""));
}

#[test]
fn a_real_suite_leaves_no_descriptor() {
    run(&["descriptors"], Path::new(""));
}

#[test]
fn two_processes_share_a_real_gpu_s_memory() {
    let socket: PathBuf = env::temp_dir().join(format!("cleantest-vulkan-{}.sock", std::process::id()));
    run(&["lend", "borrow"], &socket);
    let _ = std::fs::remove_file(socket);
}
