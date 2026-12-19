//! `catalogue`: the OS catalogue's man-page snapshots, and `catalogue-regen`, which checks them.
//!
//! Each row of `crates/cleantest-sim/src/catalogue/os/*.rs` names its `sources:` (`mmap.2`,
//! `F_OFD_GETLK.2const`; `-` for a call with no page). For each row this reads every source's
//! ERRORS section from the installed man pages (`.so` and symbolic links followed), splits it
//! into conditions (an item with several tags, or a body with several "Or," sentences, is
//! several), and writes `crates/cleantest-sim/catalogue/manpages/<entry>.errors`: a header
//! with the man-pages version, the sources and the calls each page documents (its NAME line),
//! then one line per condition, `ERRNO/n<TAB>page<TAB>text`, `n` counting that errno's
//! conditions in extraction order across the sources.
//!
//! `catalogue --check` (lane `catalogue-regen`) regenerates into the target directory and diffs.
//! `catalogue add <call>` prints a row's skeleton from the page, every condition under a
//! `classify:` key the macro refuses, so the row does not compile until each is classified.
//!
//! The row format is in `docs/guide/21-catalogues.md`.

use std::{collections::BTreeMap, fmt::Write as _, fs, path::Path, process::Command};

use fancy_regex::Regex;

use crate::{
    cargo::target_dir,
    error::{CatalogueError, Error},
};

/// Where the rows are written.
const ROWS: &str = "crates/cleantest-sim/src/catalogue/os";
/// Where the snapshots are written.
const SNAPSHOTS: &str = "crates/cleantest-sim/catalogue/manpages";
/// The installed man pages.
const MANROOT: &str = "/usr/share/man";

/// What the lane does.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum Mode {
    /// Write every snapshot.
    #[default]
    Write,
    /// Regenerate into the target directory and diff.
    Check,
    /// Print the skeleton of a row for a call's page.
    Add(String),
}

/// A row's entry and its sources, as the row file names them.
#[derive(Debug, Clone)]
pub(crate) struct RowSources {
    pub(crate) entry: String,
    pub(crate) sources: Vec<String>,
}

/// One condition of a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Condition {
    pub(crate) errno: String,
    pub(crate) page: String,
    pub(crate) text: String,
}

/// Runs the lane.
pub(crate) fn run(root: &Path, mode: &Mode) -> Result<(), Error> {
    match mode {
        Mode::Write => {
            let out = root.join(SNAPSHOTS);
            let n = write_all(root, &out)?;
            println!("catalogue: wrote {n} snapshots to {}", out.display());
            Ok(())
        }
        Mode::Check => check(root),
        Mode::Add(call) => {
            print!("{}", skeleton(call)?);
            Ok(())
        }
    }
}

/// `--check`: regenerate into the target directory and compare file by file.
fn check(root: &Path) -> Result<(), Error> {
    let tmp = target_dir(root).join("xtask").join("catalogue-regen");
    let _ = fs::remove_dir_all(&tmp);
    write_all(root, &tmp)?;
    let shipped = root.join(SNAPSHOTS);
    let mut problems = vec![];
    let names = |d: &Path| -> Result<Vec<String>, Error> {
        let mut v: Vec<String> = read_dir(d)?.into_iter().filter(|n| n.ends_with(".errors")).collect();
        v.sort();
        Ok(v)
    };
    let (a, b) = (names(&shipped)?, names(&tmp)?);
    for n in a.iter().filter(|n| !b.contains(n)) {
        problems.push(format!("{n}: a snapshot no row names (stale)"));
    }
    for n in b.iter().filter(|n| !a.contains(n)) {
        problems.push(format!("{n}: missing; run `cargo xtask catalogue`"));
    }
    for n in a.iter().filter(|n| b.contains(n)) {
        let (x, y) = (read(&shipped.join(n))?, read(&tmp.join(n))?);
        if x != y {
            let first = x.lines().zip(y.lines()).position(|(p, q)| p != q).unwrap_or(x.lines().count().min(y.lines().count()));
            problems.push(format!(
                "{n}: differs from the installed pages at line {}:\n  shipped:   {}\n  regenerated: {}",
                first + 1,
                x.lines().nth(first).unwrap_or("<end>"),
                y.lines().nth(first).unwrap_or("<end>")
            ));
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    for p in &problems {
        println!("catalogue-regen: {p}");
    }
    if problems.is_empty() {
        println!("catalogue-regen: {} snapshots equal the installed man pages", a.len());
        Ok(())
    } else {
        Err(Error::Catalogue(problems.len()))
    }
}

/// Writes every row's snapshot into `out`, removing stale ones; returns how many.
fn write_all(root: &Path, out: &Path) -> Result<usize, Error> {
    fs::create_dir_all(out).map_err(|source| Error::Io { path: out.to_owned(), source })?;
    let version = manpages_version();
    let rows = rows(&root.join(ROWS))?;
    let mut written = vec![];
    for row in &rows {
        let text = snapshot(row, &version)?;
        let name = format!("{}.errors", row.entry);
        let path = out.join(&name);
        fs::write(&path, text).map_err(|source| Error::Io { path, source })?;
        written.push(name);
    }
    for stale in read_dir(out)?.into_iter().filter(|n| n.ends_with(".errors") && !written.contains(n)) {
        let _ = fs::remove_file(out.join(stale));
    }
    Ok(rows.len())
}

/// Returns one row's snapshot text.
pub(crate) fn snapshot(row: &RowSources, version: &str) -> Result<String, Error> {
    let mut s = String::new();
    let _ = writeln!(s, "# {version}; sources: {}", row.sources.join(" "));
    let calls: Vec<String> = row
        .sources
        .iter()
        .filter(|p| *p != "-")
        .map(|p| Ok(format!("{p}: {}", page_calls(p)?.join(" "))))
        .collect::<Result<_, Error>>()?;
    let _ = writeln!(s, "# calls: {}", calls.join("; "));
    s.push_str("# errno/condition<TAB>page<TAB>the page's text for that condition\n");
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for page in &row.sources {
        for c in conditions(page)? {
            let n = seen.entry(c.errno.clone()).or_default();
            *n += 1;
            let _ = writeln!(s, "{}/{n}\t{}\t{}", c.errno, c.page, c.text);
        }
    }
    Ok(s)
}

/// Returns the rows of every file in `dir`: each `<part>.<method>: {` block and its `sources: [..]`.
pub(crate) fn rows(dir: &Path) -> Result<Vec<RowSources>, Error> {
    let head = Regex::new(r"(?m)^    ([a-z_]+(?:\.[a-z_0-9]+)+): \{").expect("invariant: the lane's own pattern compiles");
    let sources = Regex::new(r#"(?s)^\s*sources:\s*\[([^\]]*)\]"#).expect("invariant: the lane's own pattern compiles");
    let mut files: Vec<String> = read_dir(dir)?.into_iter().filter(|f| f.ends_with(".rs") && f != "mod.rs").collect();
    files.sort();
    let mut out = vec![];
    for f in files {
        let text = read(&dir.join(&f))?;
        let starts: Vec<(usize, usize, String)> = head
            .captures_iter(&text)
            .filter_map(Result::ok)
            .filter_map(|c| Some((c.get(0)?.start(), c.get(0)?.end(), c.get(1)?.as_str().to_owned())))
            .collect();
        for (i, (_, end, entry)) in starts.iter().enumerate() {
            let stop = starts.get(i + 1).map_or(text.len(), |s| s.0);
            // Comment lines dropped first: a row may open with one above its `sources:`.
            let body: String = text[*end..stop].lines().filter(|l| !l.trim_start().starts_with("//")).map(|l| format!("{l}\n")).collect();
            let Ok(Some(c)) = sources.captures(&body) else {
                return Err(CatalogueError::NoSources {
                    file: f.to_string(),
                    entry: entry.to_string(),
                }
                .into());
            };
            let list = c.get(1).map_or("", |m| m.as_str());
            let pages = list.split(',').map(|p| p.trim().trim_matches('"').to_owned()).filter(|p| !p.is_empty()).collect();
            out.push(RowSources { entry: entry.clone(), sources: pages });
        }
    }
    Ok(out)
}

/// Returns the man-pages package's version, as the header names it.
pub(crate) fn manpages_version() -> String {
    Command::new("dpkg-query")
        .args(["-W", "-f=${Version}", "manpages-dev"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map_or_else(|| "manpages-dev unknown".to_owned(), |o| format!("manpages-dev {}", String::from_utf8_lossy(&o.stdout).trim()))
}

/// The roff source of `page` (`mmap.2`, `F_OFD_GETLK.2const`), links and `.so` followed.
fn page_text(page: &str) -> Result<String, Error> {
    page_text_at(page, 0)
}

fn page_text_at(page: &str, depth: u32) -> Result<String, Error> {
    let (name, sect) = page.rsplit_once('.').ok_or_else(|| CatalogueError::NotAPage(page.to_owned()))?;
    let dir = format!("man{}", &sect[..1]);
    let path = Path::new(MANROOT).join(&dir).join(format!("{name}.{sect}.gz"));
    let real = fs::canonicalize(&path).map_err(|source| Error::Io { path: path.clone(), source })?;
    let out = Command::new("gzip").arg("-dc").arg(&real).output().map_err(|source| Error::Spawn { program: "gzip", source })?;
    if !out.status.success() {
        return Err(Error::command("gzip", &["-dc", &real.to_string_lossy()], &out.stderr));
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if let Some(rest) = text.trim().strip_prefix(".so ")
        && depth < 4
    {
        let target = rest.trim().rsplit('/').next().unwrap_or(rest).trim_end_matches(".gz");
        return page_text_at(target, depth + 1);
    }
    Ok(text)
}

/// Returns the calls a page documents: its NAME line's names (`mmap, munmap \- ...`).
pub(crate) fn page_calls(page: &str) -> Result<Vec<String>, Error> {
    let text = page_text(page)?;
    let mut lines = text.lines().skip_while(|l| !l.starts_with(".SH NAME")).skip(1);
    let mut name = String::new();
    for l in lines.by_ref() {
        if l.starts_with(".SH") {
            break;
        }
        name.push_str(&roff_line(l));
        name.push(' ');
    }
    let before = name.split(" - ").next().unwrap_or("");
    Ok(before.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect())
}

/// Whether a roff line begins a new item or ends the list (`.TP`, `.TQ`, `.SH`, `.P`, `.PP`, `.LP`).
fn item_break(l: &str) -> bool {
    [".TP", ".TQ", ".SH", ".P", ".PP", ".LP", ".SS"].iter().any(|m| l == *m || l.starts_with(&format!("{m} ")))
}

/// Returns the ERRORS conditions of `page`, in order.
pub(crate) fn conditions(page: &str) -> Result<Vec<Condition>, Error> {
    if page == "-" {
        return Ok(vec![]);
    }
    let text = page_text(page)?;
    let lines: Vec<&str> = text.lines().collect();
    let tag = Regex::new(r"\bE[A-Z0-9]{2,}\b").expect("invariant: the lane's own pattern compiles");
    let or = Regex::new(r"\.\s+Or,?\s+").expect("invariant: the lane's own pattern compiles");
    let mut out = vec![];
    let mut inside = false;
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        if l.starts_with(".SH") || l.starts_with(".SS") {
            inside = l.starts_with(".SH") && l[3..].trim().trim_matches('"') == "ERRORS";
            i += 1;
            continue;
        }
        if inside && (l.starts_with(".TP") || l.starts_with(".TQ")) {
            let mut tags = vec![];
            let mut j = i;
            while j < lines.len() && (lines[j].starts_with(".TP") || lines[j].starts_with(".TQ")) {
                if let Some(next) = lines.get(j + 1) {
                    tags.extend(tag.find_iter(next).filter_map(Result::ok).map(|m| m.as_str().to_owned()));
                }
                j += 2;
            }
            let mut body = vec![];
            while j < lines.len() && !item_break(lines[j]) {
                body.push(lines[j]);
                j += 1;
            }
            let joined = roff_text(&body);
            let mut clauses = vec![];
            let mut last = 0;
            for m in or.find_iter(&joined).filter_map(Result::ok) {
                clauses.push(joined[last..=m.start()].trim().to_owned());
                last = m.end();
            }
            clauses.push(joined[last..].trim().to_owned());
            clauses.retain(|c| !c.is_empty());
            for t in &tags {
                for c in &clauses {
                    out.push(Condition {
                        errno: t.clone(),
                        page: page.to_owned(),
                        text: c.clone(),
                    });
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
    Ok(out)
}

/// One roff line as text: a macro's arguments without quotes, font escapes removed.
fn roff_line(line: &str) -> String {
    let mut l = line.to_owned();
    if l.starts_with('.') {
        let Some((_, rest)) = l.split_once(char::is_whitespace) else { return String::new() };
        l = rest.replace("\" \"", "").replace('"', "");
    }
    let mut s = String::new();
    let mut chars = l.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            s.push(c);
            continue;
        }
        match chars.next() {
            Some('f') => match chars.next() {
                Some('(') => {
                    chars.next();
                    chars.next();
                }
                Some('[') => while chars.next().is_some_and(|c| c != ']') {},
                _ => {}
            },
            Some('(') => {
                chars.next();
                chars.next();
            }
            Some('-') => s.push('-'),
            Some('&' | ' ' | ',' | '/' | '^' | '|') | None => {}
            Some('e') => s.push('\\'),
            Some(o) => s.push(o),
        }
    }
    s.trim().to_owned()
}

/// Body lines as one line of text: comments dropped, macros' arguments kept.
fn roff_text(lines: &[&str]) -> String {
    let words: Vec<String> = lines
        .iter()
        .filter(|l| !l.starts_with(".\\\"") && !l.starts_with("'\\\""))
        .map(|l| roff_line(l))
        .filter(|w| !w.is_empty())
        .collect();
    words.join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Returns the skeleton of a row for `call` (`munmap`, or `F_OFD_GETLK.2const`): every condition of its
/// page under `classify:`, which the macro refuses, so the row compiles only once classified.
pub(crate) fn skeleton(call: &str) -> Result<String, Error> {
    let page = if call.contains('.') { call.to_owned() } else { format!("{call}.2") };
    let calls = page_calls(&page)?;
    let mut s = String::new();
    let _ = writeln!(s, "    os.{}: {{", call.split('.').next().unwrap_or(call));
    let _ = writeln!(s, "        sources: [\"{page}\"],");
    if calls.len() > 1 {
        let _ = writeln!(s, "        // {page} documents {}: classify per condition (ERRNO/n), never a bare ERRNO", calls.join(", "));
    }
    s.push_str("        classify: [\n");
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for c in conditions(&page)? {
        let n = seen.entry(c.errno.clone()).or_default();
        *n += 1;
        let _ = writeln!(s, "            {}/{n}, // {}", c.errno, c.text);
    }
    s.push_str("        ],\n    },\n");
    Ok(s)
}

fn read(path: &Path) -> Result<String, Error> {
    fs::read_to_string(path).map_err(|source| Error::Io { path: path.to_owned(), source })
}

fn read_dir(dir: &Path) -> Result<Vec<String>, Error> {
    let rd = fs::read_dir(dir).map_err(|source| Error::Io { path: dir.to_owned(), source })?;
    Ok(rd.filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
}

#[cfg(test)]
mod tests;
