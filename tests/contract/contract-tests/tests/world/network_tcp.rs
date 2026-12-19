//! TCP in the simulated network: two ends of one machine, a refused connect, Unix
//! streams by name, and devmem: bytes that land in a bound dma-buf, the pages a receiver must
//! give back, and a send reported done after the card has read it.

use std::{
    fs::File,
    io::{self, ErrorKind},
    net::{Ipv4Addr, SocketAddr},
    ops::Range,
    os::{fd::AsFd as _, unix::fs::FileExt as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use worldports::{
    DevmemBinding, DevmemFragment, DevmemTokens, DmaBuf, FdOf, Interest, MemfdFlags, NetAddr, Readiness, ReceivedFdOf, RingConfig, Seals, Shutdown, SockOpt, TcpListenerOf, TcpOf, TxReport,
    ZcrxConfig, prelude::*,
};

use crate::support::{expect, world_from};

const PAGE: usize = 4096;
const QUOTE: &[u8] = b"SPX 5912.25 x 40";

type Stream = TcpOf<SimWorld>;
type Area = DmaBuf<FdOf<SimWorld>>;

fn world(name: &str) -> SimWorld {
    world_from("host: { devices: [ { nic: { ports: [ { name: eth0, queues: 2, devmem: true } ] } } ] }", name).expect("the card")
}

fn loopback() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, 0))
}

fn ip(addr: NetAddr) -> SocketAddr {
    let NetAddr::Ip(at) = addr else { panic!("{addr:?}") };
    at
}

/// A listener on any port, and where it is.
fn listener(w: &SimWorld) -> (TcpListenerOf<SimWorld>, SocketAddr) {
    let l = w.net().tcp_listen(loopback(), 4, &[]).expect("listening");
    let at = ip(w.net().local_addr(&l).expect("its address"));
    (l, at)
}

/// A connection: the connector's end, then the accepted one.
fn connected(w: &SimWorld) -> (Stream, Stream) {
    let (l, at) = listener(w);
    let tx = w.net().tcp_connect_start(at, &[]).expect("started");
    let (rx, _) = w.net().tcp_accept(&l).expect("accepted").expect("a connection");
    (tx, rx)
}

/// A dma-buf of `pages` pages, and the file under it.
fn area(w: &SimWorld, pages: usize) -> (Area, File) {
    let fd = w.os().memfd_create(c"area", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).expect("memfd");
    w.fs().set_len(&fd, (pages * PAGE) as u64).expect("its size");
    w.os().add_seals(&fd, Seals::SHRINK).expect("sealed");
    let file = File::from(fd.as_fd().try_clone_to_owned().expect("its file"));
    (w.os().udmabuf_create(&fd, 0..pages * PAGE).expect("a udmabuf"), file)
}

/// `buf` bound to queue 1 of `eth0`.
fn bound(w: &SimWorld, buf: &Area) -> DevmemBinding<ReceivedFdOf<SimWorld>> {
    let eth0 = w.net().if_nametoindex("eth0").expect("eth0");
    // SAFETY: no test of this file maps the dma-buf, so no reference points into its pages.
    unsafe { w.net().devmem_bind_rx(eth0, &[1], buf) }.expect("bound")
}

fn give_back(w: &SimWorld, s: &Stream, tokens: &[DevmemTokens]) -> io::Result<usize> {
    // SAFETY: no test reads a fragment's bytes after it gives the fragment back.
    unsafe { w.net().devmem_dontneed(s, tokens) }
}

fn send_devmem(w: &SimWorld, s: &Stream, binding: &DevmemBinding<ReceivedFdOf<SimWorld>>, range: Range<u64>) -> io::Result<Option<usize>> {
    // SAFETY: a simulated connection has no key and no transform on it, and its bytes are read
    // from the dma-buf, never from this program's addresses.
    unsafe { w.net().send_devmem(s, binding, range) }
}

fn errno_of<T>(r: io::Result<T>) -> Option<i32> {
    r.err().and_then(|e| e.raw_os_error())
}

/// Each end's addresses are the other's the other way round, a half close ends the peer's
/// stream after its bytes, and a port is free again once its listener and its connections are
/// closed.
///
/// Doors: `net.tcp_listen`, `net.tcp_accept`, `net.tcp_connect_start`, `net.send`, `net.recv`.
///
/// Doors: `net.peer_addr`, `net.local_addr`, `net.sock_info`, `net.shutdown`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn two_ends_of_one_machine_talk_over_tcp() {
    let w = world("tcp-pair");
    let net = w.net();
    let (l, at) = listener(&w);
    assert!(net.tcp_accept(&l).expect("a look").is_none());
    expect(&errno_of(net.tcp_listen(at, 1, &[]))).eq(Some(libc::EADDRINUSE));
    let tx = net.tcp_connect_start(at, &[SockOpt::NoDelay(true)]).expect("started");
    let (rx, from) = net.tcp_accept(&l).expect("accepted").expect("a connection");
    expect(&from).eq(net.local_addr(&tx).expect("the connector"));
    expect(&net.peer_addr(&rx).expect("its peer")).eq(from);
    expect(&net.peer_addr(&tx).expect("its peer")).eq(NetAddr::Ip(at));
    expect(&net.sock_info(&tx).expect("facts").tcp.expect("a TCP socket").state).eq(1);

    let mut buf = [0; 64];
    assert!(net.recv(&rx, &mut buf).expect("a look").is_none());
    expect(&net.send(&tx, QUOTE).expect("sent")).eq(Some(QUOTE.len()));
    net.shutdown(&tx, Shutdown::Write).expect("half closed");
    expect(&net.recv(&rx, &mut buf).expect("received")).eq(Some(QUOTE.len()));
    expect(&&buf[..QUOTE.len()]).eq(QUOTE);
    expect(&net.recv(&rx, &mut buf).expect("the end")).eq(Some(0));

    drop(l);
    expect(&errno_of(net.tcp_listen(at, 1, &[]))).eq(Some(libc::EADDRINUSE));
    drop((tx, rx));
    net.tcp_listen(at, 1, &[]).expect("the port is free");
}

/// A connect to a closed port starts, turns ready and tells why once; the form with a deadline
/// answers the refusal itself.
///
/// Doors: `net.poll`, `net.take_error`, `net.tcp_connect_by`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_refused_connect_tells_why_once() {
    let w = world("tcp-refused");
    let net = w.net();
    let (l, at) = listener(&w);
    drop(l);
    let s = net.tcp_connect_start(at, &[]).expect("started");
    let ready = net.poll(&s, Interest::WRITABLE).expect("polled").expect("ready");
    assert!(ready.contains(Readiness::WRITABLE | Readiness::ERROR), "{ready:?}");
    expect(&net.take_error(&s).expect("read").expect("an error").kind()).eq(ErrorKind::ConnectionRefused);
    assert!(net.take_error(&s).expect("read").is_none());
    let direct = net.tcp_connect_by(at, &[], net.now() + Duration::from_secs(1));
    expect(&direct.expect_err("refused").kind()).eq(ErrorKind::ConnectionRefused);
}

/// A named Unix stream's ends read back the path the program gave, and a stream passed as a
/// descriptor is a socket still.
///
/// Doors: `net.unix_stream_listen`, `net.unix_stream_connect`, `net.unix_stream_accept`.
///
/// Doors: `net.received_socket`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_unix_stream_is_named_as_the_program_named_it() {
    let w = world("unix-stream");
    let net = w.net();
    w.fs().create_dir_all("/run/desk").expect("a directory");
    let path = Path::new("/run/desk/quotes.sock");
    let l = net.unix_stream_listen(path, 4, &[]).expect("listening");
    assert!(net.unix_stream_accept(&l).expect("a look").is_none());
    let c = net.unix_stream_connect(path, &[]).expect("connected").expect("room");
    let (s, from) = net.unix_stream_accept(&l).expect("accepted").expect("a connection");
    let named = NetAddr::Unix(PathBuf::from(path));
    expect(&from).eq(NetAddr::Unnamed);
    expect(&(net.local_addr(&l).expect("its name"), net.local_addr(&s).expect("its name"))).eq((named.clone(), named.clone()));
    expect(&net.peer_addr(&c).expect("its peer")).eq(named);

    let (a, b) = net.unix_seqpacket_pair().expect("a pair");
    net.send_fds(&a, &[&s], b"s").expect("passed");
    let (_, mut fds) = net.recv_fds(&b, &mut [0; 4], 1).expect("received").expect("a message");
    let moved = net.received_socket(fds.pop().expect("a descriptor")).expect("a socket");
    net.send(&c, QUOTE).expect("sent");
    let mut buf = [0; 64];
    expect(&net.recv(&moved, &mut buf).expect("received")).eq(Some(QUOTE.len()));
}

/// A steered flow lands in the bound dma-buf a page at a time. A plain receive cannot take it,
/// a receiver that holds every page gets nothing more, and a token gives its page back once.
///
/// Doors: `net.recv_devmem`, `net.devmem_dontneed`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_steered_flow_waits_for_the_pages_its_receiver_holds() {
    let w = world("devmem-rx");
    let net = w.net();
    let (tx, rx) = connected(&w);
    let (buf, memory) = area(&w, 2);
    let binding = bound(&w, &buf);
    w.network().steer_flow(&rx, "eth0", 1).expect("steered");

    let sent: Vec<u8> = (0..3 * PAGE).map(|i| u8::try_from(i / 7 % 251).expect("a byte")).collect();
    net.send(&tx, &sent).expect("sent");
    let (mut copied, mut fragments) = (vec![0; 4 * PAGE], Vec::new());
    expect(&errno_of(net.recv(&rx, &mut copied))).eq(Some(libc::EFAULT));
    expect(&net.recv_devmem(&rx, &mut copied, &mut fragments).expect("received")).eq(Some(2 * PAGE));
    let mut got = Vec::new();
    let mut tokens = Vec::new();
    for f in fragments.drain(..) {
        let DevmemFragment::DmaBuf { offset, len, token, binding: of } = f else { panic!("{f:?}") };
        expect(&of).eq(binding.id());
        let mut part = vec![0; len as usize];
        memory.read_exact_at(&mut part, offset).expect("the dma-buf's bytes");
        got.extend(part);
        tokens.push(DevmemTokens::one(token));
    }
    assert!(got == sent[..2 * PAGE], "the first two pages");

    assert!(net.recv_devmem(&rx, &mut copied, &mut fragments).expect("a look").is_none());
    assert!(net.poll(&rx, Interest::READABLE).expect("polled").is_none(), "no page is free");
    expect(&give_back(&w, &rx, &tokens[..1]).expect("given back")).eq(1);
    expect(&give_back(&w, &rx, &tokens[..1]).expect("nothing held")).eq(0);
    expect(&net.recv_devmem(&rx, &mut copied, &mut fragments).expect("received")).eq(Some(PAGE));

    // Once the binding ends, the flow's bytes are copied.
    drop(binding);
    net.send(&tx, QUOTE).expect("sent");
    fragments.clear();
    expect(&net.recv_devmem(&rx, &mut copied, &mut fragments).expect("received")).eq(Some(QUOTE.len()));
    assert!(matches!(fragments[..], [DevmemFragment::Linear { len: 16 }]), "{fragments:?}");
    expect(&&copied[..QUOTE.len()]).eq(QUOTE);
}

/// A devmem send takes the dma-buf's bytes and its error queue tells when the card has read
/// them, sends in one run in one report. The refusals are the kernel's.
///
/// Doors: `net.send_devmem`, `net.setsockopt`, `net.recv_errqueue`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_devmem_send_is_reported_on_the_error_queue() {
    let w = world("devmem-tx");
    let net = w.net();
    let (tx, rx) = connected(&w);
    let (buf, memory) = area(&w, 1);
    memory.write_all_at(QUOTE, 64).expect("the bytes");
    let eth0 = net.if_nametoindex("eth0").expect("eth0");
    let binding = net.devmem_bind_tx(eth0, &buf).expect("a send binding");
    let end = 64 + QUOTE.len() as u64;

    expect(&errno_of(send_devmem(&w, &tx, &binding, 64..end))).eq(Some(libc::EINVAL));
    net.setsockopt(&tx, SockOpt::ZeroCopy(true)).expect("set");
    expect(&errno_of(send_devmem(&w, &tx, &binding, 0..PAGE as u64 + 1))).eq(Some(libc::EFAULT));
    assert!(net.recv_errqueue(&tx).expect("a look").is_none());
    for _ in 0..2 {
        expect(&send_devmem(&w, &tx, &binding, 64..end).expect("sent")).eq(Some(QUOTE.len()));
    }
    let ready = net.poll(&tx, Interest::READABLE).expect("polled").expect("a report waits");
    assert!(ready.contains(Readiness::ERROR), "{ready:?}");
    let report = net.recv_errqueue(&tx).expect("read").expect("a report");
    let TxReport::ZeroCopyDone { sends, copied } = report else { panic!("{report:?}") };
    expect(&(sends.first, sends.last, copied)).eq((0, 1, false));
    let mut got = [0; 64];
    expect(&net.recv(&rx, &mut got).expect("received")).eq(Some(2 * QUOTE.len()));
    expect(&&got[QUOTE.len()..2 * QUOTE.len()]).eq(QUOTE);
    let (a, _b) = net.unix_stream_pair().expect("a pair");
    expect(&net.recv_errqueue(&a).expect_err("a Unix socket has none").kind()).eq(ErrorKind::InvalidInput);
}

/// In a scheduled run a report comes only after the port's latency, and a program that writes
/// the range before it is named in the journal: the card may have sent the new bytes.
///
/// Doors: `net.recv_errqueue_by`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_range_written_before_its_report_is_named() {
    let touched = |early: bool| {
        let w = world(&format!("devmem-early-{early}"));
        let out = Arc::new(Mutex::new(Vec::new()));
        let theirs = Arc::clone(&out);
        let ran = w.run_scheduled(&RunSettings::seeded(3), move |w| {
            let net = w.net();
            let (tx, _rx) = connected(&w);
            let (buf, memory) = area(&w, 1);
            let eth0 = net.if_nametoindex("eth0").expect("eth0");
            let binding = net.devmem_bind_tx(eth0, &buf).expect("a send binding");
            net.setsockopt(&tx, SockOpt::ZeroCopy(true)).expect("set");
            send_devmem(&w, &tx, &binding, 0..64).expect("sent");
            assert!(net.recv_errqueue(&tx).expect("a look").is_none(), "the card has not read it");
            if early {
                memory.write_all_at(QUOTE, 0).expect("written");
            }
            net.recv_errqueue_by(&tx, net.now() + Duration::from_secs(1)).expect("read").expect("a report");
            memory.write_all_at(b"VIX 14.20", 0).expect("written");
            drop((binding, tx));
            *theirs.lock().expect("the lines") = w.journal().lines().into_iter().filter(|l| l.contains("changed before")).collect();
        });
        assert!(matches!(ran.end, RunEnded::Finished), "{:?}", ran.end);
        out.lock().expect("the lines").len()
    };
    expect(&touched(true)).eq(1);
    expect(&touched(false)).eq(0);
}

/// A zero-copy receive queue of a ring is refused as the kernel refuses it, over a dma-buf as
/// over the program's memory (`ring_zcrx.rs` fills one).
/// Doors: `os.ring_zcrx_register_dma_buf`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_rings_receive_queue_is_refused_where_no_card_fills_it() {
    let w = world("ring-zcrx");
    let os = w.os();
    let (buf, _file) = area(&w, 4);
    let mut ring = os.ring_setup_single_issuer(RingConfig::default()).expect("ring");
    let mut ask = |ifindex, rxq, refill_entries| {
        let cfg = ZcrxConfig { ifindex, rxq, refill_entries };
        // SAFETY: nothing reads the area, and no reference points into it.
        unsafe { os.ring_zcrx_register_dma_buf(&mut ring, &cfg, &buf) }.map(drop).expect_err("refused")
    };
    let lo = w.net().if_nametoindex("lo").expect("the loopback");
    let eth0 = w.net().if_nametoindex("eth0").expect("the card");
    expect(&ask(lo, 0, 64).raw_os_error()).eq(Some(libc::EOPNOTSUPP));
    expect(&ask(99, 0, 64).raw_os_error()).eq(Some(libc::ENODEV));
    expect(&ask(eth0, 9, 64).raw_os_error()).eq(Some(libc::ERANGE));
    expect(&ask(eth0, 0, 0).kind()).eq(ErrorKind::InvalidInput);
    expect(&w.take_declined().len()).eq(0);

    let w = world_from("host: { user: { uid: 1000, caps: [] } }", "ring-zcrx-user").expect("a plain user");
    let (buf, _file) = area(&w, 1);
    let mut ring = w.os().ring_setup_single_issuer(RingConfig::default()).expect("ring");
    // SAFETY: nothing reads the area, and no reference points into it.
    let refused = unsafe { w.os().ring_zcrx_register_dma_buf(&mut ring, &ZcrxConfig::default(), &buf) };
    expect(&refused.map(drop).expect_err("an administrator's").raw_os_error()).eq(Some(libc::EPERM));
}
