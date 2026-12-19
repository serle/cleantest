//! `cargo xtask private-paths`: no tracked file names what only its author has: the repository's
//! private design-notes folder, which `.gitignore` keeps out of every commit, a design document or
//! a section of one, a path in a home directory, or a device of one machine.
//!
//! A citation of such a path points the reader at something that does not exist for them: what
//! it cites belongs inline (the reason in a few words, the result quoted), and a path a program needs comes from the
//! environment or the repository. The one mention allowed is the ignore rule itself, a line of
//! `.gitignore` that is exactly the rule.
//!
//! What it reads is the index's blob of each tracked file, the content a commit records, and the
//! working-tree copy where that differs. What it does not see, stated rather than guessed at: a
//! path a program assembles at run time (a home directory's path joined from parts, or from the
//! environment's home), and a file in an encoding it does not read (UTF-32) or compressed (gzip),
//! whose bytes hold no path as text.

mod matchers;
#[cfg(test)]
mod tests;
mod tracked;

use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::{self, Command},
};

use matchers::{NOTES, Private, climbs_out, private};
use tracked::{Content, Tracked, tracked};

use crate::error::Error;

/// A citation this lane must catch, planted over the tracked files as they are.
enum Plant {
    /// A line appended to a tracked text file.
    Line(&'static str, &'static str),
    /// A tracked file of these bytes, then this text (one not UTF-8, one UTF-16, one under the
    /// notes folder).
    Bytes(&'static str, &'static [u8], &'static str),
    /// A tracked symlink with this target.
    Link(&'static str, &'static str),
    /// A file of this line staged in a scratch repository, then changed in its working tree as
    /// `Then` says: the index's blob is what a commit records.
    Staged(&'static str, &'static str, Then),
}

/// What a [`Plant::Staged`] does to the working file after staging it.
#[derive(Clone, Copy)]
enum Then {
    /// Writes it back without the line.
    Reverted,
    /// Deletes it.
    Deleted,
}

/// The plants: one of each kind in each kind of file the lane reads, and each spelling a path
/// may take.
const PLANTS: [Plant; 20] = [
    Plant::Line("docs/README.md", concat!("The section map is in `", ".", "notes/fold/section-map.md`.")),
    Plant::Line("crates/cleantest/src/lib.rs", concat!("//! Design: ", ".", "notes/world/record.md")),
    Plant::Line("docs/guide/21-catalogues.md", concat!("The probe's output is in `", "~", "/probes/out.txt`.")),
    Plant::Line("xtask/world-lint/lane.yaml", concat!("SRC = '/", "home", "/someone/scratch/src'")),
    Plant::Line("README.md", concat!("The design is in `docs/", "spec/00-context.md`.")),
    Plant::Line("crates/cleantest/src/lib.rs", "// The order is fixed (\u{a7}4.1)."),
    Plant::Line("docs/README.md", concat!("device: roce", "p1s0f0")),
    Plant::Line("xtask/world-lint/lane.yaml", concat!("# cd \"$", "HOME\"/projects/rust/x")),
    Plant::Line("xtask/world-lint/lane.yaml", concat!("# D=$", "{HOME:-/root}/projects/rust/x")),
    Plant::Line("docs/README.md", concat!("{\"tree\": \"\\/", "home\\/someone\\/projects\"}")),
    Plant::Line("docs/README.md", concat!("see %2E", "notes%2Fworld for the map")),
    Plant::Line("docs/README.md", concat!("url = %7E", "/projects/rust/x")),
    Plant::Line("deny.toml", concat!("allow-registry = [\"sparse+http:", "//registry:8000/api/v1/crates/\"]")),
    Plant::Bytes("xtask/plant-latin1.txt", b"caf\xe9", concat!(": see ", ".", "notes/world/record.md\n")),
    Plant::Bytes("xtask/plant-utf16.txt", b"\xff\xfe$\x00H\x00O\x00M\x00E\x00/\x00x\x00\n\x00", ""),
    Plant::Link("xtask/plant-link", concat!("/", "home", "/someone/projects/x")),
    Plant::Link("xtask/plant-climb", concat!("../../../", "home", "/someone/projects/x")),
    Plant::Bytes(concat!(".", "notes/forced.md"), b"", "a design note, force-added\n"),
    Plant::Staged("staged.md", concat!("see ", ".", "notes/world/record.md"), Then::Reverted),
    Plant::Staged("staged.md", concat!("SRC = '/", "home", "/someone/scratch/src'"), Then::Deleted),
];

/// Checks every tracked file under `root`.
///
/// # Errors
///
/// Returns [`Error::PrivatePaths`] with the number of lines naming a private path, or the error
/// of listing or reading the tracked files.
pub(crate) fn run(root: &Path) -> Result<(), Error> {
    let files = tracked(root)?;
    let found = citations(&files);
    for line in &found {
        println!("private-paths: {line}");
    }
    if found.is_empty() {
        println!(
            "private-paths: {} tracked files, none names what no clone has",
            files.iter().map(|f| &f.path).collect::<BTreeSet<_>>().len()
        );
        Ok(())
    } else {
        Err(Error::PrivatePaths(found.len()))
    }
}

/// Plants each of [`PLANTS`] over the tracked files as they are, or in a scratch repository
/// for a staged one, each of which the check must catch.
///
/// # Errors
///
/// Returns [`Error::PrivatePathsPlants`] with the number missed, or the error of listing or
/// reading the tracked files, or of making the scratch repository.
pub(crate) fn plants(root: &Path) -> Result<(), Error> {
    let mut missed = 0;
    for plant in &PLANTS {
        let (files, file, shown) = match plant {
            Plant::Line(file, line) => {
                let mut files = tracked(root)?;
                for f in &mut files {
                    if let (true, Content::Bytes(b)) = (f.path == Path::new(file), &mut f.content) {
                        b.extend_from_slice(format!("\n{line}\n").as_bytes());
                    }
                }
                (files, *file, format!("`{line}`"))
            }
            Plant::Bytes(file, bytes, text) => {
                let mut files = tracked(root)?;
                files.push(Tracked {
                    path: PathBuf::from(file),
                    content: Content::Bytes([bytes, text.as_bytes()].concat()),
                    staged: false,
                });
                (files, *file, String::new())
            }
            Plant::Link(file, target) => {
                let mut files = tracked(root)?;
                files.push(Tracked {
                    path: PathBuf::from(file),
                    content: Content::Link((*target).to_owned()),
                    staged: false,
                });
                (files, *file, format!("`{target}`"))
            }
            Plant::Staged(file, line, then) => (staged(file, line, *then)?, *file, format!("`{line}`")),
        };
        let found = citations(&files);
        match found.iter().find(|l| l.starts_with(&format!("{file}:")) && l.ends_with(&shown)) {
            Some(line) => println!("private-paths --plants: caught {line}"),
            None => {
                println!("private-paths --plants: MISSED the plant in {file}");
                missed += 1;
            }
        }
    }
    if missed == 0 { Ok(()) } else { Err(Error::PrivatePathsPlants(missed)) }
}

/// The tracked files of a scratch repository in which `file`, holding `line`, was staged and
/// then changed as `then` says; the repository is removed before this returns.
fn staged(file: &str, line: &str, then: Then) -> Result<Vec<Tracked>, Error> {
    let dir = env::temp_dir().join(format!("xtask-private-paths-{}", process::id()));
    let made = (|| {
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(Error::io(&dir))?;
        git(&dir, &["init", "-q"])?;
        let path = dir.join(file);
        fs::write(&path, format!("{line}\n")).map_err(Error::io(&path))?;
        git(&dir, &["add", file])?;
        match then {
            Then::Reverted => fs::write(&path, "nothing here\n").map_err(Error::io(&path))?,
            Then::Deleted => fs::remove_file(&path).map_err(Error::io(&path))?,
        }
        tracked(&dir)
    })();
    let _ = fs::remove_dir_all(&dir);
    made
}

/// Runs `git args` in `dir`.
fn git(dir: &Path, args: &[&str]) -> Result<(), Error> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().map_err(|source| Error::Spawn { program: "git", source })?;
    if out.status.success() { Ok(()) } else { Err(Error::command("git", args, &out.stderr)) }
}

/// Every tracked path under the notes folder, every symlink whose target names a private path or
/// climbs out of the repository, and every line naming one, in any of the encodings a file may be
/// read in, as `path:` (and line) with what it names, quoted, and whether only the index holds it;
/// `.gitignore`'s rule line passes.
fn citations(files: &[Tracked]) -> Vec<String> {
    let rule = format!("/{NOTES}/");
    let mut out = Vec::new();
    let mut said = BTreeSet::new();
    for f in files {
        let shown = f.path.display();
        let staged = if f.staged { " (as staged in the index)" } else { "" };
        let mut say = |line: String| {
            if said.insert(line.clone()) {
                out.push(line);
            }
        };
        if f.path.components().any(|c| c.as_os_str() == NOTES) {
            say(format!("{shown}: is tracked under the private design notes, which no clone has: `{shown}`"));
            continue;
        }
        match &f.content {
            Content::Link(target) => {
                let kind = private(target).or_else(|| climbs_out(&f.path, target).then_some(Private::Outside));
                if let Some(kind) = kind {
                    say(format!("{shown}: is a symlink that {}{staged}, which no clone has: `{target}`", kind.says()));
                }
            }
            Content::Bytes(bytes) => {
                let ignore = f.path == Path::new(".gitignore");
                let mut seen = BTreeSet::new();
                for (encoding, text) in texts(bytes) {
                    for (i, line) in text.lines().enumerate() {
                        if ignore && line.trim() == rule {
                            continue;
                        }
                        if let Some(kind) = private(line)
                            && seen.insert(i)
                        {
                            say(format!("{shown}:{}: {}{encoding}{staged}, which no clone has: `{}`", i + 1, kind.says(), line.trim()));
                        }
                    }
                }
            }
        }
    }
    out
}

/// The texts `bytes` reads as: UTF-8, with any invalid byte replaced, and, for a file with a
/// UTF-16 byte-order mark or a NUL byte, UTF-16 in each byte order; each with the words the
/// refusal adds for its encoding.
fn texts(bytes: &[u8]) -> Vec<(&'static str, String)> {
    let mut out = vec![("", String::from_utf8_lossy(bytes).into_owned())];
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) || bytes.contains(&0) {
        let units = |f: fn([u8; 2]) -> u16| bytes.as_chunks::<2>().0.iter().map(|&c| f(c)).collect::<Vec<u16>>();
        let decode = |u: Vec<u16>| char::decode_utf16(u).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).filter(|&c| c != '\u{feff}').collect::<String>();
        out.push((" (read as UTF-16LE)", decode(units(u16::from_le_bytes))));
        out.push((" (read as UTF-16BE)", decode(units(u16::from_be_bytes))));
    }
    out
}
