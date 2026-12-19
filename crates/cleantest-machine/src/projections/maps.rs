//! `/proc/self/maps` and `/proc/self/smaps`: the process's mappings as the world recorded them,
//! one entry each, in the kernel's format.

use std::fmt::Write as _;

/// One mapping of the process, as its `maps` line and `smaps` entry show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmArea {
    /// Its first byte's address.
    pub start: usize,
    /// One past its last byte.
    pub end: usize,
    /// Whether it may be read (`r`, `rd`).
    pub read: bool,
    /// Whether it may be written (`w`, `wr`).
    pub write: bool,
    /// Whether it may be executed (`x`, `ex`).
    pub exec: bool,
    /// Whether it is shared (`s`) rather than private (`p`).
    pub shared: bool,
    /// What backs it, as the kernel names it: a file's path, `/memfd:x (deleted)`, or empty for
    /// anonymous memory.
    pub name: String,
    /// Its device and inode, `(0, 0)` for anonymous memory.
    pub file: (u64, u64),
    /// Whether its pages are locked (`VM_LOCKED`, `lo` in `VmFlags`).
    pub locked: bool,
    /// The huge page size of a hugetlb mapping (`ht` in `VmFlags`, and `KernelPageSize`).
    pub huge_page: Option<usize>,
}

impl VmArea {
    fn perms(&self) -> String {
        let (r, w, x) = (self.read, self.write, self.exec);
        let f = |on: bool, c: char| if on { c } else { '-' };
        [f(r, 'r'), f(w, 'w'), f(x, 'x'), if self.shared { 's' } else { 'p' }].iter().collect()
    }
    /// The entry's first line, `maps`' whole line.
    fn line(&self) -> String {
        let (dev, ino) = self.file;
        let dev = format!("{:02x}:{:02x}", (dev >> 8) & 0xfff, dev & 0xff);
        let head = format!("{:08x}-{:08x} {} 00000000 {dev} {ino}", self.start, self.end, self.perms());
        if self.name.is_empty() { head } else { format!("{head:<72} {}", self.name) }
    }
    /// The `VmFlags` line's flags, in the kernel's order.
    fn vm_flags(&self) -> String {
        let (r, w, x) = (self.read, self.write, self.exec);
        let mut f = Vec::new();
        for (on, n) in [(r, "rd"), (w, "wr"), (x, "ex"), (self.shared, "sh"), (true, "mr"), (true, "mw"), (true, "me")] {
            if on {
                f.push(n);
            }
        }
        if self.shared {
            f.push("ms");
        }
        if self.locked {
            f.push("lo");
        }
        if self.huge_page.is_some() {
            f.push("ht");
        }
        f.join(" ")
    }
}

/// `/proc/self/maps`: one line per mapping, by address.
pub(super) fn maps(areas: &[VmArea]) -> String {
    areas.iter().map(|a| format!("{}\n", a.line())).collect()
}

/// `/proc/self/smaps`: each mapping's line, its size and lock figures, and its `VmFlags`. The
/// model does not count resident pages, so `Rss` and the page counts are 0.
pub(super) fn smaps(areas: &[VmArea]) -> String {
    let mut s = String::new();
    for a in areas {
        let kb = (a.end - a.start) >> 10;
        let page = a.huge_page.unwrap_or(4096) >> 10;
        let _ = writeln!(s, "{}", a.line());
        for (k, v) in [
            ("Size", kb),
            ("KernelPageSize", page),
            ("MMUPageSize", page),
            ("Rss", 0),
            ("Pss", 0),
            ("Locked", if a.locked { kb } else { 0 }),
        ] {
            let _ = writeln!(s, "{:<16}{v:>8} kB", format!("{k}:"));
        }
        let _ = writeln!(s, "VmFlags: {} ", a.vm_flags());
    }
    s
}
