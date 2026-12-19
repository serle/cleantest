//! Two threads fill orders at once, under every order of their steps that the seeds draw.

use std::sync::Arc;

use cleantest::prelude::*;
use desk::{Fills, RacyFills};
use worldports::{Timestamp, prelude::*};

#[ignore = "fails on purpose: its report is shown in the README"]
#[test]
fn every_contract_is_counted() {
    SimWorld::each_seed(200, |w| {
        let fills = Arc::new(RacyFills::<SimWorld>::new());
        let fillers = ["filler-a", "filler-b"].map(|name| {
            let fills = Arc::clone(&fills);
            w.threads().spawn(name, move || fills.add(10)).expect("a thread")
        });
        for mut filler in fillers {
            w.threads().join_by(&mut filler, Timestamp::MAX).expect("joined").expect("in time").expect("no panic");
        }
        expect(&fills.total()).eq(20);
    });
}

#[test]
fn every_contract_is_counted_when_the_add_is_one_step() {
    SimWorld::each_seed(500, |w| {
        let fills = Arc::new(Fills::<SimWorld>::new());
        let fillers = ["filler-a", "filler-b"].map(|name| {
            let fills = Arc::clone(&fills);
            w.threads().spawn(name, move || fills.add(10)).expect("a thread")
        });
        for mut filler in fillers {
            w.threads().join_by(&mut filler, Timestamp::MAX).expect("joined").expect("in time").expect("no panic");
        }
        expect(&fills.total()).eq(20);
    });
}
