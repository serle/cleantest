//! `cargo cleantest coverage`: the coverage numbers for one library, from the union of every test world's
//! hits file over a run against the site tables the test binaries linked.
//!
//! This binary cannot link a library's `sites!` tables (they are linked into its test binaries),
//! so each test world writes them beside its hits, as data: `sites.tables`, one per test binary.
//!
//! ```text
//!  <target>/cleantest/coverage/<package>/<binary>/sites.tables  build <id>, then <site> <entry> <ERRNO>…
//!  <target>/cleantest/coverage/<package>/<binary>/<test>.hits   build <id>, then hit <site> | reached <site> <ERRNO>
//!        └──── union over every binary and test ────► the rows for `<library>.*` sites
//! ```
//!
//! A hits file counts only when its build is the one that wrote its binary's tables: the record
//! of a test an earlier build ran, which this one did not (filtered out, or removed), is stale.
//!
//! A site is *armed* when a test reached at least one of its environmental errors: a fault armed
//! on it fired (or the model gave one). A point fails no call, so it is counted declared and hit.

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use thiserror::Error;

/// Why `cargo cleantest coverage` printed nothing.
#[derive(Debug, Error)]
pub(crate) enum CoverageError {
    /// No test wrote a coverage record under the target directory.
    #[error("no coverage record under {0}: run the tests first (each test world writes its hits there at its end)")]
    NoRecord(PathBuf),
    /// A record could not be read.
    #[error("{path}: {source}")]
    Io {
        /// The file or directory.
        path: PathBuf,
        /// The error reading it.
        source: io::Error,
    },
    /// A line of a record is in neither file's form.
    #[error("{path}: line {line} is not a coverage record line: `{text}`")]
    Line {
        /// The file.
        path: PathBuf,
        /// The line's number, from 1.
        line: usize,
        /// The line.
        text: String,
    },
    /// No linked table declares a site or a driver entry of the library.
    #[error("no linked `sites!` table or driver catalogue declares a site or an entry of `{lib}`; the libraries and drivers found: {found}")]
    NoSites {
        /// The library asked for.
        lib: String,
        /// The libraries the tables declare sites of.
        found: String,
    },
    /// `cargo metadata` could not say where the target directory is or which package this is.
    #[error("`cargo metadata`: {0}; pass `--target-dir <dir>` and `--lib <name>`")]
    Metadata(String),
}

/// One declared site: its entry and its call's environmental errnos.
#[derive(Debug, Default)]
struct Declared {
    entry: String,
    errnos: Vec<String>,
}

/// Every record of a run: the tables of each binary, and every hits file's lines.
#[derive(Debug, Default)]
pub(crate) struct Records {
    binaries: BTreeSet<String>,
    /// The drivers each package's test binaries link, by package.
    drivers: BTreeMap<String, BTreeSet<String>>,
    /// The sites each package's test binaries link, by package.
    linked: BTreeMap<String, BTreeSet<String>>,
    /// Hits files of another build than their binary's tables, not counted.
    stale: usize,
    sites: BTreeMap<String, Declared>,
    hit: BTreeSet<String>,
    reached: BTreeSet<(String, String)>,
}

impl Records {
    /// Reads every record under `dir` (`<target>/cleantest/coverage`).
    ///
    /// # Errors
    ///
    /// [`CoverageError::NoRecord`] when there is none; [`CoverageError::Io`] or
    /// [`CoverageError::Line`] for a record that cannot be read.
    pub(crate) fn read(dir: &Path) -> Result<Self, CoverageError> {
        let mut r = Self::default();
        let Ok(packages) = fs::read_dir(dir) else {
            return Err(CoverageError::NoRecord(dir.to_path_buf()));
        };
        for p in packages {
            let p = p.map_err(io(dir))?.path();
            if !p.is_dir() {
                continue;
            }
            let package = name_of(&p);
            for b in fs::read_dir(&p).map_err(io(&p))? {
                let b = b.map_err(io(&p))?.path();
                if b.is_dir() {
                    r.binary(&package, &b)?;
                }
            }
        }
        if r.binaries.is_empty() && r.hit.is_empty() {
            return Err(CoverageError::NoRecord(dir.to_path_buf()));
        }
        Ok(r)
    }
    /// Adds one binary's directory: its tables, and the hits files of the tables' build.
    fn binary(&mut self, package: &str, dir: &Path) -> Result<(), CoverageError> {
        let tables_path = dir.join("sites.tables");
        let mut build = None;
        if tables_path.is_file() {
            self.binaries.insert(format!("{package}/{}", name_of(dir)));
            let text = fs::read_to_string(&tables_path).map_err(io(&tables_path))?;
            let (b, rest) = split_build(&text);
            build = b.map(str::to_owned);
            self.tables(package, &tables_path, rest, usize::from(b.is_some()))?;
        }
        for f in fs::read_dir(dir).map_err(io(dir))? {
            let f = f.map_err(io(dir))?.path();
            if !name_of(&f).ends_with(".hits") {
                continue;
            }
            let text = match fs::read_to_string(&f) {
                // A test that is starting over took its old record away.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                read => read.map_err(io(&f))?,
            };
            // Past the last newline is a record a test is still writing.
            let text = text.rfind('\n').map_or("", |end| &text[..=end]);
            let (b, rest) = split_build(text);
            if b != build.as_deref() {
                self.stale += 1;
                continue;
            }
            self.hits(&f, rest, usize::from(b.is_some()))?;
        }
        Ok(())
    }
    /// Adds a tables file's sites, its lines numbered from `skipped` + 1.
    fn tables(&mut self, package: &str, path: &Path, text: &str, skipped: usize) -> Result<(), CoverageError> {
        for (i, l) in text.lines().enumerate() {
            let mut w = l.split_whitespace();
            let (Some(site), Some(entry)) = (w.next(), w.next()) else { return Err(bad(path, i + skipped, l)) };
            if entry != "driver" {
                self.linked.entry(package.to_owned()).or_default().insert(site.to_owned());
            } else if let Some((driver, _)) = site.split_once('.') {
                self.drivers.entry(package.to_owned()).or_default().insert(driver.to_owned());
            }
            let d = self.sites.entry(site.to_owned()).or_default();
            entry.clone_into(&mut d.entry);
            for e in w {
                if !d.errnos.iter().any(|x| x == e) {
                    d.errnos.push(e.to_owned());
                }
            }
        }
        Ok(())
    }
    /// Returns the drivers `package`'s test binaries link, by name.
    pub(crate) fn drivers_of(&self, package: &str) -> Vec<String> {
        self.drivers.get(package).map(|d| d.iter().cloned().collect()).unwrap_or_default()
    }
    /// Returns the sites `package`'s test binaries link whose name does not begin with the
    /// package's.
    pub(crate) fn others_of(&self, package: &str) -> Vec<String> {
        self.linked.get(package).into_iter().flatten().filter(|s| !is_named_after(s, package)).cloned().collect()
    }
    /// Adds a hits file's lines, numbered from `skipped` + 1.
    fn hits(&mut self, path: &Path, text: &str, skipped: usize) -> Result<(), CoverageError> {
        for (i, l) in text.lines().enumerate() {
            match l.split_whitespace().collect::<Vec<_>>()[..] {
                ["hit", site] => {
                    self.hit.insert(site.to_owned());
                }
                ["reached", site, errno] => {
                    self.reached.insert((site.to_owned(), errno.to_owned()));
                }
                _ => return Err(bad(path, i + skipped, l)),
            }
        }
        Ok(())
    }
    /// Writes the `hit` and `armed` rows of `all`, of which `armable` can be armed.
    fn hit_and_armed<'a>(&self, out: &mut String, all: impl Iterator<Item = &'a str>, armable: &[&str]) {
        let all: Vec<&str> = all.collect();
        let never_hit: Vec<&str> = all.iter().copied().filter(|s| !self.hit.contains(*s)).collect();
        let never_armed: Vec<&str> = armable.iter().copied().filter(|s| !self.reached.iter().any(|(r, _)| r == s)).collect();
        let _ = writeln!(out, "  hit: {{ count: {}, of: {}, never: [{}] }}", all.len() - never_hit.len(), all.len(), never_hit.join(", "));
        let _ = writeln!(
            out,
            "  armed: {{ count: {}, of: {}, never: [{}] }}",
            armable.len() - never_armed.len(),
            armable.len(),
            never_armed.join(", ")
        );
    }
    /// Returns the report of library `lib`'s sites and driver entries, of the entries of
    /// `drivers`, and, under their own heading, of the sites `others`, as YAML.
    ///
    /// # Errors
    ///
    /// [`CoverageError::NoSites`] when no table declares a site of `lib` or an entry of
    /// `drivers`, and `others` is empty.
    pub(crate) fn report(&self, lib: &str, drivers: &[String], others: &[String]) -> Result<String, CoverageError> {
        let ours: BTreeMap<&str, &Declared> = self
            .sites
            .iter()
            .filter(|(s, _)| is_named_after(s, lib) || others.contains(s) || s.split('.').next().is_some_and(|l| drivers.iter().any(|d| d == l)))
            .map(|(s, d)| (s.as_str(), d))
            .collect();
        if ours.is_empty() {
            let found: BTreeSet<&str> = self.sites.keys().filter_map(|s| s.split('.').next()).collect();
            return Err(CoverageError::NoSites {
                lib: lib.to_owned(),
                found: if found.is_empty() { "none".to_owned() } else { found.into_iter().collect::<Vec<_>>().join(", ") },
            });
        }
        let (entries, sites): (BTreeMap<&str, &Declared>, BTreeMap<&str, &Declared>) = ours.iter().partition(|(_, d)| d.entry == "driver");
        let (named, unnamed): (BTreeMap<&str, &Declared>, BTreeMap<&str, &Declared>) = sites.into_iter().partition(|(s, _)| is_named_after(s, lib));
        let mut pairs = 0;
        let mut reached = 0;
        let mut missing = String::new();
        for (site, d) in &ours {
            let not: Vec<&str> = d.errnos.iter().map(String::as_str).filter(|e| !self.reached.contains(&((*site).to_owned(), (*e).to_owned()))).collect();
            pairs += d.errnos.len();
            reached += d.errnos.len() - not.len();
            if !not.is_empty() {
                let _ = writeln!(missing, "    {site}: [{}]", not.join(", "));
            }
        }
        let mut out = String::new();
        let _ = writeln!(out, "library: {lib}");
        if !drivers.is_empty() {
            let _ = writeln!(out, "drivers: [{}]", drivers.join(", "));
        }
        let _ = writeln!(out, "binaries: [{}]", self.binaries.iter().map(String::as_str).collect::<Vec<_>>().join(", "));
        if self.stale > 0 {
            let _ = writeln!(out, "stale: {} hits files of another build, not counted", self.stale);
        }
        for (heading, sites, list) in [("sites".to_owned(), named, false), (format!("sites not named `{}.<site>`", lib.replace('-', "_")), unnamed, true)] {
            if sites.is_empty() {
                continue;
            }
            let calls: Vec<&str> = sites.iter().filter(|(_, d)| d.entry != "point").map(|(s, _)| *s).collect();
            let names = if list {
                format!(", names: [{}]", sites.keys().copied().collect::<Vec<_>>().join(", "))
            } else {
                String::new()
            };
            let _ = writeln!(out, "{heading}:");
            let _ = writeln!(out, "  declared: {{ count: {}, calls: {}, points: {}{names} }}", sites.len(), calls.len(), sites.len() - calls.len());
            self.hit_and_armed(&mut out, sites.keys().copied(), &calls);
        }
        if !entries.is_empty() {
            // A driver entry that cannot fail has no environmental code, so it is never armed.
            let armable: Vec<&str> = entries.iter().filter(|(_, d)| !d.errnos.is_empty()).map(|(s, _)| *s).collect();
            let _ = writeln!(out, "entries:");
            let _ = writeln!(out, "  declared: {{ count: {}, can fail: {} }}", entries.len(), armable.len());
            self.hit_and_armed(&mut out, entries.keys().copied(), &armable);
        }
        let _ = writeln!(out, "pairs:");
        let _ = writeln!(out, "  reached: {{ count: {reached}, of: {pairs} }}");
        if missing.is_empty() {
            let _ = writeln!(out, "  not reached: {{}}");
        } else {
            let _ = write!(out, "  not reached:\n{missing}");
        }
        Ok(out)
    }
}

/// Whether the first part of `site`'s name is library `lib`'s, as a crate or a package writes it.
fn is_named_after(site: &str, lib: &str) -> bool {
    site.split('.').next().is_some_and(|l| l == lib || l == lib.replace('-', "_"))
}

/// Returns a record's `build <id>` and the lines after it; a record without one has no id.
fn split_build(text: &str) -> (Option<&str>, &str) {
    text.strip_prefix("build ").and_then(|t| t.split_once('\n')).map_or((None, text), |(id, rest)| (Some(id), rest))
}

/// Returns the last component of `path`, as text.
fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Returns the error of reading `path`.
fn io(path: &Path) -> impl FnOnce(io::Error) -> CoverageError {
    let path = path.to_path_buf();
    move |source| CoverageError::Io { path, source }
}

fn bad(path: &Path, i: usize, l: &str) -> CoverageError {
    CoverageError::Line {
        path: path.to_path_buf(),
        line: i + 1,
        text: l.to_owned(),
    }
}

/// Returns the target directory and the library, each as given or else from `cargo metadata`:
/// the workspace's target directory, and the package whose manifest is in the current directory.
///
/// # Errors
///
/// [`CoverageError::Metadata`] when `cargo metadata` fails or names no package here.
pub(crate) fn locate(target: Option<PathBuf>, lib: Option<String>) -> Result<(PathBuf, String), CoverageError> {
    if let (Some(t), Some(l)) = (&target, &lib) {
        return Ok((t.clone(), l.clone()));
    }
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let out = Command::new(cargo)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .map_err(|e| CoverageError::Metadata(e.to_string()))?;
    if !out.status.success() {
        return Err(CoverageError::Metadata(String::from_utf8_lossy(&out.stderr).trim().to_owned()));
    }
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| CoverageError::Metadata(e.to_string()))?;
    let target = match target {
        Some(t) => t,
        None => meta["target_directory"]
            .as_str()
            .map(PathBuf::from)
            .ok_or_else(|| CoverageError::Metadata("no `target_directory`".to_owned()))?,
    };
    let lib = match lib {
        Some(l) => l,
        None => {
            let here = env::current_dir().map_err(|e| CoverageError::Metadata(e.to_string()))?;
            let packages = meta["packages"].as_array().map(Vec::as_slice).unwrap_or_default();
            packages
                .iter()
                .find(|p| p["manifest_path"].as_str().and_then(|m| Path::new(m).parent()).is_some_and(|d| d == here))
                .and_then(|p| p["name"].as_str())
                .map(str::to_owned)
                .ok_or_else(|| CoverageError::Metadata(format!("no package's manifest is in {}", here.display())))?
        }
    };
    Ok((target, lib))
}
