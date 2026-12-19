//! The quote file with a crash at each of its steps, and with each step failing.

use std::io;

use cleantest::{
    prelude::*,
    sweep::{crash_points, faults},
};
use desk::{QuoteFile, points};
use worldports::prelude::*;

const DESK: &str = "world: { fs: { files: { /desk/quote: '4800' } } }";

/// What every reader must find: the old quote or the new one.
fn is_whole(w: &SimWorld) -> Result<(), String> {
    match QuoteFile::new(w.clone()).last() {
        Ok(quote) if quote == "4800" || quote == "4810" => Ok(()),
        other => Err(format!("the quote file holds {other:?}")),
    }
}

#[verb]
fn save(w: SimWorld) -> bool {
    QuoteFile::new(w).save("4810").is_ok()
}

#[test]
fn a_crash_at_any_step_leaves_a_whole_quote() {
    let report = crash_points(Scenario::from_yaml(DESK), save).run(|w, _| is_whole(w)).expect("every crash leaves a whole quote");
    // The run that records the steps, then one crash at each of the two.
    expect(&report.runs).eq(3);
    expect(&report.covered).eq(2);
}

#[test]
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

/// Writes the new quote over the old one, in two calls.
#[verb]
fn save_in_place(w: SimWorld) -> bool {
    w.fs().write("/desk/quote", "48").is_ok() && w.fs().write("/desk/quote", "4810").is_ok()
}

#[ignore = "fails on purpose: its report is shown in the guide"]
#[test]
fn a_crash_while_writing_in_place_leaves_a_whole_quote() {
    let swept = crash_points(Scenario::from_yaml(DESK), save_in_place).run(|w, _| is_whole(w));
    if let Err(failure) = swept {
        panic!("{failure}");
    }
}
