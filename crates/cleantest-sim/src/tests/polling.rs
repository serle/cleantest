//! What a thread that polls sees, and when: the parts that need a machine's devices.

use core::time::Duration;
use std::format;

use worldports::{Clock as _, Threads as _, Timestamp, World as _};

use crate::{
    RunnerWorld as _, SimClock, SimWorld, TestId,
    device::Health,
    scheduled::{RunEnded, RunSettings},
};

const GPU: &str = "GPU-5e8f0d1c-0000-0000-0000-000000000001";

/// Nothing is due when a GPU that fell silent is at last reported lost: who polls for it has read
/// the clock, and sees it within a step.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn the_loss_of_a_silent_gpu_is_seen_when_it_comes() {
    let decl = format!("host: {{ devices: [ {{ gpu: {{ model: L4, uuid: {GPU} }} }} ] }}");
    let decl = serde_yaml_ng::from_str(&decl).expect("a declaration");
    let w = SimWorld::build(decl, SimClock::at_zero(), TestId::new("polling", None)).expect("a world");
    let ran = w.run_scheduled(&RunSettings::seeded(1), |w| {
        let ms = |n| Timestamp::ZERO + Duration::from_millis(n);
        w.memories().fault(GPU, Duration::from_millis(5));
        let later = w.clone();
        w.threads().spawn("later", move || later.clock().sleep_by(ms(100))).expect("a thread");
        while w.memories().health(GPU) != Health::Lost {
            w.threads().spin_hint();
        }
        let seen = w.clock().now_unobserved();
        assert!(ms(5) <= seen && seen < ms(6), "seen at {seen}");
    });
    assert_eq!(ran.end, RunEnded::Finished);
}
