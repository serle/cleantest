//! The OS catalogue against its man-page snapshots.
//!
//! Each row's snapshot, `cleantest-sim/catalogue/manpages/<entry>.errors`, is the extraction
//! of its `sources:` from the installed pages (`cargo xtask catalogue`; lane `catalogue-regen`
//! checks the snapshots against the pages). Here, per row: its environmental, misuse and
//! excluded conditions (with `rest:`) are exactly the snapshot's conditions, each classified
//! once; a bare `ERRNO` is refused on a page documenting several calls; and no `beyond:` errno is
//! one the row classifies a page's condition of as this call's (environmental or misuse).
//!
//! The rows are read from the hidden table `__private::catalogue`, the one a world arms its faults
//! from: the check is of that data, which no public item exposes.

use std::{collections::BTreeMap, fs, io, path::PathBuf};

use cleantest_contract::__private::catalogue::{Class, Row, rows};

/// One snapshot: its sources, whether a source page documents several calls, and its conditions.
struct Snapshot {
    sources: Vec<String>,
    shared: Vec<String>,
    conds: Vec<(String, u32)>,
}

fn snapshot_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../crates/cleantest-sim/catalogue/manpages")
}

fn snapshot(entry: &str) -> io::Result<Snapshot> {
    let path = snapshot_dir().join(format!("{entry}.errors"));
    let text = fs::read_to_string(&path)?;
    let mut lines = text.lines();
    let head = lines.next().unwrap_or_default();
    let sources = head.split_once("sources: ").map(|(_, s)| s.split_whitespace().map(str::to_owned).collect()).unwrap_or_default();
    let calls = lines.next().unwrap_or_default().strip_prefix("# calls: ").unwrap_or_default();
    let shared = calls
        .split("; ")
        .filter_map(|p| p.split_once(": "))
        .filter(|(_, names)| names.split_whitespace().count() > 1)
        .map(|(page, names)| format!("{page} ({names})"))
        .collect();
    let conds = lines
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split('\t').next())
        .filter_map(|c| c.split_once('/'))
        .map(|(e, n)| (e.to_owned(), n.parse().expect("invariant: a snapshot's condition names its errno by number")))
        .collect();
    Ok(Snapshot { sources, shared, conds })
}

/// The problems of one row against its snapshot.
fn check(row: &Row) -> Vec<String> {
    let entry = row.entry();
    let snap = match snapshot(entry) {
        Ok(s) => s,
        Err(e) => {
            return vec![format!(
                "{entry}: no snapshot {} ({e}); run `cargo xtask catalogue`",
                snapshot_dir().join(format!("{entry}.errors")).display()
            )];
        }
    };
    let mut problems = vec![];
    let sources: Vec<String> = row.sources().iter().map(|s| (*s).to_owned()).collect();
    if sources != snap.sources {
        problems.push(format!("{entry}: sources {sources:?}, but the snapshot was extracted from {:?}", snap.sources));
    }
    let mut covered: BTreeMap<(String, u32), Vec<&str>> = BTreeMap::new();
    for c in row.conds() {
        let code = c.code();
        let (errno, nth) = code.split_once('/').map_or((code, None), |(e, n)| (e, n.parse::<u32>().ok()));
        if let Some(source) = c.beyond_source() {
            // A page's condition of the errno that this call meets (not excluded as another
            // call's) is the one to classify; `beyond:` is for an error no page gives this call.
            let documented = row
                .conds()
                .iter()
                .any(|d| d.beyond_source().is_none() && !matches!(d.class(), Class::Excluded(_)) && d.code().split('/').next() == Some(errno));
            if documented {
                problems.push(format!(
                    "{entry}: `beyond: {errno}` ({source}), but the row classifies a page's {errno} as this call's: classify that condition instead"
                ));
            }
            continue;
        }
        let matched: Vec<&(String, u32)> = snap.conds.iter().filter(|(e, n)| e == errno && nth.is_none_or(|k| k == *n)).collect();
        if matched.is_empty() {
            problems.push(format!("{entry}: `{code}` is no condition of its pages ({})", snap.sources.join(" ")));
        }
        if nth.is_none() && !snap.shared.is_empty() {
            problems.push(format!(
                "{entry}: bare `{errno}` on a page documenting several calls ({}): classify each condition, `{errno}/1` …",
                snap.shared.join(", ")
            ));
        }
        for m in matched {
            covered.entry(m.clone()).or_default().push(code);
        }
    }
    for (cond, by) in &covered {
        if by.len() > 1 {
            problems.push(format!("{entry}: `{}/{}` is classified {} times ({})", cond.0, cond.1, by.len(), by.join(", ")));
        }
    }
    if row.rest().is_none() {
        for (e, n) in snap.conds.iter().filter(|c| !covered.contains_key(*c)) {
            problems.push(format!("{entry}: `{e}/{n}` of its pages is unclassified (environmental, misuse, excluded, or `rest:`)"));
        }
    }
    problems
}

/// Every row's classification equals its pages' conditions.
#[test]
fn matches_man_pages() {
    let all: Vec<&Row> = rows().collect();
    assert!(all.len() > 40, "the catalogue has {} rows", all.len());
    let problems: Vec<String> = all.iter().flat_map(|r| check(r)).collect();
    let conds: usize = all.iter().map(|r| snapshot(r.entry()).map_or(0, |s| s.conds.len())).sum();
    let env = all.iter().flat_map(|r| r.conds()).filter(|c| c.class() == Class::Environmental).count();
    eprintln!("catalogue: {} rows, {conds} page conditions, {env} environmental classifications", all.len());
    assert!(problems.is_empty(), "{} problem(s):\n{}", problems.len(), problems.join("\n"));
}

/// Every snapshot belongs to a row: a stale one is refused.
#[test]
fn every_snapshot_has_a_row() {
    let entries: Vec<&str> = rows().map(Row::entry).collect();
    let stale: Vec<String> = fs::read_dir(snapshot_dir())
        .map(|d| d.filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect::<Vec<String>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|n: &String| n.strip_suffix(".errors").is_some_and(|e| !entries.contains(&e)))
        .collect();
    assert!(stale.is_empty(), "snapshots with no row: {stale:?}");
}
