//! The simulated ring's socket operations at their instants: a connect, an accept into the
//! fixed-file table, a send, a receive and a shutdown, each on a socket of the world's network or
//! on a Unix one.

use core::net::SocketAddr;
use std::{
    io,
    os::fd::{AsRawFd as _, BorrowedFd},
};

use worldports::{NetAddr, RecvMeta, RecvMsg, SendMeta, SendMsg, Shutdown, Timestamp};

use super::{
    book::KeptFile,
    core::RingCore,
    op::{Answer, Done, Op},
};
use crate::os::SimKernel;
use cleantest_process::kernel as raw;

/// What one receive attempt found.
enum Received {
    /// Nothing queued.
    Nothing,
    /// A message, read into a slot: its length (0 at the end of the stream), and what came
    /// beside it when the world's network carried it.
    Message(u32, usize, Option<RecvMeta>),
    /// A message queued and no slot in the pool.
    NoSlot,
    Failed(i32),
}

impl RingCore {
    /// Whether the completion queue has room for a multishot operation's next completion. One
    /// that finds none is the operation's last, kept past the queue's end as the kernel keeps it.
    pub(super) fn fits(&self) -> bool {
        self.cq.len() < self.cq_cap()
    }

    /// A send's execution, of slot `i`'s bytes: `false` while the socket has no room.
    pub(super) fn sends(&mut self, op: &Op, fd: BorrowedFd<'_>, i: u32, meta: Option<&SendMeta>, due: Timestamp) -> bool {
        let s = &self.books.slots[i as usize];
        let (bytes, want) = (&s.bytes[..s.len], s.len);
        let sent = match self.networked(fd) {
            Some(kernel) => kernel.message_sent(
                fd,
                &SendMsg {
                    bytes,
                    meta: meta.copied().unwrap_or_default(),
                },
            ),
            None => unix_send(fd, bytes),
        };
        if would_wait(&sent) {
            return false;
        }
        let short = sent.as_ref().is_ok_and(|n| *n < want);
        self.finish(op, Answer::of(sent), due, Some((i, false)), short);
        true
    }

    /// Bytes of `fd` were read or written as a file's, which it may not be.
    pub(super) fn moved(&self, fd: BorrowedFd<'_>) {
        if let Some(kernel) = self.kernel() {
            kernel.bytes_moved(fd);
        }
    }

    /// A shutdown's execution.
    pub(super) fn shut(&self, fd: BorrowedFd<'_>, how: Shutdown) -> Answer {
        match self.kernel() {
            Some(kernel) => Answer::of(kernel.socket_shut(fd, how).map(|()| 0)),
            None => Answer::Errno(libc::EBADF),
        }
    }

    /// A connect's execution. Inside the machine a dial is answered at once, so a refusal, which
    /// the kernel's ring waits for, is this operation's answer; `None` while another machine has not
    /// answered.
    pub(super) fn connects(&self, op: &Op, fd: BorrowedFd<'_>, to: SocketAddr) -> Option<Answer> {
        let Some(kernel) = self.kernel() else { return Some(Answer::Errno(libc::EBADF)) };
        let answer = match kernel.stream_connected(fd, &NetAddr::Ip(to)) {
            Err(e) if e.raw_os_error() == Some(libc::EINPROGRESS) => match kernel.tcp_failed_with(fd) {
                Some(error) => Answer::Errno(error),
                None if kernel.dials(fd) => return None,
                None => Answer::Errno(libc::EINPROGRESS),
            },
            // Its own dial; one that the program began before is refused.
            Err(e) if op.looked.is_some() && e.raw_os_error() == Some(libc::EALREADY) => return None,
            made => Answer::of(made.map(|()| 0)),
        };
        Some(answer)
    }

    /// An accept's execution: one connection (or, multishot, every connection waiting), each in
    /// an entry of the table's accept range. With every entry taken the connection is lost and
    /// the answer is `ENFILE`, as the kernel, which accepts first, has it.
    pub(super) fn accepts(&mut self, op: &Op, fd: BorrowedFd<'_>, due: Timestamp) -> bool {
        let Some(kernel) = self.kernel() else { return true };
        loop {
            let made = match kernel.connection_taken(fd) {
                Ok(made) => made,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return false,
                Err(e) => {
                    self.finish(op, Answer::of(Err(e)), due, None, true);
                    return true;
                }
            };
            let Some((i, generation)) = self.books.accepted(KeptFile::taken(&self.kernel, made)) else {
                self.finish(op, Answer::Errno(libc::ENFILE), due, None, true);
                return true;
            };
            let seq = self.next_seq();
            let mut d = Done::of(op, Answer::Bytes(i as usize), due, seq);
            d.accepted = Some((i, generation));
            d.more = op.multishot && self.fits();
            let last = !d.more;
            self.journal_op(op, d.answer);
            self.post(op, d, false);
            if last {
                return true;
            }
        }
    }

    /// A receive's execution, from pool `from.0`, with what came beside the bytes when `from.1`:
    /// one message (or, multishot, every message queued), each in a slot; the end `ENOBUFS` when
    /// a message is queued and the pool is empty.
    pub(super) fn receives(&mut self, op: &Op, fd: BorrowedFd<'_>, from: (u16, bool), due: Timestamp) -> bool {
        loop {
            match self.receive_one(fd, from.0) {
                Received::Nothing => return false,
                Received::Failed(e) => {
                    self.finish(op, Answer::Errno(e), due, None, true);
                    return true;
                }
                Received::NoSlot => {
                    let seq = self.next_seq();
                    let mut d = Done::of(op, Answer::Errno(libc::ENOBUFS), due, seq);
                    d.no_buffers = true;
                    self.journal_op(op, d.answer);
                    self.post(op, d, true);
                    return true;
                }
                Received::Message(i, n, meta) => {
                    let seq = self.next_seq();
                    let mut d = Done::of(op, Answer::Bytes(n), due, seq);
                    d.slot = Some(i);
                    d.shows = true;
                    d.meta = from.1.then(|| meta.unwrap_or(RecvMeta { len: n, ..RecvMeta::default() }));
                    d.more = op.multishot && n > 0 && self.fits();
                    let last = !d.more;
                    self.journal_op(op, d.answer);
                    self.post(op, d, false);
                    if last {
                        return true;
                    }
                }
            }
        }
    }

    /// The world's kernel, when `fd` is a socket of the world's network.
    fn networked(&self, fd: BorrowedFd<'_>) -> Option<SimKernel> {
        self.kernel().filter(|kernel| kernel.udp_of(fd).is_some() || kernel.tcp_of(fd).is_some())
    }

    /// One message off `fd` into a slot of pool `group`.
    fn receive_one(&mut self, fd: BorrowedFd<'_>, group: u16) -> Received {
        let kernel = self.networked(fd);
        let waits = match &kernel {
            Some(kernel) if kernel.udp_of(fd).is_some() => kernel.datagram_waits(fd).map(drop),
            // A connection that failed answers its error at the read.
            Some(kernel) if kernel.dials(fd) => return Received::Nothing,
            Some(_) => raw::waiting(fd).map(drop).or_else(|e| if e.kind() == io::ErrorKind::WouldBlock { Err(e) } else { Ok(()) }),
            None => raw::waiting(fd).map(drop),
        };
        match waits {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Received::Nothing,
            Err(e) => return Received::Failed(e.raw_os_error().unwrap_or(libc::EIO)),
        }
        let Some(i) = self.books.pick(group) else { return Received::NoSlot };
        let s = &mut self.books.slots[i as usize];
        let read = match &kernel {
            Some(kernel) => {
                let mut msg = RecvMsg::new(&mut s.bytes);
                kernel.message_read(fd, &mut msg).map(|n| (n, Some(msg.meta)))
            }
            None => unix_recv(fd, &mut s.bytes).map(|n| (n, None)),
        };
        match read {
            Ok((n, meta)) => {
                s.len = n;
                Received::Message(i, n, meta)
            }
            Err(e) => {
                self.books.home(i);
                if e.kind() == io::ErrorKind::WouldBlock {
                    Received::Nothing
                } else {
                    Received::Failed(e.raw_os_error().unwrap_or(libc::EIO))
                }
            }
        }
    }
}

/// Whether a call answered that it would wait.
fn would_wait<T>(r: &io::Result<T>) -> bool {
    r.as_ref().is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock)
}

/// The count a call answered, or the thread's error.
fn counted(n: isize) -> io::Result<usize> {
    usize::try_from(n).map_err(|_| io::Error::last_os_error())
}

/// `send(2)` on a Unix socket, never waiting.
fn unix_send(fd: BorrowedFd<'_>, bytes: &[u8]) -> io::Result<usize> {
    // SAFETY: `bytes` is live for the call, which copies them.
    counted(unsafe { libc::send(fd.as_raw_fd(), bytes.as_ptr().cast(), bytes.len(), libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL) })
}

/// `recv(2)` on a Unix socket, never waiting.
fn unix_recv(fd: BorrowedFd<'_>, into: &mut [u8]) -> io::Result<usize> {
    // SAFETY: `into` is the caller's own, and the call writes at most its length.
    counted(unsafe { libc::recv(fd.as_raw_fd(), into.as_mut_ptr().cast(), into.len(), libc::MSG_DONTWAIT) })
}
