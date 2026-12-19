//! The failure report a failing test prints, and the line that reproduces it.

use std::{env, panic, panic::Location, thread};

use cleantest_contract::__private;

use super::build::{Build, UnknownBuild};
use crate::{
    FailureKind,
    support::{TestName, test_name},
    value,
};

/// Fails the test with `report`, naming the test's own line (`at`, the check's call site) as
/// the first line, where a `panic!` here would name cleantest's source. The report is the
/// unwind's payload (a `String`), so `#[should_panic(expected = …)]` and `catch_unwind` read it
/// as they read a panic's message; no panic hook runs.
///
/// In a sweep's steps it prints nothing: the sweep prints the payload, with the run's seed. On any
/// other thread of the run, whose payload is the steps' to take, it prints as elsewhere.
#[cold]
#[expect(clippy::print_stderr, reason = "the runner reports on the test's stderr, where libtest reports")]
pub(crate) fn fail_test(at: &Location<'_>, report: String) -> ! {
    if __private::sweep_prints() {
        panic::resume_unwind(Box::new(format!("failed at {}:{}:{}:\n{report}", at.file(), at.line(), at.column())));
    }
    let t = thread::current();
    eprintln!("thread '{}' failed at {}:{}:{}:\n{report}", t.name().unwrap_or("<unnamed>"), at.file(), at.line(), at.column());
    panic::resume_unwind(Box::new(report))
}

/// Renders the failure report of a scenario or a check.
pub(crate) fn render(source: &str, f: &[(FailureKind, String)]) -> String {
    render_with(source, f, None)
}

/// Renders the failure report with the SUT's state after the first failing step.
pub(crate) fn render_with(source: &str, f: &[(FailureKind, String)], state: Option<(usize, &str)>) -> String {
    render_full(source, f, state, Subject::Scenario)
}

/// What a report is about, which words a few of its classes use.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Subject {
    /// A scenario or a check.
    Scenario,
    /// A table of rows ([`crate::table`]).
    Table,
}

/// Renders the failure report: which test and source, the class, one line per
/// difference, the state after the first failing step when there is one, and the line that
/// reproduces it, last. In a run of a sweep that line is the sweep's `replay:`, and the report has
/// none of its own.
pub(crate) fn render_full(source: &str, f: &[(FailureKind, String)], state: Option<(usize, &str)>, subject: Subject) -> String {
    let class = |k: FailureKind| match k {
        FailureKind::Load => "the scenario did not load",
        FailureKind::Mismatch => "a value differs from its expectation",
        FailureKind::Refused => "a step was refused",
        FailureKind::NotRefused if subject == Subject::Table => "a row expected to be refused was accepted",
        FailureKind::NotRefused => "a step expected to be refused succeeded",
        FailureKind::Invariant => "an invariant broke",
        FailureKind::Unchecked => "the test never checked part of its scenario",
        FailureKind::Disagrees => "the SUT and a model disagree",
        FailureKind::Coverage => "a coverage requirement was not met",
    };
    let swept = __private::swept_test();
    let name = test_name();
    let who = match (&swept, &name) {
        (Some(n), _) | (None, TestName::Known(n)) => n.clone(),
        (None, TestName::OffThread(thread)) => format!("unknown test: checked on thread `{thread}`, not the test's own"),
    };
    let mut s = format!("---- {who} ({source}) ----\nfailed: {}", f.first().map_or("", |(k, _)| class(*k)));
    if f.len() > 1 {
        s.push_str(&format!(" (and {} more)", f.len() - 1));
    }
    s.push('\n');
    for (_, m) in f {
        s.push_str(&value::lay_out(m, 2));
        s.push('\n');
    }
    if let Some((i, st)) = state {
        s.push_str(&format!("--- sut after steps[{i}]\n"));
        for l in st.lines() {
            s.push_str(&format!("  {l}\n"));
        }
    }
    // A sweep reports its run's failure with the seed and the line that replays it, which this
    // command would not.
    if swept.is_some() {
        return s;
    }
    let (command, build) = reproduce(match &name {
        TestName::Known(n) => Some(n),
        TestName::OffThread(_) => None,
    });
    s.push_str(&format!("reproduce: {command}"));
    if let TestName::OffThread(_) = name {
        s.push_str(" (every test of the binary: the check ran off the test's thread, so its name is not known)");
    }
    if let Err(why) = build {
        s.push_str(&format!(" (with this run's --features, RUSTFLAGS, profile and target, which are not known here: {why})"));
    }
    s.push('\n');
    s
}

/// Returns the command that runs exactly this test, and no same-named test of another binary:
/// nextest's `binary_id(..)` filter under nextest, libtest's `--exact` otherwise, built with the
/// run's features, `--cfg` flags, profile and target so a test gated on any of them exists again.
/// Without a name (a check off the test's thread), the command runs the whole binary. When the
/// build is not known, the command has none of them, and the reason says why. When not even the
/// package is known, it names the test alone.
pub(crate) fn reproduce(name: Option<&str>) -> (String, Result<(), UnknownBuild>) {
    let package = package();
    let pkg = package.as_ref().map_or_else(String::new, |p| format!(" -p {p}"));
    if cfg!(miri) {
        // Miri's isolation forbids reading the binary's path; name the test only.
        let command = name.map_or_else(|| format!("cargo miri test{pkg}"), |name| format!("cargo miri test{pkg} -- --exact {name}"));
        return (command, Err(UnknownBuild::Isolated));
    }
    let (build, known) = match Build::of_this_binary() {
        Ok(b) => (b, Ok(())),
        Err(e) => (Build::default(), Err(e)),
    };
    let nextest = env::var_os("NEXTEST").is_some();
    let (env, features) = (build.env_prefix(), build.cargo_args(nextest));
    let (bin, is_lib) = binary();
    let exact = name.map_or_else(String::new, |n| format!(" -- --exact {n}"));
    let command = if nextest {
        let id = binary_id();
        match name {
            Some(name) => format!("{env}cargo nextest run{pkg}{features} -E 'binary_id({id}) & test(={name})'"),
            None => format!("{env}cargo nextest run{pkg}{features} -E 'binary_id({id})'"),
        }
    } else if package.is_none() {
        format!("{env}cargo test{features}{exact}")
    } else if is_lib {
        format!("{env}cargo test{pkg}{features} --lib{exact}")
    } else {
        format!("{env}cargo test{pkg}{features} --test {bin}{exact}")
    };
    (command, known)
}

/// The test binary's package: what cargo and nextest say it is, and for a binary run by itself the
/// directory cargo built it in.
fn package() -> Option<String> {
    env::var("CARGO_PKG_NAME").ok().filter(|p| !p.is_empty()).or_else(Build::package_by_place)
}

/// The test binary's name (`p0_expect` for `p0_expect-0123abcd`), and whether it is the
/// package's library unit tests (the package's own name, with `-` as `_`).
pub(crate) fn binary() -> (String, bool) {
    let pkg = package().unwrap_or_default();
    let exe = env::current_exe().ok();
    let stem = exe.as_ref().and_then(|e| e.file_stem()).and_then(|s| s.to_str()).unwrap_or("");
    let bin = stem.rsplit_once('-').map_or(stem, |(b, _)| b).to_owned();
    let is_lib = bin == pkg.replace('-', "_");
    (bin, is_lib)
}

/// The binary as nextest names it: `programs::guide_skip`, or `programs` for the library's
/// unit tests; nextest's own `NEXTEST_BINARY_ID` when it runs the test.
pub(crate) fn binary_id() -> String {
    let pkg = package().unwrap_or_default();
    let (bin, is_lib) = binary();
    env::var("NEXTEST_BINARY_ID").unwrap_or_else(|_| if is_lib { pkg } else { format!("{pkg}::{bin}") })
}
