//! The tracked files as the lane reads them: each path's blob in the index, which is what the
//! next commit records, and its working-tree copy where that differs, which a `git commit -a`
//! would record.

use std::{
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

use crate::error::Error;

/// A tracked file's content as the lane reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Content {
    /// A file's bytes, whatever their encoding.
    Bytes(Vec<u8>),
    /// A symlink's target.
    Link(String),
}

/// A tracked path and what one copy of it holds.
pub(super) struct Tracked {
    /// The path, relative to the repository's root.
    pub(super) path: PathBuf,
    /// What this copy holds.
    pub(super) content: Content,
    /// Whether this copy is the index's blob where the working tree differs from it or has
    /// deleted the file: the content a commit records but no working file shows.
    pub(super) staged: bool,
}

/// The tracked files under `root` (`git ls-files -s`), each as its index blob (`git cat-file
/// --batch`) and, where it differs, its working-tree copy: a symlink as its target, any other
/// file as its bytes. A submodule (mode 160000) holds nothing to read.
pub(super) fn tracked(root: &Path) -> Result<Vec<Tracked>, Error> {
    let args = ["ls-files", "-s", "-z"];
    let out = Command::new("git").arg("-C").arg(root).args(args).output().map_err(|source| Error::Spawn { program: "git", source })?;
    if !out.status.success() {
        return Err(Error::command("git", &args, &out.stderr));
    }
    let mut entries = Vec::new();
    for entry in out.stdout.split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let entry = String::from_utf8_lossy(entry);
        let Some((meta, name)) = entry.split_once('\t') else { continue };
        let mut meta = meta.split(' ');
        let (Some(mode), Some(sha)) = (meta.next(), meta.next()) else { continue };
        if mode != "160000" {
            entries.push((mode == "120000", sha.to_owned(), PathBuf::from(name)));
        }
    }
    let blobs = blobs(root, entries.iter().map(|(_, sha, _)| sha.as_str()))?;
    let mut files = Vec::new();
    for ((link, _, rel), blob) in entries.into_iter().zip(blobs) {
        let path = root.join(&rel);
        let staged = blob.map(|b| if link { Content::Link(String::from_utf8_lossy(&b).into_owned()) } else { Content::Bytes(b) });
        let working = if link {
            fs::read_link(&path).map(|t| Content::Link(t.to_string_lossy().into_owned()))
        } else {
            fs::read(&path).map(Content::Bytes)
        };
        let working = match working {
            Ok(c) => Some(c),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(Error::io(&path)(e)),
        };
        match (staged, working) {
            (Some(s), Some(w)) if s == w => files.push(Tracked { path: rel, content: w, staged: false }),
            (staged, working) => {
                if let Some(s) = staged {
                    files.push(Tracked {
                        path: rel.clone(),
                        content: s,
                        staged: true,
                    });
                }
                if let Some(w) = working {
                    files.push(Tracked { path: rel, content: w, staged: false });
                }
            }
        }
    }
    Ok(files)
}

/// The blobs `shas` name, in order, read by one `git cat-file --batch`; `None` for one the
/// object store lacks.
fn blobs<'a>(root: &Path, shas: impl Iterator<Item = &'a str>) -> Result<Vec<Option<Vec<u8>>>, Error> {
    let args = ["cat-file", "--batch"];
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| Error::Spawn { program: "git", source })?;
    let input: String = shas.map(|s| format!("{s}\n")).collect();
    let count = input.lines().count();
    let mut stdin = child.stdin.take().ok_or_else(|| Error::command("git", &args, b"no stdin"))?;
    // Fed from a thread, so a full stdout pipe never stalls the write.
    let feeder = thread::spawn(move || stdin.write_all(input.as_bytes()));
    let out = child.wait_with_output().map_err(|source| Error::Spawn { program: "git", source })?;
    let fed = feeder.join().unwrap_or_else(|_| Err(io::Error::other("the feeding thread panicked")));
    if !out.status.success() || fed.is_err() {
        return Err(Error::command("git", &args, &out.stderr));
    }
    let mut rest = out.stdout.as_slice();
    let mut blobs = Vec::with_capacity(count);
    for _ in 0..count {
        let Some(end) = rest.iter().position(|&b| b == b'\n') else { break };
        let header = String::from_utf8_lossy(&rest[..end]).into_owned();
        rest = &rest[end + 1..];
        let size = header.rsplit(' ').next().and_then(|s| s.parse::<usize>().ok());
        match size {
            Some(size) if !header.ends_with(" missing") && rest.len() > size => {
                blobs.push(Some(rest[..size].to_vec()));
                rest = &rest[size + 1..];
            }
            _ => blobs.push(None),
        }
    }
    if blobs.len() == count {
        Ok(blobs)
    } else {
        Err(Error::command("git", &args, b"fewer objects than asked for"))
    }
}
