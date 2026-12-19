# Processes

Some programs are more than one process: a feed writes prices into shared memory, and others read
them. Any of them may die at any moment, and the rest must go on. This page starts a second process
in a test, stops it at a chosen step, and kills it there.

## A quote in shared memory

The feed writes the bid and the ask, which are two writes. A reader that comes between them would see
the new bid with the old ask. So the page also holds a *version*, which is odd while a quote is being
written:

<!-- diagram -->
```text
   the page                version   bid    ask
                              0       0      0       a reader takes it: even, and the same after
   publish(1240, 1250)
                              1       0      0   ┐
                              1    1240      0   │  odd: a reader takes nothing
                              ▲ board.half is here│
                              1    1240   1250   ┘
                              2    1240   1250       a reader takes it
```

<!-- file: tests/runner/fixtures/desk/src/board.rs -->
```rust
//! One SPX quote in shared memory: the feed's process writes it, every other process reads it.

use std::{
    io,
    sync::atomic::{AtomicU32, Ordering},
};

use worldports::{PageSize, RegionOf, World, WorldExt, prelude::*};
use worldports_host::Host;

use crate::points;

const NAME: &str = "/spx-board";
const PAGE: usize = 4096;
/// The words of the page: a version, which is odd while a quote is being written, and the quote.
const VERSION: usize = 0;
const BID: usize = 1;
const ASK: usize = 2;

/// The board, as one process has it mapped.
#[derive(Debug)]
pub struct Board<W: World = Host> {
    world: W,
    page: RegionOf<W>,
}

impl<W: World> Board<W> {
    /// Makes the board, with a quote of 0 at 0.
    ///
    /// # Errors
    ///
    /// Returns the kernel's refusal.
    pub fn create(world: &W) -> io::Result<Self> {
        let page = world.shm().create(NAME, PAGE, PageSize::Base)?;
        Ok(Self { world: world.clone(), page })
    }
    /// Opens the board that another process made.
    ///
    /// # Errors
    ///
    /// Returns the kernel's refusal, `NotFound` before the board is made.
    pub fn open(world: &W) -> io::Result<Self> {
        let page = world.shm().open(NAME)?;
        Ok(Self { world: world.clone(), page })
    }
    /// Writes a quote, in cents.
    pub fn publish(&self, bid: u32, ask: u32) {
        let version = self.word(VERSION).load(Ordering::Relaxed);
        self.word(VERSION).store(version + 1, Ordering::Release);
        self.word(BID).store(bid, Ordering::Release);
        self.world.at(points::HALF).reach();
        self.word(ASK).store(ask, Ordering::Release);
        self.word(VERSION).store(version + 2, Ordering::Release);
    }
    /// Returns the quote; `None` while one is half written.
    pub fn read(&self) -> Option<(u32, u32)> {
        let version = self.word(VERSION).load(Ordering::Acquire);
        let quote = (self.word(BID).load(Ordering::Acquire), self.word(ASK).load(Ordering::Acquire));
        let is_whole = version.is_multiple_of(2) && self.word(VERSION).load(Ordering::Acquire) == version;
        is_whole.then_some(quote)
    }
    fn word(&self, n: usize) -> &AtomicU32 {
        assert!(n <= ASK, "word {n} of the board");
        #[expect(clippy::cast_ptr_alignment, reason = "a region starts at a page, and 4 * n is a multiple of 4")]
        let at = self.page.as_ptr().wrapping_add(4 * n).cast::<u32>();
        // SAFETY: four bytes of the page, aligned, which every process touches as atomics alone.
        unsafe { AtomicU32::from_ptr(at) }
    }
}
```

Stores to shared memory do not go through the world, so the world cannot see them. `HALF` is a
[site](09-faults.md) between the two: a place the test can name, and a scheduling point in a sweep.

## Start a child

A *child* is a second process that the test starts. It runs one function of the test, marked
`#[verb]`:

<!-- file: tests/runner/fixtures/desk/tests/processes.rs lines 7-12 -->
```rust
/// The feed's process: it opens the board and writes one quote.
#[verb]
fn write_one_quote(w: SimWorld) {
    let board = Board::open(&w).expect("the desk made the board");
    board.publish(1240, 1250);
}
```

The function takes the world and returns a value that has a `Report`. It must be a named function,
and cannot be a closure, because the child is the test's program started again: it can find a function
by its name, and has none of the test's variables.

<!-- diagram -->
```text
   the test                                       the child "feed"

   SimWorld::new()
   Board::create(&w) ───── /spx-board ─────────┐
   w.child("feed").spawn(write_one_quote) ────►│  Board::open(&w)
                                               │  board.publish(..)
   board.read() ◄────── the same page ─────────┘
   feed.wait()  ◄────────────────────────────────  returns, panics or is killed
```

The child is in the test's world. It finds the same files, shared memory and clock. Its environment
is `world.env`.

`#[verb]` turns the function into a type of the same name, so a variable cannot have that name too:
`let feed = .. spawn(feed)` does not compile. Give the function a verb's name.

## Stop it at a step

`park_at` arms the child before it starts. `spawn` returns when the child has come to that point and
stopped there:

<!-- file: tests/runner/fixtures/desk/tests/processes.rs lines 15-23 -->
```rust
fn a_reader_is_told_of_a_quote_half_written() {
    let w = SimWorld::new();
    let board = Board::create(&w).expect("a page");
    let feed = w.child("feed").park_at(points::HALF).spawn(write_one_quote);
    expect(&board.read()).none();
    feed.release();
    feed.wait();
    expect(&board.read()).eq(Some((1240, 1250)));
}
```

The half-written moment, which lasts some nanoseconds in production, now lasts as long as the test
wants.

| On the builder, before `spawn` | On the child |
|---|---|
| `park_at(p)`, `park_at_nth(p, n)`: stop at the point | `release()`: go on |
| `kill_at(p, n)`: die at the nth arrival | `park_at(p)`: stop at the point the next time |
| `kill_anywhere()`: die where the seed says | `kill()`, `signal(s)` |
| `inherit(&fd, 5)`: hand it a descriptor, as number 5 | `wait()`, `value()`, `state()`, `pid()` |

A point is a site or the name of a call, `"fs.write"`.

## Kill it there

<!-- file: tests/runner/fixtures/desk/tests/processes.rs lines 26-32 -->
```rust
fn a_feed_killed_half_way_leaves_no_wrong_quote() {
    let w = SimWorld::new();
    let board = Board::create(&w).expect("a page");
    let feed = w.child("feed").kill_at(points::HALF, 1).spawn(write_one_quote);
    expect(&feed.wait()).eq(ChildOutcome::Signalled(Signal::KILL));
    expect(&board.read()).none();
}
```

The kill is `SIGKILL`. Nothing of the child runs after it: no `Drop`, no handler. The version stays
odd, so a reader is told that there is no quote, for ever. That is right for a reader. The next feed
has to repair the page before it writes.

## Every order, and a death anywhere

In a sweep a child is a process *inside* the run. It has its own PID, descriptors and mappings, and
its threads take turns with the test's. The same body works in both:

<!-- file: tests/runner/fixtures/desk/tests/processes.rs lines 35-45 -->
```rust
fn whatever_the_order_and_wherever_the_feed_dies_a_quote_is_whole_or_none() {
    SimWorld::each_seed(500, |w| {
        let board = Board::create(&w).expect("a page");
        let feed = w.child("feed").kill_anywhere().spawn(write_one_quote);
        let seen = board.read();
        expect(&seen).is("{ $any_of: [~, [0, 0], [1240, 1250]] }");
        feed.wait();
        let left = board.read();
        expect(&left).is("{ $any_of: [~, [0, 0], [1240, 1250]] }");
    });
}
```

<!-- diagram -->
```text
                     a plain test                        a sweep
   a child is        a real process                      a process simulated in the run
   it runs           beside the test, at real speed      in turns, in the order the seed draws
   kill_anywhere     refused: nothing would repeat it    at a scheduling point the seed draws
   a static of       each process has its own            shared: keep a process's state
   the program                                           in w.cached
```

`kill_anywhere()` kills the child at one of its scheduling points, the early ones more often, and
in some runs not at all. So the test must accept every outcome that is right: here no quote, the
first one, or the new one.

A plain test that describes a machine under `host:` cannot start a child, because a real process would
not see that machine: it sees the huge pages alone. Such a test is a sweep.

## A program it starts

`w.processes().spawn(..)` is the program starting another program, `/usr/bin/gzip` say. In a test no
such program runs. `world: host: commands:` says what each answers, and one that is not declared does
not exist.

## Next

[Network links](12-network-links.md): programs that talk over a wire.
