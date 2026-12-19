//! Linux error numbers, as the model answers them.

use std::{error::Error, fmt};

/// A Linux error number (`errno`), with the kernel's values on x86-64 and aarch64.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Errno(i32);

impl Errno {
    /// Operation not permitted.
    pub const EPERM: Self = Self(1);
    /// No such file or directory.
    pub const ENOENT: Self = Self(2);
    /// No such process.
    pub const ESRCH: Self = Self(3);
    /// Input/output error.
    pub const EIO: Self = Self(5);
    /// Bad file descriptor.
    pub const EBADF: Self = Self(9);
    /// Resource temporarily unavailable.
    pub const EAGAIN: Self = Self(11);
    /// Cannot allocate memory.
    pub const ENOMEM: Self = Self(12);
    /// Permission denied.
    pub const EACCES: Self = Self(13);
    /// Bad address.
    pub const EFAULT: Self = Self(14);
    /// Device or resource busy.
    pub const EBUSY: Self = Self(16);
    /// File exists.
    pub const EEXIST: Self = Self(17);
    /// No such device.
    pub const ENODEV: Self = Self(19);
    /// Not a directory.
    pub const ENOTDIR: Self = Self(20);
    /// Is a directory.
    pub const EISDIR: Self = Self(21);
    /// Invalid argument.
    pub const EINVAL: Self = Self(22);
    /// No space left on device.
    pub const ENOSPC: Self = Self(28);
    /// Numerical result out of range.
    pub const ERANGE: Self = Self(34);
    /// Function not implemented.
    pub const ENOSYS: Self = Self(38);
    /// Operation not supported.
    pub const EOPNOTSUPP: Self = Self(95);

    const NAMES: [(Self, &'static str); 19] = [
        (Self::EPERM, "EPERM"),
        (Self::ENOENT, "ENOENT"),
        (Self::ESRCH, "ESRCH"),
        (Self::EIO, "EIO"),
        (Self::EBADF, "EBADF"),
        (Self::EAGAIN, "EAGAIN"),
        (Self::ENOMEM, "ENOMEM"),
        (Self::EACCES, "EACCES"),
        (Self::EFAULT, "EFAULT"),
        (Self::EBUSY, "EBUSY"),
        (Self::EEXIST, "EEXIST"),
        (Self::ENODEV, "ENODEV"),
        (Self::ENOTDIR, "ENOTDIR"),
        (Self::EISDIR, "EISDIR"),
        (Self::EINVAL, "EINVAL"),
        (Self::ENOSPC, "ENOSPC"),
        (Self::ERANGE, "ERANGE"),
        (Self::ENOSYS, "ENOSYS"),
        (Self::EOPNOTSUPP, "EOPNOTSUPP"),
    ];

    /// Creates an error number from its raw value.
    #[must_use]
    pub const fn from_raw(raw: i32) -> Self {
        Self(raw)
    }

    /// Returns the raw value, as `errno` holds it.
    #[must_use]
    pub const fn raw(self) -> i32 {
        self.0
    }

    /// Returns the symbolic name (`"ENOMEM"`), or `"E?"` for a number this table does not name.
    #[must_use]
    pub fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(e, _)| *e == self).map_or("E?", |(_, n)| n)
    }
}

impl fmt::Display for Errno {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.name(), self.0)
    }
}

impl Error for Errno {}

impl From<Errno> for i32 {
    fn from(e: Errno) -> Self {
        e.0
    }
}
