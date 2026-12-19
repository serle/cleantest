//! `SimLoader`: a test's dynamic linker, serving the world's `libraries:`. A file declared
//! simulated is a synthetic object whose symbols are the rows of the linked block that simulates
//! it: its fakes, its data exports and its thread-locals. One declared `absent`, or not declared,
//! answers glibc's absence; one declared `fails:` answers its loader text; one under
//! `backend: real` or `backend: software` is the real dynamic linker's.
//!
//! ```text
//!  open("liba.so.1") ──▶ liba's rows ── needs: libb.so.1 ──▶ both in the link map, each once
//!  open_set([a, b])  ──▶ one token whose lookups search a, then b
//!  symbol(lib, "x")  ──▶ a fake's address │ the world's instance of an export │ this thread's
//!                        instance of a thread-local
//! ```
//!
//! A synthetic library is in the link map once it is present at start-up (`preloaded:`) or
//! opened, in that order, as the real linker lists its objects, and only one present at
//! start-up or opened `GLOBAL` takes part in the global scope. Which were opened, in what order
//! and how, is kept in atomics, so the record takes no lock a fork could find held.

use core::{
    ffi::{CStr, c_void},
    panic::Location,
    ptr::NonNull,
};
use std::{
    borrow::ToOwned,
    ffi::CString,
    format,
    path::PathBuf,
    string::String,
    sync::{Arc, Mutex, PoisonError},
    vec::Vec,
};

use worldports::{Issuer, Library, LoadFailure, LoadFlags, LoadedObject, Loader};
use worldports_host::DlLoader;

use super::{
    Journal, Process,
    alloc_depth::WorldCall,
    os::declined_panic,
    provider::{Found, Libraries, Served},
};

/// A test's dynamic linker, answering from the world's `libraries:` declaration.
///
/// The main program is the test binary; it answers no symbol. A synthetic library's tokens are
/// its world's own, carrying its loader's [`Issuer`]: one handed to another world's loader fails
/// the test. A library routed to the real linker answers [`struct@DlLoader`]'s tokens, which this loader
/// passes to the real linker.
#[derive(Clone)]
pub struct SimLoader {
    journal: Journal,
    issuer: Issuer,
    libraries: Arc<Libraries>,
    /// The world's state of its simulated libraries: where an export's instance lives.
    process: Arc<Process>,
    /// The sets opened together: a set's token is numbered past the files, by its place here.
    sets: Arc<Mutex<Vec<Vec<usize>>>>,
}

/// Which loader answers a token.
enum Owner {
    /// This world's: the main program or a synthetic library.
    World,
    /// The real linker's, for a library this world routes there.
    Real,
}

/// glibc's `dlerror()` text for a library no directory holds: the text that reads as a plain
/// absence.
fn absent_reason(soname: &CStr) -> String {
    format!("{}: cannot open shared object file: No such file or directory", soname.to_string_lossy())
}

impl core::fmt::Debug for SimLoader {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SimLoader").field("libraries", &self.libraries).finish_non_exhaustive()
    }
}

impl SimLoader {
    pub(crate) fn new(process: &Arc<Process>) -> Self {
        let libraries = Arc::clone(&process.libraries);
        Self {
            journal: process.journal.clone(),
            issuer: Issuer::fresh(),
            process: Arc::clone(process),
            libraries,
            sets: Arc::default(),
        }
    }
    /// A forked child's loader over its own world's `process`: the libraries its parent had opened
    /// are open in it, in the same order, and it answers its parent's tokens, since the child's
    /// memory holds the libraries the parent loaded.
    pub(crate) fn forked_from(parent: &SimLoader, process: &Arc<Process>) -> Self {
        let libraries = Arc::clone(&process.libraries);
        process.link_map.take_from(&parent.process.link_map);
        let sets = parent.sets.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Self {
            journal: process.journal.clone(),
            issuer: parent.issuer,
            process: Arc::clone(process),
            libraries,
            sets: Arc::new(Mutex::new(sets)),
        }
    }
    #[track_caller]
    fn owner(&self, call: &str, issuer: Issuer) -> Option<Owner> {
        if issuer == self.issuer {
            return Some(Owner::World);
        }
        if issuer == DlLoader.issuer() && self.libraries.any_real() {
            return Some(Owner::Real);
        }
        let msg = self.journal.decline(
            "loader",
            call.to_owned(),
            format!("`w.loader().{call}(..)` was given a library or object of another world: a token is answered by the world that made it"),
            Location::caller(),
        );
        declined_panic(msg);
        None
    }
    /// The files a token's number names: a file's own, or a set's members in order.
    fn members(&self, raw: usize) -> Vec<usize> {
        match raw.checked_sub(self.libraries.len() + 1) {
            Some(k) => self.sets.lock().unwrap_or_else(PoisonError::into_inner).get(k).cloned().unwrap_or_default(),
            None => Vec::from([raw]),
        }
    }
    /// The loaded object a token's number names: a simulated library's, the main program's
    /// (`0`), or an open set's own, which is none of its members'.
    fn object(&self, raw: usize) -> LoadedObject {
        LoadedObject::new(raw, self.issuer, self.libraries.simulated_at(raw).map(|s| s.name))
    }
    /// The address of `name` in the simulated library `raw`, bound to `version` when one is
    /// given: a fake's, the world's instance of an export, or the calling thread's instance of a
    /// thread-local. `None` when the scenario declares the symbol missing.
    fn lookup(&self, raw: usize, name: &CStr, version: Option<&CStr>) -> Option<NonNull<c_void>> {
        self.members(raw).into_iter().find_map(|raw| {
            let s = self.libraries.simulated_at(raw)?;
            if s.lacks(name) {
                return None;
            }
            let symbol = name.to_str().ok()?;
            let found = match version {
                None => s.rows.symbol(symbol),
                Some(v) => s.rows.versioned_symbol(symbol, v.to_str().ok()?),
            }?;
            let at = match found {
                Found::Fake(row) => row.address.get().cast_mut().cast::<c_void>(),
                Found::Export(row) => core::ptr::without_provenance_mut(self.process.library.address(s.rows.file, row, false)),
                Found::ThreadLocal(row) => core::ptr::without_provenance_mut(self.process.library.address(s.rows.file, row, true)),
            };
            NonNull::new(at)
        })
    }
    /// The simulated library and symbol an address is the start of: a fake's function, or an
    /// instance of an export or a thread-local.
    fn holder(&self, addr: NonNull<c_void>) -> Option<(usize, &'static str)> {
        let fake = self
            .libraries
            .live()
            .find_map(|(raw, s)| s.rows.fakes.iter().find(|r| r.address.get().addr() == addr.addr().get()).map(|r| (raw, r.symbol)));
        fake.or_else(|| {
            let (file, symbol) = self.process.library.holder(addr.addr().get())?;
            self.libraries.find(file).map(|(raw, _)| (raw, symbol))
        })
    }
    fn found(&self, op: &str, what: &str, found: Option<NonNull<c_void>>) -> Option<NonNull<c_void>> {
        self.journal.record_text("loader", op, format!("{what} {}", if found.is_some() { "found" } else { "absent" }));
        found
    }
}

// SAFETY: a synthetic library's symbols are the rows of its block: a fake is a function item that
// lives for the process, and an export's or a thread-local's address is an allocation of the
// row's own layout, holding its first value, that lives as long as the world (a thread-local's
// is its calling thread's own); every other lookup is the real linker's (`DlLoader`'s), answered
// unchanged; the main program answers none.
unsafe impl Loader for SimLoader {
    fn issuer(&self) -> Issuer {
        let _world = WorldCall::enter();
        self.issuer
    }
    fn in_process(&self, soname: &CStr) -> Option<Library> {
        let _world = WorldCall::enter();
        let shown = soname.to_string_lossy();
        match soname.to_str().ok().and_then(|n| self.libraries.find(n)) {
            Some((_, Served::Real)) => DlLoader.in_process(soname),
            Some((raw, Served::Simulated(s))) if self.process.link_map.holds(raw) => {
                let how = if s.preloaded { "preloaded" } else { "opened" };
                self.journal.record_text("loader", "in_process", format!("{shown} {how}"));
                Some(Library::new(raw, self.issuer))
            }
            _ => {
                self.journal.record_text("loader", "in_process", format!("{shown} absent"));
                None
            }
        }
    }
    unsafe fn open(&self, soname: &CStr, flags: LoadFlags) -> Result<Library, LoadFailure> {
        let _world = WorldCall::enter();
        let shown = soname.to_string_lossy();
        // `dlopen` refuses a mode with neither `NOW` nor `LAZY` before it looks for the file, so
        // the test world does too, in glibc's words.
        if !flags.contains(LoadFlags::NOW) && !flags.contains(LoadFlags::LAZY) {
            self.journal.record_text("loader", "open", format!("{shown} EINVAL: neither NOW nor LAZY"));
            return Err(LoadFailure::NotLoaded {
                soname: soname.to_owned(),
                reason: format!("{shown}: invalid mode for dlopen(): Invalid argument"),
            });
        }
        match soname.to_str().ok().and_then(|n| self.libraries.find(n)) {
            Some((raw, Served::Simulated(_))) => {
                // A needed file that does not load fails the open, as the real loader's does.
                if let Some(reason) = soname.to_str().ok().and_then(|n| self.libraries.unmet_need(n)) {
                    self.journal.record_text("loader", "open", format!("{shown} not loaded: {reason}"));
                    return Err(LoadFailure::NotLoaded { soname: soname.to_owned(), reason });
                }
                self.journal.record_text("loader", "open", format!("{shown} (simulated)"));
                self.process.link_map.open(raw, flags.contains(LoadFlags::GLOBAL));
                Ok(Library::new(raw, self.issuer))
            }
            Some((_, Served::Fails(text))) => {
                self.journal.record_text("loader", "open", format!("{shown} fails, as declared"));
                Err(LoadFailure::NotLoaded {
                    soname: soname.to_owned(),
                    reason: text.clone(),
                })
            }
            Some((_, Served::Real)) => {
                self.journal.record_text("loader", "open", format!("{shown} (the real dynamic linker)"));
                // SAFETY: the caller discharges `Loader::open`'s contract for `soname`, the same
                // contract the real linker's loader states; this world routes the soname to it
                // unchanged.
                unsafe { DlLoader.open(soname, flags) }
            }
            Some((_, Served::Absent)) => {
                self.journal.record_text("loader", "open", format!("{shown} absent: the test's world declares it absent"));
                Err(LoadFailure::Absent {
                    soname: soname.to_owned(),
                    reason: absent_reason(soname),
                })
            }
            None => {
                self.journal.record_text("loader", "open", format!("{shown} absent: the test's world does not declare it"));
                Err(LoadFailure::Absent {
                    soname: soname.to_owned(),
                    reason: absent_reason(soname),
                })
            }
        }
    }
    unsafe fn open_set(&self, members: &[&CStr], flags: LoadFlags) -> Result<Library, LoadFailure> {
        let _world = WorldCall::enter();
        let names: Vec<String> = members.iter().map(|m| m.to_string_lossy().into_owned()).collect();
        let shown = names.join(", ");
        let real = |n: &String| matches!(self.libraries.find(n), Some((_, Served::Real)));
        if !names.is_empty() && names.iter().all(real) {
            self.journal.record_text("loader", "open_set", format!("{shown} (the real dynamic linker)"));
            // SAFETY: the caller discharges `Loader::open_set`'s contract for these members, the
            // same contract the real linker's loader states; this world routes them unchanged.
            return unsafe { DlLoader.open_set(members, flags) };
        }
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        match self.libraries.open_set(&names) {
            Ok(raws) => {
                self.journal.record_text("loader", "open_set", format!("{shown} (simulated)"));
                for raw in &raws {
                    self.process.link_map.open(*raw, flags.contains(LoadFlags::GLOBAL));
                }
                let mut sets = self.sets.lock().unwrap_or_else(PoisonError::into_inner);
                sets.push(raws);
                Ok(Library::new(self.libraries.len() + sets.len(), self.issuer))
            }
            Err(e) => {
                self.journal.record_text("loader", "open_set", format!("{shown} not loaded: {e}"));
                Err(e)
            }
        }
    }
    fn main_program(&self) -> Library {
        let _world = WorldCall::enter();
        Library::new(0, self.issuer)
    }
    #[track_caller]
    fn symbol(&self, lib: Library, name: &CStr) -> Option<NonNull<c_void>> {
        let _world = WorldCall::enter();
        match self.owner("symbol", lib.issuer())? {
            Owner::Real => DlLoader.symbol(lib, name),
            Owner::World => self.found("symbol", &name.to_string_lossy(), self.lookup(lib.raw(), name, None)),
        }
    }
    #[track_caller]
    fn versioned_symbol(&self, lib: Library, name: &CStr, version: &CStr) -> Option<NonNull<c_void>> {
        let _world = WorldCall::enter();
        match self.owner("versioned_symbol", lib.issuer())? {
            Owner::Real => DlLoader.versioned_symbol(lib, name, version),
            Owner::World => {
                let what = format!("{}@{}", name.to_string_lossy(), version.to_string_lossy());
                self.found("versioned_symbol", &what, self.lookup(lib.raw(), name, Some(version)))
            }
        }
    }
    /// The first object in link-map order whose definition of `name` is in the global scope:
    /// a synthetic library present at start-up or opened `GLOBAL`, then, when the world routes
    /// any library to it, the real linker's global scope.
    fn global_symbol(&self, name: &CStr) -> Option<NonNull<c_void>> {
        let _world = WorldCall::enter();
        let found = self.process.link_map.simulated(true).into_iter().find_map(|raw| self.lookup(raw, name, None));
        let found = found.or_else(|| self.libraries.any_real().then(|| DlLoader.global_symbol(name)).flatten());
        self.found("global_symbol", &name.to_string_lossy(), found)
    }
    fn global_versioned_symbol(&self, name: &CStr, version: &CStr) -> Option<NonNull<c_void>> {
        let _world = WorldCall::enter();
        let found = self.process.link_map.simulated(true).into_iter().find_map(|raw| self.lookup(raw, name, Some(version)));
        let found = found.or_else(|| self.libraries.any_real().then(|| DlLoader.global_versioned_symbol(name, version)).flatten());
        self.found("global_versioned_symbol", &format!("{}@{}", name.to_string_lossy(), version.to_string_lossy()), found)
    }
    #[track_caller]
    fn object_of(&self, lib: Library) -> LoadedObject {
        let _world = WorldCall::enter();
        match self.owner("object_of", lib.issuer()) {
            Some(Owner::Real) => DlLoader.object_of(lib),
            _ => self.object(lib.raw()),
        }
    }
    fn object_at(&self, addr: NonNull<c_void>) -> Option<LoadedObject> {
        let _world = WorldCall::enter();
        match self.holder(addr) {
            Some((raw, _)) => Some(self.object(raw)),
            None if self.libraries.any_real() => DlLoader.object_at(addr),
            None => None,
        }
    }
    fn is_undefined_at(&self, addr: NonNull<c_void>) -> bool {
        let _world = WorldCall::enter();
        // A fake is a definition; an address no fake holds is the real linker's question.
        self.holder(addr).is_none() && self.libraries.any_real() && DlLoader.is_undefined_at(addr)
    }
    #[track_caller]
    fn file_of(&self, obj: LoadedObject) -> Option<PathBuf> {
        let _world = WorldCall::enter();
        match self.owner("file_of", obj.issuer())? {
            Owner::Real => DlLoader.file_of(obj),
            // The main program's link-map name is empty, so no path, as the real linker answers;
            // a synthetic library's is its soname.
            Owner::World => self.libraries.get(obj.raw()).map(|(soname, _)| PathBuf::from(soname)),
        }
    }
    fn mapped_file_at(&self, addr: NonNull<c_void>) -> Option<PathBuf> {
        let _world = WorldCall::enter();
        match self.holder(addr) {
            Some((raw, _)) => self.libraries.simulated_at(raw).map(|s| PathBuf::from(s.mapped().to_string_lossy().into_owned())),
            None if self.libraries.any_real() => DlLoader.mapped_file_at(addr),
            None => None,
        }
    }
    fn symbol_at(&self, addr: NonNull<c_void>) -> Option<CString> {
        let _world = WorldCall::enter();
        match self.holder(addr) {
            Some((_, symbol)) => CString::new(symbol).ok(),
            None if self.libraries.any_real() => DlLoader.symbol_at(addr),
            None => None,
        }
    }
    /// The main program, then the synthetic libraries present at start-up, then those opened, in
    /// open order, then each open set's own object, then the real linker's objects when it
    /// routes any.
    fn link_map(&self) -> Vec<LoadedObject> {
        let _world = WorldCall::enter();
        let mut map = Vec::from([self.object(0)]);
        map.extend(self.process.link_map.simulated(false).into_iter().map(|raw| self.object(raw)));
        let sets = self.sets.lock().unwrap_or_else(PoisonError::into_inner).len();
        map.extend((1..=sets).map(|k| self.object(self.libraries.len() + k)));
        if self.libraries.any_real() {
            map.extend(DlLoader.link_map().into_iter().skip(1));
        }
        map
    }
}
