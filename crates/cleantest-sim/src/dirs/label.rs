//! The seed a world ran under, written beside its directory for a person who looks at the disk.
//!
//! ```text
//! <slug>-<ordinal>/                              the directory, and the one name anything opens
//! <slug>-<ordinal>.seed-0x2a -> <slug>-<ordinal>   its label: a link
//! ```
//!
//! The directory's own name never holds the seed, so nothing a program can read of it (a real
//! path, a descriptor's link, a line of its maps, a path's length) changes with the seed, and
//! every report shows one form. [`labelled`] alone writes the name, and [`world_of`] alone reads it.

use std::{
    ffi::OsStr,
    format, fs,
    os::unix::fs::symlink,
    path::Path,
    string::{String, ToString},
};

/// What stands between a world's name and its seed. A world's name holds no `.`.
const SEED: &str = ".seed-0x";

/// Returns the label of the world `name` run under `seed`: the seed as `CLEANTEST_SEED` takes it.
pub(crate) fn labelled(name: &str, seed: u64) -> String {
    format!("{name}{SEED}{seed:x}")
}

/// Returns the world an entry's `name` stands for, and the seed it says: a directory's own name
/// says none.
pub(crate) fn world_of(name: &str) -> (&str, Option<u64>) {
    let parts = name.split_once(SEED);
    parts.and_then(|(world, seed)| Some((world, Some(u64::from_str_radix(seed, 16).ok()?)))).unwrap_or((name, None))
}

/// Returns the seed the label of the world directory `dir` says, if one stands beside it.
pub(super) fn seed_of(dir: &Path) -> Option<u64> {
    labels(dir).map(|(_, seed)| seed).next()
}

/// Makes `seed` the one label of the world directory `dir`; with `None` it has none after. A
/// label that cannot be written is left out: nothing depends on one.
pub(super) fn set(dir: &Path, seed: Option<u64>) {
    if cfg!(miri) {
        return;
    }
    for (old, _) in labels(dir) {
        let _ = fs::remove_file(old);
    }
    if let (Some(seed), Some(name)) = (seed, dir.file_name()) {
        let _ = symlink(name, dir.with_file_name(labelled(&name.to_string_lossy(), seed)));
    }
}

/// The labels beside the world directory `dir`, with the seed each says.
fn labels(dir: &Path) -> impl Iterator<Item = (std::path::PathBuf, u64)> {
    let name = dir.file_name().map(OsStr::to_string_lossy).unwrap_or_default().to_string();
    let beside = dir.parent().and_then(|p| fs::read_dir(p).ok()).into_iter().flatten().flatten();
    beside.filter_map(move |entry| {
        let found = entry.file_name();
        let (world, seed) = world_of(found.to_str()?);
        (world == name && entry.file_type().ok()?.is_symlink()).then_some((entry.path(), seed?))
    })
}
