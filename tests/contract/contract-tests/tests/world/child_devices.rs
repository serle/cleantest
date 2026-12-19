//! Device memory and the processes of one machine: an address is its process's own, and bytes
//! passed between two live until neither has them.

use core::ptr::NonNull;
use std::{
    fs::read_to_string,
    io::{Read as _, pipe},
    os::fd::AsFd as _,
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};

use cleantest_contract::{
    ChildOutcome, SimWorld,
    device::{Agent, DeviceMemory, MapOptions, ProgramMemory, Route},
    scheduled::{RunEnded, RunSettings, Stopped, Sweep},
    verb,
};
use worldports::{Signal, prelude::*};

use crate::support::world_from;

const PATH: &str = "/piece.sock";
const LONG: Duration = Duration::from_secs(5);

/// Makes a piece of memory and sends it, with its address, to the test: for a library to open, and
/// as a dma-buf.
fn sent(w: &SimWorld) -> DeviceMemory {
    let m = w.memories().map_with("piece", 4096, MapOptions::new().device_only());
    m.write_u64(0, 4800);
    let dma_buf = w.memories().export_dma_buf(&m, "nv_dmabuf", Route::Bar);
    let [shared, dma_buf] = [w.memories().export_shared(&m), dma_buf].map(|fd| w.os().adopt_fd(fd.expect("exported")).expect("a descriptor"));
    let peer = w.net().unix_seqpacket_connect(Path::new(PATH), &[]).expect("dialled").expect("the listener has room");
    let address = m.address().as_ptr().addr().to_ne_bytes();
    assert!(w.net().send_fds_by(&peer, &[&shared, &dma_buf], &address, w.clock().now() + LONG).expect("sent").is_some());
    m
}

/// Frees what it sent, and ends.
#[verb]
fn lets_go(w: SimWorld) {
    sent(&w).retire();
}

/// Frees nothing: it is killed.
#[verb]
fn stays(w: SimWorld) {
    let _kept = sent(&w);
    loop {
        w.clock().sleep_by(w.clock().now() + Duration::from_millis(1));
    }
}

/// Whether the host lets this process touch the byte at `address`.
fn is_open(address: usize) -> bool {
    let maps = read_to_string("/proc/self/maps").expect("the host's list");
    maps.lines().any(|line| {
        let (range, rest) = line.split_once(' ').expect("a range");
        let (start, end) = range.split_once('-').expect("two ends");
        let [start, end] = [start, end].map(|at| usize::from_str_radix(at, 16).expect("an address"));
        (start..end).contains(&address) && !rest.starts_with("---")
    })
}

fn the_maker_ends(w: SimWorld) {
    let listener = w.net().unix_seqpacket_listen(Path::new(PATH), 2, &[]).expect("listening");
    for killed in [false, true] {
        let child = if killed { w.child("stays").spawn(stays) } else { w.child("lets go").spawn(lets_go) };
        let by = w.clock().now() + LONG;
        let (peer, _) = w.net().unix_seqpacket_accept_by(&listener, by).expect("listening").expect("the maker dials");
        let mut told = [0; 8];
        let (_, fds) = w.net().recv_fds_by(&peer, &mut told, 2, by).expect("received").expect("a message");
        let ours = w.memories().import_shared("ours", fds[0].as_fd(), MapOptions::new().device_only()).expect("imported");
        let by_card = w.memories().dma_buf(fds[1].as_fd()).expect("an export of device memory");
        let theirs = NonNull::new(core::ptr::without_provenance_mut(usize::from_ne_bytes(told))).expect("an address");
        assert_ne!(ours.address(), theirs, "one handle for both");
        assert!(w.memories().memory_at(theirs).is_none(), "another process's address is known here");
        if killed {
            child.kill();
            assert_eq!(child.wait(), ChildOutcome::Signalled(Signal::KILL));
            assert_eq!(by_card.memory().by(Agent::Card).read_u64(0), 4800, "a card reads the dma-buf on");
            assert!(!is_open(theirs.addr().get()), "a dead process's address is open still");
        } else {
            assert!(matches!(child.wait(), ChildOutcome::Exited(_)));
        }
        assert_eq!(ours.read_u64(0), 4800, "killed: {killed}");
        ours.write_u64(0, 4810);
        assert_eq!(ours.read_u64(0), 4810);
        ours.retire();
    }
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn memory_passed_to_another_process_outlives_its_maker() {
    SimWorld::sweep(&Sweep::seeds(500), || world_from("{}", "devmem-passed").expect("world"), the_maker_ends);
}

static REGISTERED: Mutex<Option<ProgramMemory>> = Mutex::new(None);

/// Registers memory of its own, and stays.
#[verb]
fn registers(w: SimWorld) {
    let words = Box::leak(Box::new([4800_u64; 8]));
    let start = NonNull::from(words).cast();
    // SAFETY: the words are leaked, and this process touches them no more.
    let memory = unsafe { w.memories().register_memory("words", start, 64) };
    *REGISTERED.lock().expect("whole") = Some(memory);
    loop {
        w.clock().sleep_by(w.clock().now() + Duration::from_millis(1));
    }
}

#[test]
#[cfg_attr(miri, ignore = "a process of a run handles its own faults")]
fn a_killed_process_s_registrations_are_let_go() {
    let ran = world_from("{}", "devmem-registered").expect("world").run_scheduled(&RunSettings::seeded(1), |w| {
        let child = w.child("registers").spawn(registers);
        let memory = loop {
            if let Some(memory) = REGISTERED.lock().expect("whole").take() {
                break memory;
            }
            w.clock().sleep_by(w.clock().now() + Duration::from_millis(1));
        };
        assert_eq!((memory.read_u64(0), memory.is_released()), (4800, false));
        child.kill();
        assert_eq!(child.wait(), ChildOutcome::Signalled(Signal::KILL));
        assert!(memory.is_released(), "a card may touch a dead process's memory");
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

/// Reads, outside its world, a pipe that nobody ever writes.
#[verb]
fn hangs(_w: SimWorld) {
    let (mut quiet, _open) = pipe().expect("a pipe");
    let _ = quiet.read(&mut [0; 1]);
}

/// A thread in a blocking call of its own keeps every other from running, so nobody can wait for
/// it to die: the run is stopped, and says who it waited for.
#[test]
#[cfg_attr(miri, ignore = "blocks a thread for good")]
fn a_process_stuck_outside_its_world_stops_the_run_and_is_named() {
    let mut settings = RunSettings::seeded(1);
    settings.stall_after = Duration::from_millis(200);
    let began = Instant::now();
    let ran = world_from("{}", "stuck-outside").expect("world").run_scheduled(&settings, |w| {
        let child = w.child("hangs").spawn(hangs);
        w.clock().sleep_by(w.clock().now() + LONG);
        child.kill();
    });
    let RunEnded::Stopped { kind: Stopped::Outside, report, .. } = &ran.end else {
        panic!("{:?}", ran.end)
    };
    assert!(report.contains("`hangs`"), "{report}");
    assert!(began.elapsed() < Duration::from_secs(10), "{:?}", began.elapsed());
}
