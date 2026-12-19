//! What a seed means: the order, the times and the draws of a test of one machine and one process,
//! held to their recorded values.

use core::{fmt::Write as _, time::Duration};
use std::{format, path::Path, string::String, vec::Vec};

use worldports::{Clock as _, Fs as _, Random as _, Threads as _, Timestamp, World as _};

use crate::{
    RunnerWorld as _, SimClock, SimWorld, TestId, WorldDecl,
    sched::schedule::digest,
    scheduled::{RunEnded, RunSettings},
};

/// Three threads that draw, write and sleep by what they drew.
fn quotes(w: SimWorld) {
    let mut desks: Vec<_> = ["bid", "ask", "mid"]
        .into_iter()
        .map(|name| {
            let theirs = w.clone();
            w.threads()
                .spawn(name, move || {
                    for round in 0..4 {
                        let mut drawn = [0_u8; 2];
                        theirs.random().fill(&mut drawn).expect("a draw");
                        theirs.fs().write(Path::new(&format!("/{name}")), drawn).expect("written");
                        theirs.threads().yield_now();
                        let nap = Duration::from_micros(u64::from(drawn[0]) + round);
                        theirs.clock().sleep_by(theirs.clock().now() + nap);
                    }
                })
                .expect("a thread")
        })
        .collect();
    for desk in &mut desks {
        w.threads().join_by(desk, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
    }
}

/// `<points> <elapsed in ns> <digest of the journal>` of one seed.
fn run(seed: u64) -> String {
    let w = SimWorld::build(WorldDecl::default(), SimClock::at_zero(), TestId::new("seeds::quotes", None)).expect("a world");
    let ran = w.run_scheduled(&RunSettings::seeded(seed), quotes);
    assert_eq!(ran.end, RunEnded::Finished, "{:?}", ran.end);
    let mut shown = String::new();
    let journal = w.journal().lines().join("\n");
    write!(shown, "{} {} {:016x}", ran.points, ran.elapsed.as_nanos(), digest(journal.as_bytes())).expect("a string takes it");
    shown
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_seed_of_one_process_keeps_its_schedule_and_its_draws() {
    let ran: Vec<String> = [1, 2, 7, 42, 4_800].into_iter().map(run).collect();
    let recorded = [
        "73 742000 c030004b467f4367",
        "72 608000 f469fc6f6db71efb",
        "72 603000 cf64b10e68dddf06",
        "72 635000 5878bff73b74941a",
        "72 477000 c4d60830ef6678cb",
    ];
    assert_eq!(ran, recorded);
}
