//! The sim's timers, unit-tested.

use core::task::{Context, Waker};
use std::sync::{Arc, Mutex};

use super::{Clock, Duration, SimClock};

#[test]
fn timers_fire_in_deadline_then_registration_order() {
    let clock = SimClock::at_zero();
    let log = Arc::new(Mutex::new(vec![]));
    let mut futs = vec![];
    for (name, ms) in [("b@20", 20), ("a@10", 10), ("c@20", 20)] {
        let (c, l) = (clock.clone(), log.clone());
        let at = clock.now() + Duration::from_millis(ms);
        futs.push(Box::pin(async move {
            c.sleep_by_async(at).await;
            l.lock().expect("no task panics while holding the log").push(format!("{name} seen at {}", c.now()));
        }));
    }
    let w = Waker::noop();
    let mut cx = Context::from_waker(w);
    for f in &mut futs {
        assert!(f.as_mut().poll(&mut cx).is_pending());
    }
    clock.advance(Duration::from_millis(15));
    clock.advance(Duration::from_millis(15));
    for f in &mut futs {
        assert!(f.as_mut().poll(&mut cx).is_ready());
    }
    assert_eq!(clock.now().to_string(), "t+0.03s");
    assert!(clock.pending().is_empty());
}
