//! The suite on a real card, in the host's world, with a kernel's interface at the other end of
//! the cable.
//!
//! It is two processes of this test binary, as the two ends are in two network namespaces:
//!
//! ```text
//!  a_real_card_passes_the_suite          the_far_end_of_the_cable
//!  DPDK ── the port under test ══cable══ an interface ── a packet socket
//!     └───────────────── a Unix socket: frames both ways ─────────┘
//! ```
//!
//! | variable | for | |
//! |---|---|---|
//! | `CLEANTEST_DPDK_RIG` | the suite | the rig, as `Rig` reads it; without it the suite is not run |
//! | `CLEANTEST_DPDK_PEER` | both | the path of the Unix socket |
//! | `CLEANTEST_DPDK_FAR` | the far end | its interface; without it there is no far end to be |

use core::mem;
use std::{
    env,
    ffi::CString,
    fs,
    io::{self, Read as _, Write as _},
    os::{
        fd::{AsRawFd as _, FromRawFd as _, OwnedFd},
        unix::net::{UnixListener, UnixStream},
    },
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use cleantest_sim_dpdk::conformance::{Rig, Suite, Wire};
use devlib::test_util::absent;
use worldports_host::observed;

use crate::support::{Counted, Host};

/// The far end, in the other process: each frame goes over the socket behind its length.
struct Remote(UnixStream);

impl Remote {
    fn connect(path: &str) -> Self {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            match UnixStream::connect(path) {
                Ok(stream) => return Self(stream),
                Err(e) => assert!(Instant::now() < until, "no far end at {path}: {e}"),
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Wire for Remote {
    fn send(&mut self, frame: &[u8]) {
        put(&mut self.0, frame).expect("the far end takes frames");
    }
    fn next(&mut self, within: Duration) -> Option<Vec<u8>> {
        self.0.set_read_timeout(Some(within.max(Duration::from_millis(1)))).expect("a timeout");
        let mut first = [0; 1];
        match self.0.read(&mut first) {
            Ok(1) => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return None,
            other => panic!("the far end is gone: {other:?}"),
        }
        // The rest of a frame that began is on its way.
        self.0.set_read_timeout(Some(Duration::from_secs(5))).expect("a timeout");
        let mut second = [0; 1];
        self.0.read_exact(&mut second).expect("the rest of a length");
        Some(body(&mut self.0, [first[0], second[0]]).expect("the rest of a frame"))
    }
}

fn put(to: &mut UnixStream, frame: &[u8]) -> io::Result<()> {
    let len = u16::try_from(frame.len()).map_err(io::Error::other)?;
    to.write_all(&[&len.to_be_bytes()[..], frame].concat())
}

fn body(from: &mut UnixStream, len: [u8; 2]) -> io::Result<Vec<u8>> {
    let mut frame = vec![0; u16::from_be_bytes(len).into()];
    from.read_exact(&mut frame)?;
    Ok(frame)
}

#[test]
fn a_real_card_passes_the_suite() {
    let (Ok(rig), Ok(peer)) = (env::var("CLEANTEST_DPDK_RIG"), env::var("CLEANTEST_DPDK_PEER")) else {
        return absent("no rig is named in CLEANTEST_DPDK_RIG and CLEANTEST_DPDK_PEER");
    };
    let rig = Rig::from_yaml(&rig).expect("the rig reads");
    let mut far = Remote::connect(&peer);
    // The driver of a ConnectX writes a dump where the process stands when a send fails, as one
    // of the cases makes it do.
    env::set_current_dir(env::temp_dir()).expect("a folder for the driver's dumps");
    let watch = Counted::new();
    let card = Host {
        world: observed! { observer: watch.clone() },
        watch,
    };
    let report = Suite::new(rig).run_over(&card, &mut far);
    println!("{report}");
    report.assert_passed();
}

/// The Ethernet type of the suite's frames, as a packet socket is told it.
const KIND: u16 = 0x88b5_u16.to_be();

/// `AF_PACKET`, as a socket's address holds it.
const PACKETS: u16 = 17;
const SIZE_OF_INT: libc::socklen_t = 4;
const SIZE_OF_ADDRESS: libc::socklen_t = 20;
const _: () = assert!(size_of::<libc::c_int>() == 4 && size_of::<libc::sockaddr_ll>() == 20 && libc::AF_PACKET == 17);

/// A packet socket on the interface called `name`, for the suite's frames alone.
fn packet_socket(name: &str) -> io::Result<OwnedFd> {
    let name = CString::new(name)?;
    // SAFETY: a C string.
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    if index == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call takes no memory.
    let fd = unsafe { libc::socket(libc::AF_PACKET, libc::SOCK_RAW | libc::SOCK_CLOEXEC, KIND.into()) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a fresh descriptor that nothing else owns.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    let room: libc::c_int = 8 << 20;
    // SAFETY: the option is an int, valid for the read.
    let code = unsafe { libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_RCVBUF, (&raw const room).cast(), SIZE_OF_INT) };
    if code < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: every field of the address is a number, for which zero is a value.
    let mut at: libc::sockaddr_ll = unsafe { mem::zeroed() };
    (at.sll_family, at.sll_protocol, at.sll_ifindex) = (PACKETS, KIND, index.cast_signed());
    // SAFETY: the address is valid for the read of its size.
    let code = unsafe { libc::bind(fd, (&raw const at).cast(), SIZE_OF_ADDRESS) };
    if code < 0 { Err(io::Error::last_os_error()) } else { Ok(socket) }
}

/// What came off the cable next; `None` for a frame this socket's own host sent.
fn capture(socket: &OwnedFd, room: &mut [u8]) -> io::Result<Option<usize>> {
    // SAFETY: every field of the address is a number, for which zero is a value.
    let mut from: libc::sockaddr_ll = unsafe { mem::zeroed() };
    let mut len = SIZE_OF_ADDRESS;
    // SAFETY: the buffer and the address are valid for writes of the sizes given.
    let n = unsafe { libc::recvfrom(socket.as_raw_fd(), room.as_mut_ptr().cast(), room.len(), 0, (&raw mut from).cast(), &raw mut len) };
    let n = usize::try_from(n).map_err(|_| io::Error::last_os_error())?;
    Ok((from.sll_pkttype != libc::PACKET_OUTGOING).then_some(n))
}

/// Is the far end until the suite hangs up.
#[test]
fn the_far_end_of_the_cable() {
    let (Ok(name), Ok(path)) = (env::var("CLEANTEST_DPDK_FAR"), env::var("CLEANTEST_DPDK_PEER")) else {
        return absent("no interface is named in CLEANTEST_DPDK_FAR and CLEANTEST_DPDK_PEER");
    };
    let socket = Arc::new(packet_socket(&name).expect("a packet socket"));
    // One an earlier run left.
    let _ = fs::remove_file(&path);
    let (mut suite, _) = UnixListener::bind(&path).expect("a socket").accept().expect("the suite");
    let (mut back, captured) = (suite.try_clone().expect("a second handle"), Arc::clone(&socket));
    // Ends with the process, at the latest: nothing more comes off the cable to wake it.
    thread::spawn(move || {
        let mut room = vec![0; 65_536];
        while let Ok(came) = capture(&captured, &mut room) {
            if came.is_some_and(|n| put(&mut back, &room[..n]).is_err()) {
                return;
            }
        }
    });
    let mut len = [0; 2];
    while suite.read_exact(&mut len).is_ok() {
        let Ok(frame) = body(&mut suite, len) else { return };
        loop {
            // SAFETY: the frame is valid for the read of its length.
            let n = unsafe { libc::send(socket.as_raw_fd(), frame.as_ptr().cast(), frame.len(), 0) };
            if n >= 0 {
                break;
            }
            // The interface's queue is full: the frame waits for room.
            let e = io::Error::last_os_error();
            assert_eq!(e.raw_os_error(), Some(libc::ENOBUFS), "{e}");
            thread::yield_now();
        }
    }
}
