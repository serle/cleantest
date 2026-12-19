//! A third party's C library under the world's loader: libctquote, simulated by its own crate's
//! catalogue, fakes and block. The consumer's code (`Quotes`) runs unchanged over the real
//! library and over the fakes; the fixture's faults, parks and kills go through the point
//! engine; a function with no fake is a resolution failure naming it.

use std::{
    env,
    io::Read as _,
    process::{Command, Stdio},
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};

use cleantest_contract::{ChildOutcome, ChildState, SimWorld, isolated_test, verb};
use ctquote::quote::{self, Symbol as _};
use ctquote::{Admin, BUILT_LIBRARY, QuoteError, Quotes};
use worldports::{
    ExitStatus, LoadFlags, Loader as _, Signal, Threads as _, Timestamp, World, WorldExt as _,
    conformance::{LoaderProbe, loader_coherence},
};
use worldports_host::Host;

use crate::support::{expect, world_from};

/// A world serving libctquote from its fakes.
const SERVED: &str = "libraries: { libctquote.so.1: {} }";

/// SPX strikes, in cents.
const K4800: i64 = 480_000;
const K4850: i64 = 485_000;

/// What a consumer does: post two strikes and read a mid price.
fn quote_spx<W: World>(w: &W) -> Result<Option<i64>, QuoteError> {
    let q = Quotes::load(w)?;
    let mut book = q.book(c"SPX")?;
    book.post(K4800, 1_240, 1_260)?;
    book.post(K4850, 910, 930)?;
    book.mid(K4800)
}

/// The errno a failed call carries.
fn errno(e: &QuoteError) -> Option<i32> {
    match e {
        QuoteError::Call { source, .. } => source.raw_os_error(),
        _ => None,
    }
}

#[verb]
fn poster(w: SimWorld) -> i64 {
    quote_spx(&w).expect("the quotes").expect("a mid")
}

/// The consumer's code over the real library, which this crate's build made.
#[test]
#[cfg_attr(miri, ignore = "loads a real library")]
fn the_consumer_runs_over_the_real_library() {
    // SAFETY: `BUILT_LIBRARY` is the libctquote the fixture's build made.
    let q = unsafe { Quotes::load_from(&Host, BUILT_LIBRARY) }.expect("the real libctquote");
    expect(&q.version()).eq(3);
    let mut book = q.book(c"SPX").expect("a book");
    book.post(K4800, 1_240, 1_260).expect("a post");
    expect(&book.mid(K4800).ok().flatten()).eq(Some(1_250));
    expect(&book.mid(K4850).ok().flatten()).eq(None);
    expect(&errno(&book.post(K4850, 950, 930).expect_err("bid above ask"))).eq(Some(libc::EINVAL));
}

/// The same code over the fakes: the same answers, each call counted and journaled at its point.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn a_declared_library_is_served_by_its_fakes() {
    let w = world_from(SERVED, "served").expect("a world");
    expect(&quote_spx(&w).ok().flatten()).eq(Some(1_250));
    expect(&w.journal().lines().iter().filter(|l| l.starts_with("quote.cq_post → ok")).count()).eq(2);
    expect(&w.journal().lines().iter().any(|l| l.contains("loader") && l.contains("libctquote.so.1 (simulated)"))).eq(true);
}

/// The synthetic object answers the identity questions a real one does.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn a_fake_is_an_export_of_its_own_object() {
    let w = world_from("libraries: { libctquote.so.1: { version: 5 } }", "identity").expect("a world");
    // SAFETY: a test world's synthetic library runs no code when it is opened.
    let lib = unsafe { w.loader().open(c"libctquote.so.1", LoadFlags::standard()) }.expect("served");
    let at = w.loader().symbol(lib, c"cq_post").expect("an export");
    expect(&w.loader().object_at(at)).eq(Some(w.loader().object_of(lib)));
    expect(&w.loader().symbol_at(at).as_deref()).eq(Some(c"cq_post"));
    let file = format!("/usr/lib/{}-linux-gnu/libctquote.so.1.5", env::consts::ARCH);
    expect(&w.loader().mapped_file_at(at)).eq(Some(file.into()));
    expect(&w.loader().is_undefined_at(at)).eq(false);
    expect(&w.loader().symbol(lib, c"cq_frobnicate")).eq(None);
}

/// A synthetic library keeps the loader contract's coherence rules, opened or present at
/// start-up: it is found again by its soname, it is in the link map, its file is absolute, and
/// it is in the global scope only when present at start-up or opened `GLOBAL`.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn a_fake_keeps_the_loaders_coherence() {
    for (decl, flags, global) in [
        ("{}", LoadFlags::standard(), false),
        ("{}", LoadFlags::standard() | LoadFlags::GLOBAL, true),
        ("{ preloaded: true }", LoadFlags::standard(), true),
    ] {
        let w = world_from(&format!("libraries: {{ libctquote.so.1: {decl} }}"), "coherence").expect("a world");
        let l = w.loader();
        expect(&l.in_process(c"libctquote.so.1").is_some()).eq(decl.contains("preloaded"));
        expect(&l.link_map().len()).eq(if decl.contains("preloaded") { 2 } else { 1 });
        // SAFETY: a test world's synthetic library runs no code when it is opened.
        let library = unsafe { l.open(c"libctquote.so.1", flags) }.expect("served");
        let probe = LoaderProbe {
            library,
            defined: c"cq_post",
            version: None,
            soname: Some(c"libctquote.so.1"),
        };
        if let Err(e) = loader_coherence(l, Some(probe)) {
            panic!("{decl} opened {flags:?}: {e}");
        }
        // Rule 8: another world's token is declined, once each by `symbol`, `versioned_symbol`,
        // `object_of` and `file_of`.
        expect(&w.take_declined().len()).eq(4);
        expect(&l.link_map().len()).eq(2);
        expect(&l.global_symbol(c"cq_post").is_some()).eq(global);
    }
}

/// `fail:` on an entry answers by its row's convention: the code itself for `cq_post`, NULL and
/// `errno` for `cq_open`.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn an_armed_fail_answers_by_the_rows_convention() {
    let w = world_from(&format!("{SERVED}\nfaults: {{ quote.cq_post: {{ fail: EAGAIN, nth: 2 }} }}"), "post_fails").expect("a world");
    let q = Quotes::load(&w).expect("served");
    let mut book = q.book(c"SPX").expect("a book");
    book.post(K4800, 1_240, 1_260).expect("the first post");
    expect(&errno(&book.post(K4850, 910, 930).expect_err("the second post fails"))).eq(Some(libc::EAGAIN));
    expect(&book.len()).eq(1);
    drop(book);
    drop(w);
    let w = world_from(&format!("{SERVED}\nfaults: {{ quote.cq_open: {{ fail: ENOMEM }} }}"), "open_fails").expect("a world");
    let q = Quotes::load(&w).expect("served");
    expect(&q.book(c"SPX").err().as_ref().and_then(errno)).eq(Some(libc::ENOMEM));
}

/// A fake's own failure reaches the caller by the entry's convention: `cq_open`'s `ENOMEM` in
/// `errno`, written after the fake's body returned.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn a_fakes_own_failure_is_in_the_rows_code_word() {
    let w = world_from(SERVED, "heap_full").expect("a world");
    let q = Quotes::load(&w).expect("served");
    let open: Vec<_> = (0..ctquote::sim::quote::HEAP_BOOKS).map(|_| q.book(c"SPX").expect("a book")).collect();
    // SAFETY: `__errno_location` takes nothing and has no precondition.
    let at = unsafe { libc::__errno_location() };
    // SAFETY: it answers this thread's `errno`, valid for a write for the thread's life.
    unsafe { at.write(0) };
    expect(&q.book(c"SPX").err().as_ref().and_then(errno)).eq(Some(libc::ENOMEM));
    drop(open);
    expect(&w.journal().lines().iter().any(|l| l.starts_with("quote.cq_open → ENOMEM"))).eq(true);
}

/// A fault takes only a code its entry's row lists, and an entry that lists none cannot fail.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn a_fault_takes_only_the_rows_codes() {
    let e = world_from(&format!("{SERVED}\nfaults: {{ quote.cq_post: {{ fail: ENOENT }} }}"), "another_code")
        .map(drop)
        .expect_err("refused")
        .to_string();
    expect(&e).contains_substring("`ENOENT` is not a code of `quote.cq_post`; its row lists: EAGAIN, EINVAL");
    let e = world_from(&format!("{SERVED}\nfaults: {{ quote.cq_count: {{ fail: EAGAIN }} }}"), "never_armed")
        .map(drop)
        .expect_err("refused")
        .to_string();
    expect(&e).contains_substring("`quote.cq_count` cannot fail (its row lists no code)");
}

/// A child armed at an entry (`park_at`) parks there, before the fake runs.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_child_parks_at_a_library_entry() {
    let w = world_from(SERVED, "park_at_entry").expect("a world");
    let c = w.child("poster").park_at("quote.cq_post").spawn(poster);
    expect(&c.state()).eq(ChildState::Parked { point: "quote.cq_post".to_owned() });
    c.release();
    expect(&c.value().as_i64()).eq(Some(1_250));
}

/// `world.faults` parks a child at an entry, as at any point.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_declared_park_at_a_library_entry_holds_the_child() {
    let w = world_from(&format!("{SERVED}\nfaults: {{ quote.cq_mid: {{ park: true, of: poster }} }}"), "declared_park").expect("a world");
    let c = w.child("poster").spawn(poster);
    let deadline = Instant::now() + Duration::from_secs(30);
    while c.state() == ChildState::Running && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    expect(&c.state()).eq(ChildState::Parked { point: "quote.cq_mid".to_owned() });
    c.release();
    expect(&c.value().as_i64()).eq(Some(1_250));
}

/// A child armed with a kill at an entry dies there.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_child_is_killed_at_a_library_entry() {
    let w = world_from(&format!("{SERVED}\nfaults: {{ quote.cq_mid: {{ kill: true, of: poster }} }}"), "kill_at_entry").expect("a world");
    let c = w.child("poster").spawn(poster);
    expect(&c.wait()).eq(ChildOutcome::Signalled(Signal::KILL));
}

/// A function the simulated library has no fake of has no symbol: the consumer's resolution fails naming it.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn an_entry_with_no_fake_fails_naming_it() {
    let w = world_from(SERVED, "unfaked").expect("a world");
    let e = Admin::load(&w).err().expect("cq_reset has no fake");
    expect(&e.to_string()).eq("`Admin` binds `cq_reset`, and the libctquote loaded has no such symbol".to_owned());
    expect(&w.journal().lines().iter().any(|l| l.contains("symbol") && l.contains("cq_reset absent"))).eq(true);
}

/// `missing:` takes a symbol away; one that is no symbol of the file is refused.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn a_declared_missing_entry_has_no_symbol() {
    let w = world_from("libraries: { libctquote.so.1: { missing: [cq_mid] } }", "missing").expect("a world");
    expect(&Quotes::load(&w).err().map(|e| e.to_string())).eq(Some("`Quotes` binds `cq_mid`, and the libctquote loaded has no such symbol".to_owned()));
    drop(w);
    let e = world_from("libraries: { libctquote.so.1: { missing: [cq_frobnicate] } }", "missing_bad")
        .map(drop)
        .expect_err("refused")
        .to_string();
    expect(&e).contains_substring("world.libraries.libctquote.so.1.missing: `cq_frobnicate` is no symbol of `libctquote.so.1`");
}

/// The declared version is a key of the family's: it is read into the block's keys type, judged
/// by its check, and answered by its version fake.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn the_declared_version_reaches_the_fakes_and_the_check() {
    let w = world_from("libraries: { libctquote.so.1: { version: 2 } }", "old").expect("a world");
    expect(&matches!(Quotes::load(&w), Err(QuoteError::TooOld { found: 2 }))).eq(true);
    drop(w);
    let e = world_from("libraries: { libctquote.so.1: { version: three } }", "bad_version")
        .map(drop)
        .expect_err("refused")
        .to_string();
    expect(&e).contains_substring("world.libraries.libctquote.so.1: the keys of `libctquote.so.1` do not read into `ctquote::sim::QuoteKeys`: invalid type: string \"three\", expected i32");
    let e = world_from("libraries: { libctquote.so.1: { version: 0 } }", "refused_version")
        .map(drop)
        .expect_err("refused")
        .to_string();
    expect(&e).contains_substring("world.libraries.libctquote.so.1.version: libctquote has no version 0");
    let e = world_from("libraries: { libctquote.so.1: { depth: 2 } }", "unknown_key").map(drop).expect_err("refused").to_string();
    expect(&e).contains_substring("unknown field `depth`");
}

/// A library no linked crate simulates is refused when the world is built; `absent` and `fails:`
/// need none.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn a_library_no_linked_crate_simulates_is_refused() {
    let e = world_from("libraries: { libctfeed.so.1: {} }", "unprovided").map(drop).expect_err("refused").to_string();
    expect(&e).contains_substring(
        "world.libraries.libctfeed.so.1: libraries: no linked crate simulates `libctfeed.so.1`. A crate is linked only if the test names it: write `use <the crate> as _;` in the test file",
    );
    expect(&e).contains_substring("libctquote.so.1");
    let w = world_from(
        "libraries: { libctquote.so.1: absent, libctfeed.so.1: { fails: \"libctfeed.so.1: undefined symbol: cf_open\" } }",
        "absent",
    )
    .expect("a world");
    expect(&Quotes::load(&w).err().map(|e| e.to_string())).eq(Some("libctquote.so.1: cannot open shared object file: No such file or directory".to_owned()));
    // SAFETY: a test world's declared failure runs no code.
    let failed = unsafe { w.loader().open(c"libctfeed.so.1", LoadFlags::standard()) }.err().map(|e| e.to_string());
    expect(&failed).eq(Some("libctfeed.so.1: undefined symbol: cf_open".to_owned()));
}

/// A fake called on a thread that opened nothing answers from the one live world that simulates
/// its library.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn a_fake_on_another_thread_answers_from_the_one_live_world() {
    let w = world_from(SERVED, "other_thread").expect("a world");
    let q = Quotes::load(&w).expect("served");
    let posted = thread::scope(|s| {
        s.spawn(|| {
            let mut book = q.book(c"SPX")?;
            book.post(K4800, 1_240, 1_260)?;
            book.mid(K4800)
        })
        .join()
    });
    expect(&posted.ok().and_then(Result::ok).flatten()).eq(Some(1_250));
    expect(&w.journal().lines().iter().filter(|l| l.starts_with("quote.cq_post → ok")).count()).eq(1);
}

/// A fork of a world that simulates a library leaves the parent's world alone: the parent's next
/// fake call answers from its own world, and the child's from the child's.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_fake_answers_in_the_parent_and_in_the_child_after_a_fork() {
    let w = world_from(SERVED, "fork_binding").expect("a world");
    let child = w.fork_with(|cw| i32::from(quote_spx(&cw).ok().flatten() != Some(1_250)));
    expect(&child.value().as_i64()).eq(Some(0));
    expect(&quote_spx(&w).ok().flatten()).eq(Some(1_250));
}

/// A thread a forked child starts opened nothing, so its fake call answers from the child's
/// world, the one live world of that process.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_forked_childs_second_thread_answers_from_the_childs_world() {
    let w = world_from(SERVED, "fork_second_thread").expect("a world");
    let child = w.fork_with(|cw| {
        let answered = thread::spawn(move || quote_spx(&cw).ok().flatten()).join().ok().flatten();
        i32::from(answered != Some(1_250))
    });
    expect(&child.value().as_i64()).eq(Some(0));
}

/// A fake reached after its world ended, while a handle on the world is still held (a table
/// kept past the test's end): the call is declined, and answers the first of its entry's codes.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn a_fake_after_its_world_ended_is_declined() {
    let w = world_from(SERVED, "after_end").expect("a world");
    let kept = w.clone();
    let q = Quotes::load(&w).expect("served");
    drop(w);
    expect(&q.book(c"SPX").err().as_ref().and_then(errno)).eq(Some(libc::ENOMEM));
    drop(kept);
}

/// A fake reached when no world that simulates its library is left finds none: C has no way to
/// carry on, so the process ends, naming the entry and the file. Run in a second process.
#[test]
#[ignore = "run by `a_fake_with_no_live_world_ends_the_process`"]
fn calls_a_fake_with_no_live_world() {
    let w = world_from(SERVED, "no_world").expect("a world");
    let q = Quotes::load(&w).expect("served");
    drop(w);
    let _ = q.book(c"SPX");
}

#[test]
#[cfg_attr(miri, ignore = "starts a second process")]
fn a_fake_with_no_live_world_ends_the_process() {
    let mut child = Command::new(env::current_exe().expect("this test binary"))
        .args(["world::libraries::calls_a_fake_with_no_live_world", "--exact", "--ignored", "--test-threads", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the second process");
    let mut err = String::new();
    child.stderr.take().expect("its stderr").read_to_string(&mut err).expect("its stderr");
    let status = child.wait().expect("its status");
    expect(&status.success()).eq(false);
    expect(&err).contains_substring("cleantest: `quote.cq_open` was called on thread");
    expect(&err).contains_substring("and no live world simulates `libctquote.so.1`");
}

/// An unannounced call belongs to the one world in which its thread opened the library. With two
/// such worlds live it belongs to neither: each records the failure, and the call answers the
/// first of its codes. The first world ended, the second answers.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn one_thread_serves_one_world_of_fakes() {
    let first = world_from(SERVED, "first").expect("a world");
    let second = world_from(SERVED, "second").expect("a second world");
    let q = Quotes::load(&first).expect("served");
    // SAFETY: a test world's synthetic library runs no code when it is opened.
    let _ = unsafe { second.loader().open(c"libctquote.so.1", LoadFlags::standard()) }.expect("served");
    // This thread has now opened the library in both worlds: `cq_open` is declined with its
    // first code.
    expect(&q.book(c"SPX").err().as_ref().and_then(errno)).eq(Some(libc::ENOMEM));
    for w in [&first, &second] {
        let declined = w.take_declined();
        expect(&declined.len()).eq(1);
        expect(&declined[0].to_string()).contains_substring("`quote.cq_open` was called with no announcement while 2 worlds simulate `libctquote.so.1`");
    }
    drop(first);
    expect(&quote_spx(&second).ok().flatten()).eq(Some(1_250));
}

/// An unannounced call on a thread a world started is that world's, also when the thread opened
/// the library in two: where it runs says whose it is.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn an_unannounced_call_is_its_threads_worlds() {
    let first = world_from(SERVED, "at_first").expect("a world");
    let second = world_from(SERVED, "at_second").expect("a second world");
    for w in [&first, &second] {
        let theirs = w.clone();
        let mut t = w.threads().spawn("quoter", move || quote_spx(&theirs).ok().flatten()).expect("a thread");
        let quoted = w.threads().join_by(&mut t, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
        expect(&quoted).eq(Some(1_250));
    }
}

/// A closure given to `e.state` makes no call of `e.state`: the state is behind one lock, and
/// the second call says so instead of waiting on the first.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn a_closure_of_state_makes_no_call_of_state() {
    let w = world_from(SERVED, "nested_state").expect("a world");
    let e = w.provider("libctquote.so.1").expect("simulated");
    let nested = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| e.state(|outer: &mut u32| *outer + e.state(|inner: &mut u32| *inner))));
    let why = nested.expect_err("refused").downcast::<String>().map(|s| *s).unwrap_or_default();
    expect(&why).contains_substring("`e.state` inside a closure given to `e.state`");
    // The lock is free again: the next call runs.
    expect(&e.state(|n: &mut u32| {
        *n += 1;
        *n
    }))
    .eq(1);
}

/// At its end a world records the library entries it reached, and the pairs (entry, code) it
/// reached, whether a fault fired or the fake failed on its own; the linked tables of calls are
/// written beside, for `cargo cleantest coverage`.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn a_world_records_the_library_entries_and_pairs_it_reached() {
    let slug = {
        let w = world_from(&format!("{SERVED}\nfaults: {{ quote.cq_open: {{ fail: ENOMEM, nth: 2 }} }}"), "coverage").expect("a world");
        let q = Quotes::load(&w).expect("served");
        let mut book = q.book(c"SPX").expect("a book");
        expect(&q.book(c"NDX").err().as_ref().and_then(errno)).eq(Some(libc::ENOMEM));
        // The fake's own failure: a ninth strike in a book of eight.
        let refused = (0..9).map(|i| book.post(K4800 + i * 500, 1_000, 1_010)).filter_map(Result::err).collect::<Vec<_>>();
        expect(&refused.iter().map(errno).collect::<Vec<_>>()).eq(vec![Some(libc::EAGAIN)]);
        drop(book);
        w.test_id().slug()
    };
    let dir = coverage_dir();
    let hits = std::fs::read_to_string(dir.join(format!("{slug}.hits"))).expect("the hits file");
    expect(&hits.starts_with("build ")).eq(true);
    let ours: Vec<&str> = hits.lines().filter(|l| l.contains("quote.")).collect();
    expect(&ours).eq(vec![
        "hit quote.cq_close",
        "hit quote.cq_open",
        "hit quote.cq_post",
        "hit quote.cq_version",
        "reached quote.cq_open ENOMEM",
        "reached quote.cq_post EAGAIN",
    ]);
    let tables = std::fs::read_to_string(dir.join("sites.tables")).expect("the tables file");
    let rows: Vec<&str> = tables.lines().filter(|l| l.starts_with("quote.")).collect();
    expect(&rows).eq(vec![
        "quote.cq_close driver",
        "quote.cq_count driver",
        "quote.cq_mid driver ENOENT EINVAL",
        "quote.cq_open driver ENOMEM EINVAL",
        "quote.cq_post driver EAGAIN EINVAL",
        "quote.cq_reset driver EINVAL",
        "quote.cq_version driver",
    ]);
    // The libraries of the conformance suites are no user's.
    expect(&tables.lines().filter(|l| l.starts_with("ctconform.") || l.starts_with("suite.")).count()).eq(0);
}

/// This binary's coverage directory: `<target>/cleantest/coverage/<package>/<binary>/`.
fn coverage_dir() -> std::path::PathBuf {
    let exe = env::current_exe().expect("the test binary");
    let target = exe.ancestors().find(|a| a.join("CACHEDIR.TAG").is_file()).expect("the target directory");
    target.join("cleantest/coverage").join(env!("CARGO_PKG_NAME")).join("contract")
}

/// A library entry reached only in a child counts as the test's: the child's journal lines reach
/// the test's journal under the child's name, and the record reads past it.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_library_entry_reached_only_in_a_child_is_recorded() {
    let slug = {
        let w = world_from(SERVED, "child_coverage").expect("a world");
        let c = w.child("poster").spawn(poster);
        expect(&c.value().as_i64()).eq(Some(1_250));
        w.test_id().slug()
    };
    let hits = std::fs::read_to_string(coverage_dir().join(format!("{slug}.hits"))).expect("the hits file");
    let ours: Vec<&str> = hits.lines().filter(|l| l.contains("quote.")).collect();
    expect(&ours).eq(vec!["hit quote.cq_close", "hit quote.cq_mid", "hit quote.cq_open", "hit quote.cq_post", "hit quote.cq_version"]);
}

/// The error word is written last: a refused `cq_open` answers null with the fault's code in
/// `errno`, after the world wrote its journal line, which itself makes system calls.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn the_error_word_is_written_last() {
    let w = world_from(&format!("{SERVED}\nfaults: {{ quote.cq_open: {{ fail: ENOMEM }} }}"), "errno_last").expect("a world");
    let q = Quotes::load(&w).expect("served");
    // SAFETY: `__errno_location` takes nothing and has no precondition.
    let at = unsafe { libc::__errno_location() };
    // SAFETY: it answers this thread's `errno`, valid for a write for the thread's life.
    unsafe { at.write(libc::EBADF) };
    let refused = q.book(c"SPX").err();
    expect(&refused.as_ref().and_then(errno)).eq(Some(libc::ENOMEM));
    expect(&w.journal().lines().iter().any(|l| l.starts_with("quote.cq_open → ENOMEM (world.faults)"))).eq(true);
}

/// A fake's state is the world's: made once for each world by `Default`, and dropped when the
/// world is.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn a_fakes_state_is_dropped_with_its_world() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROPPED: AtomicUsize = AtomicUsize::new(0);
    #[derive(Clone, Default)]
    struct Counted(u32);
    impl Drop for Counted {
        fn drop(&mut self) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }
    for round in 0..2 {
        let w = world_from(SERVED, &format!("state_dropped_{round}")).expect("a world");
        let e = w.provider("libctquote.so.1").expect("simulated");
        e.state(|c: &mut Counted| c.0 += 1);
        expect(&e.state(|c: &mut Counted| c.0)).eq(1);
        drop(w);
        expect(&DROPPED.load(Ordering::Relaxed)).eq(round + 1);
    }
}

/// The codes of two posts and how many strikes the book then holds, each call announced to the
/// world: what a library written on worldports does.
///
/// # Safety
///
/// `file` names a build of libctquote, or the name a world simulates it under.
unsafe fn two_announced_posts(w: &SimWorld, file: &core::ffi::CStr) -> (i32, i32, i32) {
    // SAFETY: the caller's `file` is libctquote, which runs no code when it is opened.
    let lib = unsafe { w.loader().open(file, LoadFlags::standard()) }.expect("libctquote");
    let symbol = |name| w.loader().symbol(lib, name).expect("a symbol of libctquote");
    // SAFETY: the symbol is the function `ctquote.h` declares as `cq_open`.
    let open = unsafe { quote::cq_open::from_addr(symbol(c"cq_open")) };
    // SAFETY: the symbol is the function `ctquote.h` declares as `cq_post`.
    let post = unsafe { quote::cq_post::from_addr(symbol(c"cq_post")) };
    // SAFETY: the symbol is the function `ctquote.h` declares as `cq_count`.
    let count = unsafe { quote::cq_count::from_addr(symbol(c"cq_count")) };
    // SAFETY: the symbol is the function `ctquote.h` declares as `cq_close`.
    let close = unsafe { quote::cq_close::from_addr(symbol(c"cq_close")) };
    // SAFETY: a NUL-terminated name, as `cq_open` asks.
    let book = w.call::<quote::Open>(()).run(|| unsafe { open(c"SPX".as_ptr()) });
    assert!(!book.is_null(), "cq_open");
    // SAFETY: `book` is the live book `cq_open` answered.
    let first = w.call::<quote::Post>(()).run(|| unsafe { post(book, K4800, 1_240, 1_260) });
    // SAFETY: `book` is the live book `cq_open` answered.
    let second = w.call::<quote::Post>(()).run(|| unsafe { post(book, K4850, 910, 930) });
    // SAFETY: `book` is the live book `cq_open` answered.
    let held = w.call::<quote::Count>(()).run(|| unsafe { count(book) });
    // SAFETY: `book` is the live book `cq_open` answered, closed here once.
    w.call::<quote::Close>(()).run(|| unsafe { close(book) });
    (first, second, held)
}

/// One fault file fires on the simulated library and on the real one, built from C: the second
/// post is refused with the file's code, and the book holds the first strike alone.
#[test]
#[cfg_attr(miri, ignore = "loads a real library")]
fn one_fault_file_fires_on_the_fake_and_on_the_real_library() {
    let faults = include_str!("faults/second_post_fails.yaml");
    let real = BUILT_LIBRARY.to_str().expect("a path");
    let simulated = world_from(&format!("{SERVED}\n{faults}"), "fault_on_the_fake").expect("a world");
    let over_c = world_from(&format!("libraries: {{ \"{real}\": {{ backend: real }} }}\n{faults}"), "fault_on_the_real_library").expect("a world");
    // SAFETY: the name the world simulates libctquote under.
    let on_fake = unsafe { two_announced_posts(&simulated, c"libctquote.so.1") };
    // SAFETY: the build of libctquote this crate made from its C source.
    let on_real = unsafe { two_announced_posts(&over_c, BUILT_LIBRARY) };
    expect(&on_fake).eq((0, libc::EAGAIN, 1));
    expect(&on_real).eq((0, libc::EAGAIN, 1));
    for w in [&simulated, &over_c] {
        expect(&w.journal().lines().iter().filter(|l| l.starts_with("quote.cq_post → EAGAIN (world.faults)")).count()).eq(1);
        // The report of the armed fault: both posts reached its point, and the second fired it.
        expect(&w.armed_faults()).eq(vec!["world.faults.quote.cq_post: reached 2 time(s), fired 1".to_owned()]);
    }
}

/// A copy of the world forked while another thread opens a library: the child has it whole or not
/// at all, calls through what it has, and opens it again.
#[test]
#[cfg_attr(miri, ignore = "forks")]
fn a_library_another_thread_opens_at_a_fork_is_whole_in_the_child() {
    let mut had = [false; 2];
    for round in 0..40 {
        let w = world_from(SERVED, &format!("libraries-fork-{round}")).expect("world");
        let opened = OnceLock::new();
        let ended = thread::scope(|s| {
            s.spawn(|| opened.set(Quotes::load(&w).expect("the quotes")).is_ok());
            if round % 2 == 0 {
                while opened.get().is_none() {
                    thread::yield_now();
                }
            }
            w.fork_copy(&mut || {
                let before = opened.get();
                let called = before.is_none_or(|q| q.version() == 3);
                let again = quote_spx(&w).is_ok_and(|mid| mid.is_some());
                i32::from(before.is_some()) + if called && again { 0 } else { 2 }
            })
            .expect("forked")
        });
        match ended {
            ExitStatus::Exited(n @ 0..=1) => had[usize::from(n == 1)] = true,
            other => panic!("round {round}: the child ended with {other:?}"),
        }
    }
    assert!(had[1], "no child had the library");
}
