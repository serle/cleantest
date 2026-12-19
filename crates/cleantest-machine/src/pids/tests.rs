//! Tests of the PID map and a PID's reuse.

use super::{FIRST_MODEL_PID, PidMap};
use crate::errno::Errno;

#[test]
fn model_pids_start_at_4100_in_registration_order() {
    let mut m = PidMap::new();
    assert_eq!(m.register(51_234, 120), FIRST_MODEL_PID);
    assert_eq!(m.register(51_300, 130), 4101);
    assert_eq!(m.register(51_234, 999), 4100, "a live PID keeps its model PID");
    assert_eq!(m.model_of(51_300), Some(4101));
    assert_eq!(m.real_of(4100), Some(51_234));
    assert_eq!(m.start_ticks(4100), Some(120));
    assert_eq!(m.live_pids(), [4100, 4101]);
}

#[test]
fn a_reused_pid_comes_back_with_a_new_start() {
    let mut m = PidMap::new();
    m.register(51_234, 120);
    assert_eq!(m.reuse_pid(4100), Err(Errno::EBUSY));
    assert_eq!(m.exit(51_234), Some(4100));
    assert_eq!(m.model_of(51_234), None);
    assert_eq!(m.reuse_pid(4200), Err(Errno::ESRCH));
    m.reuse_pid(4100).expect("dead");
    assert_eq!(m.register(51_240, 380), 4100);
    assert_eq!(m.start_ticks(4100), Some(380));
    assert_eq!(m.real_of(4100), Some(51_240));
    assert_eq!(m.register(51_241, 381), 4101, "the reuse applies once");
}

#[test]
fn a_reserved_life_names_no_process_until_bound_and_ends_by_its_model_pid() {
    let mut m = PidMap::new();
    m.register(51_234, 0);
    let child = m.reserve(10);
    assert_eq!(child, 4101);
    assert_eq!(m.real_of(child), None, "unbound: no process yet");
    assert_eq!(m.reuse_pid(child), Err(Errno::EBUSY), "a reserved life is live");
    assert!(m.bind(child, 51_300));
    assert!(!m.bind(child, 51_301), "bound once");
    assert_eq!(m.real_of(child), Some(51_300));
    assert!(m.exit_model(child));
    assert!(!m.exit_model(child), "ended once");
    m.reuse_pid(child).expect("dead");
    assert_eq!(m.reserve(20), child, "the next life reports the dead one's PID");
    assert_eq!(m.lives().collect::<Vec<_>>(), [(51_234, 4100, true), (51_300, 4101, false), (0, 4101, true)]);
}

#[test]
fn a_map_started_elsewhere_numbers_from_there() {
    let mut m = PidMap::with_first(1 << 20);
    assert_eq!(m.register(7, 0), 1 << 20);
}
