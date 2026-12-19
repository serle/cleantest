//! The world's coverage record: at its end, a test world appends the sites its journal shows hit,
//! and the (site, environmental error) pairs its labelled calls returned, to its test's hits file,
//! and writes the site tables its binary links beside them, so `cargo cleantest coverage` can take
//! the union over a whole run without linking the library's tables itself.
//!
//! ```text
//! <target>/cleantest/coverage/<package>/<binary>/
//!   sites.tables        `build <id>`, then one line per linked site: `<site> <entry> <ERRNO>…`,
//!                       the environmental errnos of its call (a point's entry is `point`, with
//!                       none); and one per linked driver entry: `<driver>.<entry> driver
//!                       <CODE>…`, its row's environmental codes
//!   <test slug>.hits    `build <id>`, then `hit <site>` per site hit, `reached <site> <ERRNO>`
//!                       per pair reached
//! ```
//!
//! The directory is the package's and the binary's, so two packages' `tests/main.rs` keep apart.
//! `build <id>` names the test binary's build (its size and modification time): a reader counts
//! only the hits of the build that wrote the tables, so a test a later build no longer ran, or
//! ran filtered out, leaves no stale record in the count.
//!
//! A child's journal lines reach its parent's journal under the child's name (`poster.`,
//! `test.fork-0.`), so the participant's prefix is read off each line first: a site or entry a
//! child reached counts as the test's.
//!
//! A pair is reached when a labelled call's own journal line (the next line of its entry after the
//! site's) ends in an errno its catalogue row classifies as environmental: a fault armed on the
//! site, or the model's own answer. A driver entry is hit by its journal line, and a pair is
//! reached when the line ends in one of its row's environmental codes: a fault armed on the
//! entry (`→ EAGAIN (world.faults)`), or its fake's own failure (`→ 11 EAGAIN`).

use core::iter;
use std::{
    borrow::ToOwned,
    collections::{BTreeMap, BTreeSet, HashMap},
    env, eprintln, format,
    fs::{self, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
    process,
    rc::Rc,
    string::String,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::UNIX_EPOCH,
    vec::Vec,
};

use worldports::Sites;

use super::{Journal, TestId, dirs, provider};

use crate::catalogue::{self, Class};

/// The name of the tables file in a binary's coverage directory.
pub(crate) const TABLES: &str = "sites.tables";

/// The hits files this process has started: the first world of a test in a process replaces the
/// file a previous run left, and later worlds of the test append to it.
static STARTED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// The tables file was written by this process: every world of a binary links the same tables.
static TABLES_WRITTEN: AtomicBool = AtomicBool::new(false);

/// Writes the world's coverage record: its hits, and the linked tables. A write that fails is
/// reported on standard error, never failing the test, whose verdict is not about coverage.
#[expect(clippy::print_stderr, reason = "a coverage record not written is no test's failure, and the test's report is already closed")]
pub(crate) fn write(journal: &Journal, id: &TestId) {
    if cfg!(miri) {
        return;
    }
    let tables = Sites::linked();
    let mut seen = Seen::default();
    journal.each_event(|head, detail| seen.line(head, detail));
    let lines = seen.lines();
    let text = tables_text(tables) + &library_tables_text();
    if text.is_empty() && lines.is_empty() {
        return;
    }
    let exe = env::current_exe().unwrap_or_default();
    // A binary run directly has no package set: its whole name, cargo's hash included (which
    // differs per package), stands in for it.
    let package = env::var("CARGO_PKG_NAME").unwrap_or_else(|_| exe.file_name().map_or_else(|| "unknown".to_owned(), |n| n.to_string_lossy().into_owned()));
    let dir = dirs::kept_root().join("coverage").join(package).join(binary_name(&exe));
    if let Err(e) = record(&dir, &build_id(&exe), &id.slug(), &text, &lines) {
        eprintln!("cleantest: test {id}: the coverage record in {} was not written: {e}", dir.display());
    }
}

fn record(dir: &Path, build: &str, slug: &str, tables: &str, lines: &[String]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    if !tables.is_empty() && !TABLES_WRITTEN.swap(true, Ordering::AcqRel) {
        // Written beside, then renamed, so a reader never sees half a file.
        let tmp = dir.join(format!(".{TABLES}.{}", process::id()));
        fs::write(&tmp, format!("build {build}\n{tables}"))?;
        fs::rename(&tmp, dir.join(TABLES))?;
    }
    let path = dir.join(format!("{slug}.hits"));
    let mut started = STARTED.lock().unwrap_or_else(PoisonError::into_inner);
    if lines.is_empty() {
        // Until a world of the test hits something, a file there is a previous run's.
        return match (!started.contains(&path)).then(|| fs::remove_file(&path)) {
            Some(Err(e)) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let first = started.insert(path.clone());
    let mut text = lines.join("\n");
    text.push('\n');
    if first {
        // Beside and renamed, as the tables: a reader in the middle of the old file reads on in it.
        let tmp = dir.join(format!(".{slug}.hits.{}", process::id()));
        fs::write(&tmp, format!("build {build}\n{text}"))?;
        return fs::rename(&tmp, &path);
    }
    // In one write; a reader that sees a part of it finds no newline at the end.
    OpenOptions::new().append(true).open(&path)?.write_all(text.as_bytes())
}

/// Returns the id of `exe`'s build: its size and modification time, which every link changes.
pub(crate) fn build_id(exe: &Path) -> String {
    let meta = fs::metadata(exe).ok();
    let size = meta.as_ref().map_or(0, fs::Metadata::len);
    let at = meta.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
    format!("{size}-{}", at.as_nanos())
}

/// Returns the test binary's name without cargo's hash suffix (`runner-0a1b…` is `runner`).
pub(crate) fn binary_name(exe: &Path) -> String {
    let stem = exe.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    match stem.rsplit_once('-') {
        Some((name, hash)) if hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) => name.to_owned(),
        _ if stem.is_empty() => "unknown".to_owned(),
        _ => stem,
    }
}

/// Returns the environmental errnos of `entry`'s catalogue row, each once, in the row's order.
fn environmental(entry: &str) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for c in catalogue::row(entry).into_iter().flat_map(|r| r.conds.iter()) {
        if c.class == Class::Environmental && !out.contains(&c.errno_name()) {
            out.push(c.errno_name());
        }
    }
    out
}

/// Returns the tables file's text for `tables`: each distinct site once, sorted.
pub(crate) fn tables_text(tables: &[Sites]) -> String {
    let rows: BTreeMap<&str, &str> = tables.iter().flat_map(Sites::rows).map(|&(s, e)| (s, e)).collect();
    let mut text = String::new();
    for (site, entry) in rows {
        text.push_str(site);
        text.push(' ');
        text.push_str(entry);
        for errno in environmental(entry) {
            text.push(' ');
            text.push_str(errno);
        }
        text.push('\n');
    }
    text
}

/// Returns the tables file's lines for the entries of the user's linked tables of library calls: each
/// entry once, sorted, with the codes a fault may arm. The file's word for such a line is
/// `driver`, as the tools that read it know it.
pub(crate) fn library_tables_text() -> String {
    let rows: BTreeMap<&str, &'static [worldports::Code]> = provider::user_rows().map(|r| (r.entry(), r.codes())).collect();
    let mut text = String::new();
    for (entry, codes) in rows {
        text.push_str(entry);
        text.push_str(" driver");
        for (name, _) in codes {
            text.push(' ');
            text.push_str(name);
        }
        text.push('\n');
    }
    text
}

/// What the head of a journal's line (`poster.site.desk.save`) says, whatever its detail.
#[derive(Clone)]
enum Head {
    /// A child begins: its name is in the detail.
    Child,
    /// A labelled call: how long the participant's prefix is, and the site.
    Site(usize, Rc<str>),
    /// A library's entry.
    Library(&'static worldports::LibraryRow),
    Other,
}

/// A labelled call whose own line has not come yet.
struct Open {
    /// The call's own head: the participant's prefix, then the entry.
    head: String,
    site: Rc<str>,
    entry: String,
}

/// What a journal's lines, shown one after another, say was hit and reached.
#[derive(Default)]
struct Seen {
    hit: BTreeSet<Rc<str>>,
    reached: BTreeSet<(Rc<str>, &'static str)>,
    open: Vec<Open>,
    /// The children's prefixes (`poster.`), read off their spawn and fork lines.
    children: Vec<String>,
    /// What each head seen says: a journal repeats a few of them many thousand times. A new child
    /// empties it, as the split of a head depends on the children's names.
    heads: HashMap<String, Head>,
}

impl Seen {
    fn head(&mut self, head: &str) -> Head {
        if let Some(known) = self.heads.get(head) {
            return known.clone();
        }
        let says = if head.ends_with("process.spawned") || head.ends_with("process.forked") {
            Head::Child
        } else if let Some((who, site)) = site_of(head, &self.children) {
            Head::Site(who.len(), site.into())
        } else {
            library_row(head).map_or(Head::Other, Head::Library)
        };
        self.heads.insert(head.to_owned(), says.clone());
        says
    }
    /// One line: its head and its detail, without its time.
    fn line(&mut self, head: &str, detail: &str) {
        match self.head(head) {
            Head::Child => {
                if let Some(child) = child_of(head, detail) {
                    self.children.push(child);
                    self.heads.clear();
                }
            }
            Head::Site(who, site) => {
                if detail != "point" {
                    self.open.push(Open {
                        head: [&head[..who], detail].concat(),
                        site: Rc::clone(&site),
                        entry: detail.to_owned(),
                    });
                }
                self.hit.insert(site);
            }
            Head::Library(row) => {
                if !self.hit.contains(row.entry()) {
                    self.hit.insert(row.entry().into());
                }
                let code = detail.split_once(" (").map_or(detail, |(d, _)| d).rsplit(' ').next().unwrap_or_default();
                if let Some((name, _)) = row.codes().iter().find(|(n, _)| *n == code) {
                    self.reached.insert((row.entry().into(), name));
                }
            }
            Head::Other => {
                let Some(i) = self.open.iter().position(|o| o.head == head) else { return };
                let Open { site, entry, .. } = self.open.remove(i);
                if let Some(errno) = detail.rsplit(' ').next()
                    && let Some(&e) = environmental(&entry).iter().find(|&&e| e == errno)
                {
                    self.reached.insert((site, e));
                }
            }
        }
    }
    /// Returns the record's lines: `hit <site>` for each site hit, then `reached <site> <ERRNO>`
    /// for each pair reached, each once, sorted.
    fn lines(&self) -> Vec<String> {
        let hit = self.hit.iter().map(|s| format!("hit {s}"));
        hit.chain(self.reached.iter().map(|(s, e)| format!("reached {s} {e}"))).collect()
    }
}

/// Returns the participant's prefix (`poster.`, or empty in the test process) and the site of a
/// site's journal head (`poster.site.desk.save`). A known child's prefix is stripped first, so a
/// child named `site` (`site.site.desk.save`) or a site in the test process of a world with such a
/// child (`site.desk.save`) splits where the child's name ends. A known child's own call
/// (`site.fs.sync_all`) is no site: a library is never named after a part. A child the journal
/// never announced splits at its first `.site.`.
fn site_of<'l>(head: &'l str, children: &[String]) -> Option<(&'l str, &'l str)> {
    if children.iter().any(|c| head.strip_prefix(c.as_str()).is_some_and(|rest| catalogue::row(rest).is_some())) {
        return None;
    }
    let known = children
        .iter()
        .filter(|c| head.strip_prefix(c.as_str()).is_some_and(|rest| rest.starts_with("site.")))
        .map(String::len)
        .max();
    let who = match known {
        Some(len) => len,
        None if head.starts_with("site.") => 0,
        None => head.find(".site.")? + 1,
    };
    let (prefix, rest) = head.split_at(who);
    rest.strip_prefix("site.").map(|site| (prefix, site))
}

/// Returns the prefix of the child a `process.spawned` or `process.forked` line announces
/// (`poster.` for `process.spawned poster …`, `poster.helper.` for a grandchild's).
fn child_of(head: &str, detail: &str) -> Option<String> {
    let parent = head.strip_suffix("process.spawned").or_else(|| head.strip_suffix("process.forked"))?;
    let name = detail.split(' ').next().filter(|n| !n.is_empty())?;
    Some(format!("{parent}{name}."))
}

/// Returns the row of a library entry's journal head, its participant's prefix skipped
/// (`poster.quote.cq_post`).
fn library_row(head: &str) -> Option<&'static worldports::LibraryRow> {
    iter::once(0)
        .chain(head.match_indices('.').map(|(i, _)| i + 1))
        .find_map(|i| provider::call_row(&head[i..]).map(|(_, r)| r))
}

#[cfg(test)]
mod tests {
    use std::{borrow::ToOwned, env, format, fs, io::Read as _, process, string::String, vec, vec::Vec};

    use super::{Seen, record};

    /// The record of a journal's lines, each `<head> <detail>`.
    fn hits(lines: &[String]) -> Vec<String> {
        let mut seen = Seen::default();
        for line in lines {
            let (head, detail) = line.split_once(' ').unwrap_or((line, ""));
            seen.line(head, detail);
        }
        seen.lines()
    }

    fn lines(ls: &[&str]) -> Vec<String> {
        ls.iter().map(|&l| l.to_owned()).collect()
    }

    /// A report reads beside the tests: the record a test starts over is whole to a reader in the
    /// middle of the old one, and a world that hit nothing first takes nothing from the next.
    #[test]
    #[cfg_attr(miri, ignore = "real files")]
    fn a_record_is_started_over_whole() {
        let dir = env::temp_dir().join(format!("cleantest-hits-{}", process::id()));
        fs::create_dir_all(&dir).expect("a directory");
        let (path, old) = (dir.join("a.hits"), "build 1\nhit desk.load\nhit desk.save\n");
        fs::write(&path, old).expect("the previous run's");
        let mut reader = fs::File::open(&path).expect("open");
        let mut seen = [0; 12];
        reader.read_exact(&mut seen).expect("its head");
        record(&dir, "2", "a", "", &lines(&["hit desk.mark"])).expect("started over");
        let mut rest = String::new();
        reader.read_to_string(&mut rest).expect("its rest");
        assert_eq!(String::from_utf8_lossy(&seen).into_owned() + &rest, old);
        record(&dir, "2", "b", "", &[]).expect("a world that hit nothing");
        record(&dir, "2", "b", "", &lines(&["hit desk.load"])).expect("the next world");
        record(&dir, "2", "b", "", &lines(&["hit desk.save"])).expect("and the next");
        let b = fs::read_to_string(dir.join("b.hits")).expect("the record");
        fs::remove_dir_all(&dir).expect("removed");
        assert_eq!(b, "build 2\nhit desk.load\nhit desk.save\n");
    }

    /// A child's labelled call reaches its pair by the child's own next line of the entry, not by
    /// the test process's line of the same entry in between.
    #[test]
    fn a_childs_pair_is_reached_by_its_own_line() {
        let journal = lines(&[
            "poster.site.desk.save fs.sync_all",
            "fs.sync_all 3 → Ok(())",
            "poster.fs.sync_all 3 → EIO",
            "test.fork-0.site.desk.load fs.read_to_string",
            "test.fork-0.fs.read_to_string /s → ENOENT",
        ]);
        let want = vec!["hit desk.load", "hit desk.save", "reached desk.load ENOENT", "reached desk.save EIO"];
        assert_eq!(hits(&journal), want);
    }

    /// A child named `site` splits at the end of its name, and the test process's own site in
    /// the same world keeps its whole name.
    #[test]
    fn a_child_named_site_splits_at_its_name() {
        let journal = lines(&[
            "process.spawned site quote pid 2",
            "site.site.desk.save fs.sync_all",
            "site.fs.sync_all 3 → EIO",
            "site.desk.load fs.read_to_string",
            "fs.read_to_string /s → ENOENT",
        ]);
        let want = vec!["hit desk.load", "hit desk.save", "reached desk.load ENOENT", "reached desk.save EIO"];
        assert_eq!(hits(&journal), want);
    }
}
