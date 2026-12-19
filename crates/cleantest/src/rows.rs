//! `table(f, rows)`: many rows of one check.

use std::panic::Location;

use cleantest_contract::Report;
use serde::de::DeserializeOwned;
use serde_yaml_ng::{Mapping, Value as Y};

use crate::{
    FailureKind,
    failure::{Subject, fail_test, render, render_full},
    kernel::require_kernel,
    ledger::note_check,
    support::{de, inline},
    value,
    value::{compare, of, yaml_text},
};

/// Runs `f` on each row's `given:` and compares what it returns with the row's `expect:` (or the
/// `given:` refusal with `build_error:`).
///
/// Every row runs; every differing row is reported, keyed `rows[i]` (0-based). A table with
/// no rows fails.
///
/// ```
/// use cleantest::table;
///
/// table(
///     |(bid, ask): (f64, f64)| ask - bid,
///     r"
///     - { given: [12.10, 12.15], expect: { $near: [0.05, 1e-9] } }
///     - { given: [12.00, 12.00], expect: 0.0 }
///     ",
/// );
/// ```
///
/// # Panics
///
/// When `rows` is not a YAML list of rows, a row does not load, or any row differs: the test
/// fails with the report.
#[track_caller]
pub fn table<G: DeserializeOwned, R: Report>(mut f: impl FnMut(G) -> R, rows: &str) {
    require_kernel();
    let at = Location::caller();
    let src = inline();
    let rows: Vec<Mapping> = serde_yaml_ng::from_str(rows).unwrap_or_else(|e| panic!("table: the rows do not parse: {e}"));
    if rows.is_empty() {
        fail_test(at, render(&src, &[(FailureKind::Unchecked, "table: no rows; an empty table checks nothing".into())]));
    }
    let mut fails = vec![];
    // Rows with at least one failure: a row may differ in several places.
    let mut differ = 0;
    for (i, row) in rows.iter().enumerate() {
        note_check();
        let before = fails.len();
        table_row(&mut f, i, row, &mut fails);
        differ += usize::from(fails.len() > before);
    }
    if !fails.is_empty() {
        let r = render_full(&src, &fails, None, Subject::Table).replacen("----\nfailed:", &format!("----\ntable: {differ} of {} rows differ\nfailed:", rows.len()), 1);
        fail_test(at, r);
    }
}

/// One row of a `table`: its failures, appended to `fails`.
pub(super) fn table_row<G: DeserializeOwned, R: Report>(f: &mut impl FnMut(G) -> R, i: usize, row: &Mapping, fails: &mut Vec<(FailureKind, String)>) {
    {
        if row.contains_key("variant") {
            fails.push((FailureKind::Load, format!("rows[{i}]: `variant:` is the enum matcher, not a row key; a row's label is `case:`")));
            return;
        }
        let at = match row.get("case").and_then(Y::as_str) {
            Some(v) => format!("rows[{i}] ({v})"),
            None => format!("rows[{i}]"),
        };
        let given = row.get("given").cloned().unwrap_or(Y::Null);
        match (de::<G>(given), row.get("build_error")) {
            (Ok(g), None) => {
                let Some(want) = row.get("expect") else {
                    fails.push((FailureKind::Load, format!("{at}: has neither `expect:` nor `build_error:`")));
                    return;
                };
                let mut d = vec![];
                if let Err(e) = value::check_operators(want, &format!("{at}.expect")) {
                    fails.push((FailureKind::Load, e.to_string()));
                    return;
                }
                compare(&format!("{at}.expect"), want, &of(&f(g)), &value::Ctx::EMPTY, &mut d);
                fails.extend(d.into_iter().map(|m| (FailureKind::Mismatch, m)));
            }
            (Ok(g), Some(w)) => {
                let given = yaml_text(row.get("given").unwrap_or(&Y::Null));
                fails.push((
                    FailureKind::NotRefused,
                    format!(
                        "{at}.build_error: expected a refusal containing {}, got given {given} accepted as {}",
                        yaml_text(w),
                        value::act(&of(&f(g)))
                    ),
                ));
            }
            (Err(e), Some(w)) => {
                let msg = e.to_string();
                if !w.as_str().is_some_and(|w| msg.contains(w)) {
                    fails.push((
                        FailureKind::Mismatch,
                        format!("{at}.build_error: expected a refusal containing {}, got the refusal `{msg}`", yaml_text(w)),
                    ));
                }
            }
            (Err(e), None) => fails.push((FailureKind::Load, format!("{at}.given: {e}"))),
        }
    }
}
