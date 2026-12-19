//! The simulated `io_uring` ring's operations: each executed operation is the call
//! `os.io_uring.<opcode>`, which a fault may fail or cut short as the plain call it stands for.

use crate::{__sim, catalogue};

catalogue! {
    gate: __sim,
    rows: pub(crate) RING,
    os.io_uring.read: {
        sources: ["read.2"],
        environmental: [EINTR/1, EIO/1, EISDIR/1],
        misuse: {
            EBADF/1: "fd is not a valid file descriptor or is not open for reading",
            EFAULT/1: "buf is outside your accessible address space",
            EINVAL/1: "fd is attached to an object unsuitable for reading",
        },
        excluded: {
            EAGAIN/1: { what: "fd is nonblocking and the call would block", why: "a regular file never blocks, and the world's files are regular files" },
            EAGAIN/2: { what: "fd is a nonblocking socket and the call would block", why: "a regular file never blocks, and the world's files are regular files" },
            EWOULDBLOCK/1: { what: "fd is a nonblocking socket and the call would block", why: "a regular file never blocks, and the world's files are regular files" },
            EINVAL/2: { what: "fd is a timerfd and the buffer is the wrong size", why: "the world's files are regular files" },
        },
    },
    os.io_uring.read_fixed: {
        sources: ["read.2"],
        environmental: [EINTR/1, EIO/1, EISDIR/1],
        misuse: {
            EBADF/1: "fd is not a valid file descriptor or is not open for reading",
            EFAULT/1: "buf is outside your accessible address space",
            EINVAL/1: "fd is attached to an object unsuitable for reading",
        },
        excluded: {
            EAGAIN/1: { what: "fd is nonblocking and the call would block", why: "a regular file never blocks, and the world's files are regular files" },
            EAGAIN/2: { what: "fd is a nonblocking socket and the call would block", why: "a regular file never blocks, and the world's files are regular files" },
            EWOULDBLOCK/1: { what: "fd is a nonblocking socket and the call would block", why: "a regular file never blocks, and the world's files are regular files" },
            EINVAL/2: { what: "fd is a timerfd and the buffer is the wrong size", why: "the world's files are regular files" },
        },
    },
    os.io_uring.write: {
        sources: ["write.2"],
        environmental: [EDQUOT/1, EFBIG/1, EINTR/1, EIO/1, ENOSPC/1, EPERM/1],
        misuse: {
            EBADF/1: "fd is not a valid file descriptor or is not open for writing",
            EFAULT/1: "buf is outside your accessible address space",
            EINVAL/1: "fd is attached to an object unsuitable for writing",
        },
        excluded: {
            EAGAIN/1: { what: "fd is nonblocking and the call would block", why: "a regular file never blocks, and the world's files are regular files" },
            EAGAIN/2: { what: "fd is a nonblocking socket and the call would block", why: "a regular file never blocks, and the world's files are regular files" },
            EWOULDBLOCK/1: { what: "fd is a nonblocking socket and the call would block", why: "a regular file never blocks, and the world's files are regular files" },
            EDESTADDRREQ/1: { what: "fd is a datagram socket with no peer", why: "the world's files are regular files" },
            EPIPE/1: { what: "fd is a pipe or socket whose reading end is closed", why: "the world's files are regular files" },
        },
    },
    os.io_uring.write_fixed: {
        sources: ["write.2"],
        environmental: [EDQUOT/1, EFBIG/1, EINTR/1, EIO/1, ENOSPC/1, EPERM/1],
        misuse: {
            EBADF/1: "fd is not a valid file descriptor or is not open for writing",
            EFAULT/1: "buf is outside your accessible address space",
            EINVAL/1: "fd is attached to an object unsuitable for writing",
        },
        excluded: {
            EAGAIN/1: { what: "fd is nonblocking and the call would block", why: "a regular file never blocks, and the world's files are regular files" },
            EAGAIN/2: { what: "fd is a nonblocking socket and the call would block", why: "a regular file never blocks, and the world's files are regular files" },
            EWOULDBLOCK/1: { what: "fd is a nonblocking socket and the call would block", why: "a regular file never blocks, and the world's files are regular files" },
            EDESTADDRREQ/1: { what: "fd is a datagram socket with no peer", why: "the world's files are regular files" },
            EPIPE/1: { what: "fd is a pipe or socket whose reading end is closed", why: "the world's files are regular files" },
        },
    },
    os.io_uring.fsync: {
        sources: ["fsync.2"],
        environmental: [EDQUOT/1, EINTR/1, EIO/1, ENOSPC/1, ENOSPC/2, EROFS/1],
        misuse: [EBADF/1, EINVAL/1],
    },
    os.io_uring.fdatasync: {
        sources: ["fsync.2"],
        environmental: [EDQUOT/1, EINTR/1, EIO/1, ENOSPC/1, ENOSPC/2, EROFS/1],
        misuse: [EBADF/1, EINVAL/1],
    },
    os.io_uring.nvme_read: {
        sources: ["-"],
        environmental: [],
        beyond: {
            EIO: { class: environmental, source: "drivers/nvme/host/ioctl.c: a passthrough command's status maps to EIO", what: "the namespace read failed" },
        },
    },
    os.io_uring.nvme_write: {
        sources: ["-"],
        environmental: [],
        beyond: {
            EIO: { class: environmental, source: "drivers/nvme/host/ioctl.c: a passthrough command's status maps to EIO", what: "the namespace write failed" },
        },
    },
    os.io_uring.nvme_flush: {
        sources: ["-"],
        environmental: [],
        beyond: {
            EIO: { class: environmental, source: "drivers/nvme/host/ioctl.c: a passthrough command's status maps to EIO", what: "the namespace flush failed" },
        },
    },
}
