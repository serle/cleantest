//! The two namespaces of a point: a part's entry (`fs.sync_all`) or a library's site
//! (`store.save`), found in the `sites!` tables the test binary links.

use std::{format, vec, vec::Vec};

use worldports::Sites;

use super::decl::LATER_PARTS;
use crate::{WorldError, catalogue, error::refused};

/// Returns whether `name` is a part's name: a part the world builds or keeps the name of. A
/// library's or a driver's name is never one of them, so a point's first segment says
/// which namespace it is in.
pub(crate) fn is_part_name(name: &str) -> bool {
    catalogue::PARTS.contains(&name) || LATER_PARTS.iter().any(|(p, _)| *p == name)
}

/// Returns why no table is linked: Miri cannot read a link section, and a build without the
/// `sites` feature links none.
fn no_tables(at: &str, point: &str) -> WorldError {
    let why = if cfg!(miri) {
        format!("`{point}` is a library's site, and under Miri no `sites!` table is linked: Miri cannot read a link section; mark this test `#[cfg_attr(miri, ignore = \"names a site\")]`")
    } else {
        format!("`{point}` is a library's site, and this test links no `sites!` table: the library declares its sites with `sites!`, and its test build links them")
    };
    refused(at, why)
}

/// Returns the catalogue entry the site `name` labels in the tables this test binary links, read
/// only where a fault or an `expect_sites:` key names the site.
///
/// Identical rows are one site (two versions of one library link the same table twice); a name that
/// labels two different calls is refused, naming both.
///
/// # Errors
///
/// Returns [`WorldError::Refused`] at `at` when no table is linked, no table names the site, a
/// library is named as a part, or the name labels two calls.
pub fn site_entry(at: &str, name: &str) -> Result<&'static str, WorldError> {
    let tables = Sites::linked();
    if tables.is_empty() {
        return Err(no_tables(at, name));
    }
    let mut entries: Vec<&'static str> = vec![];
    for (site, entry) in tables.iter().flat_map(Sites::rows) {
        let lib = site.split('.').next().unwrap_or(site);
        if is_part_name(lib) {
            return Err(refused(
                at,
                format!("a linked `sites!` table names the site `{site}` under `{lib}`, a part of the world; a library's sites are named under the library's own name (`store.save`)"),
            ));
        }
        if *site == name && !entries.contains(entry) {
            entries.push(entry);
        }
    }
    entries.sort_unstable();
    match entries.as_slice() {
        [e] => Ok(e),
        [] => {
            let mut known: Vec<&str> = vec![];
            for (s, _) in tables.iter().flat_map(Sites::rows) {
                if !known.contains(s) {
                    known.push(s);
                }
            }
            Err(refused(at, format!("`{name}` is no site of the `sites!` tables this test links; their sites: {}", known.join(", "))))
        }
        many => Err(refused(
            at,
            format!(
                "the site `{name}` labels {} in the `sites!` tables this test links: two libraries name a site alike, so it cannot say which call it means; rename one library's site",
                many.iter().map(|e| format!("`{e}`")).collect::<Vec<_>>().join(" and ")
            ),
        )),
    }
}
