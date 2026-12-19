//! Addresses between the processes of one run. They share an address space, so a pointer one of
//! them left in shared memory would work in the next: it is reported, and where the CPU has
//! protection keys following it ends the process that did.

use std::{
    collections::BTreeSet,
    fs, io, ptr,
    sync::atomic::{AtomicU64, Ordering},
};

use cleantest_contract::{ChildOutcome, SimWorld, scheduled::Sweep, verb};
use worldports::{MapFlags, MemfdFlags, PageSize, Prot, RegionOf, Signal, prelude::*};

use crate::support::expect;

mod board {
    worldports::sites! {
        board.filled: point,
    }
    pub use self::sites::*;
}

/// Where the board keeps its row and, wrongly, its address.
const ROW: usize = 0;
const POINTER: usize = 3;

/// Word `n` of the board.
fn word(board: &RegionOf<SimWorld>, n: usize) -> &AtomicU64 {
    assert!((n + 1) * 8 <= board.len(), "word {n} is in the board");
    let at = board.as_ptr().wrapping_add(8 * n);
    #[expect(clippy::cast_ptr_alignment, reason = "a region starts at a page, and the offset is a multiple of 8")]
    let at = at.cast::<u64>();
    // SAFETY: eight bytes of the region, aligned, touched as this atomic alone.
    unsafe { AtomicU64::from_ptr(at) }
}

/// Fills the row of `/board`, stores its address beside it, and waits to be killed or released.
#[verb]
fn store_a_pointer(w: SimWorld) -> io::Result<()> {
    let board = w.shm().open("/board")?;
    word(&board, ROW).store(48, Ordering::Release);
    word(&board, POINTER).store(board.as_ptr().expose_provenance() as u64, Ordering::Release);
    w.at(board::FILLED).reach();
    Ok(())
}

/// Reads the row through the address another process stored.
#[verb]
fn follow_the_pointer(w: SimWorld) -> io::Result<u64> {
    let board = w.shm().open("/board")?;
    let row = ptr::with_exposed_provenance::<u64>(usize::try_from(word(&board, POINTER).load(Ordering::Acquire)).expect("64 bits"));
    // SAFETY: none to give: what the test shows is what becomes of the mistake.
    Ok(unsafe { row.read_volatile() })
}

/// Fills the row and stores where it is in the board.
#[verb]
fn store_an_offset(w: SimWorld) -> io::Result<()> {
    let board = w.shm().open("/board")?;
    word(&board, ROW).store(48, Ordering::Release);
    word(&board, POINTER).store(ROW as u64, Ordering::Release);
    Ok(())
}

/// Maps two pages, one shared, adds where they are to `/seen`, and waits to be killed.
#[verb]
fn map_two(w: SimWorld) -> io::Result<()> {
    let memory = w.os().memfd_create(c"quotes", MemfdFlags::CLOEXEC)?;
    w.fs().set_len(&memory, 4096)?;
    let shared = w.os().mmap_file(&memory, 0, 4096, Prot::READ, MapFlags::SHARED)?;
    let own = w.os().mmap_anon(4096, Prot::READ, MapFlags::PRIVATE)?;
    let seen = w.fs().read_to_string("/seen")?;
    w.fs().write("/seen", format!("{seen}{:p} {:p} ", shared.as_ptr(), own.as_ptr()))?;
    w.at(board::FILLED).reach();
    Ok(())
}

fn board(w: &SimWorld) -> RegionOf<SimWorld> {
    w.shm().create("/board", 4096, PageSize::Base).expect("created")
}

/// The calls and reasons of what the world declined, taken.
fn declined(w: &SimWorld) -> Vec<(String, String)> {
    w.take_declined().iter().map(|d| (d.call().to_owned(), d.message().to_owned())).collect()
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn an_address_left_in_shared_memory_is_reported_once() {
    SimWorld::sweep(&Sweep::seeds(50), SimWorld::new, |w| {
        let shared = board(&w);
        let c = w.child("writer").park_at(board::FILLED).spawn(store_a_pointer);
        c.kill();
        c.wait();
        let said = declined(&w);
        expect(&said.len()).eq(1);
        expect(&said[0].0).eq("an address stored in `/board`".to_owned());
        assert!(said[0].1.contains("at byte 24 (into `writer` of"), "{}", said[0].1);
        // The word is still there when the test lets go of the board.
        drop(shared);
        expect(&declined(&w)).eq(vec![]);
    });
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn an_offset_or_an_address_the_test_names_is_not_reported() {
    SimWorld::sweep(&Sweep::seeds(50), SimWorld::new, |w| {
        let _shared = board(&w);
        w.child("careful").spawn(store_an_offset).value();
        expect(&declined(&w)).eq(vec![]);
        w.machine().allow_addresses("/board", 24..32);
        w.child("writer").spawn(store_a_pointer).value();
        expect(&declined(&w)).eq(vec![]);
    });
}

/// Whether the CPU tells whose a page is.
fn has_keys() -> bool {
    fs::read_to_string("/proc/cpuinfo").is_ok_and(|text| text.split_whitespace().any(|flag| flag == "ospke"))
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn following_another_process_s_address_ends_the_one_that_did() {
    if !has_keys() {
        return;
    }
    SimWorld::sweep(&Sweep::seeds(50), SimWorld::new, |w| {
        let _shared = board(&w);
        w.machine().allow_addresses("/board", 24..32);
        let writer = w.child("writer").park_at(board::FILLED).spawn(store_a_pointer);
        let reader = w.child("reader").spawn(follow_the_pointer);
        expect(&reader.wait()).eq(ChildOutcome::Signalled(Signal::SEGV));
        let said = declined(&w);
        expect(&said.len()).eq(1);
        assert!(said[0].1.contains("followed an address of `writer` of"), "{}", said[0].1);
        // The writer lives, and reads its own memory.
        writer.release();
        writer.value();
    });
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_dead_process_s_address_is_nobody_s() {
    SimWorld::sweep(&Sweep::seeds(50), SimWorld::new, |w| {
        let _shared = board(&w);
        w.machine().allow_addresses("/board", 24..32);
        let writer = w.child("writer").park_at(board::FILLED).spawn(store_a_pointer);
        writer.kill();
        writer.wait();
        let reader = w.child("reader").spawn(follow_the_pointer);
        expect(&reader.wait()).eq(ChildOutcome::Signalled(Signal::SEGV));
        let said = declined(&w);
        assert!(said.len() == 1 && said[0].1.contains("`writer` of") && said[0].1.contains("which has ended"), "{said:?}");
    });
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn no_process_is_given_an_address_a_dead_one_had() {
    SimWorld::sweep(&Sweep::seeds(20), SimWorld::new, |w| {
        w.fs().write("/seen", "").expect("written");
        for name in ["first", "second", "third", "fourth"] {
            let c = w.child(name).park_at(board::FILLED).spawn(map_two);
            c.kill();
            c.wait();
        }
        let seen = w.fs().read_to_string("/seen").expect("read");
        expect(&seen.split_whitespace().collect::<BTreeSet<_>>().len()).eq(8);
    });
}
