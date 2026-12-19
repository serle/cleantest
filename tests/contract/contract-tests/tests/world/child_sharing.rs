//! Every way two processes share memory, each from one body: with real processes, and on 500
//! seeds. A board of rows is written by a process that may be killed at any step; what it left
//! half done is cleared by whoever survives it, and the next writer goes on.

use std::{
    fs, io,
    path::Path,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use cleantest_contract::{ChildBuilder, ChildOutcome, SimWorld, verb};
use worldports::{FdOf, MapFlags, MappingOf, MemfdFlags, OpenOptions, PageSize, Prot, RegionOf, Signal, UnixStreamListenerOf, prelude::*};

use crate::support::{expect, sweep_side_by_side};

mod board {
    worldports::sites! {
        board.claimed: point,
        board.half: point,
        board.written: point,
        board.published: point,
    }
    pub use self::sites::*;
}

/// Longer than any wait here lasts.
const LONG: Duration = Duration::from_secs(5);
/// The rows of a board, and the words of a row: its state, a bid and an ask.
const ROWS: usize = 3;
const WORDS: usize = 3;
/// A row's states.
const EMPTY: u32 = 0;
const CLAIMED: u32 = 1;
const READY: u32 = 2;
/// The number a child finds an inherited descriptor at.
const HANDED: i32 = 5;

/// A board, as one process has it mapped.
enum Board {
    Region(RegionOf<SimWorld>),
    Map(MappingOf<SimWorld>),
}

impl Board {
    fn word(&self, row: usize, n: usize) -> &AtomicU32 {
        assert!(row < ROWS && n < WORDS, "word {n} of row {row}");
        let start = match self {
            Self::Region(region) => region.as_ptr(),
            Self::Map(map) => map.as_ptr(),
        };
        let at = start.wrapping_add(4 * (WORDS * row + n));
        #[expect(clippy::cast_ptr_alignment, reason = "a board starts at a page, and the offset is a multiple of 4")]
        let at = at.cast::<u32>();
        // SAFETY: four bytes of the board's first page, aligned, touched as this atomic alone.
        unsafe { AtomicU32::from_ptr(at) }
    }
    fn state(&self, row: usize) -> &AtomicU32 {
        self.word(row, 0)
    }
    /// Whether every row is published, with the quote its writer gave it.
    fn is_whole(&self) -> bool {
        (0..ROWS).all(|row| {
            let quote = [1, 2].map(|n| self.word(row, n).load(Ordering::Relaxed));
            self.state(row).load(Ordering::Acquire) == READY && quote == quote_of(row)
        })
    }
    /// Clears each row a dead writer left half done.
    fn recover(&self) {
        for row in 0..ROWS {
            let _ = self.state(row).compare_exchange(CLAIMED, EMPTY, Ordering::AcqRel, Ordering::Relaxed);
        }
    }
}

fn quote_of(row: usize) -> [u32; 2] {
    let bid = 4800 + u32::try_from(row).expect("a few rows");
    [bid, bid + 10]
}

/// One way to share a board.
trait Way {
    /// What a child reads in `/way` to know it by.
    const NAME: &'static str;
    /// What the test holds of it besides its own mapping.
    type Kept;
    /// Makes the board; `None` where the machine has no such memory.
    fn make(w: &SimWorld) -> Option<(Board, Self::Kept)>;
    /// Gives the child its share before it starts.
    fn hand<'w>(_kept: &Self::Kept, child: ChildBuilder<'w>) -> ChildBuilder<'w> {
        child
    }
    /// Gives a child that runs its share.
    fn send(_kept: &Self::Kept, _w: &SimWorld) {}
}

/// A board in the memory `fd` names.
fn mapped(w: &SimWorld, fd: &FdOf<SimWorld>, len: usize) -> io::Result<Board> {
    Ok(Board::Map(w.os().mmap_file(fd, 0, len, Prot::READ | Prot::WRITE, MapFlags::SHARED)?))
}

fn memory_file(w: &SimWorld, flags: MemfdFlags, len: usize) -> (Board, FdOf<SimWorld>) {
    let fd = w.os().memfd_create(c"board", MemfdFlags::CLOEXEC | flags).expect("a memory file");
    w.fs().set_len(&fd, len as u64).expect("its size");
    (mapped(w, &fd, len).expect("mapped"), fd)
}

struct SharedName;
impl Way for SharedName {
    const NAME: &'static str = "a name in /dev/shm";
    type Kept = ();
    fn make(w: &SimWorld) -> Option<(Board, ())> {
        Some((Board::Region(w.shm().create("/board", PAGE, PageSize::Base).expect("created")), ()))
    }
}

struct Inherited;
impl Way for Inherited {
    const NAME: &'static str = "an inherited memfd";
    type Kept = FdOf<SimWorld>;
    fn make(w: &SimWorld) -> Option<(Board, Self::Kept)> {
        Some(memory_file(w, MemfdFlags::empty(), PAGE))
    }
    fn hand<'w>(fd: &Self::Kept, child: ChildBuilder<'w>) -> ChildBuilder<'w> {
        child.inherit(fd, HANDED)
    }
}

struct Secret;
impl Way for Secret {
    const NAME: &'static str = "an inherited memfd_secret";
    type Kept = FdOf<SimWorld>;
    fn make(w: &SimWorld) -> Option<(Board, Self::Kept)> {
        // A kernel may be started without it.
        let fd = w.os().memfd_secret().ok()?;
        w.fs().set_len(&fd, PAGE as u64).expect("its size");
        Some((mapped(w, &fd, PAGE).expect("mapped"), fd))
    }
    fn hand<'w>(fd: &Self::Kept, child: ChildBuilder<'w>) -> ChildBuilder<'w> {
        child.inherit(fd, HANDED)
    }
}

struct HugePages;
impl Way for HugePages {
    const NAME: &'static str = "an inherited memfd of huge pages";
    type Kept = FdOf<SimWorld>;
    fn make(w: &SimWorld) -> Option<(Board, Self::Kept)> {
        Some(memory_file(w, MemfdFlags::HUGETLB, HUGE))
    }
    fn hand<'w>(fd: &Self::Kept, child: ChildBuilder<'w>) -> ChildBuilder<'w> {
        child.inherit(fd, HANDED)
    }
}

struct Sent;
impl Way for Sent {
    const NAME: &'static str = "a memfd sent over a Unix socket";
    type Kept = (UnixStreamListenerOf<SimWorld>, FdOf<SimWorld>);
    fn make(w: &SimWorld) -> Option<(Board, Self::Kept)> {
        let listener = w.net().unix_stream_listen(Path::new("/board.sock"), 4, &[]).expect("listening");
        let (board, fd) = memory_file(w, MemfdFlags::empty(), PAGE);
        Some((board, (listener, fd)))
    }
    fn send((listener, fd): &Self::Kept, w: &SimWorld) {
        // A child killed before it dials never comes, and one killed since takes nothing.
        let dialled = w.net().unix_stream_accept_by(listener, w.clock().now() + LONG).expect("accepted");
        if let Some((socket, _)) = dialled {
            let _ = w.net().unix_stream_send_fds(&socket, &[fd], b"board");
        }
    }
}

struct Stored;
impl Way for Stored {
    const NAME: &'static str = "a file on storage";
    type Kept = ();
    fn make(w: &SimWorld) -> Option<(Board, ())> {
        w.fs().write("/board", vec![0; PAGE]).expect("written");
        Some((stored(w).expect("mapped"), ()))
    }
}

fn stored(w: &SimWorld) -> io::Result<Board> {
    let file = w.fs().open("/board", OpenOptions::new().read(true).write(true))?;
    Ok(Board::Map(w.os().mmap_file(&file, 0, PAGE, Prot::READ | Prot::WRITE, MapFlags::SHARED)?))
}

const PAGE: usize = 4096;
const HUGE: usize = 2 << 20;

/// The board, as a child finds it by the way `/way` names.
fn found(w: &SimWorld) -> io::Result<Board> {
    let way = w.fs().read_to_string("/way")?;
    let handed = |len| {
        // SAFETY: the test hands the child a descriptor at that number, which nothing else uses.
        let fd = unsafe { w.os().adopt_fd_number(HANDED) }.map_err(|e| io::Error::other(e.to_string()))?;
        mapped(w, &fd, len)
    };
    match way.as_str() {
        SharedName::NAME => Ok(Board::Region(w.shm().open("/board")?)),
        Inherited::NAME | Secret::NAME => handed(PAGE),
        HugePages::NAME => handed(HUGE),
        Sent::NAME => {
            let socket = w.net().unix_stream_connect(Path::new("/board.sock"), &[])?.expect("the listener's queue has room");
            let mut fds = Vec::with_capacity(1);
            w.net().unix_stream_recv_fds_by(&socket, &mut [0; 8], &mut fds, w.clock().now() + LONG)?;
            let fd = fds.pop().ok_or_else(|| io::Error::other("no descriptor came"))?;
            Ok(Board::Map(w.os().mmap_file(&fd, 0, PAGE, Prot::READ | Prot::WRITE, MapFlags::SHARED)?))
        }
        _ => stored(w),
    }
}

/// Publishes each empty row: claims it, writes its quote, marks it ready and wakes who waits.
#[verb]
fn publish(w: SimWorld) -> io::Result<()> {
    let board = found(&w)?;
    for row in 0..ROWS {
        let state = board.state(row);
        if state.compare_exchange(EMPTY, CLAIMED, Ordering::AcqRel, Ordering::Relaxed).is_err() {
            continue;
        }
        w.at(board::CLAIMED).reach();
        let [bid, ask] = quote_of(row);
        board.word(row, 1).store(bid, Ordering::Relaxed);
        w.at(board::HALF).reach();
        board.word(row, 2).store(ask, Ordering::Relaxed);
        w.at(board::WRITTEN).reach();
        state.store(READY, Ordering::Release);
        w.os().futex_wake(state, u32::MAX);
        w.at(board::PUBLISHED).reach();
    }
    Ok(())
}

/// The test sleeps on each row until another process publishes it: the bytes and the wake cross.
fn crosses<W: Way>(w: SimWorld) {
    let Some((board, kept)) = W::make(&w) else { return };
    w.fs().write("/way", W::NAME).expect("written");
    let writer = W::hand(&kept, w.child("writer")).spawn(publish);
    W::send(&kept, &w);
    for row in 0..ROWS {
        let state = board.state(row);
        loop {
            let seen = state.load(Ordering::Acquire);
            if seen == READY {
                break;
            }
            let woke = w.os().futex_wait_by(state, seen, w.clock().now() + LONG);
            assert!(woke.is_some(), "no wake came for row {row}");
        }
    }
    assert!(board.is_whole());
    assert!(matches!(writer.wait(), ChildOutcome::Exited(_)));
}

/// How a first writer dies.
enum Death {
    At(&'static str, u64),
    Anywhere,
}

/// A writer dies, its rows are recovered if `recovers`, a second goes on: whether every row ends
/// published.
fn is_taken_over<W: Way>(w: &SimWorld, death: &Death, recovers: bool) -> bool {
    let Some((board, kept)) = W::make(w) else { return recovers };
    w.fs().write("/way", W::NAME).expect("written");
    let first = W::hand(&kept, w.child("first"));
    let first = match death {
        Death::At(point, nth) => first.kill_at(*point, *nth).spawn(publish),
        Death::Anywhere => first.kill_anywhere().spawn(publish),
    };
    W::send(&kept, w);
    let ended = first.wait();
    match death {
        Death::At(..) => expect(&ended).eq(ChildOutcome::Signalled(Signal::KILL)),
        Death::Anywhere => assert!(matches!(ended, ChildOutcome::Exited(_) | ChildOutcome::Signalled(Signal::KILL)), "{ended:?}"),
    }
    if recovers {
        board.recover();
    }
    let second = W::hand(&kept, w.child("second")).spawn(publish);
    W::send(&kept, w);
    assert!(matches!(second.wait(), ChildOutcome::Exited(_)));
    board.is_whole()
}

/// Each step of a row, and whether a death there leaves the row half done.
const STEPS: [(&str, bool); 4] = [("board.claimed", true), ("board.half", true), ("board.written", true), ("board.published", false)];

/// The body of both forms: a death at each step of the second row.
fn recovers_at_each_step<W: Way>() {
    for (step, tears) in STEPS {
        for recovers in [true, false] {
            let whole = is_taken_over::<W>(&SimWorld::new(), &Death::At(step, 2), recovers);
            assert_eq!(whole, recovers || !tears, "killed at {step}, recovery {recovers}");
        }
    }
}

fn recovers_anywhere<W: Way>(w: SimWorld) {
    assert!(is_taken_over::<W>(&w, &Death::Anywhere, true), "a row was never published");
}

/// The runs that a missing recovery left a row unpublished in.
static TORN: AtomicU32 = AtomicU32::new(0);

fn recovers_nothing<W: Way>(w: SimWorld) {
    if !is_taken_over::<W>(&w, &Death::Anywhere, false) {
        TORN.fetch_add(1, Ordering::Relaxed);
    }
}

/// The shared memory files this process has mapped or open, and the names in `/dev/shm` it made.
fn left_on_the_host() -> Vec<String> {
    let maps = fs::read_to_string("/proc/self/maps").expect("read");
    let mut left: Vec<_> = maps.lines().filter(|l| l.contains("board") || l.contains("secretmem")).map(str::to_owned).collect();
    let fds = fs::read_dir("/proc/self/fd").expect("read").flatten().filter_map(|fd| fs::read_link(fd.path()).ok());
    left.extend(fds.map(|to| to.display().to_string()).filter(|to| to.contains("board") || to.contains("secretmem")));
    left
}

fn shares<W: Way>() {
    crosses::<W>(SimWorld::new());
    sweep_side_by_side(500, crosses::<W>);
    recovers_at_each_step::<W>();
    sweep_side_by_side(500, recovers_anywhere::<W>);
    let torn = TORN.load(Ordering::Relaxed);
    sweep_side_by_side(100, recovers_nothing::<W>);
    assert!(TORN.load(Ordering::Relaxed) > torn, "no seed kills a writer inside a row");
    expect(&left_on_the_host()).eq(Vec::<String>::new());
}

macro_rules! ways {
    ($($test:ident: $way:ident,)+) => {$(
        #[test]
        #[cfg_attr(miri, ignore = "starts child processes")]
        fn $test() {
            shares::<$way>();
        }
    )+};
}
ways! {
    through_a_name_in_dev_shm: SharedName,
    through_an_inherited_memfd: Inherited,
    through_a_memfd_sent_over_a_unix_socket: Sent,
    through_secret_memory: Secret,
    through_huge_pages: HugePages,
    through_a_file_on_storage: Stored,
}
