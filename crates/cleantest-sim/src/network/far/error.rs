//! What a call on a connection answers instead of doing it.

use std::io;

use thiserror::Error;

/// A refusal, or the end of a connection as its program is told of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub(crate) enum CallError {
    #[error("it would wait")]
    WouldWait,
    #[error("the socket dials already")]
    Dialling,
    #[error("the socket is connected")]
    Connected,
    #[error("the socket is not connected")]
    NotConnected,
    #[error("the last dial failed, as was told before")]
    Failed,
    #[error("nobody listens there")]
    Refused,
    #[error("the peer broke the connection off")]
    Reset,
    #[error("nothing can be sent any more")]
    Broken,
    #[error("the peer does not answer")]
    TimedOut,
    #[error("another connection has these four numbers")]
    AddressTaken,
    #[error("no such connection")]
    Unknown,
}

impl CallError {
    /// Linux's number for it.
    pub(crate) const fn errno(self) -> i32 {
        match self {
            Self::WouldWait => libc::EAGAIN,
            Self::Dialling => libc::EALREADY,
            Self::Connected => libc::EISCONN,
            Self::NotConnected => libc::ENOTCONN,
            Self::Failed => libc::ECONNABORTED,
            Self::Refused => libc::ECONNREFUSED,
            Self::Reset => libc::ECONNRESET,
            Self::Broken => libc::EPIPE,
            Self::TimedOut => libc::ETIMEDOUT,
            Self::AddressTaken => libc::EADDRNOTAVAIL,
            Self::Unknown => libc::EBADF,
        }
    }
}

impl From<CallError> for io::Error {
    fn from(e: CallError) -> Self {
        Self::from_raw_os_error(e.errno())
    }
}
