//! Transparent huge page modes and the kernel's bracketed choice format (`always [madvise] never`).

use std::{fmt, str::FromStr};

use thiserror::Error;

/// A transparent huge page mode, one word of a THP file's choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ThpMode {
    /// `always`.
    Always,
    /// `madvise`.
    Madvise,
    /// `never`.
    Never,
    /// `inherit` (an mTHP size follows the top-level mode).
    Inherit,
    /// `defer` (`defrag` only).
    Defer,
    /// `defer+madvise` (`defrag` only).
    DeferMadvise,
    /// `within_size` (`shmem_enabled` only).
    WithinSize,
    /// `advise` (`shmem_enabled` only).
    Advise,
    /// `deny` (`shmem_enabled` only).
    Deny,
    /// `force` (`shmem_enabled` only).
    Force,
}

impl ThpMode {
    /// Returns the word the kernel shows for the mode.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Madvise => "madvise",
            Self::Never => "never",
            Self::Inherit => "inherit",
            Self::Defer => "defer",
            Self::DeferMadvise => "defer+madvise",
            Self::WithinSize => "within_size",
            Self::Advise => "advise",
            Self::Deny => "deny",
            Self::Force => "force",
        }
    }
}

impl fmt::Display for ThpMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The refusal of a word that is no THP mode.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("`{text}` is not a THP mode")]
pub struct ParseThpModeError {
    text: String,
}

impl FromStr for ThpMode {
    type Err = ParseThpModeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        const ALL: [ThpMode; 10] = [
            ThpMode::Always,
            ThpMode::Madvise,
            ThpMode::Never,
            ThpMode::Inherit,
            ThpMode::Defer,
            ThpMode::DeferMadvise,
            ThpMode::WithinSize,
            ThpMode::Advise,
            ThpMode::Deny,
            ThpMode::Force,
        ];
        ALL.into_iter().find(|m| m.as_str() == s).ok_or_else(|| ParseThpModeError { text: s.to_owned() })
    }
}

/// One of the THP files whose text is a bracketed choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ThpFile {
    /// `transparent_hugepage/enabled`.
    Enabled,
    /// `transparent_hugepage/defrag`.
    Defrag,
    /// `transparent_hugepage/shmem_enabled`.
    ShmemEnabled,
}

impl ThpFile {
    /// Returns the modes the file offers, in the kernel's order.
    #[must_use]
    pub const fn choices(self) -> &'static [ThpMode] {
        match self {
            Self::Enabled => &[ThpMode::Always, ThpMode::Madvise, ThpMode::Never],
            Self::Defrag => &[ThpMode::Always, ThpMode::Defer, ThpMode::DeferMadvise, ThpMode::Madvise, ThpMode::Never],
            Self::ShmemEnabled => &[ThpMode::Always, ThpMode::WithinSize, ThpMode::Advise, ThpMode::Never, ThpMode::Deny, ThpMode::Force],
        }
    }

    /// Returns the file's name under `/sys/kernel/mm/transparent_hugepage/`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Defrag => "defrag",
            Self::ShmemEnabled => "shmem_enabled",
        }
    }

    /// Returns `true` when `mode` is one of the file's choices.
    #[must_use]
    pub fn offers(self, mode: ThpMode) -> bool {
        self.choices().contains(&mode)
    }

    /// Returns the file's text with `selected` in brackets (`always [madvise] never\n`).
    #[must_use]
    pub fn render(self, selected: ThpMode) -> String {
        let words: Vec<String> = self.choices().iter().map(|&m| if m == selected { format!("[{m}]") } else { m.to_string() }).collect();
        format!("{}\n", words.join(" "))
    }
}

/// Returns the bracketed mode of a THP file's text, or `None` when the text is not one bracketed
/// choice among words.
#[must_use]
pub(crate) fn selected_mode(text: &str) -> Option<ThpMode> {
    let mut found = None;
    for word in text.split_whitespace() {
        if let Some(inner) = word.strip_prefix('[').and_then(|w| w.strip_suffix(']')) {
            if found.is_some() {
                return None;
            }
            found = Some(inner.parse().ok()?);
        }
    }
    found
}
