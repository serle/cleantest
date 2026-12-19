//! The cases, by what they are about, and their order ([`all`]).

mod errors;
mod events;
mod refusals;
mod traffic;
mod windows;

use cleantest_conformance::{Armed, Stop};

use crate::conformance::suite::Bench;

type Case<A> = fn(&Bench<'_, A>) -> Result<(), Stop>;

/// Every case in the order it runs: the one that ends its device is last.
pub(crate) fn all<A: Armed>() -> [(&'static str, Case<A>); 27] {
    [
        ("verbs_send_recv", traffic::send_recv),
        ("verbs_remote_write_and_read", traffic::write_and_read),
        ("verbs_zero_length_read", traffic::zero_length_read),
        ("verbs_keepalive", traffic::keepalive),
        ("verbs_unsignalled_retire", traffic::unsignalled_retire),
        ("verbs_flush_order", errors::flush_order),
        ("verbs_dead_peer_event", errors::dead_peer_event),
        ("verbs_rnr_retry", errors::no_receive),
        ("verbs_remote_access", errors::remote_access),
        ("verbs_read_only_is_enforced", errors::read_only),
        ("verbs_cq_overrun", errors::cq_overrun),
        ("verbs_arm_once", events::arm_once),
        ("verbs_arm_over_waiting", events::arm_over_waiting),
        ("verbs_blocking_wait", events::blocking_wait),
        ("verbs_window", windows::bound_and_invalidated),
        ("verbs_window_outlives_memory", windows::outlives_its_memory),
        ("verbs_slots_stable", events::slots_stable),
        ("verbs_library_fd", events::library_fd),
        ("verbs_symbol_versions", events::versions),
        ("verbs_retry_zero", errors::retry_zero),
        ("verbs_create_qp_enomem", refusals::create_qp),
        ("verbs_reg_mr_enomem", refusals::register),
        ("verbs_reg_dmabuf_enomem", refusals::register_dmabuf),
        ("verbs_dereg_busy", refusals::deregister),
        ("verbs_post_refused", refusals::post),
        ("verbs_port_down", events::port_down),
        ("verbs_device_fatal", events::device_fatal),
    ]
}
