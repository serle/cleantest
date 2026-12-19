//! What a started process sends the test process through its ring, one record each, and the
//! variable that tells a process it was started as a child.

/// The variable naming a child's descriptor: set, the process is a child of that world.
pub const WORLD_VAR: &str = "CLEANTEST_WORLD";

/// What a child sends the test process, one record each: a kind byte, then its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record {
    /// A journal line: part, op and detail, tab-separated.
    Journal = b'J' as isize,
    /// The verb returned: its value's events, as the wire encodes them.
    Outcome = b'O' as isize,
    /// The verb panicked: the message.
    Panicked = b'E' as isize,
    /// The child's world found something at its end: the message.
    EndCheck = b'F' as isize,
    /// A thread parked at a point: the point.
    Parked = b'P' as isize,
    /// A parked thread was released.
    Resumed = b'R' as isize,
    /// The main thread's call, by identity (the crash sweep's recording).
    Call = b'C' as isize,
    /// The sweep's armed call came at a different sequence: the first call that differs (from 1).
    Diverged = b'N' as isize,
    /// A kill at the point: the point.
    Killed = b'K' as isize,
    /// An isolated test's fault handler caught a fault: its fixed-size report.
    Fault = b'S' as isize,
}

impl Record {
    /// Returns the record kind a byte names.
    pub fn from_byte(b: u8) -> Option<Self> {
        [
            Self::Journal,
            Self::Outcome,
            Self::Panicked,
            Self::EndCheck,
            Self::Parked,
            Self::Resumed,
            Self::Call,
            Self::Diverged,
            Self::Killed,
            Self::Fault,
        ]
        .into_iter()
        .find(|r| *r as u8 == b)
    }
}
