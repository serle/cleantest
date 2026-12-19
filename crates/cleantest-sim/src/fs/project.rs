//! `/proc`, `/sys` and `/dev` as the host model shows them: a path there is answered from the
//! model, never from the real machine. A read materialises the model's text as a real
//! file under `<world>/view/` at that moment, so a C library given `real_path` reads the same
//! bytes; a write goes to the model (`nr_hugepages`, a THP mode), whose answer is the call's.

use std::{
    borrow::ToOwned,
    ffi::OsStr,
    format, fs, io,
    os::unix::fs::symlink,
    path::{Component, Path, PathBuf},
    string::String,
    vec::Vec,
};

use cleantest_machine::Projection;

use super::{Shared, SimFs};
use crate::{Process, os::LiveMapping};

/// Returns the names of `p` with `.`, `..` and repeated `/` resolved, as the world maps a path:
/// `/d/./a/../b` is `["d", "b"]`. The world's one path normaliser.
pub(crate) fn parts(p: &Path) -> Vec<&OsStr> {
    let mut parts = Vec::new();
    for c in p.components() {
        match c {
            Component::Prefix(_) | Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(n) => parts.push(n),
        }
    }
    parts
}

/// Returns whether the parts of a path are under `/proc`, `/sys` or `/dev`, where the machine
/// shows its views; a model mount there (`/dev/shm`) is the caller's to rule out.
pub(crate) fn is_view(parts: &[&OsStr]) -> bool {
    parts.first().is_some_and(|top| ["proc", "sys", "dev"].iter().any(|t| *top == *t))
}

impl Shared {
    /// The real file holding the model's answer for `path` now; `ENOENT` for a path the model
    /// does not project.
    pub(super) fn view(&self, path: &str) -> io::Result<PathBuf> {
        let root = self.process.machine.run()?.join("view");
        let real = root.join(path.trim_start_matches('/'));
        // A huge page is charged when the model reads its residency, not when it is touched: read
        // it now, so a pool's counters in `/proc` and `/sys` count every page touched so far. Every
        // view pays it (one `SEEK_DATA` per touched window, on a cold path). It does not publish
        // the pool to the blocks a forked child reads; `w.pool()` does.
        self.process.maps.refresh(&self.process.machine.host);
        let mappings = self.process.maps.list();
        let p = self.process.model().project(path, &mappings).ok_or_else(|| io::Error::from_raw_os_error(libc::ENOENT))?;
        materialise(&self.process, &mappings, path, &real, p)?;
        Ok(real)
    }

    /// A write to a projected path: the model's answer (`EACCES` for a read-only file).
    pub(super) fn write_view(&self, path: &str, bytes: &[u8]) -> io::Result<usize> {
        self.process.model().write(path, bytes)
    }
}

impl SimFs {
    /// The real file holding the machine's answer for the model path `model` (under `/proc`,
    /// `/sys` or `/dev`) now, for the kernel's own reads of it; `ENOENT` for a path the machine
    /// does not project.
    pub(crate) fn projected(&self, model: &str) -> io::Result<PathBuf> {
        self.0.view(model)
    }
}

/// Writes projection `p` of `path` at `real`; a directory's entries are made too, each of its
/// own kind, so `read_dir` lists them as the model does.
fn materialise(process: &Process, mappings: &[LiveMapping], path: &str, real: &Path, p: Projection) -> io::Result<()> {
    if let Some(d) = real.parent()
        && let Err(e) = fs::create_dir_all(d)
    {
        // A directory above was shown as the link it is (`/sys/dev/block/259:0`); the model
        // answers this path under it directly, so the directory takes the link's place.
        let Some(link) = d.ancestors().find(|a| a.symlink_metadata().is_ok_and(|m| m.is_symlink())) else {
            return Err(e);
        };
        fs::remove_file(link)?;
        fs::create_dir_all(d)?;
    }
    match p {
        Projection::File { text, .. } => {
            if real.is_dir() {
                fs::remove_dir_all(real)?;
            }
            fs::write(real, text)
        }
        Projection::Dir(entries) => {
            if real.exists() && !real.is_dir() {
                fs::remove_file(real)?;
            }
            fs::create_dir_all(real)?;
            for e in entries {
                let child = format!("{}/{e}", path.trim_end_matches('/'));
                let at = real.join(&e);
                if at.symlink_metadata().is_ok() {
                    continue;
                }
                match process.model().project(&child, mappings) {
                    Some(Projection::Dir(_)) => fs::create_dir_all(&at)?,
                    Some(Projection::Link(t)) => symlink(t, &at)?,
                    _ => fs::write(&at, "")?,
                }
            }
            Ok(())
        }
        Projection::Link(target) => {
            if real.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                fs::remove_dir_all(real)?;
            }
            let _ = fs::remove_file(real);
            symlink(target, real)
        }
    }
}

/// Returns the path the model knows `parts` by: `/proc/self/status`.
pub(crate) fn model_path(parts: &[&OsStr]) -> String {
    let mut s = String::new();
    for p in parts {
        s.push('/');
        s.push_str(&p.to_string_lossy());
    }
    if s.is_empty() { "/".to_owned() } else { s }
}
