# Catalogues

`fail: EIO` is accepted on one call and refused on another. What decides is a *catalogue*: for each
call, the errors that the real one can give, and which of them a correct program meets. cleantest has
one for the calls of the world. A library that binds C functions of its own writes one for them. This
page is how. You do not need it to write tests.

<!-- diagram -->
```text
   man page                 row in the catalogue               a test
   munmap(2), ERRORS ─────► os.munmap: {                 ┌───► fail: ENOMEM    accepted
     EINVAL  bad address        environmental: [ENOMEM] ─┘
     ENOMEM  too many maps      misuse: [EINVAL] ────────────► fail: EINVAL    refused: only a wrong
                            }                                                  call can cause it
```

## A row

<!-- file: crates/cleantest-sim/src/catalogue/os/memory.rs lines 40-52 -->
```rust
    os.munmap: {
        sources: ["munmap.2"],
        environmental: [ENOMEM/1, ENOMEM/2],
        misuse: [EINVAL/1, EINVAL/2],
        excluded: {
            ENOMEM/3: "mmap's: RLIMIT_DATA is charged when a mapping is made, never when one is removed",
            ENOMEM/4: "mmap's: munmap answers EINVAL for a range past the address space",
        },
        rest: "mmap's: mmap.2 documents mmap and munmap together",
        beyond: {
            EPERM: { class: misuse, source: "observed on Linux 7.0: a range holding an mseal(2)ed page; man-pages 6.17 has no mseal page", what: "a sealed range" },
        },
    },
```

The rows of one file sit in a `cleantest_contract::catalogue! { .. }`. Its first two keys are for
the block: `gate:`, explained [below](#the-gate), and `rows: pub(crate) MEMORY`, the name of the
constant that the rows become.

| Key | Required | Value |
|---|---|---|
| `<part>.<method>:` | yes | the entry: the method's name, as a fault's point names it (`os.munmap`, `fs.sync_all`, `fs.file.read`) |
| `sources:` | yes | the man pages (`mmap.2`, `F_OFD_GETLK.2const`, `pthread_getattr_np.3`), `-` for a call with no page |
| `environmental: [..]` | yes, may be empty | conditions a correct program meets because of its environment |
| `misuse:` | no | conditions only a wrong call produces: a list `[EBADF/1, ..]`, or a map `{ EINVAL/1: "the page's words" }` |
| `excluded: { CODE: "why" }` | no | conditions that cannot reach this call, each with its reason; `{ what: "..", why: ".." }` keeps the page's words too |
| `rest: "why"` | no | excludes every condition the row does not name, for one reason |
| `beyond: { ERRNO: { class, source, what } }` | no | an error no installed page documents: `class: environmental` or `misuse`, where it comes from, what it means |
| `side_effect: { ERRNO: "what holds" }` | no | an error after which the call still had an effect (`close`'s `EIO`: the descriptor is gone) |
| `needs: { ERRNO: nonblocking \| waiting }` | no | an environmental errno a call meets only with some arguments (`flock`'s `EWOULDBLOCK` with `LOCK_NB`) |

`classify:` is the key `cargo xtask catalogue add <call>` writes every condition under; the
macro refuses it, so a row compiles only once each condition is classified.

## Conditions: `ERRNO/n`

The extraction splits a page's ERRORS list into **conditions**: an item with several tags
(`EAGAIN` or `EWOULDBLOCK`), or a body with several "Or," sentences, is several. Each is named
`ERRNO/n`, the n-th condition documenting that errno, counted across the row's `sources:` in
order. The snapshot shows them:

<!-- output: `cargo xtask catalogue`, some lines of one snapshot, `crates/cleantest-sim/catalogue/manpages/os.munmap.errors` -->
```text
# manpages-dev 6.17-1; sources: munmap.2
# calls: munmap.2: mmap munmap
# errno/condition<TAB>page<TAB>the page's text for that condition
EINVAL/1	munmap.2	We don't like addr , length , or offset (e.g., they are too large, or not aligned on a page boundary).
EINVAL/2	munmap.2	(since Linux 2.6.12) length was 0.
ENOMEM/1	munmap.2	No memory is available.
```

A bare `ERRNO` classifies all of that errno's conditions. It is **refused on a page that
documents several calls** (the `# calls:` line names more than one), where some conditions are
another call's: there each condition is named.

## Classifying a condition

- **environmental**: the machine did it. `ENOMEM` past `vm.max_map_count`, `EINTR` from a
  signal, `ENOLCK` from a lock table, `EACCES` from a file's mode, `EAGAIN` from a full
  resource. A test arms these with `fail:`, and the simulated machine produces them when its
  model says so.
- **misuse**: the caller did it. `EBADF`, `EFAULT`, an unaligned address, an unknown flag, a
  length of zero. A test never arms one; a fault naming one is refused at load.
- **excluded**: the condition cannot reach this call, with the reason. Another call's
  condition on a shared page ("mmap's"); a flag the method never passes ("mmap_anon passes no
  descriptor"); an older kernel's answer (the host rule: Linux 7.0 or later); a 32-bit
  architecture's.
- A **probe** (a call asked a question whose "no" is an errno: `fcntl(F_GETFD)`'s `EBADF`,
  "is this number open?") classifies that errno as environmental.
- A row for a std method (`fs.read_to_string`) takes the pages of the syscalls std makes, with
  `EINTR` excluded where std retries, and the flags std never passes excluded.

An errno is **armable** when at least one of its conditions is environmental. A load error
lists a row's armable errnos once each.

## Keeping the rows right

<!-- diagram -->
```text
 cargo xtask catalogue            writes crates/cleantest-sim/catalogue/manpages/<entry>.errors
                                  from each row's sources (installed pages, .so and links followed)
 cargo xtask catalogue --check    lane catalogue-regen: regenerates and diffs, so a page update
                                  that changes a condition fails until the snapshots are rewritten
 cargo xtask catalogue add munmap prints a skeleton row, every condition under `classify:`
 contract test catalogue::matches_man_pages
                                  per row: environmental, misuse, excluded and rest cover exactly
                                  the snapshot's conditions, each once; no bare ERRNO on a shared
                                  page; no `beyond:` errno that the pages document
```

## The gate

The rows are test data: they compile only through the gate the invocation names, a pair of
`macro_rules!` in your crate, never a `cfg` written into the expansion (it would read the
features of whatever crate the expansion lands in):

<!-- file: crates/cleantest-contract/src/macros.rs lines 11-24 -->
```rust
/// Keeps its tokens: this build has the test world (feature `sim`).
#[cfg(feature = "sim")]
#[doc(hidden)]
#[macro_export]
macro_rules! __sim {
    ($($t:tt)*) => { $($t)* };
}
/// Drops its tokens: a production build, without the test world.
#[cfg(not(feature = "sim"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __sim {
    ($($t:tt)*) => {};
}
```

A production build holds none of the rows.

## What a row does not hold

A row has no signature (there is no `fn:` key): the method's own is its `Call` marker's, written by
`calls!` beside the part. Nor is there a key for a vendor header as the source of a driver's errors:
name the header in `beyond:`.

## Next

[Contributing](22-contributing.md): to work on cleantest itself.
