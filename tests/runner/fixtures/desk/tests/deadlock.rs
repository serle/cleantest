//! Two threads that take the same two locks in different orders.

use std::sync::Arc;

use cleantest::prelude::*;
use worldports::{Timestamp, prelude::*};

#[ignore = "fails on purpose: its report is shown in the guide"]
#[test]
fn both_books_are_updated() {
    SimWorld::each_seed(200, |w| {
        let calls = Arc::new(w.threads().mutex(0_u32));
        let puts = Arc::new(w.threads().mutex(0_u32));
        let hedger = {
            let (w, calls, puts) = (w.clone(), Arc::clone(&calls), Arc::clone(&puts));
            move || {
                let mut first = w.threads().lock_by(&puts, Timestamp::MAX).expect("no deadline");
                let mut second = w.threads().lock_by(&calls, Timestamp::MAX).expect("no deadline");
                *first += 1;
                *second += 1;
            }
        };
        let mut hedger = w.threads().spawn("hedger", hedger).expect("a thread");
        {
            let mut first = w.threads().lock_by(&calls, Timestamp::MAX).expect("no deadline");
            let mut second = w.threads().lock_by(&puts, Timestamp::MAX).expect("no deadline");
            *first += 1;
            *second += 1;
        }
        w.threads().join_by(&mut hedger, Timestamp::MAX).expect("joined").expect("in time").expect("no panic");
    });
}
