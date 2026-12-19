//! The cases, by what they are about, and their order ([`all`]).

mod queues;
mod traffic;
mod waking;

use cleantest_conformance::{Armed, Stop};

use crate::conformance::suite::Bench;

type Case<A> = fn(&Bench<'_, A>) -> Result<(), Stop>;

/// Every case in the order it runs.
pub(crate) fn all<A: Armed>() -> [(&'static str, Case<A>); 14] {
    [
        ("direct_queues_found", queues::found),
        ("direct_send", traffic::send),
        ("direct_receives_stay_verbs", traffic::receives_stay),
        ("direct_write_and_read", traffic::write_and_read),
        ("direct_atomics", traffic::atomics),
        ("direct_answer_in_completion", traffic::answer_in_completion),
        ("direct_inline_every_length", traffic::inline_every_length),
        ("direct_counters_wrap", queues::counters_wrap),
        ("direct_full", queues::full),
        ("direct_failure_flushes", queues::failure_flushes),
        ("direct_post_refused", queues::post_refused),
        ("direct_arm_once", waking::arm_once),
        ("direct_arm_over_waiting", waking::arm_over_waiting),
        ("direct_cq_overrun", waking::overrun),
    ]
}
