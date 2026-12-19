//! The load checks of the keys that check the world rather than the SUT: `expect_sites:` (each
//! a site of a linked `sites!` table, with its count) and `expect_declined:` (never a call
//! the host model would answer).

use cleantest_contract::__private;
use serde_yaml_ng::{Mapping, Value as Y};

use crate::error::Error;

/// `expect_sites:` is a map of library sites to their counts: `{ store.save: { hits: 1 } }`.
pub(crate) fn check_expect_sites(doc: &Mapping) -> Result<(), Error> {
    let Some(v) = doc.get("expect_sites") else { return Ok(()) };
    let Y::Mapping(m) = v else {
        return Err(Error::World(
            "expect_sites: a map of a library's sites to how often each is reached (`{ store.save: { hits: 1 } }`)".into(),
        ));
    };
    for (k, v) in m {
        let name = k.as_str().unwrap_or_default();
        let site = name.split_once('.').is_some_and(|(l, s)| !l.is_empty() && !s.is_empty()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
        if !site {
            return Err(Error::World(format!(
                "expect_sites: `{name}` is not a site; a site is `<library>.<site>` (`store.save`), as its `sites!` table names it"
            )));
        }
        let hits = v.as_mapping().filter(|m| m.len() == 1).and_then(|m| m.get("hits")).and_then(Y::as_u64);
        if hits.is_none() {
            return Err(Error::World(format!("expect_sites.{name}: `{{ hits: N }}`, how many times the site is reached")));
        }
        // A site of a `sites!` table this test binary links, checked as a fault's site is.
        __private::site_entry(&format!("expect_sites.{name}"), name)?;
    }
    Ok(())
}

/// Refuses an `expect_declined:` pattern that names a call the host model may answer
/// (`cleantest_contract::__private::is_answered_later`: a library lookup, an `ioctl` or `io_uring`
/// opcode, a read of a `/proc`, `/sys` or `/dev` path): a test may not depend on its being
/// declined. A pattern naming only a part takes the calls a test may take, so it passes.
///
/// # Errors
///
/// Returns [`Error::World`] naming the first such pattern.
pub(crate) fn check_refused_patterns(doc: &Mapping) -> Result<(), Error> {
    let Some(Y::Sequence(l)) = doc.get("expect_declined") else { return Ok(()) };
    fn texts(y: &Y, out: &mut Vec<String>) {
        match y {
            Y::String(s) => out.push(s.clone()),
            Y::Sequence(l) => l.iter().for_each(|y| texts(y, out)),
            Y::Mapping(m) => m.values().for_each(|y| texts(y, out)),
            _ => {}
        }
    }
    for (i, p) in l.iter().enumerate() {
        let part = p.get("part").and_then(Y::as_str).unwrap_or_default();
        let mut calls = vec![];
        if let Some(c) = p.get("call") {
            texts(c, &mut calls);
        }
        if calls.iter().any(|c| __private::is_answered_later(part, c)) {
            return Err(Error::World(format!("expect_declined[{i}]: this call {}", __private::ANSWERED_LATER)));
        }
    }
    Ok(())
}
