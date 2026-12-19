//! What the suite does not reach: the faults a scenario arms on a card, when a card reads and
//! writes a packet's bytes, and what a misused library tells the test.

use core::{ffi::c_void, ptr, time::Duration};
use std::{
    sync::{Arc, Mutex},
    thread,
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use devlib_dpdk::abi;
use worldports::prelude::*;

use super::{
    cards,
    program::{NUMBER, Program, SOON, frame},
};

/// Runs `program` in four scheduled runs on two `mlx5_pci` cards, side by side, and answers what each gave.
#[track_caller]
fn runs<T: Send + 'static>(faults: &str, name: &str, program: fn(&SimWorld) -> T) -> Vec<T> {
    runs_on("mlx5_pci", faults, name, program)
}

/// [`runs`], on two cards of `driver`.
#[track_caller]
fn runs_on<T: Send + 'static>(driver: &'static str, faults: &str, name: &str, program: fn(&SimWorld) -> T) -> Vec<T> {
    let one = &|seed| {
        let out = Arc::new(Mutex::new(None));
        let put = Arc::clone(&out);
        let ran = cards(driver, faults, name).run_scheduled(&RunSettings::seeded(seed), move |w| {
            *put.lock().expect("not poisoned") = Some(program(&w));
        });
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
        out.lock().expect("not poisoned").take().expect("the program answered")
    };
    thread::scope(|all| {
        let runs = [1, 2, 3, 4].map(|seed| all.spawn(move || one(seed)));
        runs.map(|run| run.join().expect("each seed holds")).into()
    })
}

/// Sends four frames, and answers which came, what the two ports counted, and whether the first
/// still has its link.
fn four_frames(w: &SimWorld) -> (Vec<u32>, [u64; 4], bool) {
    let p = Program::new(w);
    p.a.sends(1..=4, 100);
    let came = p.b.numbers();
    let (a, b) = (p.a.stats(), p.b.stats());
    (came, [a.opackets, a.oerrors, b.ipackets, b.ierrors], p.a.is_up())
}

#[test]
fn a_lost_frame_never_comes_and_those_behind_it_do() {
    for ended in runs("wire1.rx: { nth: 2, drop: true }", "dpdk-rx-drop", four_frames) {
        assert_eq!(ended, (vec![1, 3, 4], [4, 0, 3, 0], true));
    }
    for ended in runs("wire0.tx: { nth: 3, drop: true }", "dpdk-tx-drop", four_frames) {
        assert_eq!(ended, (vec![1, 2, 4], [4, 0, 3, 0], true));
    }
}

#[test]
fn a_damaged_frame_is_thrown_away_and_counted() {
    for ended in runs("wire1.rx: { nth: 2, damage: true }", "dpdk-damage", four_frames) {
        assert_eq!(ended, (vec![1, 3, 4], [4, 0, 3, 1], true));
    }
}

#[test]
fn a_delayed_frame_holds_those_behind_it() {
    for fault in ["wire1.rx", "wire0.tx"] {
        for (early, rest) in runs(&format!("{fault}: {{ nth: 2, delay: 5ms }}"), "dpdk-delay", |w| {
            let p = Program::new(w);
            p.a.sends(1..=4, 100);
            let early = p.b.numbers();
            w.clock().sleep_by(w.clock().now() + Duration::from_millis(5));
            (early, p.b.numbers())
        }) {
            assert_eq!((early, rest), (vec![1], vec![2, 3, 4]), "{fault}");
        }
    }
}

#[test]
fn a_link_that_goes_down_takes_what_is_sent_after_with_it() {
    for ended in runs("wire0.link: { nth: 2, down: true }", "dpdk-link", four_frames) {
        assert_eq!(ended, (vec![1], [4, 0, 1, 0], false));
    }
}

#[test]
fn a_card_reads_a_packet_as_it_sends_it_and_not_at_the_call() {
    for came in runs("wire0.tx: { nth: 1, delay: 1ms }", "dpdk-read", |w| {
        let p = Program::new(w);
        let packet = p.a.packet(&frame(1, 100));
        assert_eq!(p.a.hand_over(packet), 1);
        // The card reads it a millisecond from now.
        packet.write(&frame(2, 100));
        p.b.next(SOON * 3)
    }) {
        assert_eq!(came, Some(frame(2, 100)));
    }
}

#[test]
fn a_ring_whose_card_sends_nothing_takes_what_it_holds() {
    for (driver, holds) in [("mlx5_pci", 256), ("net_ice", 255)] {
        for took in runs_on(driver, "", "dpdk-ring", |w| {
            let p = Program::new(w);
            // The clock stands while the program does not wait, so no packet leaves meanwhile.
            let packets: Vec<_> = (1..=300).map(|n| p.a.packet(&frame(n, 60))).collect();
            let took = packets.iter().take_while(|m| p.a.hand_over(**m) == 1).count();
            packets[took..].iter().for_each(|m| p.a.free(*m));
            took
        }) {
            assert_eq!(took, holds, "{driver}");
        }
    }
}

#[test]
fn a_frame_taken_the_moment_it_is_offered_is_whole() {
    for () in runs("", "dpdk-whole", |w| {
        let p = Program::new(w);
        for number in 1..=40 {
            p.a.sends([number], 1400);
            let until = w.clock().now() + SOON;
            let came = loop {
                let came = p.b.poll();
                if came.is_some() || w.clock().now() >= until {
                    break came;
                }
                w.clock().sleep_by(w.clock().now() + Duration::from_nanos(10));
            };
            assert_eq!(came, Some(frame(number, 1400)));
        }
    }) {}
}

#[test]
fn a_frames_bytes_land_piece_by_piece_before_it_is_handed_over() {
    const LEN: usize = 1400;
    let partly = runs("", "dpdk-pieces", |w| {
        let p = Program::new(w);
        let mut partly = 0;
        for number in 1..=8 {
            p.a.sends([number], LEN);
            let whole = frame(number, LEN);
            let until = w.clock().now() + Duration::from_micros(10);
            // No buffer is used twice, so one whose first byte is written is one of the frames'.
            let mut seen_in_part = false;
            while w.clock().now() < until {
                for packet in p.b.packets {
                    if packet.seen(1) == [0xff] {
                        let now = packet.seen(LEN);
                        let there = now.iter().zip(&whole).take_while(|(a, b)| a == b).count();
                        seen_in_part |= (NUMBER + 4..LEN).contains(&there) && now[there..].iter().all(|b| *b == 0);
                    }
                }
                w.clock().sleep_by(w.clock().now() + Duration::from_nanos(20));
            }
            assert_eq!(p.b.next(SOON), Some(whole));
            partly += u32::from(seen_in_part);
        }
        partly
    });
    assert!(partly.iter().all(|n| *n > 0), "frames seen in part, of 8 in each run: {partly:?}");
}

/// Runs `misuse` once, and answers what the world was told of it.
#[track_caller]
fn told(misuse: impl FnOnce(&SimWorld, &Program)) -> Vec<String> {
    let w = cards("mlx5_pci", "", "dpdk-misuse");
    let p = Program::new(&w);
    misuse(&w, &p);
    let said = w.take_declined().iter().map(|d| format!("{d:?}")).collect();
    drop(p);
    said
}

#[track_caller]
fn assert_told(said: &[String], each: &[&str]) {
    assert_eq!(said.len(), each.len(), "{said:#?}");
    for wanted in each {
        assert!(said.iter().any(|s| s.contains(wanted)), "{wanted}: {said:#?}");
    }
}

#[test]
fn a_packet_given_back_twice_or_sent_after_it_fails_the_test() {
    let said = told(|_, p| {
        let packet = p.a.packet(&frame(1, 60));
        p.a.free(packet);
        p.a.free(packet);
        assert_eq!(p.a.hand_over(packet), 0);
    });
    assert_told(&said, &["given back", "tx_burst"]);
}

#[test]
fn a_packet_whose_lengths_disagree_fails_the_test() {
    let said = told(|_, p| {
        let packet = p.a.packet(&frame(1, 60));
        packet.say_length(61);
        assert_eq!(p.a.hand_over(packet), 0);
        p.a.free(packet);
    });
    assert_told(&said, &["than its chain has"]);
}

#[test]
fn a_pool_freed_under_a_running_port_fails_the_test() {
    let said = told(|_, p| {
        // SAFETY: a C string, and a pool of plain packets.
        let pool = unsafe { p.dpdk.rte_pktmbuf_pool_create(c"short-lived".as_ptr(), 511, 0, 0, 2176, -1) };
        assert!(!pool.is_null());
        // SAFETY: the pool is live; that it does not stay so is what is checked.
        unsafe { p.b.receive_into(pool) };
        // SAFETY: (of the program) none: the port still receives into the pool, which is what is
        // checked: the simulated library leaves the pool as it is.
        unsafe { p.dpdk.rte_mempool_free(pool) };
        // SAFETY: the port's own pool lives as long as the port.
        unsafe { p.b.receive_into(p.b.pool.as_ptr()) };
        // SAFETY: no port uses the pool now.
        unsafe { p.dpdk.rte_mempool_free(pool) };
    });
    assert_told(&said, &["a started port receives into the pool `short-lived`"]);
}

#[test]
fn a_pointer_that_is_no_pool_or_rule_fails_the_test() {
    let said = told(|_, p| {
        // SAFETY: the library tells by the address alone that it is no pool.
        assert_eq!(unsafe { p.dpdk.rte_mempool_in_use_count(ptr::without_provenance(64)) }, 0);
        let mut error = abi::rte_flow_error::default();
        // SAFETY: as above, of a rule.
        let code = unsafe { p.dpdk.rte_flow_destroy(p.a.port, ptr::without_provenance_mut(64), &raw mut error) };
        assert_ne!(code, 0);
    });
    assert_told(&said, &["no live pool", "no rule of port"]);
}

#[test]
fn a_worker_the_environment_does_not_have_fails_the_test() {
    const extern "C" fn nothing(_: *mut c_void) -> i32 {
        0
    }
    let said = told(|_, p| {
        // SAFETY: the function reads nothing.
        assert_ne!(unsafe { p.dpdk.rte_eal_remote_launch(nothing, ptr::null_mut(), 7) }, 0);
    });
    assert_told(&said, &["lcore 7 is no worker"]);
}
