//! The shared blocks one at a time, in one thread: the clock block's slot words and time, the
//! seqlock's copies, and a ring's records, wrapped and full. Miri runs these over heap memory
//! (the mapped forms are the contract suite's).

use core::ptr::NonNull;
use std::{boxed::Box, vec, vec::Vec};

use crate::{
    clock_block::{ClockBlock, Conductor, MAX_PARTICIPANTS, SlotState, SlotWord},
    ring::{Consumer, Producer, RingFull, RingHeader},
    seqlock::Copies,
};

#[test]
fn a_slot_word_packs_generation_wakes_and_state() {
    let w = SlotWord::new(0xBEEF, (1 << 44) - 1, SlotState::Idle);
    assert_eq!((w.generation(), w.wakes(), w.state()), (0xBEEF, (1 << 44) - 1, SlotState::Idle));
    let m = w.marked();
    assert_eq!((m.generation(), m.wakes(), m.state()), (0xBEEF, 0, SlotState::Running), "the wake count wraps within its 44 bits");
    assert_eq!(SlotWord::FREE.reserved().generation(), 1);
    assert_eq!(SlotWord::from_bits(0xF).state(), SlotState::Gone, "a state no writer stores reads as Gone");
}

#[test]
fn a_slot_goes_idle_only_from_the_word_it_read() {
    let block = Box::new(ClockBlock::new(0));
    let (i, won) = block.reserve().expect("invariant: a new block has a free slot");
    let slot = block.slot(i).expect("invariant: reserve returns an index in the block");
    assert!(slot.mark(), "a waker marks a running slot");
    assert!(!slot.go_idle(won, 7), "a wake landed since the read: the CAS fails");
    assert!(slot.go_idle(slot.word(), 7));
    assert_eq!(slot.word().state(), SlotState::Idle);
    assert!(slot.gone(won.generation()));
    assert!(!slot.mark(), "a gone slot is left as it is");
    assert!(slot.free(slot.word()));
    let (j, again) = block.reserve().expect("invariant: the freed slot is free");
    assert_eq!((j, again.generation()), (i, won.generation() + 1), "a reused slot takes the next generation");
    assert!(!slot.gone(won.generation()), "the dead occupant's generation is inert");
}

#[test]
fn the_end_seals_every_free_slot() {
    let block = Box::new(ClockBlock::new(0));
    block.end();
    assert!(block.reserve().is_none());
    assert!((0..MAX_PARTICIPANTS).all(|i| block.slot(i).is_some_and(|s| s.word().state() == SlotState::Gone)));
}

#[test]
fn a_commit_publishes_its_time_and_an_abandoned_one_keeps_the_old() {
    let block = Box::new(ClockBlock::new(5));
    let mut conductor = Conductor::of_heap_block(&block, 5);
    assert!(block.publish(&mut conductor, 9));
    assert_eq!(block.now_ns(), 9);
    block.abandon_a_commit(77);
    assert_eq!(block.now_ns(), 9, "a commit its conductor never finished publishes nothing");
    assert!(block.publish(&mut conductor, 12), "the next commit writes over the half-written copy");
    assert_eq!(block.now_ns(), 12);
}

#[test]
fn a_step_is_committed_only_if_no_slot_changed_since_the_conductor_looked() {
    let block = Box::new(ClockBlock::new(5));
    let mut conductor = Conductor::of_heap_block(&block, 5);
    let (first, word) = block.reserve().expect("a free slot");
    let seen = [(first, word), (first + 1, block.slot(first + 1).expect("a slot").word())];
    assert!(block.commit(&mut conductor, &seen, 9), "nothing changed: the step is committed");
    assert_eq!(block.now_after_commit(), 9);
    // A join lands after the conductor looked: the commit writes nothing.
    let (joined, _) = block.reserve().expect("a free slot");
    assert_eq!(joined, first + 1);
    assert!(!block.commit(&mut conductor, &seen, 12), "a slot changed: the step is abandoned");
    assert_eq!(block.now_after_commit(), 9);
    assert!(!block.is_committing(), "an abandoned commit leaves the word even");
    let other_block = Box::new(ClockBlock::new(5));
    let mut other = Conductor::of_heap_block(&other_block, 5);
    assert!(!block.commit(&mut other, &[], 30), "another block's conductor commits nothing here");
    assert_eq!(block.now_ns(), 9);
}

#[test]
fn the_published_time_never_moves_back_and_another_blocks_conductor_is_refused() {
    let block = Box::new(ClockBlock::new(5));
    let mut conductor = Conductor::of_heap_block(&block, 5);
    assert!(block.publish(&mut conductor, 9));
    assert!(block.publish(&mut conductor, 7));
    assert_eq!(block.now_ns(), 9, "a time earlier than the published one is kept out");
    let other_block = Box::new(ClockBlock::new(5));
    let mut other = Conductor::of_heap_block(&other_block, 5);
    assert!(!block.publish(&mut other, 11), "a block's time is committed by its own conductor only");
    assert_eq!(block.now_ns(), 9);
    assert!(block.publish(&mut conductor, 11));
    assert_eq!(block.now_ns(), 11);
}

#[test]
fn a_write_a_dead_writer_left_half_done_is_never_read_and_is_written_over() {
    let copies = Copies::<3>::new([1, 2, 3]);
    // SAFETY: this test is the only writer.
    unsafe { copies.abandon_a_write(99) };
    assert_eq!(copies.try_read(), Some([1, 2, 3]), "the active copy is whole");
    // SAFETY: as above.
    unsafe { copies.write(|w| w[2] = 30) };
    assert_eq!(copies.try_read(), Some([1, 2, 30]), "the next write starts from the active copy, not the junk");
}

#[test]
fn a_host_copy_write_publishes_the_other_copy() {
    let copies = Copies::<3>::new([1, 2, 3]);
    assert_eq!(copies.read(), [1, 2, 3]);
    for n in 0..5 {
        // SAFETY: this test is the only writer.
        unsafe { copies.write(|w| w[0] += 10) };
        assert_eq!(copies.try_read(), Some([11 + 10 * n, 2, 3]));
    }
}

/// A ring over heap memory: its header, then `capacity` data bytes.
fn ring(capacity: u32) -> (Box<RingHeader>, Vec<u8>) {
    (Box::new(RingHeader::new(capacity)), vec![0; capacity as usize])
}

#[test]
fn a_ring_carries_whole_records_across_its_end() {
    let (mut header, mut data) = ring(32);
    let h = NonNull::from(&mut *header);
    let d = NonNull::new(data.as_mut_ptr()).expect("invariant: a Vec's pointer is non-null");
    // SAFETY: `h` and `d` are the header and its 32 bytes, alive to the end of the test; the one
    // producer.
    let p = unsafe { Producer::from_raw(h, d) };
    // SAFETY: as above; the one consumer.
    let c = unsafe { Consumer::from_raw(h, d) };
    let mut got = Vec::new();
    for round in 0..6_u8 {
        p.push(&[round; 9]).expect("invariant: the ring was drained, so 16 bytes fit");
        assert_eq!(c.drain(|r| got.push(r.to_vec())), 1);
    }
    assert_eq!(got, (0..6_u8).map(|r| vec![r; 9]).collect::<Vec<_>>());
    assert_eq!(c.drain(|_| {}), 0, "every record was read");
}

#[test]
fn a_full_ring_refuses_naming_the_head_to_wait_on() {
    let (mut header, mut data) = ring(16);
    let h = NonNull::from(&mut *header);
    let d = NonNull::new(data.as_mut_ptr()).expect("invariant: a Vec's pointer is non-null");
    // SAFETY: the header and its 16 bytes, alive to the end of the test; the one producer.
    let p = unsafe { Producer::from_raw(h, d) };
    // SAFETY: as above; the one consumer.
    let c = unsafe { Consumer::from_raw(h, d) };
    assert_eq!(p.push(&[0; 13]), Err(RingFull::TooLong { len: 20, capacity: 16 }));
    p.push(&[1; 8]).expect("invariant: 12 of 16 bytes fit an empty ring");
    assert_eq!(p.push(&[2; 4]), Err(RingFull::NoRoom { head: 0 }));
    assert_eq!(c.drain(|_| {}), 1);
    p.push(&[2; 4]).expect("invariant: the drain made room");
}
