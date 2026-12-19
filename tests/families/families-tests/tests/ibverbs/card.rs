//! What the suite does not reach: the faults a scenario arms on a card, its port, the atomics
//! and shared receives, and what a misused library tells the test.

use core::{ptr, time::Duration};
use std::sync::{Arc, Mutex};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use cleantest_sim_ibverbs::RdmaNic;
use devlib_ibverbs::{
    ConnectSpec, Srq, SrqSpec,
    abi::{ibv_event_type, ibv_qp_state, ibv_recv_wr, ibv_send_wr_atomic, ibv_srq_attr, ibv_wc_status, ibv_wr_opcode},
};
use worldports::prelude::*;

use super::program::{Program, SOON};
use crate::support::world_from;

const OK: ibv_wc_status = ibv_wc_status::SUCCESS;

/// Two `mlx5_core` cards and the library, with `faults` armed.
fn cards(faults: &str, name: &str) -> SimWorld {
    let yaml = format!(
        "{{ host: {{ devices: [ {{ nic: {{ name: rdma0, driver: mlx5_core, address: 192.168.7.1 }} }}, \
           {{ nic: {{ name: rdma1, driver: mlx5_core, address: 192.168.7.2 }} }} ] }}, \
           links: [ {{ cable: [rdma0, rdma1], latency: [1us, 4us] }} ], libraries: {{ libibverbs.so.1: {{}} }}, faults: {{ {faults} }} }}"
    );
    world_from(&yaml, name)
}

/// Runs `program` in four scheduled runs, and answers what each gave.
#[track_caller]
fn runs<T: Send + 'static>(faults: &str, name: &str, program: fn(&SimWorld) -> T) -> Vec<T> {
    let one = |seed| {
        let out = Arc::new(Mutex::new(None));
        let put = Arc::clone(&out);
        let ran = cards(faults, name).run_scheduled(&RunSettings::seeded(seed), move |w| {
            *put.lock().expect("not poisoned") = Some(program(&w));
        });
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
        out.lock().expect("not poisoned").take().expect("the program answered")
    };
    (1..=4).map(one).collect()
}

/// Posts four signalled writes and takes every completion that comes.
fn four_writes(w: &SimWorld) -> Vec<(u64, ibv_wc_status)> {
    let p = Program::new(w, &ConnectSpec::default());
    for id in 1..=4 {
        assert_eq!(p.a.write(id, p.there(0), true), 0);
    }
    core::iter::from_fn(|| p.a.completion(SOON)).collect()
}

#[test]
fn a_fault_ends_a_request_with_the_status_it_names_and_the_pair_with_it() {
    const FLUSHED: ibv_wc_status = ibv_wc_status::WR_FLUSH_ERR;
    for ended in runs("rdma0.wc: { nth: 2, ends: REM_OP_ERR }", "verbs-ends", four_writes) {
        assert_eq!(ended, [(1, OK), (2, ibv_wc_status::REM_OP_ERR), (3, FLUSHED), (4, FLUSHED)]);
    }
}

#[test]
fn a_dropped_completion_never_comes_and_a_delayed_one_holds_those_behind_it() {
    for ended in runs("rdma0.wc: { nth: 2, drop: true }", "verbs-drop", four_writes) {
        assert_eq!(ended, [(1, OK), (3, OK), (4, OK)]);
    }
    for ended in runs("rdma0.wc: { nth: 2, delay: 3ms }", "verbs-delay", four_writes) {
        assert_eq!(ended, [(1, OK), (2, OK), (3, OK), (4, OK)]);
    }
}

#[test]
fn a_port_that_goes_down_says_so_and_its_peer_is_dead_to_it() {
    let ended = runs("rdma0.port: { nth: 1, down: true }", "verbs-port", |w| {
        let quick = ConnectSpec {
            timeout: 8,
            retry_cnt: 1,
            ..ConnectSpec::default()
        };
        let p = Program::new(w, &quick);
        assert_eq!(p.a.write(1, p.there(0), true), 0);
        let ended = p.a.completion(Duration::from_secs(1));
        let state = w.fs().read_to_string("/sys/class/infiniband/rdma0/ports/1/state").expect("the state");
        (ended, p.is_told(&p.a, ibv_event_type::PORT_ERR), state)
    });
    for (ended, told, state) in ended {
        assert_eq!(ended, Some((1, ibv_wc_status::RETRY_EXC_ERR)));
        assert!(told, "PORT_ERR");
        assert!(state.starts_with("1: DOWN"), "{state}");
    }
}

#[test]
fn a_port_that_comes_back_in_time_loses_nothing() {
    for ended in runs("", "verbs-port-back", |w| {
        let p = Program::new(w, &ConnectSpec::default());
        let cards = w.cards::<RdmaNic>();
        let (_, near) = cards.first().expect("rdma0");
        w.on_card(*near, |nic, out| nic.set_port(false, out));
        p.a.set(0, 77);
        assert_eq!(p.a.write(1, p.there(0), true), 0);
        assert_eq!(p.a.completion(Duration::from_millis(50)), None);
        w.on_card(*near, |nic, out| nic.set_port(true, out));
        (p.a.completion(Duration::from_secs(4)), p.b.word(0))
    }) {
        assert_eq!(ended, (Some((1, OK)), 77));
    }
}

#[test]
fn a_device_that_dies_by_a_fault_completes_nothing_more() {
    for (ended, event) in runs("rdma0.device: { nth: 3, fatal: true }", "verbs-fatal", |w| {
        let p = Program::new(w, &ConnectSpec::default());
        for id in 1..=2 {
            assert_eq!(p.a.write(id, p.there(0), true), 0);
            assert_eq!(p.a.completion(SOON), Some((id, OK)));
        }
        assert_eq!(p.a.write(3, p.there(0), true), 0);
        (p.a.completion(SOON), p.event(&p.a).map(|e| e.kind))
    }) {
        assert_eq!((ended, event), (None, Some(ibv_event_type::DEVICE_FATAL)));
    }
}

#[test]
fn atomics_change_the_peers_word_and_bring_back_what_it_was() {
    for (was, now) in runs("", "verbs-atomics", |w| {
        use devlib_ibverbs::abi::ibv_access_flags as Access;
        let all = Access::REMOTE_WRITE | Access::REMOTE_READ | Access::REMOTE_ATOMIC;
        let mut p = Program::new(
            w,
            &ConnectSpec {
                access: all,
                ..ConnectSpec::default()
            },
        );
        p.b.register_again(&p.verbs, Access::LOCAL_WRITE | all);
        p.b.set(1, 40);
        let (remote_addr, rkey) = p.there(8);
        let mut was = Vec::new();
        for (opcode, compare_add, swap) in [
            (ibv_wr_opcode::ATOMIC_FETCH_AND_ADD, 2, 0),
            (ibv_wr_opcode::ATOMIC_CMP_AND_SWP, 42, 7),
            (ibv_wr_opcode::ATOMIC_CMP_AND_SWP, 42, 8),
        ] {
            let code = p.a.post(1, opcode, true, |wr| {
                wr.wr.atomic = ibv_send_wr_atomic { remote_addr, compare_add, swap, rkey };
            });
            assert_eq!(code, 0);
            assert_eq!(p.a.completion(SOON), Some((1, OK)));
            was.push(p.a.word(0));
        }
        (was, p.b.word(1))
    }) {
        assert_eq!((was, now), (vec![40, 42, 7], 7));
    }
}

#[test]
fn a_shared_queue_takes_no_more_receives_than_it_holds() {
    for codes in runs("", "verbs-shared", |w| {
        let p = Program::new(w, &ConnectSpec::default());
        let spec = SrqSpec {
            pd: &p.a.pd,
            attr: ibv_srq_attr { max_wr: 4, max_sge: 1, srq_limit: 0 },
            srq_context: ptr::null_mut(),
        };
        let srq = Srq::new(&p.verbs, spec).expect("a shared queue");
        let post = |_| {
            let (mut wr, mut bad) = (ibv_recv_wr::default(), ptr::null_mut());
            // SAFETY: the queue is live, and the request names no memory.
            unsafe { p.a.ops().post_srq_recv(srq.as_ptr(), &raw mut wr, &raw mut bad) }
        };
        // Asked for four, the card gives seven.
        (0..8).map(post).collect::<Vec<_>>()
    }) {
        assert_eq!(codes, [0, 0, 0, 0, 0, 0, 0, 12]);
    }
}

#[test]
fn a_pair_connected_with_the_wrong_sequence_number_is_never_answered() {
    for ended in runs("", "verbs-psn", |w| {
        let off = ConnectSpec {
            psn: 5,
            peer_psn: 6,
            timeout: 8,
            retry_cnt: 1,
            ..ConnectSpec::default()
        };
        let p = Program::new(w, &off);
        assert_eq!(p.a.write(1, p.there(0), true), 0);
        (p.a.completion(Duration::from_secs(1)), p.state(&p.a))
    }) {
        assert_eq!(ended, (Some((1, ibv_wc_status::RETRY_EXC_ERR)), ibv_qp_state::ERR));
    }
}

#[test]
fn a_misused_library_fails_the_test_and_says_how() {
    let w = cards("", "verbs-misuse");
    let p = Program::new(&w, &ConnectSpec::default());
    let stale = p.a.cq.as_ptr().wrapping_add(1);
    // SAFETY: (of the program) none: the pointer is no queue, which the simulated library
    // tells by its address alone.
    unsafe { p.verbs.ibv_ack_cq_events(stale, 1) };
    // SAFETY: the queue is live; it owes no acknowledgement, which is what is checked.
    unsafe { p.verbs.ibv_ack_cq_events(p.a.cq.as_ptr(), 1) };
    let said: Vec<String> = w.take_declined().iter().map(|d| format!("{d:?}")).collect();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].contains("ibv_ack_cq_events was given") && said[0].contains("no live object of libibverbs"), "{said:?}");
    assert!(said[1].contains("more than were taken"), "{said:?}");
}
