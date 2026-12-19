//! The loom models of the shared seqlock: every interleaving and every weak-memory outcome loom
//! allows, of the code the blocks run, at the host block's shape (several words) and the clock
//! block's (one word, one writer, a reader that reads twice). Each fence is load-bearing, and so
//! is the reader's second look at `active` (`seqlock_active_again`): built with
//! `--cfg cleantest_mutant="<name>"`, a model fails.

use loom::{sync::Arc, thread};

use crate::{commit::CommitWord, gate::Gate, seqlock::Copies};

/// The time before the conductor's commits, and the two it publishes.
const T0: u64 = 1_000;
const T1: u64 = 2_000;
const T2: u64 = 3_000;

/// `clock_time_read`, NeverTorn and never back: the clock block's layout, one word written by
/// one conductor. A time a reader keeps is one the conductor published, and of two reads one
/// after the other the second is never the earlier time. Two commits, so the second rewrites the
/// copy a reader may still be reading.
#[test]
fn clock_time_read() {
    loom::model(|| {
        let time = Arc::new(Copies::<1>::new([T0]));
        let reader = {
            let time = Arc::clone(&time);
            thread::spawn(move || {
                let first = time.try_read();
                let second = time.try_read();
                for [t] in [first, second].into_iter().flatten() {
                    assert!([T0, T1, T2].contains(&t), "kept time {t}: no commit published it");
                }
                if let (Some([a]), Some([b])) = (first, second) {
                    assert!(a <= b, "read {a}, then {b}: the time went back");
                }
            })
        };
        for t in [T1, T2] {
            // SAFETY: this thread is the model's only writer.
            unsafe { time.write(|w| *w = [t]) };
        }
        reader.join().expect("invariant: the reader does not panic");
    });
}

/// `host_block_read`, NeverTorn: a copy a reader keeps is one a writer published whole (both
/// words equal: every write stores one value into both). Three writes, so the third rewrites the
/// copy the first published while a reader may still be reading it.
#[test]
fn host_block_read() {
    loom::model(|| {
        let copies = Arc::new(Copies::<2>::new([0, 0]));
        let reader = {
            let copies = Arc::clone(&copies);
            thread::spawn(move || {
                if let Some([a, b]) = copies.try_read() {
                    assert_eq!(a, b, "kept copy [{a}, {b}]: a torn read");
                }
            })
        };
        for v in 1..=3 {
            // SAFETY: this thread is the model's only writer.
            unsafe { copies.write(|w| *w = [v, v]) };
        }
        reader.join().expect("invariant: the reader does not panic");
    });
}

/// `gate_hand_off`, NoLostPost: a waiter passes its gate whenever the post lands: before it
/// looks, between its last look and its sleep, or after it sleeps. With the wake dropped
/// (`gate_no_wake`) the waiter sleeps for ever, which loom reports.
#[test]
fn gate_hand_off() {
    loom::model(|| {
        let gate = Arc::new(Gate::new());
        let waiter = {
            let gate = Arc::clone(&gate);
            thread::spawn(move || gate.pass())
        };
        gate.post();
        waiter.join().expect("invariant: the waiter does not panic");
    });
}

/// `gate_turns`, OneAtATime: two threads that hand one turn back and forth through their gates
/// never run at once, and each turn is taken. The counter is plain shared state the turn alone
/// protects.
#[test]
fn gate_turns() {
    loom::model(|| {
        let gates = Arc::new((Gate::new(), Gate::new()));
        let turns = Arc::new(loom::sync::atomic::AtomicU32::new(0));
        let other = {
            let (gates, turns) = (Arc::clone(&gates), Arc::clone(&turns));
            thread::spawn(move || {
                gates.1.pass();
                assert_eq!(turns.swap(2, core::sync::atomic::Ordering::SeqCst), 1, "the second turn follows the first");
                gates.0.post();
            })
        };
        assert_eq!(turns.swap(1, core::sync::atomic::Ordering::SeqCst), 0, "the first turn");
        gates.1.post();
        gates.0.pass();
        assert_eq!(turns.load(core::sync::atomic::Ordering::SeqCst), 2, "the turn came back after the other thread's");
        other.join().expect("invariant: the other thread does not panic");
    });
}

/// `commit_holds_a_joiner_out`, NoStaleJoin: a joiner changes its slot word, passes the commit
/// word and reads the time; the conductor, having seen the slot free, commits a step. Either the
/// commit saw the join and wrote nothing (the joiner keeps the old time, which is still the
/// time), or it did not and the joiner reads the time it wrote. With the joiner's wait dropped
/// (`commit_no_wait`) or the conductor's fence (`commit_no_fence`), a joiner keeps the old time
/// of a commit that went through.
#[test]
fn commit_holds_a_joiner_out() {
    use core::sync::atomic::Ordering::{AcqRel, Acquire};

    const FREE: u32 = 0;
    const RUNNING: u32 = 1;
    loom::model(|| {
        let shared = Arc::new((CommitWord::new(), loom::sync::atomic::AtomicU32::new(FREE), Copies::<1>::new([T0])));
        let joiner = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || {
                let (commit, slot, time) = &*shared;
                slot.compare_exchange(FREE, RUNNING, AcqRel, Acquire).expect("invariant: the model has one joiner");
                commit.pass();
                loop {
                    if let Some([t]) = time.try_read() {
                        return t;
                    }
                    thread::yield_now();
                }
            })
        };
        let (commit, slot, time) = &*shared;
        // The conductor's check: a step is committed only from a block it saw quiet.
        let wrote = slot.load(Acquire) == FREE
            && commit.commit(
                || slot.load(Acquire) == FREE,
                // SAFETY: this thread is the model's only writer.
                || unsafe { time.write(|w| *w = [T1]) },
            );
        let kept = joiner.join().expect("invariant: the joiner does not panic");
        assert_eq!(kept, if wrote { T1 } else { T0 }, "the joiner kept {kept}; the commit wrote: {wrote}");
        assert!(!commit.is_committing());
    });
}
