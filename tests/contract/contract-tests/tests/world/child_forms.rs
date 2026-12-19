//! One test body, both kinds of child: a real process in a free-running test, a process inside
//! the run in a seeded one. Whatever holds of the first must hold of the second.

use std::{
    fs,
    io::{self, Write as _},
    path::Path,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use cleantest_contract::{
    ChildOutcome, ChildState, SimWorld,
    scheduled::{RunEnded, RunSettings, Sweep},
    verb,
};
use worldports::{FlockOp, Interest, MapFlags, MappingOf, MemfdFlags, OpenOptions, Pid, PollEntry, Prot, Signal, prelude::*};

use crate::support::{caught, expect};

mod writer {
    worldports::sites! {
        writer.written: point,
    }
    pub use self::sites::*;
}

/// Longer than any wait here lasts.
const LONG: Duration = Duration::from_secs(5);

/// Runs `body` with real processes, then inside seeded runs.
fn both(seeds: u64, body: fn(SimWorld)) {
    body(SimWorld::new());
    SimWorld::sweep(&Sweep::seeds(seeds), SimWorld::new, body);
}

#[verb]
fn write_twice(w: SimWorld) -> io::Result<i32> {
    w.fs().write("/first", "4800")?;
    w.fs().write("/second", "4810")?;
    Ok(w.os().getpid().as_raw())
}

#[verb]
fn fail(_w: SimWorld) -> u32 {
    panic!("no quote for SPX")
}

/// Runs until it is ended.
#[verb]
fn idle(w: SimWorld) {
    loop {
        w.threads().yield_now();
    }
}

#[verb]
fn read_number_5(w: SimWorld) -> io::Result<u32> {
    // SAFETY: the test hands this child a descriptor at 5, which nothing else here uses.
    let file = unsafe { w.os().adopt_fd_number(5) }.map_err(|e| io::Error::other(e.to_string()))?;
    let map = w.os().mmap_file(&file, 0, 4096, Prot::READ | Prot::WRITE, MapFlags::SHARED)?;
    Ok(word(&map).load(Ordering::Acquire))
}

/// The first word of a mapping.
fn word(map: &MappingOf<SimWorld>) -> &AtomicU32 {
    // SAFETY: four bytes of the mapping, aligned, touched as this atomic alone.
    unsafe { AtomicU32::from_ptr(map.as_ptr().cast()) }
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_child_has_a_pid_of_its_own_and_hands_its_value_back() {
    both(50, |w| {
        let c = w.child("writer").spawn(write_twice);
        expect(&c.value().ok().and_then(|v| v.as_i64())).eq(Some(i64::from(c.pid().as_raw())));
        assert_ne!(c.pid(), w.os().getpid());
        expect(&c.state()).eq(ChildState::Exited);
        expect(&w.fs().read_to_string("/second").ok()).eq(Some("4810".to_owned()));
    });
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_panic_ends_the_child_and_not_the_test() {
    both(50, |w| {
        let c = w.child("writer").spawn(fail);
        expect(&c.wait()).eq(ChildOutcome::Panicked("no quote for SPX".to_owned()));
        expect(&c.state()).eq(ChildState::Panicked);
    });
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_parked_child_is_released_re_armed_and_killed() {
    both(50, |w| {
        let c = w.child("writer").park_at("fs.write").spawn(write_twice);
        expect(&c.state()).eq(ChildState::Parked { point: "fs.write".to_owned() });
        assert!(w.fs().read_to_string("/first").is_err());
        c.park_at("fs.write");
        c.release();
        expect(&w.fs().read_to_string("/first").ok()).eq(Some("4800".to_owned()));
        assert!(w.fs().read_to_string("/second").is_err());
        c.kill();
        expect(&c.wait()).eq(ChildOutcome::Signalled(Signal::KILL));
        assert!(w.fs().read_to_string("/second").is_err());
    });
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_child_dies_at_the_arrival_it_is_armed_for() {
    both(50, |w| {
        let c = w.child("writer").kill_at("fs.write", 2).spawn(write_twice);
        expect(&c.wait()).eq(ChildOutcome::Signalled(Signal::KILL));
        expect(&w.fs().read_to_string("/first").ok()).eq(Some("4800".to_owned()));
        assert!(w.fs().read_to_string("/second").is_err());
        let lives = w.child("other").kill_at("fs.write", 3).spawn(write_twice);
        assert!(matches!(lives.wait(), ChildOutcome::Exited(_)));
    });
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_signal_at_its_default_action_ends_the_child() {
    both(50, |w| {
        let c = w.child("idle").spawn(idle);
        c.signal(Signal::TERM);
        expect(&c.wait()).eq(ChildOutcome::Signalled(Signal::TERM));
        drop(w.child("left").spawn(idle));
    });
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_child_takes_the_descriptor_it_inherits_by_its_number() {
    both(50, |w| {
        let file = w.os().memfd_create(c"quote", MemfdFlags::CLOEXEC).expect("a memfd");
        w.fs().set_len(&file, 4096).expect("its size");
        let map = w.os().mmap_file(&file, 0, 4096, Prot::READ | Prot::WRITE, MapFlags::SHARED).expect("mapped");
        word(&map).store(4800, Ordering::Release);
        let c = w.child("reader").inherit(&file, 5).spawn(read_number_5);
        drop(file);
        expect(&c.value().ok().and_then(|v| v.as_u64())).eq(Some(4800));
    });
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn kill_anywhere_takes_a_seeded_run() {
    let w = SimWorld::new();
    let said = caught(|| drop(w.child("writer").kill_anywhere().spawn(write_twice)));
    assert!(said.contains("`kill_anywhere()` outside a seeded run"), "{said}");
}

/// How many writers were killed with no file written, with one, and how many ended by themselves.
static ENDED: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_child_killed_anywhere_dies_before_each_of_its_calls_or_lives() {
    SimWorld::sweep(&Sweep::seeds(500), SimWorld::new, |w| {
        let c = w.child("writer").kill_anywhere().spawn(write_twice);
        let ended = c.wait();
        let written = ["/first", "/second"].map(|path| w.fs().read_to_string(path).is_ok());
        let at = match (&ended, written) {
            (ChildOutcome::Exited(_), [true, true]) => 2,
            (ChildOutcome::Signalled(Signal::KILL), [true, false]) => 1,
            (ChildOutcome::Signalled(Signal::KILL), [false, false]) => 0,
            _ => panic!("{ended:?} with {written:?}"),
        };
        ENDED[at].fetch_add(1, Ordering::Relaxed);
    });
    let counts = ENDED.each_ref().map(|n| n.load(Ordering::Relaxed));
    assert!(counts.iter().all(|n| *n > 0), "{counts:?}");
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_seed_kills_at_the_same_place_each_time() {
    let journal = |seed: u64| {
        let w = SimWorld::new();
        let ran = w.run_scheduled(&RunSettings::seeded(seed), |w| {
            let c = w.child("writer").kill_anywhere().spawn(write_twice);
            w.fs().write("/desk", "4795").expect("written");
            c.wait();
        });
        assert!(matches!(ran.end, RunEnded::Finished), "{:?}", ran.end);
        w.journal().lines()
    };
    for seed in 0..50 {
        assert_eq!(journal(seed), journal(seed), "seed {seed}");
    }
}

/// Dials the test, and answers whom the kernel names at the other end.
#[verb]
fn dial(w: SimWorld) -> io::Result<i32> {
    let socket = w.net().unix_stream_connect(Path::new("/desk.sock"), &[])?.expect("the listener's queue has room");
    let peer = w.net().peer_credentials(&socket)?;
    Ok(peer.pid.map_or(0, Pid::as_raw))
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn each_end_of_a_unix_socket_names_the_other_process() {
    both(50, |w| {
        let listener = w.net().unix_stream_listen(Path::new("/desk.sock"), 4, &[]).expect("listening");
        let c = w.child("dialler").spawn(dial);
        let (socket, _) = w.net().unix_stream_accept_by(&listener, w.clock().now() + LONG).expect("accepted").expect("in time");
        expect(&w.net().peer_credentials(&socket).expect("a peer").pid).eq(Some(c.pid()));
        expect(&c.value().ok().and_then(|v| v.as_i64())).eq(Some(i64::from(w.os().getpid().as_raw())));
    });
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_pidfd_of_a_child_tells_its_death() {
    both(50, |w| {
        let c = w.child("idle").spawn(idle);
        let pidfd = w.os().pidfd_open(c.pid()).expect("a pidfd");
        w.signals().pidfd_send_signal(&pidfd, Signal::KILL).expect("sent");
        expect(&c.wait()).eq(ChildOutcome::Signalled(Signal::KILL));
        assert!(w.os().pidfd_open(c.pid()).is_err(), "its end was seen, so no process has its PID");
    });
}

/// Holds the pair's end it inherits until it is ended.
#[verb]
fn hold_an_end(w: SimWorld) -> i32 {
    // SAFETY: the test hands this child a descriptor at 3, which nothing else here uses.
    let _end = unsafe { w.os().adopt_fd_number(3) }.expect("its end");
    loop {
        w.threads().yield_now();
    }
}

/// The kernel closes a dead process's descriptors, so the other end of its stream sees the end.
#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_dead_child_s_stream_ends() {
    both(50, |w| {
        let (mine, its) = w.net().unix_stream_pair().expect("a pair");
        let c = w.child("holder").inherit(&its, 3).spawn(hold_an_end);
        drop(its);
        c.kill();
        c.wait();
        let read = w.net().recv_by(&mine, &mut [0; 8], w.clock().now() + LONG).expect("read");
        expect(&read).eq(Some(0));
    });
}

/// Writes one file it syncs and one it does not, shares a region, and goes on.
#[verb]
fn write_and_share(w: SimWorld) {
    let mut file = w.fs().open("/synced", OpenOptions::new().create(true).write(true)).expect("created");
    file.write_all(b"4800").expect("written");
    w.fs().sync_all(&file).expect("synced");
    w.fs().sync_all(&w.fs().open_dir("/").expect("the root")).expect("its name synced");
    w.fs().write("/unsynced", "4810").expect("written");
    w.fs().write("/dev/shm/board", "4820").expect("shared");
    w.at(writer::WRITTEN).reach();
    loop {
        w.threads().yield_now();
    }
}

/// The machine's crash ends every process on it, keeps what the disk was told to keep, whoever
/// wrote it, and leaves nothing in `/dev/shm`.
#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_crash_ends_the_children_and_empties_shared_memory() {
    both(50, |w| {
        let c = w.child("writer").park_at(writer::WRITTEN).spawn(write_and_share);
        expect(&w.fs().read_to_string("/dev/shm/board").ok()).eq(Some("4820".to_owned()));
        w.machine().crash();
        expect(&c.wait()).eq(ChildOutcome::Signalled(Signal::KILL));
        expect(&w.fs().read_to_string("/synced").ok()).eq(Some("4800".to_owned()));
        assert!(w.fs().read_to_string("/unsynced").is_err());
        assert!(w.fs().read_to_string("/dev/shm/board").is_err());
    });
}

/// Maps a page of a file, has the file cut to nothing, and looks at the page.
#[verb]
fn look_past_the_end(w: SimWorld) -> io::Result<u32> {
    let file = w.os().memfd_create(c"quote", MemfdFlags::CLOEXEC)?;
    w.fs().set_len(&file, 4096)?;
    let map = w.os().mmap_file(&file, 0, 4096, Prot::READ | Prot::WRITE, MapFlags::SHARED)?;
    w.fs().set_len(&file, 0)?;
    Ok(word(&map).load(Ordering::Acquire))
}

/// Looks at a page that may not be read.
#[verb]
fn look_where_it_may_not(w: SimWorld) -> io::Result<u32> {
    let map = w.os().mmap_anon(4096, Prot::NONE, MapFlags::PRIVATE)?;
    Ok(word(&map).load(Ordering::Acquire))
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_bad_access_ends_the_child_and_not_the_test() {
    both(50, |w| {
        expect(&w.child("cut").spawn(look_past_the_end).wait()).eq(ChildOutcome::Signalled(Signal::BUS));
        expect(&w.child("barred").spawn(look_where_it_may_not).wait()).eq(ChildOutcome::Signalled(Signal::SEGV));
        assert!(matches!(w.child("writer").spawn(write_twice).wait(), ChildOutcome::Exited(_)));
    });
}

/// Subscribes to a signal, says so, and answers once it has come.
#[verb]
fn wait_for_a_signal(w: SimWorld) -> io::Result<u32> {
    let came = w.signals().subscribe(Signal::USR1)?;
    w.at(writer::WRITTEN).reach();
    loop {
        if let Some(n) = w.signals().recv(&came)? {
            return Ok(n.get());
        }
        w.threads().yield_now();
    }
}

#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_child_takes_a_signal_it_subscribed_to() {
    // A real child's signals are the kernel's, which no subscription of its world changes.
    SimWorld::sweep(&Sweep::seeds(50), SimWorld::new, |w| {
        let c = w.child("waiter").park_at(writer::WRITTEN).spawn(wait_for_a_signal);
        w.signals().kill(c.pid(), Signal::USR1).expect("sent");
        c.release();
        expect(&c.value().ok().and_then(|v| v.as_u64())).eq(Some(1));
    });
}

/// Opens a file, maps memory, makes sockets and a region, and goes on holding them.
#[verb]
fn hold_much(w: SimWorld) -> io::Result<()> {
    let _file = w.fs().open("/held", OpenOptions::new().create(true).write(true))?;
    let memory = w.os().memfd_create(c"held", MemfdFlags::CLOEXEC)?;
    w.fs().set_len(&memory, 1 << 20)?;
    let _map = w.os().mmap_file(&memory, 0, 1 << 20, Prot::READ | Prot::WRITE, MapFlags::SHARED)?;
    let _anon = w.os().mmap_anon(1 << 20, Prot::READ, MapFlags::PRIVATE)?;
    let _pair = w.net().unix_stream_pair()?;
    let _pidfd = w.os().pidfd_open(w.os().getpid())?;
    w.at(writer::WRITTEN).reach();
    loop {
        w.threads().yield_now();
    }
}

/// The descriptors this process has open, and the bytes of memory files it maps.
fn held_here() -> (usize, usize) {
    let fds = fs::read_dir("/proc/self/fd").expect("read").count();
    let maps = fs::read_to_string("/proc/self/maps").expect("read");
    (fds, maps.lines().filter(|l| l.contains("/memfd:held")).count())
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_killed_child_leaves_nothing_behind_in_this_process() {
    fn one_dies(w: SimWorld) {
        let c = w.child("holder").park_at(writer::WRITTEN).spawn(hold_much);
        c.kill();
        c.wait();
    }
    SimWorld::sweep(&Sweep::seeds(5), SimWorld::new, one_dies);
    let before = held_here();
    SimWorld::sweep(&Sweep::seeds(100), SimWorld::new, one_dies);
    expect(&held_here()).eq(before);
}

/// Ends the process whose PID the test wrote at `/target`, and answers whether one had it.
#[verb]
fn end_the_target(w: SimWorld) -> bool {
    let target = w.fs().read_to_string("/target").expect("the target").parse().expect("a PID");
    w.signals().kill(Pid::from_raw(target).expect("a PID"), Signal::KILL).is_ok()
}

/// One child ends another; a PID names its process until the test has seen the end, and then the
/// next process that is given it.
#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_pid_names_one_process_at_a_time() {
    both(50, |w| {
        let target = w.child("target").spawn(idle);
        let pid = target.pid();
        w.fs().write("/target", pid.as_raw().to_string()).expect("written");
        expect(&w.child("first").spawn(end_the_target).value().as_bool()).eq(Some(true));
        expect(&target.wait()).eq(ChildOutcome::Signalled(Signal::KILL));
        expect(&w.child("second").spawn(end_the_target).value().as_bool()).eq(Some(false));
        w.machine().reuse_pid("target");
        let next = w.child("next").spawn(idle);
        expect(&next.pid()).eq(pid);
        target.kill();
        expect(&next.state()).eq(ChildState::Running);
    });
}

/// Says at `/tidied` that its destructor ran.
struct Tidy(SimWorld);
impl Drop for Tidy {
    fn drop(&mut self) {
        self.0.fs().write("/tidied", "yes").expect("written");
    }
}

/// Locks `/book` and goes on with the lock and a value to drop.
#[verb]
fn lock_the_book(w: SimWorld) -> io::Result<()> {
    let _tidy = Tidy(w.clone());
    let book = w.fs().open("/book", OpenOptions::new().create(true).write(true))?;
    w.fs().flock(&book, FlockOp::EXCLUSIVE | FlockOp::NONBLOCK)?;
    w.at(writer::WRITTEN).reach();
    loop {
        w.threads().yield_now();
    }
}

/// A killed process runs no destructor, and the kernel lets go of its locks.
#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_killed_child_tidies_nothing_and_holds_no_lock() {
    both(50, |w| {
        let c = w.child("holder").park_at(writer::WRITTEN).spawn(lock_the_book);
        let book = w.fs().open("/book", OpenOptions::new().write(true)).expect("made by the child");
        assert!(w.fs().flock(&book, FlockOp::EXCLUSIVE | FlockOp::NONBLOCK).is_err(), "the child has the lock");
        c.kill();
        c.wait();
        w.fs().flock(&book, FlockOp::EXCLUSIVE | FlockOp::NONBLOCK).expect("the lock fell");
        assert!(w.fs().read_to_string("/tidied").is_err());
    });
}

/// A thread asleep on a pidfd wakes at the death, which nothing but the seed orders.
#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_wait_on_a_pidfd_ends_with_the_child() {
    SimWorld::sweep(&Sweep::seeds(200), SimWorld::new, |w| {
        let c = w.child("idle").spawn(idle);
        let pidfd = w.os().pidfd_open(c.pid()).expect("a pidfd");
        let watcher = w.clone();
        let mut watch = w
            .threads()
            .spawn("watch", move || {
                let mut ended = [PollEntry::new(&pidfd, Interest::READABLE)];
                watcher.os().poll_by(&mut ended, watcher.clock().now() + LONG).expect("polled").is_some()
            })
            .expect("started");
        c.kill();
        let saw = w.threads().join_by(&mut watch, w.clock().now() + LONG).expect("joined").expect("in time");
        expect(&saw.expect("no panic")).eq(true);
        expect(&c.wait()).eq(ChildOutcome::Signalled(Signal::KILL));
    });
}
