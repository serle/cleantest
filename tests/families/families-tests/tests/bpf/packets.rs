//! A packet socket on an interface, and the giving of one to a process of another namespace.

use core::mem;
use std::{
    ffi::CString,
    fs,
    io::{self, Read as _},
    os::{
        fd::{AsRawFd as _, FromRawFd as _, OwnedFd},
        unix::net::{UnixListener, UnixStream},
    },
    thread,
    time::{Duration, Instant},
};

/// Every Ethernet type, as a packet socket is told it.
const ALL: u16 = 3_u16.to_be();
const PACKETS: u16 = 17;
const INT: libc::socklen_t = 4;
const ADDRESS: libc::socklen_t = 20;
const _: () = assert!(size_of::<libc::c_int>() == 4 && size_of::<libc::sockaddr_ll>() == 20 && libc::AF_PACKET == 17);

pub(super) struct Packets(OwnedFd);

fn checked(code: libc::c_int) -> io::Result<()> {
    if code < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

impl Packets {
    /// On the interface called `name`.
    pub(super) fn on(name: &str) -> io::Result<Self> {
        let name = CString::new(name)?;
        // SAFETY: a C string.
        let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
        if index == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call takes no memory.
        let fd = unsafe { libc::socket(libc::AF_PACKET, libc::SOCK_RAW | libc::SOCK_CLOEXEC, ALL.into()) };
        checked(fd)?;
        // SAFETY: a fresh descriptor that nothing else owns.
        let socket = unsafe { OwnedFd::from_raw_fd(fd) };
        let room: libc::c_int = 8 << 20;
        // SAFETY: the option is an int, valid for the read.
        checked(unsafe { libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_RCVBUF, (&raw const room).cast(), INT) })?;
        // SAFETY: every field of the address is a number, for which zero is a value.
        let mut at: libc::sockaddr_ll = unsafe { mem::zeroed() };
        (at.sll_family, at.sll_protocol, at.sll_ifindex) = (PACKETS, ALL, index.cast_signed());
        // SAFETY: the address is valid for the read of its size.
        checked(unsafe { libc::bind(fd, (&raw const at).cast(), ADDRESS) })?;
        Ok(Self(socket))
    }

    pub(super) fn send(&self, frame: &[u8]) -> io::Result<()> {
        // SAFETY: the frame is valid for the read of its length.
        let n = unsafe { libc::send(self.0.as_raw_fd(), frame.as_ptr().cast(), frame.len(), 0) };
        if usize::try_from(n) == Ok(frame.len()) { Ok(()) } else { Err(io::Error::last_os_error()) }
    }

    /// The next frame of Ethernet type `kind` that arrived, waited for up to `within`.
    pub(super) fn next(&self, kind: [u8; 2], within: Duration) -> Option<Vec<u8>> {
        let until = Instant::now() + within;
        let mut room = [0_u8; 2048];
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let mut ready = libc::pollfd {
                fd: self.0.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one entry, valid for the call.
            let n = unsafe { libc::poll(&raw mut ready, 1, i32::try_from(left.as_millis()).unwrap_or(i32::MAX)) };
            if n <= 0 {
                return None;
            }
            // SAFETY: every field of the address is a number, for which zero is a value.
            let mut from: libc::sockaddr_ll = unsafe { mem::zeroed() };
            let mut len = ADDRESS;
            // SAFETY: the buffer and the address are valid for writes of the sizes given.
            let n = unsafe { libc::recvfrom(self.0.as_raw_fd(), room.as_mut_ptr().cast(), room.len(), 0, (&raw mut from).cast(), &raw mut len) };
            // An error is a link that went down; the wait goes on.
            let Ok(n) = usize::try_from(n) else { continue };
            if from.sll_pkttype != libc::PACKET_OUTGOING && room[..n].get(12..14) == Some(&kind) {
                return Some(room[..n].to_vec());
            }
        }
    }
}

/// One descriptor beside one byte: the message both sides use.
#[repr(C, align(8))]
struct Beside([u8; 24]);
const _: () = assert!(size_of::<libc::cmsghdr>() == 16);

/// Runs `f` on a message of one byte with room for one descriptor beside it.
fn message<R>(beside: &mut Beside, f: impl FnOnce(*mut libc::msghdr) -> R) -> R {
    let mut byte = 0_u8;
    let mut part = libc::iovec {
        iov_base: (&raw mut byte).cast(),
        iov_len: 1,
    };
    // SAFETY: every field of the header is a number or a pointer, for which zero is a value.
    let mut m: libc::msghdr = unsafe { mem::zeroed() };
    (m.msg_iov, m.msg_iovlen) = (&raw mut part, 1);
    (m.msg_control, m.msg_controllen) = ((&raw mut beside.0).cast(), 24);
    f(&raw mut m)
}

/// Waits at `path` for the suite, gives it `socket`, and returns once it has hung up.
pub(super) fn give(path: &str, socket: &Packets) -> io::Result<()> {
    // One an earlier run left.
    let _ = fs::remove_file(path);
    let (mut suite, _) = UnixListener::bind(path)?.accept()?;
    let mut beside = Beside([0; 24]);
    // `struct cmsghdr`: its length, its level and its type, and then the descriptor.
    beside.0[..8].copy_from_slice(&20_usize.to_ne_bytes());
    beside.0[8..12].copy_from_slice(&libc::SOL_SOCKET.to_ne_bytes());
    beside.0[12..16].copy_from_slice(&libc::SCM_RIGHTS.to_ne_bytes());
    beside.0[16..20].copy_from_slice(&socket.0.as_raw_fd().to_ne_bytes());
    // SAFETY: the message's parts are valid for the call.
    let sent = message(&mut beside, |m| unsafe { libc::sendmsg(suite.as_raw_fd(), m, 0) });
    if sent != 1 {
        return Err(io::Error::last_os_error());
    }
    suite.read(&mut [0]).map(|_| ())
}

/// Takes the packet socket that the far end gives at `path`.
pub(super) fn taken(path: &str) -> io::Result<Packets> {
    let until = Instant::now() + Duration::from_secs(30);
    let stream = loop {
        match UnixStream::connect(path) {
            Err(_) if Instant::now() < until => thread::sleep(Duration::from_millis(50)),
            answer => break answer?,
        }
    };
    let mut beside = Beside([0; 24]);
    // SAFETY: the message's parts are valid for the call.
    let got = message(&mut beside, |m| unsafe { libc::recvmsg(stream.as_raw_fd(), m, libc::MSG_CMSG_CLOEXEC) });
    let number = beside.0[16..20].first_chunk().map_or(-1, |b| i32::from_ne_bytes(*b));
    if got != 1 || beside.0[12..16] != libc::SCM_RIGHTS.to_ne_bytes() || number < 0 {
        return Err(io::Error::other("the far end gave no descriptor"));
    }
    // The far end ends when this process does.
    mem::forget(stream);
    // SAFETY: the kernel made the descriptor for this process with the message, and nothing else owns it.
    Ok(Packets(unsafe { OwnedFd::from_raw_fd(number) }))
}

/// `struct ethtool_channels`: the queues an interface can have, and those it has.
#[repr(C)]
#[derive(Default)]
struct Channels {
    cmd: u32,
    most: [u32; 4],
    rx: u32,
    tx: u32,
    other: u32,
    combined: u32,
}

const ETHTOOL_GCHANNELS: u32 = 0x3c;
const ETHTOOL_SCHANNELS: u32 = 0x3d;

/// Gives one end of a veth pair a second receive queue: the pair is made for the run and goes
/// with it.
pub(super) fn second_queue(veth: &str) -> io::Result<()> {
    let mut channels = Channels {
        cmd: ETHTOOL_GCHANNELS,
        ..Channels::default()
    };
    // SAFETY: all zeros is a value of it: an empty name, and a null pointer.
    let mut request: libc::ifreq = unsafe { mem::zeroed() };
    for (to, from) in request.ifr_name.iter_mut().zip(veth.bytes()) {
        *to = from.cast_signed();
    }
    request.ifr_ifru.ifru_data = (&raw mut channels).cast();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    // SAFETY: a live request that names live channels, which the kernel fills in.
    checked(unsafe { libc::ioctl(socket.as_raw_fd(), libc::SIOCETHTOOL, &raw mut request) })?;
    (channels.cmd, channels.rx) = (ETHTOOL_SCHANNELS, 2);
    request.ifr_ifru.ifru_data = (&raw mut channels).cast();
    // SAFETY: as above; the kernel reads them.
    checked(unsafe { libc::ioctl(socket.as_raw_fd(), libc::SIOCETHTOOL, &raw mut request) })
}
