//! The world's checked set of library files: what its loader serves, and which files its fakes
//! answer for.
//!
//! ```text
//!  libraries: { libb.so.1: { depth: 2 } }        linked blocks: liba (needs libb), libb, libc
//!
//!   list   libb.so.1   simulated, declared        live
//!          liba.so.1   simulated, not declared    dormant: an `open_set` that names it brings it in
//!          libc.so.1   simulated, not declared    dormant
//! ```
//!
//! A file the scenario declares is live from the start, with every file it needs. A file only a
//! linked crate knows is dormant: no open finds it and no fake of it finds this world, until a
//! set that names it is opened.

use core::{
    any::Any,
    ffi::CStr,
    fmt,
    sync::atomic::{AtomicBool, Ordering},
};
use std::{
    borrow::ToOwned,
    boxed::Box,
    collections::BTreeMap,
    ffi::CString,
    format,
    string::String,
    sync::{Mutex, OnceLock, PoisonError},
    vec::Vec,
};

use worldports::LoadFailure;

use super::{
    libraries::{Backend, LibrariesDecl, LibraryDecl, Present, Word},
    linked,
    rows::{KeysRefusal, LibraryRows, Providers},
};
use crate::{WorldError, error::refused};

/// cleantest's own keys of a library's entry.
const OWN_KEYS: &str = "`backend`, `missing`, `preloaded`, `fails`";

/// A file's keys, read and accepted.
struct Read {
    keys: Option<Box<dyn Any + Send + Sync>>,
    mapped: CString,
}

/// A library file a linked crate simulates.
pub(crate) struct Simulated {
    /// The file's rows.
    pub(crate) rows: &'static LibraryRows,
    /// The block the rows are of.
    pub(crate) block: &'static Providers,
    /// The file's name, for the loader's objects.
    pub(crate) name: &'static CStr,
    /// The symbols the scenario declares missing.
    pub(crate) missing: Vec<CString>,
    /// Whether the file is in the link map at start-up.
    pub(crate) preloaded: bool,
    /// The family's keys, as the scenario wrote them.
    entry: BTreeMap<String, serde_json::Value>,
    /// Whether the scenario declares the file.
    declared: bool,
    /// How many linked blocks give the file a part: one simulates it.
    parts: usize,
    live: AtomicBool,
    read: OnceLock<Result<Read, (Option<String>, String)>>,
}

impl fmt::Debug for Simulated {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Simulated").field("file", &self.rows.file).field("live", &self.is_live()).finish_non_exhaustive()
    }
}

impl Simulated {
    fn new(rows: &'static LibraryRows, block: &'static Providers, parts: usize, p: Option<&Present>, missing: Vec<CString>, live: bool) -> Self {
        Self {
            rows,
            block,
            name: interned(rows.file),
            missing,
            preloaded: p.is_some_and(|p| p.preloaded),
            entry: p.map(|p| p.rest.clone()).unwrap_or_default(),
            declared: p.is_some(),
            parts,
            live: AtomicBool::new(live),
            read: OnceLock::new(),
        }
    }
    /// Whether this world simulates the file now.
    pub(crate) fn is_live(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }
    /// The file's keys read into its block's `keys:` type and judged by its `check:`, once. The
    /// error names the key when the check did.
    fn read(&self) -> Result<&Read, (Option<String>, String)> {
        let file = self.rows.file;
        self.read
            .get_or_init(|| {
                if self.parts > 1 {
                    return Err((
                        None,
                        format!(
                            "`{file}` is given parts by {} blocks of the linked crates, and one block simulates a file. A block may state a file it gives no part (`\"{file}\": {{}}`)",
                            self.parts
                        ),
                    ));
                }
                if cfg!(miri) && !self.rows.fakes.is_empty() && self.block.calls().is_none() {
                    return Err((
                        None,
                        format!("under Miri no table of calls is linked, so the block that simulates `{file}` must list them: write `calls: [..]` in it, with the `LibraryCalls` table of each catalogue its fakes answer"),
                    ));
                }
                let entry = serde_json::Value::Object(self.entry.clone().into_iter().collect());
                let mapped = |file: Option<CString>| absolute(file.unwrap_or_else(|| self.name.to_owned()));
                match self.rows.keys.read(entry) {
                    None => match self.entry.keys().next() {
                        Some(key) => Err((
                            Some(key.clone()),
                            format!("`{key}` is no key of cleantest's ({OWN_KEYS}), and the block that simulates `{file}` names no `keys:` type to read it"),
                        )),
                        None => Ok(Read { keys: None, mapped: mapped(None) }),
                    },
                    Some(Ok((keys, accepted))) => Ok(Read {
                        keys: Some(keys),
                        mapped: mapped(accepted.mapped_file),
                    }),
                    Some(Err(KeysRefusal::Unread(text))) => {
                        let ty = self.rows.keys.type_name().unwrap_or("its keys");
                        let how = if self.declared {
                            format!("the keys of `{file}` do not read into `{ty}`: {text}")
                        } else {
                            format!("`{file}` is brought in by a file that needs it, with no keys of its own, and `{ty}` does not read from an empty entry: {text}. Declare `{file}` in the scenario, with its keys")
                        };
                        Err((None, how))
                    }
                    Some(Err(KeysRefusal::Refused(e))) => Err((Some(e.key().to_owned()), e.why().to_owned())),
                }
            })
            .as_ref()
            .map_err(Clone::clone)
    }
    /// The file's keys, as its block's `keys:` type.
    pub(crate) fn keys(&self) -> Option<&(dyn Any + Send + Sync)> {
        self.read().ok().and_then(|r| r.keys.as_deref())
    }
    /// The path the file's symbols answer as mapped from.
    pub(crate) fn mapped(&self) -> CString {
        self.read().map_or_else(|_| absolute(self.name.to_owned()), |r| r.mapped.clone())
    }
    /// Whether the scenario declares `name` missing from the file.
    pub(crate) fn lacks(&self, name: &CStr) -> bool {
        self.missing.iter().any(|m| m.as_c_str() == name)
    }
}

/// A file's name as a C string that lives for the process: one leak per file name.
fn interned(file: &'static str) -> &'static CStr {
    static NAMES: Mutex<BTreeMap<&'static str, &'static CStr>> = Mutex::new(BTreeMap::new());
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    names
        .entry(file)
        .or_insert_with(|| Box::leak(CString::new(file.replace('\0', "")).unwrap_or_default().into_boxed_c_str()))
}

/// How the loader serves one declared library file.
#[derive(Debug)]
pub(crate) enum Served {
    /// Declared `absent`: glibc's absence.
    Absent,
    /// Declared `fails:`: present, and failing to load with this text.
    Fails(String),
    /// Simulated by a linked crate.
    Simulated(Simulated),
    /// The real dynamic linker's.
    Real,
}

/// The world's library files, in declared order (by name), then the ones brought in, then the
/// dormant ones; a file's place is its token's number.
#[derive(Debug, Default)]
pub(crate) struct Libraries {
    list: Vec<(String, Served)>,
    decl: LibrariesDecl,
}

impl Libraries {
    /// The set the same declaration gives another process: a loader's set is told from
    /// another's by where it is, so two processes never hold one.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new).
    pub(crate) fn again(&self) -> Result<Self, WorldError> {
        Self::new(&self.decl)
    }
    /// The set `decl` declares, checked against the linked blocks.
    ///
    /// # Errors
    ///
    /// Returns [`WorldError::Refused`] naming the key: a simulated file no linked crate
    /// simulates, keys nobody reads or its block refuses, a `missing:` name that is no symbol of
    /// the file, a key of a simulated file on a real one, a `software` backend no linked crate
    /// states a device for, a needed file declared with another backend.
    pub(crate) fn new(decl: &LibrariesDecl) -> Result<Self, WorldError> {
        let blocks = linked::linked();
        let mut list: Vec<(String, Served)> = Vec::new();
        for (soname, d) in &decl.0 {
            let at = format!("world.libraries.{soname}");
            let served = match d {
                LibraryDecl::Word(Word::Absent) => Served::Absent,
                LibraryDecl::Present(p) if p.backend != Backend::Fake => {
                    if !p.rest.is_empty() || !p.missing.is_empty() || p.preloaded || p.fails.is_some() {
                        return Err(refused(
                            &at,
                            "a library under the real dynamic linker is the host's: `missing:`, `preloaded:`, `fails:` and a family's keys describe a simulated one",
                        ));
                    }
                    if p.backend == Backend::Software && linked::software_device(soname).is_none() {
                        let probes = linked::probe_names();
                        return Err(refused(
                            format!("{at}.backend"),
                            format!(
                                "no linked crate states a software device for `{soname}`: declare it `backend: real`, or link the crate whose probe says the device is there; the linked probes: {}",
                                if probes.is_empty() { "none".to_owned() } else { probes.join(", ") }
                            ),
                        ));
                    }
                    Served::Real
                }
                LibraryDecl::Present(Present { fails: Some(text), .. }) => Served::Fails(text.clone()),
                LibraryDecl::Present(p) => Served::Simulated(declared(&blocks, &at, soname, p)?),
            };
            list.push((soname.clone(), served));
        }
        // A declared file brings in each file it needs, and so on: each once, in no order.
        let mut i = 0;
        while i < list.len() {
            if let (file, Served::Simulated(s)) = &list[i]
                && s.is_live()
            {
                let (file, needs) = (file.clone(), s.rows.needs);
                for need in needs {
                    match list.iter().find(|(n, _)| n == need).map(|(_, s)| s) {
                        Some(Served::Real) => return Err(refused(format!("world.libraries.{need}"), another_backend(&file, need))),
                        Some(_) => {}
                        None => {
                            let Some((rows, block, parts)) = linked::rows_of(&blocks, need) else {
                                return Err(refused(format!("world.libraries.{file}"), format!("libraries: `{file}` needs `{need}`, and {}", not_linked(need))));
                            };
                            list.push(((*need).to_owned(), Served::Simulated(Simulated::new(rows, block, parts, None, Vec::new(), true))));
                        }
                    }
                }
            }
            i += 1;
        }
        // Every other file a linked crate simulates is dormant.
        for block in &blocks {
            for l in block.libraries() {
                if !list.iter().any(|(n, _)| n == l.file)
                    && let Some((rows, block, parts)) = linked::rows_of(&blocks, l.file)
                {
                    list.push((l.file.to_owned(), Served::Simulated(Simulated::new(rows, block, parts, None, Vec::new(), false))));
                }
            }
        }
        for (file, served) in &list {
            if let Served::Simulated(s) = served
                && s.is_live()
                && let Err((key, why)) = s.read()
            {
                let at = format!("world.libraries.{file}");
                return Err(refused(key.map_or(at.clone(), |k| format!("{at}.{k}")), why));
            }
        }
        Ok(Self { list, decl: decl.clone() })
    }
    /// The declaration as a child's descriptor carries it (`LibrariesDecl::to_lines`), with each
    /// file brought in since as a declared one.
    pub(crate) fn lines(&self) -> Vec<String> {
        let mut decl = self.decl.clone();
        for (file, served) in &self.list {
            if let Served::Simulated(s) = served
                && s.is_live()
                && !decl.0.contains_key(file)
            {
                decl.0.insert(file.clone(), LibraryDecl::Present(Present::default()));
            }
        }
        decl.to_lines()
    }
    /// Whether a linked crate simulates any file this world could serve: such a world is found
    /// by its fakes.
    pub(crate) fn any_simulated(&self) -> bool {
        self.list.iter().any(|(_, s)| matches!(s, Served::Simulated(_)))
    }
    /// Whether any is the real dynamic linker's.
    pub(crate) fn any_real(&self) -> bool {
        self.list.iter().any(|(_, s)| matches!(s, Served::Real))
    }
    /// The first file that is the real dynamic linker's.
    pub(crate) fn real(&self) -> Option<&str> {
        self.list.iter().find_map(|(n, s)| matches!(s, Served::Real).then_some(n.as_str()))
    }
    /// The file `file` when this world simulates it now.
    pub(crate) fn simulated(&self, file: &str) -> Option<&Simulated> {
        self.list.iter().find_map(|(n, s)| match s {
            Served::Simulated(s) if n == file && s.is_live() => Some(s),
            _ => None,
        })
    }
    /// The library `soname` and its token's number; a dormant file is not found.
    pub(crate) fn find(&self, soname: &str) -> Option<(usize, &Served)> {
        let i = self.list.iter().position(|(n, _)| n == soname)?;
        match &self.list[i].1 {
            Served::Simulated(s) if !s.is_live() => None,
            served => Some((i + 1, served)),
        }
    }
    /// The library a token's number names.
    pub(crate) fn get(&self, raw: usize) -> Option<(&str, &Served)> {
        raw.checked_sub(1).and_then(|i| self.list.get(i)).map(|(n, s)| (n.as_str(), s))
    }
    /// The simulated file a token's number names, when live.
    pub(crate) fn simulated_at(&self, raw: usize) -> Option<&Simulated> {
        match self.get(raw) {
            Some((_, Served::Simulated(s))) if s.is_live() => Some(s),
            _ => None,
        }
    }
    /// How many files the list holds.
    pub(crate) fn len(&self) -> usize {
        self.list.len()
    }
    /// The live simulated files, each with its token's number.
    pub(crate) fn live(&self) -> impl Iterator<Item = (usize, &Simulated)> {
        self.list.iter().enumerate().filter_map(|(i, (_, s))| match s {
            Served::Simulated(s) if s.is_live() => Some((i + 1, s)),
            _ => None,
        })
    }
    /// The needed file of `file` that does not load, with glibc's words for it.
    pub(crate) fn unmet_need(&self, file: &str) -> Option<String> {
        let s = self.simulated(file)?;
        s.rows.needs.iter().find_map(|need| match self.list.iter().find(|(n, _)| n == need).map(|(_, s)| s) {
            Some(Served::Absent) => Some(format!("{need}: cannot open shared object file: No such file or directory (needed by {file})")),
            Some(Served::Fails(text)) => Some(format!("{text} (needed by {file})")),
            _ => None,
        })
    }
    /// Opens a set of files together, as the open of a file that needs them: every member is
    /// brought in, each with what it needs, or none is. The numbers are the members', in order.
    ///
    /// # Errors
    ///
    /// `Absent`, naming the member, for one found nowhere; `NotLoaded`, naming the first member,
    /// for an empty list and for a member or a needed file that does not load.
    pub(crate) fn open_set(&self, members: &[&str]) -> Result<Vec<usize>, LoadFailure> {
        let c = |s: &str| CString::new(s).unwrap_or_default();
        let Some(first) = members.first() else {
            return Err(LoadFailure::NotLoaded {
                soname: c(""),
                reason: "an empty set of libraries".to_owned(),
            });
        };
        let not_loaded = |reason: String| LoadFailure::NotLoaded { soname: c(first), reason };
        let place = |file: &str| self.list.iter().position(|(n, _)| n == file);
        let mut bring: Vec<usize> = Vec::new();
        for m in members {
            match place(m).map(|i| (i, &self.list[i].1)) {
                Some((i, Served::Simulated(_))) => {
                    if !bring.contains(&i) {
                        bring.push(i);
                    }
                }
                Some((_, Served::Fails(text))) => return Err(not_loaded(text.clone())),
                Some((_, Served::Real)) => {
                    return Err(not_loaded(format!("`{m}` is the real dynamic linker's in this world, and a set of simulated files holds no real one")));
                }
                Some((_, Served::Absent)) | None => {
                    return Err(LoadFailure::Absent {
                        soname: c(m),
                        reason: format!("{m}: cannot open shared object file: No such file or directory"),
                    });
                }
            }
        }
        let mut i = 0;
        while i < bring.len() {
            let (file, Served::Simulated(s)) = &self.list[bring[i]] else {
                unreachable!("only simulated files are brought in")
            };
            for need in s.rows.needs {
                match place(need).map(|at| (at, &self.list[at].1)) {
                    Some((at, Served::Simulated(_))) => {
                        if !bring.contains(&at) {
                            bring.push(at);
                        }
                    }
                    Some((_, Served::Real)) => return Err(not_loaded(another_backend(file, need))),
                    Some((_, Served::Fails(text))) => return Err(not_loaded(format!("{text} (needed by {file})"))),
                    Some((_, Served::Absent)) => return Err(not_loaded(format!("{need}: cannot open shared object file: No such file or directory (needed by {file})"))),
                    None => return Err(not_loaded(format!("libraries: `{file}` needs `{need}`, and {}", not_linked(need)))),
                }
            }
            i += 1;
        }
        for at in &bring {
            if let (file, Served::Simulated(s)) = &self.list[*at]
                && let Err((key, why)) = s.read()
            {
                return Err(not_loaded(format!("world.libraries.{file}{}: {why}", key.map(|k| format!(".{k}")).unwrap_or_default())));
            }
        }
        for at in &bring {
            if let (_, Served::Simulated(s)) = &self.list[*at] {
                s.live.store(true, Ordering::Release);
            }
        }
        Ok(members.iter().filter_map(|m| place(m)).map(|i| i + 1).collect())
    }
}

fn not_linked(file: &str) -> String {
    let why = if cfg!(miri) {
        "Under Miri no crate is linked by its name: hand the block to the scenario, `with_providers(&[&PROVIDERS])`"
    } else {
        "A crate is linked only if the test names it: write `use <the crate> as _;` in the test file"
    };
    let have = linked::simulated_files();
    format!(
        "no linked crate simulates `{file}`. {why}; the linked crates simulate: {}",
        if have.is_empty() { "nothing".to_owned() } else { have.join(", ") }
    )
}

fn another_backend(file: &str, need: &str) -> String {
    format!("libraries: `{file}` needs `{need}` simulated, and this scenario declares `{need}` with another backend: declare it with `backend: fake`, or leave it out")
}

/// The path a library file is mapped from: the name the block's `check:` gave if it is a path,
/// else the name in the architecture's library directory.
fn absolute(file: CString) -> CString {
    if file.as_bytes().first() == Some(&b'/') {
        return file;
    }
    let dir = if cfg!(target_arch = "x86_64") {
        "/usr/lib/x86_64-linux-gnu"
    } else if cfg!(target_arch = "aarch64") {
        "/usr/lib/aarch64-linux-gnu"
    } else {
        "/usr/lib"
    };
    let mut path = format!("{dir}/").into_bytes();
    path.extend_from_slice(file.as_bytes());
    CString::new(path).unwrap_or_default()
}

/// A file the scenario declares simulated.
fn declared(blocks: &[&'static Providers], at: &str, soname: &str, p: &Present) -> Result<Simulated, WorldError> {
    let Some((rows, block, parts)) = linked::rows_of(blocks, soname) else {
        return Err(refused(at, format!("libraries: {}; or declare the library `absent`", not_linked(soname))));
    };
    let mut missing = Vec::new();
    for m in &p.missing {
        let c = CString::new(m.as_str()).map_err(|_| refused(format!("{at}.missing"), "a symbol's name holds no NUL byte"))?;
        if !rows.has_symbol(m) {
            return Err(refused(format!("{at}.missing"), format!("`{m}` is no symbol of `{soname}`, so declaring it missing changes nothing")));
        }
        missing.push(c);
    }
    Ok(Simulated::new(rows, block, parts, Some(p), missing, true))
}
