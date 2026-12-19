# Overview

This page says what cleantest is for, why it is possible, and which parts it has. Each part has a page
of its own, which you can read when you need it.

## The problem

Picture a computation that reads from an NVMe drive, works on a GPU, and writes its result straight
into another machine's memory over RDMA. Its worst bugs are matters of timing: a completion comes
late, a machine dies halfway through a write, a memory key is used after a restart. The hardware does
not help to find them. A rack full of cards cannot be asked for a crash between two given writes.

cleantest was born out of programs like that one, and they explain why it has simulated cards, links
and machines. The method is not special to them. A program that saves a file and must not say "saved"
when the disk is full has the same problem, and the same answer.

## The idea

A program meets the outside world only through calls. If a test answers the calls, it decides
everything that the program sees.

<!-- diagram -->
```text
                        ┌──────────── what a test decides ─────────────┐
   your program ──────► │ the call        "write these 4 KiB"          │
                        │ its answer       done, or ENOSPC, or never   │  a limited set: try each
                        ├──────────────────────────────────────────────┤
                        │ when it comes    before or after the others  │  too many to try all:
                        └──────────────────────────────────────────────┘  try many, each from a seed
```

- **What can go wrong in a call** is known. Each call has a list of the errors it can give, so a test
  can fail each call in turn ([Faults](09-faults.md)).
- **The order of events** has no such list. cleantest draws many orders, each from a number, the
  *seed*, and brings back the one that failed ([Finding races](10-finding-races.md)).

This is not mocking. You do not write down which calls you expect. The simulated disk, network or card
keeps its state and answers as the real one would, and your test looks at the outcome.

## Who does what

Three repositories share the work:

<!-- diagram -->
```text
   your program ───────► devlib            how to talk to a device: typed calls to CUDA, ibverbs, …
        │                   │
        ▼                   ▼
      worldports                           what may be asked of a machine: the `World` trait
        ▲                   ▲
        │ answers           │ answers
      Host               SimWorld          cleantest: a machine that the test declares
      the real machine   in tests only
```

- **[worldports](https://github.com/serle/worldports)** is the line between a program and its machine.
  It has the `World` trait, whose parts are the clock, files, threads, sockets and the rest, and
  `Host`, which passes each call to the real machine. It knows nothing of tests.
- **[devlib](https://github.com/serle/devlib)** stands on that line for devices. Each vendor's library
  gets typed calls, which go through the world like every other call. It knows nothing of simulation.
- **cleantest** answers from the other side of the line. `SimWorld` is a world, and its simulated cards
  answer the same library functions that devlib calls. Only tests depend on it.

So your program, and devlib, run the same code in a test as in production.

## How far to trust it

- **The simulated cards are checked against real ones.** One suite of cases runs on both. Where they
  disagree, the simulation is corrected.
- **It shows whether a program is correct, not how fast it is.** Simulated time is not real time.
- **It finds bugs, and does not prove that there are none.** It tries many orders, not all.
- **It sees only what goes through the world.** A library that calls the system by itself goes past it:
  give it its bytes, its socket or its clock from the world if it lets you, or put it behind a trait of
  your own and test the real one separately.

## Two halves

<!-- diagram -->
```text
   ┌──────────────────────────── your test ─────────────────────────────┐
   │                                                                    │
   │   CHECKS                              WORLD                        │
   │   does the value equal what           what does the program find   │
   │   I expect? where does it differ?     around it?                   │
   │                                                                    │
   │   expect(&fills).len(2)               clock, files, threads,       │
   │   steps and values in YAML            processes, links, devices    │
   │                                                                    │
   └──────┬─────────────────────────────────────────┬───────────────────┘
          │ calls, and looks at                     │ answers every call of
          └──────────────► your program ◄───────────┘
```

You can use the first half alone.

## Checks

`expect(&value)` starts a chain. When a check fails, the report gives the path to what differs, and
not two long lines to compare by eye ([Checking values](02-checking-values.md)).

A test can be split into three parts: the data, the steps and the expectations. Each can be Rust or
YAML, and a *scenario* is a test that has some of it as YAML ([Scenarios](03-scenarios.md)). When the
steps are YAML too, one test function runs a folder of files ([Scripts](04-scripts.md)).

The type under test is called the *SUT*, system under test. `#[sut]` on its methods makes them steps,
and `#[derive(Report)]` lets a report show it ([Your own types](16-your-own-types.md)).

## The world

A program that calls `std::fs::write` can be tested only on a machine whose disk is full when you
want to see it deal with a full disk. So the program takes a value that stands for the machine, and
calls `w.fs().write(..)`:

<!-- diagram -->
```text
   struct QuoteFile<W: World = Host> { w: W }

   in production   QuoteFile<Host>        Host has no size and adds no call: the same machine code
   in a test       QuoteFile<SimWorld>    a machine in the test's memory, that the test declares
```

The test declares only what it is about. Anything else gets a plain answer: no such file, no such
library ([The world](06-the-world.md)).

## What a test can do with a world

<!-- diagram -->
```text
   ┌─ move time ───────────── w.clock().advance(2s)                       page 07
   ├─ make a call fail ────── faults: { fs.write: { fail: ENOSPC } }      page 09
   ├─ make every call fail ── faults(scenario, sites).run(..)             page 09
   ├─ order the threads ───── SimWorld::each_seed(200, |w| ..)            page 10
   ├─ kill a process ──────── w.child("feed").kill_at(HALF, 1)            page 11
   ├─ cut a cable ─────────── w.links().cut("feed0", "desk0")             page 12
   ├─ give it a GPU ───────── devices: [ gpu: { name: gpu0, .. } ]        page 13
   ├─ add a second machine ── Cluster::from_yaml(..).each_seed(|c| ..)    page 14
   └─ take a machine away ─── c.power_off("feed", PowerOff::default())    page 15
```

## Seeds

Threads, delays and losses are matters of chance on a real machine. Here every chance is drawn from
one number, the *seed*. A *sweep* runs a test under many seeds. Each is another order of events, and
the one that fails can be run again:

<!-- diagram -->
```text
   seed 1 ──► one order ──► passes
   seed 2 ──► another ────► passes
     …
   seed 9 ──► another ────► FAILS ──► seed 0x9, and a file with every choice
                                          └──► the same run again, whenever you want
```

## Words

| Word | Means | Page |
|---|---|---|
| check, matcher | a question about one value; a piece of YAML that says which values are right | [02](02-checking-values.md) |
| scenario | a test with data, steps or expectations in YAML | [03](03-scenarios.md) |
| SUT | the type under test | [04](04-scripts.md) |
| world | what the program finds around it: clock, files, threads, devices | [06](06-the-world.md) |
| `Host`, `SimWorld` | the real world, the simulated one | [06](06-the-world.md) |
| point, site | a place in a run that a test can name; one that a library named | [09](09-faults.md) |
| fault | what happens at a point: an error, a stop, a kill | [09](09-faults.md) |
| seed, sweep | the number every chance is drawn from; a test run under many | [10](10-finding-races.md) |
| schedule, replay | the choices of one run in a file; that run again | [10](10-finding-races.md) |
| child | another process that a test starts | [11](11-processes.md) |
| link | a cable or a switch between ports | [12](12-network-links.md) |
| fake, engine | a function that stands for one of a C library; the simulated card behind it | [13](13-devices.md) |
| cluster, machine, program | several simulated machines in one test; one of them, a world with a name; a process on it | [14](14-several-machines.md) |

## What you need

Linux 7.0 or later and Rust 1.100 or later. Your program depends on `worldports`, and cleantest is a
dev-dependency, so none of it is in a release.

## Next

[Your first test](01-first-test.md): from an empty project to a failure you can read.
