//! The capabilities a test may require (`requires: [toy]`): the names the world keeps, and the host a linked crate's probe looks at.
//!
//! The world builds in no capability of its own. A name under `requires:` is a capability of
//! the test's type, or a probe a linked crate declares (`probes:` in its `library_fakes!` block),
//! which looks at the machine: a device node, a class directory.

use core::cell::RefCell;
use std::{
    format,
    path::{Path, PathBuf},
    string::String,
};

/// The capabilities the world keeps the names of, each with what it would probe.
///
/// Each is spelled `world.<name>`, a type may not declare one, and a scenario that requires one is
/// refused, saying what it is.
///
/// A type's capability may not start with `world.`. Each entry's text is what
/// a refusal quotes.
pub const LATER_CAPABILITIES: &[(&str, &str)] = &[
    ("world.docker", "the Docker runner"),
    ("world.process_compose", "the process-compose runner"),
    ("world.children", "the world's children"),
    ("world.userns", "an unprivileged user namespace for the world's children"),
    ("world.mig", "a GPU's MIG partitions"),
    ("world.real_mount.ext4", "a real ext4 mount under a declared path"),
    ("world.real_mount.hugetlbfs", "a real hugetlbfs mount under a declared path"),
    ("world.secretmem", "the real host's `memfd_secret`"),
];

/// The bare names of those, refused for good naming the `world.` spelling: a bare
/// name is never a built-in, so a type that took one would read as the world's.
const BARE_LATER: &[(&str, &str)] = &[
    ("docker", "world.docker"),
    ("process-compose", "world.process_compose"),
    ("mig", "world.mig"),
    ("children", "world.children"),
];

/// Returns why a capability name is not the type's to declare, or `None`: a name the world keeps,
/// the bare name of one, or a name under the world's prefix.
#[must_use]
pub fn reserved_capability(name: &str) -> Option<String> {
    if let Some((_, spelled)) = BARE_LATER.iter().find(|(n, _)| *n == name) {
        let what = LATER_CAPABILITIES.iter().find(|(n, _)| n == spelled).map_or("", |(_, w)| *w);
        return Some(format!(
            "`{name}` is a name the world keeps ({what}), and cleantest has no probe for it: name your own capability differently"
        ));
    }
    if let Some((_, what)) = LATER_CAPABILITIES.iter().find(|(n, _)| *n == name) {
        return Some(format!(
            "`{name}` is a name the world keeps ({what}), and cleantest has no probe for it: declare a capability of your own, outside `world.`"
        ));
    }
    name.starts_with("world.")
        .then(|| format!("`{name}`: a capability under `world.` is the world's, and a type's may not start with `world.`"))
}

std::thread_local! {
    /// The directory this thread's probes read as `/`: none, the real root.
    static HOST_ROOT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Runs `f` with this thread's probes reading `root` as the host's `/`: a test's fake host, which
/// holds only the devices and files the test put there.
#[doc(hidden)]
pub fn with_host_root<R>(root: &Path, f: impl FnOnce() -> R) -> R {
    let before = HOST_ROOT.with(|r| r.replace(Some(root.to_path_buf())));
    // Put back even when `f` panics, so a failing test leaves the thread probing the real host.
    struct Restore(Option<PathBuf>);
    impl Drop for Restore {
        fn drop(&mut self) {
            HOST_ROOT.with(|r| *r.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(before);
    f()
}

/// The host's absolute path `path`, under this thread's fake root when it has one.
/// Whether a test reads a directory as the host's `/` on this thread.
pub(crate) fn has_host_root() -> bool {
    HOST_ROOT.with(|r| r.borrow().is_some())
}

/// `path` on the host a probe looks at: under the fake host's directory while a test reads one.
pub(crate) fn host(path: &str) -> PathBuf {
    HOST_ROOT.with(|r| r.borrow().as_ref().map_or_else(|| PathBuf::from(path), |root| root.join(path.trim_start_matches('/'))))
}
