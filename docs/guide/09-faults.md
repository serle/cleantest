# Faults

The code that handles a failed write runs once a year, in production, for the first time. This page
makes it run in a test: one call that fails, every call that can fail, and a crash at every step.

## Where a fault goes: points

A *point* is a place in a run that a test can name. Every call through the world is one, named by the
part and the call: `fs.write`, `fs.sync_all`, `net.send_to`. A library can also name its own.

<!-- diagram -->
```text
   save(quote)
     │
     ├── w.at(points::STAGE).write(..)      desk.stage     one call, named by the library
     │                                      fs.write       the same call, named by its kind
     ├── w.at(points::PUBLISH).rename(..)   desk.publish
     │                                      fs.rename
     ▼
   a fault sits on a name, and says what happens when the run arrives there:

     fail: EIO    the call returns that error, and does nothing
     short: 3     the call moves at most 3 bytes
     lie: true    a sync answers Ok, and makes nothing durable
     kill: true   the process dies, before the call
     park: true   the thread stops there until the test releases it
```

The names of a library's own points, its *sites*, are declared once:

<!-- file: tests/runner/fixtures/desk/src/points.rs -->
```rust
//! The steps of the desk's code that a test can name.

worldports::sites! {
    desk.half: point,
    desk.stage: fs.write,
    desk.publish: fs.rename,
}
pub use self::sites::*;
```

`desk.stage: fs.write` says that the site is a call to `fs.write`. `desk.half: point` is a site that
is no call, only a place the program passes; `w.at(points::HALF).reach()` marks it. Start each name
with the library's own name: `cargo cleantest coverage` counts the library's sites by it, and lists
any other site apart, under `sites not named`. The macro makes one constant per site, from the last part of its name, and `TABLE`, which holds them all.

This program uses two of them. It writes a new quote beside the old one, then renames it over the
old one, so that a reader never finds half a quote:

<!-- file: tests/runner/fixtures/desk/src/quote_file.rs -->
```rust
//! The last quote of one SPX option, kept in a file that a reader never finds half written.

use std::io;

use worldports::{World, WorldExt, prelude::*};
use worldports_host::Host;

use crate::points;

/// A quote in a file.
#[derive(Debug)]
pub struct QuoteFile<W: World = Host> {
    world: W,
}

impl<W: World> QuoteFile<W> {
    /// Returns the desk's quote file in `world`.
    pub fn new(world: W) -> Self {
        Self { world }
    }
    /// Replaces the quote: written beside the old one, then renamed over it.
    ///
    /// # Errors
    ///
    /// Returns the error of the write or of the rename. The old quote is still there.
    pub fn save(&self, quote: &str) -> io::Result<()> {
        self.world.at(points::STAGE).write("/desk/quote.new", quote)?;
        self.world.at(points::PUBLISH).rename("/desk/quote.new", "/desk/quote")
    }
    /// Returns the quote last saved.
    ///
    /// # Errors
    ///
    /// Returns the error of reading the file.
    pub fn last(&self) -> io::Result<String> {
        self.world.fs().read_to_string("/desk/quote")
    }
}
```

On `Host`, `w.at(site).write(..)` is `write(..)` and nothing more.

## One call fails

Declare the fault under `world.faults`, by the point's name:

<!-- diagram -->
```text
   world:
     faults:
       <point>:  { <what happens>, <which arrivals> }
```

| Key | Which arrivals at the point |
|---|---|
| none | every one |
| `nth: 2` | the second |
| `after: 2s` | those from two seconds after the start |
| `times: 3` | three of them |
| `path: /etc/desk/limits.txt` | those on that file |
| `of: feed` | those of the child process of that name. A `kill` or a `park` needs it; a `fail` may have it in a sweep |
| `optional: true` | as the others say, and the fault may also never happen |

The scenario in [The world](06-the-world.md#in-a-scenario) has one: `fs.read_to_string: { fail: EIO, path: .. }`.

Two rules keep a fault honest:

- **The error must be one the call can give.** `EBADF` on a sync means that the program closed the
  file too early. No correct program sees it, so it is refused, with a list of the errors that the
  call can give.
- **A fault that never fires fails the test.** The test was about that failure, and it did not
  happen. Write `optional: true` when it is allowed not to.

## Every call fails, one at a time

Writing a fault for each call is work, and the one you forget is the one that matters. A *fault
sweep* takes a table of sites. It runs the body once for each site and each error that the site's
call can give:

<!-- file: tests/runner/fixtures/desk/tests/sweeps.rs lines 12-20 -->
```rust
const DESK: &str = "world: { fs: { files: { /desk/quote: '4800' } } }";

/// What every reader must find: the old quote or the new one.
fn is_whole(w: &SimWorld) -> Result<(), String> {
    match QuoteFile::new(w.clone()).last() {
        Ok(quote) if quote == "4800" || quote == "4810" => Ok(()),
        other => Err(format!("the quote file holds {other:?}")),
    }
}
```

<!-- file: tests/runner/fixtures/desk/tests/sweeps.rs lines 36-46 -->
```rust
fn a_step_that_fails_leaves_a_whole_quote() {
    let report = faults(Scenario::from_yaml(DESK), points::TABLE)
        .run(|w| -> io::Result<()> {
            let saved = QuoteFile::new(w.clone()).save("4810");
            is_whole(w).map_err(io::Error::other)?;
            saved
        })
        .expect("every failure leaves a whole quote");
    // Every error the kernel may answer to the write or to the rename.
    expect(&report.covered).eq(33);
}
```

Two sites, 33 errors between them, 33 runs. After each one the old quote or the new one is in the
file. The report's `not_covered` lists any pair of a site and an error that the body never reached.

## A crash at every step

An error comes back to the program. A crash does not: the process is gone, and another one finds what
it left. A *crash sweep* runs the program, the *victim*, in a child process. It records the calls the
victim makes, and then runs it again once for each call, killed just before it. After each kill your
function, the *survivor*, looks at what is left.

<!-- diagram -->
```text
   record     victim ── write ── rename ── end              two calls: two places to die

   run 1      victim ─✗ write                               survivor: the old quote, whole
   run 2      victim ── write ─✗ rename                     survivor: the old quote, whole,
                                                                      and a new one beside it
```

<!-- file: tests/runner/fixtures/desk/tests/sweeps.rs lines 22-25 -->
```rust
#[verb]
fn save(w: SimWorld) -> bool {
    QuoteFile::new(w).save("4810").is_ok()
}
```

<!-- file: tests/runner/fixtures/desk/tests/sweeps.rs lines 28-33 -->
```rust
fn a_crash_at_any_step_leaves_a_whole_quote() {
    let report = crash_points(Scenario::from_yaml(DESK), save).run(|w, _| is_whole(w)).expect("every crash leaves a whole quote");
    // The run that records the steps, then one crash at each of the two.
    expect(&report.runs).eq(3);
    expect(&report.covered).eq(2);
}
```

`#[verb]` marks a function that a child process can run ([Processes](11-processes.md) says why).

Now a save that writes over the old quote in two calls:

<!-- file: tests/runner/fixtures/desk/tests/sweeps.rs lines 50-52 -->
```rust
fn save_in_place(w: SimWorld) -> bool {
    w.fs().write("/desk/quote", "48").is_ok() && w.fs().write("/desk/quote", "4810").is_ok()
}
```

The sweep finds the kill between the two, and gives the fault that does it again:

<!-- output: the crash sweep of `save_in_place`, part of what it printed, `tests/runner/fixtures/desk/captures/crash.txt` -->
```text
$ cargo nextest run -E 'test(=a_crash_while_writing_in_place_leaves_a_whole_quote)'
    the survivor after a kill at fs.write /desk/quote: the quote file holds Ok("48")
      reproduce with: world.faults: { fs.write: { kill: true, of: victim, thread: 0, nth: 2, optional: true } }
```

Paste the last line into a scenario's `world:` and you have a test for that one crash.

A crash sweep kills a process. The files it wrote are still there, because the kernel still has them.
A machine that loses power also loses what was never synced. `w.machine().crash()` is that crash:
each file goes back to what a sync made durable, shared memory is gone, and the machine has started
again. `w.machine().reboot()` is a clean restart, which writes the files back first. The test must
hold nothing of the machine at that moment, so run the code that dies in a child.

## What the sweeps covered

Each test writes down the sites it reached and the errors it met. `cargo cleantest coverage` adds them
up over the last run of the tests:

<!-- output: after `cargo nextest run`, `tests/runner/fixtures/desk/captures/coverage.txt` -->
```text
$ cargo cleantest coverage
library: desk
binaries: [desk/links, desk/machine, desk/processes, desk/race, desk/sweeps]
sites:
  declared: { count: 3, calls: 2, points: 1 }
  hit: { count: 3, of: 3, never: [] }
  armed: { count: 2, of: 2, never: [] }
pairs:
  reached: { count: 33, of: 33 }
  not reached: {}
```

| Line | Says |
|---|---|
| `declared` | how many sites the library has: calls, and points that are no call |
| `hit` | how many of them a test reached, and which none did |
| `armed` | how many calls failed in some test, and which never did |
| `pairs` | a pair is one call and one error it can give: how many pairs some test met, and which none did |

A name after `never:` in `armed` is an error path that no test has run.

## What a release build holds

The table of sites is for tests. A release build of your program alone,
`cargo build --release -p <package>`, has none of it. Cargo joins the features of everything that one
command builds, so do not ship a binary that was built beside the tests (`--all-targets`, or a whole
workspace with `--workspace`).

## Next

[Finding races](10-finding-races.md): failures that come from the order of threads.
