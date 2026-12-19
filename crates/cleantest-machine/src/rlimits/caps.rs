//! Linux capabilities: one bit each, a set as the 64-bit mask `/proc/self/status` shows.

use std::{fmt, str::FromStr};

use thiserror::Error;

/// One Linux capability, by its bit number (`CAP_IPC_LOCK` = 14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Cap(u8);

const NAMES: [&str; 41] = [
    "CAP_CHOWN",
    "CAP_DAC_OVERRIDE",
    "CAP_DAC_READ_SEARCH",
    "CAP_FOWNER",
    "CAP_FSETID",
    "CAP_KILL",
    "CAP_SETGID",
    "CAP_SETUID",
    "CAP_SETPCAP",
    "CAP_LINUX_IMMUTABLE",
    "CAP_NET_BIND_SERVICE",
    "CAP_NET_BROADCAST",
    "CAP_NET_ADMIN",
    "CAP_NET_RAW",
    "CAP_IPC_LOCK",
    "CAP_IPC_OWNER",
    "CAP_SYS_MODULE",
    "CAP_SYS_RAWIO",
    "CAP_SYS_CHROOT",
    "CAP_SYS_PTRACE",
    "CAP_SYS_PACCT",
    "CAP_SYS_ADMIN",
    "CAP_SYS_BOOT",
    "CAP_SYS_NICE",
    "CAP_SYS_RESOURCE",
    "CAP_SYS_TIME",
    "CAP_SYS_TTY_CONFIG",
    "CAP_MKNOD",
    "CAP_LEASE",
    "CAP_AUDIT_WRITE",
    "CAP_AUDIT_CONTROL",
    "CAP_SETFCAP",
    "CAP_MAC_OVERRIDE",
    "CAP_MAC_ADMIN",
    "CAP_SYSLOG",
    "CAP_WAKE_ALARM",
    "CAP_BLOCK_SUSPEND",
    "CAP_AUDIT_READ",
    "CAP_PERFMON",
    "CAP_BPF",
    "CAP_CHECKPOINT_RESTORE",
];

impl Cap {
    /// `CAP_NET_ADMIN`.
    pub const NET_ADMIN: Self = Self(12);
    /// `CAP_NET_RAW`.
    pub const NET_RAW: Self = Self(13);
    /// `CAP_IPC_LOCK`.
    pub const IPC_LOCK: Self = Self(14);
    /// `CAP_SYS_ADMIN`.
    pub const SYS_ADMIN: Self = Self(21);
    /// `CAP_SYS_NICE`.
    pub const SYS_NICE: Self = Self(23);
    /// `CAP_SYS_RESOURCE`.
    pub const SYS_RESOURCE: Self = Self(24);
    /// The highest capability the kernel knows (`CAP_LAST_CAP`, `CAP_CHECKPOINT_RESTORE`).
    pub const LAST: Self = Self(40);

    /// Returns the capability's bit number.
    #[must_use]
    pub const fn bit(self) -> u8 {
        self.0
    }

    /// Returns the kernel's name (`"CAP_IPC_LOCK"`).
    #[must_use]
    pub fn name(self) -> &'static str {
        NAMES.get(usize::from(self.0)).copied().unwrap_or("CAP_?")
    }
}

impl fmt::Display for Cap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The refusal of a name that is no capability.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("`{text}` is not a capability")]
pub struct ParseCapError {
    text: String,
}

impl FromStr for Cap {
    type Err = ParseCapError;

    /// Parses `CAP_IPC_LOCK` or `ipc_lock`.
    fn from_str(s: &str) -> Result<Self, ParseCapError> {
        let upper = s.to_ascii_uppercase();
        let full = if upper.starts_with("CAP_") { upper } else { format!("CAP_{upper}") };
        NAMES
            .iter()
            .position(|n| *n == full)
            .and_then(|i| u8::try_from(i).ok())
            .map(Self)
            .ok_or_else(|| ParseCapError { text: s.to_owned() })
    }
}

/// A set of capabilities, as the 64-bit mask `CapEff` shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CapSet(u64);

impl CapSet {
    /// No capability.
    pub const EMPTY: Self = Self(0);
    /// Every capability the kernel knows (`000001ffffffffff`).
    pub const ALL: Self = Self((1 << (Cap::LAST.0 + 1)) - 1);

    /// Returns the set of the mask's bits.
    #[must_use]
    pub const fn from_mask(mask: u64) -> Self {
        Self(mask)
    }

    /// Returns the mask.
    #[must_use]
    pub const fn mask(self) -> u64 {
        self.0
    }

    /// Returns `true` when the set holds `cap`.
    #[must_use]
    pub const fn has(self, cap: Cap) -> bool {
        self.0 & (1 << cap.0) != 0
    }

    /// Returns the set with `cap` added.
    #[must_use]
    pub const fn with(self, cap: Cap) -> Self {
        Self(self.0 | 1 << cap.0)
    }

    /// Returns the mask as `/proc/self/status` shows it: 16 hex digits.
    #[must_use]
    pub fn to_hex(self) -> String {
        format!("{:016x}", self.0)
    }
}

impl Default for CapSet {
    /// Returns every capability, as the default user (root) holds.
    fn default() -> Self {
        Self::ALL
    }
}

impl FromIterator<Cap> for CapSet {
    fn from_iter<I: IntoIterator<Item = Cap>>(iter: I) -> Self {
        iter.into_iter().fold(Self::EMPTY, Self::with)
    }
}
