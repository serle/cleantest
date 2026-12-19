//! What a connection answers its program where the pair under the socket cannot: while it dials,
//! and once it is dead.

use std::net::{Shutdown, SocketAddrV4};

use worldports::Timestamp;

use super::{
    conn::Stage,
    error::CallError,
    half::{Door, Half, Line},
    store::{ConnId, Far},
};

impl<D: Door> Far<D> {
    /// Asked before the program's bytes go into the pair.
    ///
    /// # Errors
    ///
    /// What the send answers instead.
    pub(crate) fn may_send(&mut self, id: ConnId) -> Result<(), CallError> {
        let conn = self.conn_mut(id).ok_or(CallError::Unknown)?;
        if conn.stage == Stage::Dialling {
            return Err(CallError::WouldWait);
        }
        if conn.stage == Stage::Over || conn.finished {
            return Err(conn.error.take().unwrap_or(CallError::Broken));
        }
        Ok(())
    }

    /// Asked when the pair had no bytes for a receive: `Ok` is the end of the stream.
    ///
    /// # Errors
    ///
    /// What the receive answers instead; `WouldWait` if it is to wait.
    pub(crate) fn no_bytes(&mut self, id: ConnId) -> Result<(), CallError> {
        let conn = self.conn_mut(id).ok_or(CallError::Unknown)?;
        // An end that was taken hides an error behind it.
        if conn.inward.ended {
            return Ok(());
        }
        if let Some(error) = conn.error.take() {
            return Err(error);
        }
        match conn.stage {
            Stage::Over if conn.abandoned => Err(CallError::NotConnected),
            Stage::Over => Ok(()),
            _ if conn.inward.shut => Ok(()),
            _ => Err(CallError::WouldWait),
        }
    }

    /// `SO_ERROR`: the pending error, taken.
    pub(crate) fn error(&mut self, id: ConnId) -> Option<CallError> {
        self.conn_mut(id)?.error.take()
    }

    /// `connect` once more on a socket that dialled.
    ///
    /// # Errors
    ///
    /// `Dialling` while it dials, `Connected` once it was told of the connection, and the error of an
    /// attempt that failed, after which the socket may dial anew.
    pub(crate) fn dial_again(&mut self, id: ConnId) -> Result<(), CallError> {
        let conn = self.conn_mut(id).ok_or(CallError::Unknown)?;
        match conn.stage {
            Stage::Dialling => Err(CallError::Dialling),
            Stage::Over if !conn.greeted => Err(conn.error.take().unwrap_or(CallError::Failed)),
            _ if conn.greeted => Err(CallError::Connected),
            _ => {
                conn.greeted = true;
                Ok(())
            }
        }
    }

    /// `shutdown`, the pair's own writing side already shut if it was asked for. The reading side
    /// of the pair is left alone: this end goes on taking what arrives, and the peer notices
    /// nothing.
    ///
    /// # Errors
    ///
    /// `NotConnected` for a connection that is over.
    pub(crate) fn shut(&mut self, id: ConnId, how: Shutdown, now: Timestamp, line: &mut impl Line) -> Result<(), CallError> {
        let conn = self.conn_mut(id).ok_or(CallError::Unknown)?;
        match conn.stage {
            Stage::Over | Stage::Lingering => return Err(CallError::NotConnected),
            Stage::Dialling => {
                conn.abandoned = true;
                conn.die(CallError::Reset);
            }
            Stage::HalfOpen | Stage::Up => {
                conn.finished |= how != Shutdown::Read;
                conn.inward.shut |= how != Shutdown::Write;
            }
        }
        self.look(id, now, line);
        Ok(())
    }

    /// `getpeername`.
    ///
    /// # Errors
    ///
    /// `NotConnected` while it dials, and once it is over.
    pub(crate) fn peer(&self, id: ConnId) -> Result<SocketAddrV4, CallError> {
        let conn = self.conn(id).ok_or(CallError::Unknown)?;
        match conn.stage {
            Stage::HalfOpen | Stage::Up => Ok(conn.pair.far),
            Stage::Dialling | Stage::Lingering | Stage::Over => Err(CallError::NotConnected),
        }
    }

    /// `TCP_INFO`'s state.
    pub(crate) fn state(&self, id: ConnId) -> Option<u8> {
        Some(self.conn(id)?.state())
    }

    /// The offset after the last byte the program wrote.
    pub(crate) fn written(&mut self, id: ConnId) -> u64 {
        let Some(conn) = self.conn_mut(id) else { return 0 };
        let waiting = conn.half.as_mut().map_or(0, Half::waiting);
        conn.outward.taken() + waiting as u64
    }

    /// The offset up to which the peer has the program's bytes; `None` once nothing more is sent,
    /// because the connection is over.
    pub(crate) fn acked(&self, id: ConnId) -> Option<u64> {
        self.conn(id).filter(|c| c.stage != Stage::Over).map(|c| c.outward.acked)
    }

    /// What a poll for `asked` shows where the pair itself shows `shown`.
    pub(crate) fn revents(&self, id: ConnId, asked: i16, shown: i16) -> i16 {
        let Some(conn) = self.conn(id) else { return shown };
        let error = if conn.error.is_some() { libc::POLLERR } else { 0 };
        match conn.stage {
            Stage::Dialling => 0,
            Stage::Over if conn.abandoned => error | libc::POLLHUP | (asked & libc::POLLOUT),
            Stage::Over => shown | error | libc::POLLHUP | (asked & (libc::POLLIN | libc::POLLOUT | libc::POLLRDHUP)),
            _ => shown | error,
        }
    }

    /// Whether some connection's poll differs from its pair's.
    pub(crate) fn shows(&self) -> bool {
        self.conns().any(|c| matches!(c.stage, Stage::Dialling | Stage::Over))
    }
}
