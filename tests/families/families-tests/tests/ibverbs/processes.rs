//! Two processes of one machine and its network cards: what each registered and made is its own,
//! and goes with it.

use core::time::Duration;
use std::sync::atomic::{AtomicU32, Ordering};

use cleantest_contract::{ChildOutcome, SimWorld, verb};
use devlib_ibverbs::{ConnectSpec, abi::ibv_wc_status};
use worldports::{Signal, World, prelude::*};

#[cfg(feature = "test_hw")]
mod real;

use super::{
    CONNECTX,
    program::{GID, Program, SOON, Side, Verbs},
};
use crate::support::{Words, among_processes, has_ended, live_on};

const OK: ibv_wc_status = ibv_wc_status::SUCCESS;

/// The words each process tells the other its pair by, behind those the cards write.
const THEIRS: usize = 100;
const OURS: usize = 200;
const READY: usize = 300;

/// Tells a side's pair, its card and its memory from word `at` on.
fn tell<W: World>(words: &Words<W>, at: usize, side: &Side<W>) {
    let gid = side.gid();
    let (high, low) = gid.split_at(8);
    for (n, half) in [high, low].into_iter().enumerate() {
        words.store(at + 1 + n, u64::from_ne_bytes(half.try_into().expect("eight bytes")));
    }
    words.store(at + 3, side.mr.iova());
    words.store(at + 4, side.mr.rkey().into());
    words.store(at, side.qp.qp_num().into());
}

/// The pair told from `at` on, whose number has come, and where its memory is.
fn told<W: World>(words: &Words<W>, at: usize) -> ((u32, [u8; 16]), (u64, u32)) {
    let mut gid = [0; 16];
    gid[..8].copy_from_slice(&words.load(at + 1).to_ne_bytes());
    gid[8..].copy_from_slice(&words.load(at + 2).to_ne_bytes());
    let number = |n| u32::try_from(words.load(n)).expect("a number");
    ((number(at), gid), (words.load(at + 3), number(at + 4)))
}

/// Gives up soon on a peer that says nothing.
fn quick() -> ConnectSpec {
    ConnectSpec {
        timeout: 1,
        retry_cnt: 0,
        ..ConnectSpec::default()
    }
}

/// A process with a pair on `rdma1`, over the shared words, connected to the test's.
#[verb]
fn peer(w: SimWorld) {
    let verbs = Verbs::resolve(&w).expect("the library binds");
    let words = Words::open(&w);
    // SAFETY: the words are mapped until the process ends, and shared as atomics.
    let side = unsafe { Side::over(&verbs, ("rdma1", GID), words.start()) };
    tell(&words, THEIRS, &side);
    if words.filled(OURS, || false).is_none() {
        return;
    }
    side.connect_to(&verbs, told(&words, OURS).0, &quick()).expect("the pair connects");
    words.store(READY, 1);
    live_on(&w)
}

/// The runs in which the peer died with writes behind it.
static SERVED: AtomicU32 = AtomicU32::new(0);

/// The peer is killed anywhere, or after five writes: each write it answered is in its memory, the
/// next one is never answered, and the test's own pairs on both cards never notice.
fn a_peer_is_killed(w: SimWorld) {
    let words = Words::create(&w);
    // Where a side's memory is, for the card of the other.
    for side in [THEIRS, OURS] {
        let at = 8 * (side as u64 + 3);
        w.machine().allow_addresses("/words", at..at + 8);
    }
    let p = Program::new(&w, &quick());
    let ours = Side::open(&p.verbs, "rdma0");
    let child = w.child("peer").kill_anywhere().spawn(peer);
    if let Some(number) = words.filled(THEIRS, || has_ended(&child)) {
        let numbers = [&p.a, &p.b, &ours].map(|side| u64::from(side.qp.qp_num()));
        assert!(!numbers.contains(&number), "pair {number} is one of {numbers:?}");
        tell(&words, OURS, &ours);
        let (pair, memory) = told(&words, THEIRS);
        ours.connect_to(&p.verbs, pair, &quick()).expect("the pair connects");
        if words.filled(READY, || has_ended(&child)).is_some() {
            let mut last = 0;
            let status = loop {
                let (id, dead) = (last + 1, has_ended(&child));
                ours.set(0, id);
                assert_eq!(ours.write(id, memory, true), 0);
                let (_, status) = ours.completion(Duration::from_secs(1)).expect("an end");
                if status != OK {
                    break status;
                }
                assert!(!dead, "a dead process answers");
                last = id;
                if last == 5 {
                    child.kill();
                }
                w.clock().sleep_by(w.clock().now() + Duration::from_millis(1));
            };
            assert_eq!(status, ibv_wc_status::RETRY_EXC_ERR);
            assert!(has_ended(&child), "a live process did not answer");
            let landed = words.load(0);
            assert!(landed == last || landed == last + 1, "{last} were answered, and {landed} is there");
            assert_eq!(ours.write(0, memory, true), 0);
            assert_eq!(ours.completion(SOON), Some((0, ibv_wc_status::WR_FLUSH_ERR)));
            SERVED.fetch_add(u32::from(last > 0), Ordering::Relaxed);
        }
        let next = Side::open(&p.verbs, "rdma1");
        assert_ne!(u64::from(next.qp.qp_num()), number, "a dead pair's number is given again");
    }
    child.kill();
    assert_eq!(child.wait(), ChildOutcome::Signalled(Signal::KILL));
    p.a.set(0, 4810);
    assert_eq!(p.a.write(1, p.there(0), true), 0);
    assert_eq!(p.a.completion(SOON), Some((1, OK)));
    assert_eq!(p.b.word(0), 4810);
}

#[test]
fn a_killed_process_answers_no_peer_and_takes_nobody_with_it() {
    let seeds = among_processes(300, || CONNECTX.world("verbs-killed"), a_peer_is_killed);
    assert!(u64::from(SERVED.load(Ordering::Relaxed)) > seeds / 6, "few seeds kill a peer that answered");
}

/// Where the program writes, and where the card brings it.
const QUOTE: usize = 0;
const SENT: usize = 8;

/// Writes a quote, and returns what the card brought back of it.
#[verb]
fn quotes(w: SimWorld) -> u64 {
    let words = Words::open(&w);
    words.store(QUOTE, 4800);
    words.filled(SENT, || false).expect("the card brings it")
}

/// The test registers the words with both cards and writes none of them.
fn a_card_reads_what_another_process_wrote(w: SimWorld) {
    let words = Words::create(&w);
    let verbs = Verbs::resolve(&w).expect("the library binds");
    // SAFETY: the words outlive both sides, and are shared as atomics.
    let [a, b] = ["rdma0", "rdma1"].map(|card| unsafe { Side::over(&verbs, (card, GID), words.start()) });
    a.connect(&verbs, &b, &quick()).expect("the pair connects");
    b.connect(&verbs, &a, &quick()).expect("the pair connects");
    let child = w.child("quotes").spawn(quotes);
    assert_eq!(words.filled(QUOTE, || false), Some(4800));
    assert_eq!(a.write(1, (b.mr.iova() + 8 * SENT as u64, b.mr.rkey()), true), 0);
    assert_eq!(a.completion(SOON), Some((1, OK)));
    assert_eq!(child.value().as_u64(), Some(4800));
}

#[test]
fn registered_memory_is_every_process_s_that_shares_it() {
    among_processes(500, || CONNECTX.world("verbs-shared"), a_card_reads_what_another_process_wrote);
}
