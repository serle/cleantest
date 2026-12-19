//! A catalogue's row as `catalogue!` writes it: a call and its classified conditions.

/// A condition's class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// A correct program meets it because of its environment: a test may arm it.
    Environmental,
    /// Only a wrong call produces it: a bug in the caller, never a fault a test arms.
    Misuse,
    /// Cannot reach this call, with the reason.
    Excluded(&'static str),
}

/// One documented error condition of a call: `EIO`, or `EINVAL/2`, the second the page
/// documents for `EINVAL`.
#[derive(Clone, Copy, Debug)]
pub struct Cond {
    pub(crate) code: &'static str,
    pub(crate) errno: i32,
    pub(crate) what: &'static str,
    pub(crate) class: Class,
    /// Where an error no installed page documents comes from (`beyond:`); empty for a page's.
    pub(crate) beyond: &'static str,
}

impl Cond {
    /// Creates an environmental condition.
    #[must_use]
    pub const fn environmental(code: &'static str, errno: i32) -> Self {
        Self {
            code,
            errno,
            what: "",
            class: Class::Environmental,
            beyond: "",
        }
    }
    /// Creates a misuse condition, in the page's words.
    #[must_use]
    pub const fn misuse(code: &'static str, errno: i32, what: &'static str) -> Self {
        Self {
            code,
            errno,
            what,
            class: Class::Misuse,
            beyond: "",
        }
    }
    /// Creates an excluded condition, in the page's words, with why it cannot reach the call.
    #[must_use]
    pub const fn excluded(code: &'static str, errno: i32, what: &'static str, why: &'static str) -> Self {
        Self {
            code,
            errno,
            what,
            class: Class::Excluded(why),
            beyond: "",
        }
    }
    /// Creates a condition no installed page documents (`beyond:`): environmental or misuse, with
    /// its source (a page, a header line, an observation) and what it means.
    #[must_use]
    pub const fn beyond(code: &'static str, errno: i32, environmental: bool, source: &'static str, what: &'static str) -> Self {
        Self {
            code,
            errno,
            what,
            class: if environmental { Class::Environmental } else { Class::Misuse },
            beyond: source,
        }
    }
    /// The condition's name: `EINVAL/2`, or a bare `EIO` for all of them.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        self.code
    }
    /// The errno's value.
    #[must_use]
    pub const fn errno(&self) -> i32 {
        self.errno
    }
    /// The condition's class.
    #[must_use]
    pub const fn class(&self) -> Class {
        self.class
    }
    /// Returns where a `beyond:` error comes from; `None` for a page's condition.
    #[must_use]
    pub const fn beyond_source(&self) -> Option<&'static str> {
        if self.beyond.is_empty() { None } else { Some(self.beyond) }
    }
    /// The errno the condition documents (`EINVAL` of `EINVAL/2`).
    pub(crate) fn errno_name(&self) -> &'static str {
        self.code.split_once('/').map_or(self.code, |(e, _)| e)
    }
}

/// The call's arguments an environmental condition needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// A lock call with `LOCK_NB`: it fails rather than wait.
    Nonblocking,
    /// A lock call that waits: `LOCK_SH` or `LOCK_EX` without `LOCK_NB`.
    Waiting,
}

impl Need {
    /// Whether a call with `flags` meets the condition; a call that passes no flags meets it.
    pub(crate) fn met(self, flags: Option<i32>) -> bool {
        let Some(op) = flags else { return true };
        match self {
            Self::Nonblocking => op & libc::LOCK_NB != 0,
            Self::Waiting => op & libc::LOCK_NB == 0 && op & (libc::LOCK_SH | libc::LOCK_EX) != 0,
        }
    }
    /// The calls the condition reaches, for the world's end report.
    pub(crate) fn only(self) -> &'static str {
        match self {
            Self::Nonblocking => "a call with `FlockOp::NONBLOCK` (LOCK_NB)",
            Self::Waiting => "a call that waits for its lock (`FlockOp::SHARED` or `EXCLUSIVE` without `NONBLOCK`)",
        }
    }
    /// What the calls that missed it had.
    pub(crate) fn lacking(self) -> &'static str {
        match self {
            Self::Nonblocking => "had none",
            Self::Waiting => "did not wait",
        }
    }
}

/// One call's row: its entry (`fs.sync_all`), the pages its errors come from, its classified
/// conditions in the order written, and the arguments some environmental errnos need.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub(crate) entry: &'static str,
    pub(crate) sources: &'static [&'static str],
    pub(crate) conds: &'static [Cond],
    pub(crate) needs: &'static [(i32, Need)],
    pub(crate) rest: Option<&'static str>,
    pub(crate) side_effects: &'static [(i32, &'static str)],
}

impl Row {
    /// Creates the row; `catalogue!` writes it.
    #[must_use]
    pub const fn new(entry: &'static str, sources: &'static [&'static str], conds: &'static [Cond], needs: &'static [(i32, Need)]) -> Self {
        Self {
            entry,
            sources,
            conds,
            needs,
            rest: None,
            side_effects: &[],
        }
    }
    /// Returns the row with `rest:` (every condition it does not name excluded, for this reason)
    /// and its `side_effect:`s; `catalogue!` writes it.
    #[must_use]
    pub const fn with(self, rest: Option<&'static str>, side_effects: &'static [(i32, &'static str)]) -> Self {
        Self { rest, side_effects, ..self }
    }
    /// The row's classified conditions, in the order written.
    #[must_use]
    pub const fn conds(&self) -> &'static [Cond] {
        self.conds
    }
    /// The arguments some environmental errnos need, by errno.
    #[must_use]
    pub const fn needs(&self) -> &'static [(i32, Need)] {
        self.needs
    }
    /// The reason every condition the row does not name is excluded, if it gives one.
    #[must_use]
    pub const fn rest(&self) -> Option<&'static str> {
        self.rest
    }
    /// The errors whose call still had an effect, and which.
    #[must_use]
    pub const fn side_effects(&self) -> &'static [(i32, &'static str)] {
        self.side_effects
    }
    /// The call's entry, `fs.sync_all`.
    #[must_use]
    pub const fn entry(&self) -> &'static str {
        self.entry
    }
    /// The man pages the row's errors come from.
    #[must_use]
    pub const fn sources(&self) -> &'static [&'static str] {
        self.sources
    }
}
