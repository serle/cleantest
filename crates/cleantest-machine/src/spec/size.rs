//! Huge page sizes, shown as the schema spells them (`2MiB`, `1GiB`) and read as the kernel does
//! (`hugepages-2048kB`, `2MB`, `1G`).

use std::{fmt, str::FromStr};

use thiserror::Error;

/// A huge page size in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PageSize(u64);

impl PageSize {
    /// 2 MiB, the x86-64 PMD size.
    pub const MIB2: Self = Self(2 << 20);
    /// 1 GiB, the x86-64 PUD size.
    pub const GIB1: Self = Self(1 << 30);

    /// Returns the size of `bytes` bytes, or `None` unless it is a power of two above 4 KiB.
    #[must_use]
    pub const fn new(bytes: u64) -> Option<Self> {
        if bytes.is_power_of_two() && bytes > 4096 { Some(Self(bytes)) } else { None }
    }

    /// Returns the size in bytes.
    #[must_use]
    pub const fn bytes(self) -> u64 {
        self.0
    }

    /// Returns the size in KiB, as `hugepages-<kb>kB` and `Hugepagesize` show it.
    #[must_use]
    pub const fn kb(self) -> u64 {
        self.0 >> 10
    }

    /// Returns the size of `kb` KiB, or `None` unless it is a valid page size.
    #[must_use]
    pub const fn from_kb(kb: u64) -> Option<Self> {
        match kb.checked_mul(1024) {
            Some(b) => Self::new(b),
            None => None,
        }
    }

    /// Returns the sysfs directory name (`hugepages-2048kB`).
    #[must_use]
    pub fn sysfs_dir(self) -> String {
        format!("hugepages-{}kB", self.kb())
    }

    /// Returns the cgroup v2 spelling (`2MB`, `1GB`), as in `hugetlb.2MB.max`.
    #[must_use]
    pub fn cgroup_name(self) -> String {
        if self.0 >= 1 << 30 {
            format!("{}GB", self.0 >> 30)
        } else if self.0 >= 1 << 20 {
            format!("{}MB", self.0 >> 20)
        } else {
            format!("{}KB", self.0 >> 10)
        }
    }

    /// Returns the hugetlbfs mount option spelling (`2M`, `1024M`), as `/proc/self/mounts` shows.
    #[must_use]
    pub fn mount_option(self) -> String {
        if self.0 >= 1 << 20 { format!("{}M", self.0 >> 20) } else { format!("{}K", self.0 >> 10) }
    }
}

impl fmt::Display for PageSize {
    /// Shows the schema's spelling: `2MiB`, `1GiB`, or `<n>KiB` for other sizes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 >= 1 << 30 && self.0.is_multiple_of(1 << 30) {
            write!(f, "{}GiB", self.0 >> 30)
        } else if self.0 >= 1 << 20 && self.0.is_multiple_of(1 << 20) {
            write!(f, "{}MiB", self.0 >> 20)
        } else {
            write!(f, "{}KiB", self.kb())
        }
    }
}

/// The refusal of a text that is no huge page size.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("`{text}` is not a huge page size (expected `2MiB`, `1GiB` or `2048kB`)")]
pub struct ParsePageSizeError {
    text: String,
}

impl FromStr for PageSize {
    type Err = ParsePageSizeError;

    /// Parses `2MiB`, `1GiB`, `2048kB`, `hugepages-2048kB`, `2MB`, `1G` or a byte count.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ParsePageSizeError { text: s.to_owned() };
        let t = s.trim().strip_prefix("hugepages-").unwrap_or(s.trim());
        let split = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
        let (num, unit) = t.split_at(split);
        let n: u64 = num.parse().map_err(|_| err())?;
        let shift = match unit {
            "" | "B" => 0,
            "k" | "K" | "kB" | "KB" | "KiB" => 10,
            "M" | "MB" | "MiB" => 20,
            "G" | "GB" | "GiB" => 30,
            _ => return Err(err()),
        };
        n.checked_mul(1 << shift).and_then(Self::new).ok_or_else(err)
    }
}
