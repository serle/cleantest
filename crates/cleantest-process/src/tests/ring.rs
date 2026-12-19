//! The ring against a corrupt or hostile peer: whatever the peer writes into the shared header or
//! the data after the sides are made, neither side reads or writes outside the data. Miri runs
//! these over heap memory, where a stray index is an out-of-bounds access it reports.

use core::{ptr::NonNull, sync::atomic::Ordering};
use std::{vec, vec::Vec};

use crate::ring::{Consumer, Producer, RingHeader};

/// The data's first byte, as both sides and the peer reach it.
fn start_of(data: &mut [u8]) -> NonNull<u8> {
    NonNull::new(data.as_mut_ptr()).expect("invariant: a slice's pointer is non-null")
}

/// The ring's two sides over `header` and its data at `data`.
///
/// # Safety
///
/// `data` points to as many bytes as `header`'s capacity, and both outlive the sides.
unsafe fn sides(header: &RingHeader, data: NonNull<u8>) -> (Producer, Consumer) {
    let h = NonNull::from(header);
    // SAFETY: the caller's contract; the test is the ring's one producer.
    let p = unsafe { Producer::from_raw(h, data) };
    // SAFETY: as above; the one consumer.
    let c = unsafe { Consumer::from_raw(h, data) };
    (p, c)
}

/// Every record the consumer reads now.
fn drained(c: &Consumer) -> Vec<Vec<u8>> {
    let mut got = Vec::new();
    c.drain(|r| got.push(r.to_vec()));
    got
}

#[test]
fn a_peer_zeroing_the_capacity_leaves_both_sides_on_the_capacity_they_were_made_with() {
    let header = RingHeader::new(32);
    let mut data = vec![0_u8; 32];
    // SAFETY: `data` holds the header's 32 bytes; both live to the end of the test.
    let (p, c) = unsafe { sides(&header, start_of(&mut data)) };
    p.push(&[7; 9]).expect("invariant: 16 of 32 bytes fit an empty ring");
    let [_, _, capacity] = header.words();
    capacity.store(0, Ordering::Release);
    assert_eq!(drained(&c), [vec![7; 9]]);
    p.push(&[8; 9]).expect("the producer still holds 32 bytes");
    assert_eq!(drained(&c), [vec![8; 9]]);
}

#[test]
fn a_peer_rewriting_the_capacity_to_a_non_power_of_two_leaves_the_records_whole_across_the_wrap() {
    let header = RingHeader::new(32);
    let [head, tail, capacity] = header.words();
    // Positions 8 bytes short of 2^32, so the second record starts past the wrap of the `u32`s.
    head.store(u32::MAX - 7, Ordering::Relaxed);
    tail.store(u32::MAX - 7, Ordering::Relaxed);
    let mut data = vec![0_u8; 32];
    // SAFETY: `data` holds the header's 32 bytes; both live to the end of the test.
    let (p, c) = unsafe { sides(&header, start_of(&mut data)) };
    capacity.store(24, Ordering::Release);
    for r in 1..=3_u8 {
        p.push(&[r; 4]).expect("invariant: three 8-byte records fit 32 bytes");
    }
    assert_eq!(drained(&c), [vec![1; 4], vec![2; 4], vec![3; 4]]);
}

#[test]
fn a_peer_growing_the_capacity_cannot_send_either_side_past_the_data() {
    let header = RingHeader::new(32);
    let mut data = vec![0_u8; 32];
    // SAFETY: `data` holds the header's 32 bytes; both live to the end of the test.
    let (p, c) = unsafe { sides(&header, start_of(&mut data)) };
    for r in 0..3_u8 {
        p.push(&[r; 9]).expect("invariant: the ring was drained, so 16 bytes fit");
        assert_eq!(drained(&c), [vec![r; 9]]);
    }
    let [_, _, capacity] = header.words();
    capacity.store(1 << 20, Ordering::Release);
    p.push(&[3; 9]).expect("invariant: the ring was drained, so 16 bytes fit");
    p.push(&[4; 9]).expect("invariant: 32 bytes hold two 16-byte records");
    assert_eq!(drained(&c), [vec![3; 9], vec![4; 9]]);
}

#[test]
fn a_garbage_tail_keeps_both_sides_inside_the_data() {
    let header = RingHeader::new(32);
    let mut data = vec![0_u8; 32];
    // SAFETY: `data` holds the header's 32 bytes; both live to the end of the test.
    let (p, c) = unsafe { sides(&header, start_of(&mut data)) };
    p.push(&[5; 9]).expect("invariant: 16 of 32 bytes fit an empty ring");
    let [_, tail, _] = header.words();
    // More unread bytes than the ring holds: a corrupt tail, so the drain reads nothing, rather
    // than going round the data for up to 2^30 records.
    tail.store(1000, Ordering::Release);
    assert_eq!(drained(&c), Vec::<Vec<u8>>::new());
    // Inside the capacity but past the record: the record, then the zeroed bytes as an empty one.
    tail.store(20, Ordering::Release);
    assert_eq!(drained(&c), [vec![5; 9], vec![]]);
    // Not a multiple of 4, or far from `head`: the producer finds no room, or writes inside.
    for garbage in [3, 0xDEAD_BEEF, u32::MAX] {
        tail.store(garbage, Ordering::Release);
        let _ = p.push(&[6; 9]);
        assert!(drained(&c).iter().all(|r| r.len() < 32));
    }
}

#[test]
fn a_garbage_length_prefix_ends_the_drain_inside_the_data() {
    let header = RingHeader::new(32);
    let mut data = vec![0_u8; 32];
    let d = start_of(&mut data);
    // SAFETY: `data` holds the header's 32 bytes; both live to the end of the test.
    let (p, c) = unsafe { sides(&header, d) };
    for prefix in [u32::MAX, 28, 24, 12] {
        p.push(&[1; 9]).expect("invariant: the ring was drained, so 16 bytes fit");
        p.push(&[2; 9]).expect("invariant: 32 bytes hold two 16-byte records");
        let [head, _, _] = header.words();
        let at = (head.load(Ordering::Relaxed) % 32) as usize;
        let first = d.as_ptr().wrapping_add(at).cast::<[u8; 4]>();
        // SAFETY: `at + 4 <= 32`, inside the data: records start on a multiple of 4. The peer's
        // write, which neither side makes while it runs.
        unsafe { first.write_unaligned(prefix.to_le_bytes()) };
        let got = drained(&c);
        assert!(got.iter().all(|r| r.len() < 32), "{prefix}: {got:?}");
        // Whatever the drain left, the peer's own `head` empties the ring for the next round.
        let [head, tail, _] = header.words();
        head.store(tail.load(Ordering::Acquire), Ordering::Release);
    }
}

#[test]
#[should_panic(expected = "a ring's capacity is a power of two from 4 to 2^31")]
fn a_ring_whose_capacity_is_not_a_power_of_two_is_never_made() {
    let _ = RingHeader::new(24);
}

#[test]
#[should_panic(expected = "a ring's header names a capacity of 24 bytes, not a power of two from 4 to 2^31")]
fn a_side_over_a_header_whose_capacity_is_not_a_power_of_two_is_refused() {
    let header = RingHeader::new(32);
    let [_, _, capacity] = header.words();
    capacity.store(24, Ordering::Release);
    let mut data = vec![0_u8; 32];
    // SAFETY: `data` holds 32 bytes, more than the 24 the header names; both outlive the side.
    let _ = unsafe { Producer::from_raw(NonNull::from(&header), start_of(&mut data)) };
}
