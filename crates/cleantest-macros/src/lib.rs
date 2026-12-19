//! The proc macros of cleantest: `#[derive(Report)]`, `#[derive(PodFields)]`, `#[sut]` with its
//! `#[verb]`, and `invariants!`, re-exported by `cleantest-contract` (feature `derive`); and the
//! runner's `#[each_file]`, `#[sim_test]` and `#[isolated_test]`, re-exported by `cleantest`.
//!
//! No YAML parser: every scenario is read at run time, by the runner. Generated code names
//! everything by absolute path: the traits crate (`::cleantest_contract`, or
//! `::cleantest::__traits` for each macro's twin entry, the one `cleantest` re-exports under the
//! macro's own name; a crate that renames `cleantest-contract` writes
//! `extern crate <rename> as cleantest_contract;` at its root), serde through the traits crate
//! (`<traits>::__private::serde`, so a SUT needs no serde of its own) but for
//! `#[report(serde)]`'s bound, and `::core::…`, `::std::…`.

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest builds on Linux only");

mod catalogue;
mod composite;
mod each_file;
mod errors;
mod fake;
mod front;
mod inline;
mod invariants;
mod isolated_test;
mod library_fakes;
mod paths;
mod pod;
mod report;
mod sig;
mod sim_test;
mod sut;
mod typestate;
mod verb;

#[cfg(test)]
mod tests;

use proc_macro::TokenStream;

use crate::paths::{Via, via};

/// Writes a macro's two entries, one doc for both: the first names the traits through
/// `cleantest-contract` and is the one that crate re-exports; the second names them through
/// `cleantest`, which re-exports it under the first's name.
macro_rules! twin {
    ($(#[doc = $doc:expr])* entries #[$kind:meta] $name:ident, #[$twin_kind:meta] $twin:ident, ($($arg:ident),*) => $expand:path) => {
        $(#[doc = $doc])*
        #[$kind]
        pub fn $name($($arg: TokenStream),*) -> TokenStream {
            via(Via::Contract, || $expand($($arg),*))
        }
        $(#[doc = $doc])*
        #[$twin_kind]
        pub fn $twin($($arg: TokenStream),*) -> TokenStream {
            via(Via::Cleantest, || $expand($($arg),*))
        }
    };
}

twin! {
    /// Writes a type's `Invariants` table from its check functions, each named after its
    /// function's identifier (the last segment of its path).
    ///
    /// `invariants!(Bank: range_is_ordered, checks::ordered)`; for a generic type, the impl's
    /// parameters first: `invariants!(impl<W: World, const N: usize> Pool<W, N>: bounded)`. Each
    /// type parameter is made `'static` (a table is `'static`), so the author writes only the bounds
    /// the checks need. Two checks of one name are an error at the second.
    entries #[proc_macro] invariants,
    #[proc_macro] __invariants_via_cleantest,
    (input) => invariants::expand
}

twin! {
    /// Writes `Report` for a struct or an enum.
    ///
    /// A struct reports as a map of its fields, a newtype as its field, a tuple struct as a list, a
    /// unit struct as its name (`Gone`), an enum's unit variant as its name (`Full`) and a data
    /// variant as a one-key map
    /// (`{ OutOfRange: { … } }`). Keys: `#[report(serde)]` (write through the type's `Serialize`),
    /// `#[report(crate = path)]`; on a field, `#[report(skip)]`.
    entries #[proc_macro_derive(Report, attributes(report))] derive_report,
    #[proc_macro_derive(ReportViaCleantest, attributes(report))] derive_report_via_cleantest,
    (input) => report::expand
}

twin! {
    /// Writes `PodFields::POD_LAYOUT` and a `Report` that reads the value's bytes through it.
    ///
    /// It goes on a `#[repr(C)]` struct or a `#[repr(u8/u16/u32)]` fieldless enum. A field whose
    /// name starts with `_` is reserved: it must be zero and is never named in a scenario.
    entries #[proc_macro_derive(PodFields, attributes(report))] derive_pod_fields,
    #[proc_macro_derive(PodFieldsViaCleantest, attributes(report))] derive_pod_fields_via_cleantest,
    (input) => pod::expand
}

twin! {
    /// Makes a type scriptable: each method of its `impl` block marked `#[verb]` is a step.
    ///
    /// Every other method is left as written. On a struct whose fields are SUTs, it writes a
    /// composite: steps are `part.verb`. On a typestate's struct, `#[sut(states = [..])]` writes the
    /// machine, and `#[sut(state)]` marks each impl block that joins it. What it writes is compiled
    /// in a test build only (`cleantest-contract`' feature `sim`): a production build keeps the item,
    /// its marks removed.
    ///
    /// A verb of no argument is a bare entry (`- pop`); of one, `- push: 3`; of two or more, a map
    /// of its argument names (`- read: { sensor: t1, celsius: 21.5 }`). Its return value is the
    /// step's `out:`: `()` has no output, `Result<T, E>` is `T` or the refusal `E`, any other type
    /// is the output. Every verb that returns `Result` names one `E`. A marked method that cannot be
    /// a step is a compile error at the method, saying why. Methods named `emitted`, `skip` and
    /// `describe` with `Sut`'s signatures are the trait's hooks, never verbs. When the type
    /// implements `Invariants`, its table is the one `invariants:` names.
    ///
    /// Keys on an impl block (`#[sut(key = value, ..)]`), every one optional:
    ///
    /// | key | value | default | meaning |
    /// |---|---|---|---|
    /// | `crate` | path | the crate `#[sut]` was imported from | the traits crate the expansion names |
    /// | `step` | identifier | `<Type>Step` | the step enum's name |
    /// | `capabilities` | expression | none | the `Capability` set the type declares |
    /// | `matchers` | `[value, ..]` | none | matchers a scenario of the type may name |
    /// | `labels` | `["label", ..]` | none | coverage labels the type emits (`cover:`, `never:`) |
    /// | `seed` | field | none | the field a generated scenario's seed is written to |
    /// | `world` | field | found by `#[derive(Report)]` | the field holding the world, for a hand-written `Report` |
    /// | `state` | flag, first | not a state's block | marks an impl block that joins a typestate's machine |
    /// | `part` | integer, after `state` | 0 | numbers the second and later blocks of one pattern |
    ///
    /// On a struct of SUT fields (a composite): `crate`, `step`, `capabilities`, `matchers` and
    /// `labels`. On a typestate's struct: `states = [..]` or `states(S = [..], ..)` (required: the
    /// state values), `kinds(K = [..])` (the kinds of each other parameter a scenario scripts),
    /// `rename(Value = Name)`, `awaited` (its verbs are `async`), `any = Name` (the machine's name,
    /// `AnyX` by default), `world = field` and `crate`. An unknown key, a key cleantest keeps and does not read
    /// (`normalise`) and a key in the wrong place are errors at the key, all reported together.
    entries #[proc_macro_attribute] sut,
    #[proc_macro_attribute] __sut_via_cleantest,
    (attr, item) => front::expand
}

/// Writes what `#[sut]` writes in a test build: called by `__scripted!` under `sim`.
#[doc(hidden)]
#[proc_macro]
pub fn __sut_expand(input: TokenStream) -> TokenStream {
    front::expand_body(input)
}

twin! {
    /// Marks a method of a `#[sut]` or `#[sut(state)]` impl block as a step.
    ///
    /// Inside such a block, `#[sut]` reads the mark. Anywhere else, or written under another name,
    /// it is an error at the item.
    entries #[proc_macro_attribute] verb,
    #[proc_macro_attribute] __verb_via_cleantest,
    (attr, item) => verb::expand
}

/// Writes a catalogue: one `key: value` row per call, each documented error condition classified
/// as environmental (a test may arm it), misuse (a bug in the caller) or excluded (with a reason).
///
/// `catalogue! { gate: crate::__sim, rows: pub(crate) FILES, fs.sync_all: { environmental: [EIO, ENOSPC] } }`
/// writes `FILES`, a slice of rows, through the gate: a production build compiles none of it.
///
/// `gate:` (a path) and `rows:` (a visibility and a name) come first and are required. Each row
/// is `<part>.<call>: { .. }`, one per call, with these keys:
///
/// | key | value | required | meaning |
/// |---|---|---|---|
/// | `sources` | `["page.2", ..]` | for an OS row | the manual pages the errors come from (`"-"` for none) |
/// | `environmental` | `[ERRNO, ..]` | yes (may be empty) | conditions a correct program can meet; a test may arm them |
/// | `misuse` | `[ERRNO, ..]` or `{ ERRNO: "words" }` | no | conditions only a caller's bug causes |
/// | `excluded` | `{ ERRNO: "why" }` or `{ ERRNO: { what: "words", why: "why" } }` | no | conditions the model leaves out, with the reason |
/// | `rest` | `"why"` | no | every condition not named is excluded, for this reason |
/// | `beyond` | `{ ERRNO: { class: environmental, source: "..", what: ".." } }` | no | errors no page of the call documents, with their source |
/// | `side_effect` | `{ ERRNO: "what" }` | no | an error whose call still had an effect |
/// | `needs` | `{ ERRNO: need }` | no | the arguments an environmental condition needs |
/// | `classify` | anything | never | the generator's list of unclassified conditions: an error until each is moved to a class |
///
/// `ERRNO/n` names the n-th condition of that errno on the page. A condition with no words of
/// its own takes them from the page snapshot (`catalogue/manpages/<call>.errors`). Every error
/// of meaning in the table is reported together.
#[proc_macro]
pub fn catalogue(input: TokenStream) -> TokenStream {
    catalogue::expand(input)
}

/// Says what a crate simulates: its library files, the calls its fakes answer, and its probes.
///
/// Each file has its keys, the files it needs, its fakes, its data exports and its
/// thread-locals. The block leaves one public item, a `static` of `Providers`, which the test
/// world finds by linking the crate.
///
/// ```text
/// library_fakes! {
///     name: PROVIDERS,
///     "libtoy.so.1": {
///         keys: ToyKeys, check: check_toy, needs: ["libtoybase.so.1"],
///         fakes: [toy_open, { symbol: toy_read, node: "TOY_1.2", default: true, function: toy_read_v2 }],
///         exports: { toy_version: { type: c_int, value: 3 } },
///         thread_locals: { toy_errno: { type: c_int, value: 0 } },
///     },
///     calls: [toy::CALLS],
///     probes: { toy: has_toy },
/// }
/// ```
///
/// `name:` comes first, then the files (each a string), then `calls:`, then `probes:`. Inside a
/// file the parts come in any order. `///` and `#[cfg(..)]` may stand before a file, a part of a
/// file and any row. The crate that writes a block depends on `cleantest-sim` by that name.
#[proc_macro]
pub fn library_fakes(input: TokenStream) -> TokenStream {
    match syn::parse::<library_fakes::Block>(input) {
        Ok(block) => block.expand().into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// Writes the C function a program calls from a function whose first parameter is the fake's
/// handle on the world, `e: &Provider<'_>`.
///
/// `#[fake(entry = toy::Open)] extern "C" fn toy_open(e: &Provider<'_>, flags: c_int) -> Result<c_int, NonZeroI32>`
/// becomes `extern "C" fn toy_open(flags: c_int) -> c_int`, whose body is the call's whole
/// sequence: the world is found, the call counted, a fault answered, and the body run with `e`.
/// A body that returns `Result` answers `Err(code)` by the entry's convention.
///
/// | key | value | meaning |
/// |---|---|---|
/// | `entry` | a type | the entry of `library_calls!` this function answers; required |
/// | `on` | a parameter's name | the handle the call is on, when the entry has one |
/// | `refused` | a function | run with the C parameters when the call is refused and the body does not run |
/// | `convention` | a function | makes the entry's convention from the handle, when it holds state |
#[proc_macro_attribute]
pub fn fake(args: TokenStream, item: TokenStream) -> TokenStream {
    fake::expand(args.into(), item.into()).unwrap_or_else(|e| e.to_compile_error()).into()
}

/// Runs an `async fn t(sim: Sim)` as a `#[test]` on cleantest's single-threaded executor `Sim`,
/// whose time is a `SimClock` the test moves (`sim.advance(d).await`).
///
/// `#[sim_test(at = "2026-12-04T15:59:00Z")]` starts the clock there; the default is
/// `t+0s`. Under `#[each_file]`, the function takes the scenario first:
/// `async fn t(s: Scenario<T>, sim: Sim)`.
#[proc_macro_attribute]
pub fn sim_test(attr: TokenStream, item: TokenStream) -> TokenStream {
    sim_test::expand(attr, item)
}

twin! {
    /// Runs a `fn t()` as a `#[test]` whose body runs in a process of its own.
    ///
    /// That process is a copy of one that never had another thread, so `w.fork_with(..)` and anything
    /// else that needs a process to itself holds there however many tests the harness runs beside it.
    ///
    /// The body runs in a worker of the fork server `cleantest` starts before `main`; when there is
    /// none (the binary does not link `cleantest`, or a constructor started a thread first), in this
    /// test binary re-executed to run the one test; under nextest, which gives each test a process,
    /// in place. Its output (standard output and standard error, one pipe, so in the order written)
    /// reaches libtest's capture line by line; a panic fails the test with its own text and location.
    /// `#[should_panic]`, `#[ignore]` and the other attributes of a test apply as written.
    ///
    /// Its cost is a fork of the server and a pipe per test (a program start when re-executed).
    entries #[proc_macro_attribute] isolated_test,
    #[proc_macro_attribute] __isolated_test_via_cleantest,
    (attr, item) => isolated_test::expand
}

/// Stamps one `#[test]` per `*.yaml` file of a directory, each calling the function it is on
/// with that file loaded: `#[each_file("tests/scenarios/watchlist")]` on
/// `fn watchlist(s: Scenario<T>)`.
///
/// Each test is named `watchlist::<file_stem>` and loads its file through the parameter's own
/// type (`<Scenario<T>>::__each_file`), so the expansion names no crate. A subdirectory is a
/// nested module (`watchlist::regressions::<stem>`), and may be missing or empty. Sidecars
/// (`*.expected.yaml`, `*.actual.yaml`) are never tests; a `*.yml` file is an error. Each
/// stamped test first checks that the directory still holds exactly the files it was built
/// with; when it does not, it touches its own source file, so the next `cargo test` rebuilds.
#[proc_macro_attribute]
pub fn each_file(attr: TokenStream, item: TokenStream) -> TokenStream {
    each_file::expand(attr, item)
}
