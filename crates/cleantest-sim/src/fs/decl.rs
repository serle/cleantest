//! `world: fs:` as a scenario declares it: the files and directories the test starts with, and
//! the paths on a real filesystem.

use std::{collections::BTreeMap, format, string::String, vec::Vec};

use serde::{Deserialize, de::IgnoredAny};

use super::real;
use crate::{WorldError, error::refused};

/// `world: fs:`: the files the test starts with.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FsDecl {
    /// Each file's path and contents.
    #[serde(default)]
    pub(crate) files: BTreeMap<String, String>,
    /// Reads only to refuse it: faults live under `world.faults`, keyed by point.
    #[serde(default)]
    faults: Option<IgnoredAny>,
    /// Empty directories, made with their parents (mode 0755) before the start.
    #[serde(default)]
    pub(crate) dirs: Vec<String>,
    /// Paths on a real ext4 or hugetlbfs.
    #[serde(default)]
    pub(crate) mounts: BTreeMap<String, real::MountDecl>,
}

impl FsDecl {
    /// Checks the declaration's own errors, before anything is built.
    pub(crate) fn check(&self) -> Result<(), WorldError> {
        if self.faults.is_some() {
            return Err(refused(
                "world.fs.faults",
                "faults live in one map under `world.faults`, keyed by the call's point: `world: { faults: { fs.read_to_string: { fail: EIO, path: /etc/desk.toml } } }`",
            ));
        }
        real::check(&self.mounts, &self.files)?;
        if let Some(p) = self.files.keys().find(|p| !p.starts_with('/')) {
            return Err(refused("world.fs.files", format!("`{p}` is not absolute; a declared file names its full path")));
        }
        if let Some(p) = self.dirs.iter().find(|p| !p.starts_with('/')) {
            return Err(refused("world.fs.dirs", format!("`{p}` is not absolute; a declared directory names its full path")));
        }
        for (key, p) in self.files.keys().map(|p| ("files", p)).chain(self.dirs.iter().map(|p| ("dirs", p))) {
            let top = p.trim_start_matches('/').split('/').next().unwrap_or("");
            if ["proc", "sys"].contains(&top) || (top == "dev" && !p.starts_with("/dev/shm/")) {
                return Err(refused(
                    format!("world.fs.{key}"),
                    format!("`{p}` is a view of the machine, whose facts are declared once under `world.host` (`kernel`, `numa`, `thp`, `vm`, `cgroup`, `mounts`, `devices`), never as files"),
                ));
            }
        }
        Ok(())
    }
}
