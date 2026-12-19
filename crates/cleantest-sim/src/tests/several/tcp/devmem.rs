//! Memory of a device sent to another machine and received there, with no copy in either program.

use core::ops::Range;
use std::{
    fs::File,
    io,
    os::{fd::AsFd as _, unix::fs::FileExt as _},
    vec,
    vec::Vec,
};

use worldports::{
    DevmemBinding, DevmemFragment, DevmemTokens, DmaBuf, FdOf, Fs as _, Interest, MemfdFlags, Net as _, Os as _, ReceivedFdOf, Seals, SendFlags, SendMeta, SendMsg, SockOpt, Timestamp, TxReport,
    World as _,
};

use super::{MS, SECOND, Stream, accepts, between, dials, pair, reads_all, serves, sleep, text};
use crate::{SimWorld, several::SimCluster};

/// A card whose second queue lands in device memory.
const CARD: &str = "{ host: { devices: [ { nic: { ports: [ { name: eth0, queues: 2, devmem: true } ] } } ] } }";
const PAGE: usize = 4096;

type Binding = DevmemBinding<ReceivedFdOf<SimWorld>>;

/// The device's memory, of `pages` pages, and the file under it, through which the test looks.
fn device(w: &SimWorld, pages: usize) -> (DmaBuf<FdOf<SimWorld>>, File) {
    let fd = w.os().memfd_create(c"device", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).expect("memfd");
    w.fs().set_len(&fd, (pages * PAGE) as u64).expect("its size");
    w.os().add_seals(&fd, Seals::SHRINK).expect("sealed");
    let file = File::from(fd.as_fd().try_clone_to_owned().expect("its file"));
    (w.os().udmabuf_create(&fd, 0..pages * PAGE).expect("a udmabuf"), file)
}

/// Device memory that holds `bytes`, bound to send from.
fn source(w: &SimWorld, bytes: &[u8]) -> (Binding, File) {
    let (buf, file) = device(w, bytes.len().div_ceil(PAGE));
    file.write_all_at(bytes, 0).expect("written");
    let eth0 = w.net().if_nametoindex("eth0").expect("eth0");
    (w.net().devmem_bind_tx(eth0, &buf).expect("bound"), file)
}

fn sends_part(w: &SimWorld, s: &Stream, from: &Binding, part: Range<u64>) -> io::Result<Option<usize>> {
    // SAFETY: the connection has no key and no transform on it, and the simulation reads the bytes
    // through the dma-buf's file.
    unsafe { w.net().send_devmem(s, from, part) }
}

/// Sends all of `from`, and returns how many sends that took.
fn sends_all(w: &SimWorld, s: &Stream, from: &Binding, len: usize) -> u32 {
    let (mut at, mut sends) = (0, 0);
    while at < len as u64 {
        match sends_part(w, s, from, at..len as u64).expect("sent") {
            Some(n) => (at, sends) = (at + n as u64, sends + 1),
            None => sleep(w, MS / 10),
        }
    }
    sends
}

/// Waits until `sends` sends are reported done, in their order.
fn all_reported(w: &SimWorld, s: &Stream, sends: u32) {
    let mut next = 0;
    while next < sends {
        let report = w.net().recv_errqueue_by(s, Timestamp::MAX).expect("read").expect("a report");
        let TxReport::ZeroCopyDone { sends, copied } = report else { panic!("{report:?}") };
        assert_eq!((sends.first, copied), (next, false));
        next = sends.last + 1;
    }
}

/// Receives to the end into `pages` pages of device memory, which go back and forth.
fn receives(w: &SimWorld, s: &Stream, pages: usize) -> Vec<u8> {
    let (buf, memory) = device(w, pages);
    let eth0 = w.net().if_nametoindex("eth0").expect("eth0");
    // SAFETY: nothing maps the dma-buf, so no reference points into its pages.
    let binding = unsafe { w.net().devmem_bind_rx(eth0, &[1], &buf) }.expect("bound");
    let (mut all, mut landed) = (Vec::new(), 0);
    loop {
        let (mut copied, mut fragments) = (vec![0; 64 * 1024], Vec::new());
        w.net().poll_by(s, Interest::READABLE, Timestamp::MAX).expect("waited").expect("ready");
        let Some(n) = w.net().recv_devmem(s, &mut copied, &mut fragments).expect("received") else {
            continue;
        };
        if n == 0 {
            assert!(landed > 0, "every byte was copied");
            return all;
        }
        let mut from = &copied[..];
        for f in fragments {
            match f {
                DevmemFragment::Linear { len } => {
                    all.extend(&from[..len as usize]);
                    from = &from[len as usize..];
                }
                DevmemFragment::DmaBuf { offset, len, token, binding: of } => {
                    assert_eq!(of, binding.id());
                    let mut part = vec![0; len as usize];
                    memory.read_exact_at(&mut part, offset).expect("its bytes");
                    landed += part.len();
                    all.extend(part);
                    // SAFETY: the fragment's bytes were read just before, and are not again.
                    assert_eq!(unsafe { w.net().devmem_dontneed(s, &[DevmemTokens::one(token)]) }.expect("given back"), 1);
                }
                other => panic!("{other:?}"),
            }
        }
    }
}

/// From one device's memory into another's, over a link that loses some: whole, in order, and every
/// send reported once.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn device_memory_crosses_a_lossy_link() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[SockOpt::ZeroCopy(true)]);
        let (from, _) = source(w, &text(300_000));
        let sends = sends_all(w, &s, &from, 300_000);
        all_reported(w, &s, sends);
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        let s = accepts(w, &l);
        w.network().steer_flow(&s, "eth0", 1).expect("steered");
        assert!(receives(w, &s, 4) == text(300_000));
    };
    for seed in 1..=20 {
        pair([CARD; 2], seed, ", loss: 3%, latency: [5us, 400us]", a, b, |_| {});
    }
}

/// The memory is the card's until the other machine has the bytes: while the cable is cut, the
/// segment may have to be sent again.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_send_is_done_when_the_peer_has_it() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[SockOpt::ZeroCopy(true)]);
        let (from, _) = source(w, &text(PAGE));
        sends_part(w, &s, &from, 0..PAGE as u64).expect("sent").expect("room");
        let sent = w.clock().now();
        assert!(w.net().recv_errqueue_by(&s, sent + 9 * MS).expect("read").is_none(), "no round trip yet");
        all_reported(w, &s, 1);
        assert!(w.clock().now() < sent + 11 * MS, "reported at {}", w.clock().now());

        sleep(w, SECOND - w.clock().now().saturating_since(Timestamp::ZERO));
        sends_part(w, &s, &from, 0..PAGE as u64).expect("sent").expect("room");
        assert!(w.net().recv_errqueue_by(&s, w.clock().now() + SECOND).expect("read").is_none(), "the cable is cut");
        w.net().recv_errqueue_by(&s, Timestamp::MAX).expect("read").expect("a report");
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        let s = accepts(w, &l);
        assert!(reads_all(w, &s) == [text(PAGE), text(PAGE)].concat());
    };
    let cut = |m: &SimCluster| {
        sleep(m.machine("a").world(), 500 * MS);
        m.links().cut("a.eth0", "b.eth0").expect("cut");
        sleep(m.machine("a").world(), 2 * SECOND);
        m.links().heal("a.eth0", "b.eth0").expect("healed");
    };
    pair([CARD; 2], 1, ", latency: 5ms", a, b, cut);
}

/// A program's ordinary memory, sent without a copy, is kept as long.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn ordinary_memory_is_kept_as_long() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[SockOpt::ZeroCopy(true)]);
        let meta = SendMeta {
            flags: SendFlags::ZEROCOPY,
            ..SendMeta::default()
        };
        let sent = w.clock().now();
        assert_eq!(w.net().send_msg(&s, &SendMsg { bytes: b"SPX", meta }).expect("sent"), Some(3));
        assert!(w.net().recv_errqueue_by(&s, sent + 9 * MS).expect("read").is_none(), "no round trip yet");
        all_reported(w, &s, 1);
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        assert_eq!(reads_all(w, &accepts(w, &l)), b"SPX");
    };
    between(1, ", latency: 5ms", a, b, |_| {});
}

/// The peer dies with the bytes on their way: nobody sends them any more, so the memory is free,
/// and the connection's own error follows.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_dead_connection_gives_the_memory_back() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[SockOpt::ZeroCopy(true)]);
        let (from, _) = source(w, &text(PAGE));
        sends_part(w, &s, &from, 0..PAGE as u64).expect("sent").expect("room");
        all_reported(w, &s, 1);
        let gone = w.net().take_error(&s).expect("read").expect("an error");
        assert_eq!(gone.kind(), io::ErrorKind::ConnectionReset);
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        let _s = accepts(w, &l);
    };
    pair([CARD; 2], 1, ", latency: 5ms", a, b, |_| {});
}

/// A dma-buf is sent by the card it is bound to, and by no other.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn another_cards_memory_is_refused() {
    const TWO: &str = "{ host: { devices: [ { nic: { ports: [ { name: eth1, devmem: true }, { name: eth0, devmem: true } ] } } ] } }";
    let a = |w: &SimWorld| {
        let s = dials(w, &[SockOpt::ZeroCopy(true)]);
        let (buf, _file) = device(w, 1);
        let binding = |port| w.net().devmem_bind_tx(w.net().if_nametoindex(port).expect("a port"), &buf).expect("bound");
        let refused = sends_part(w, &s, &binding("eth1"), 0..8).expect_err("not its way");
        assert_eq!(refused.raw_os_error(), Some(libc::ENODEV));
        sends_part(w, &s, &binding("eth0"), 0..8).expect("sent").expect("room");
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        assert_eq!(reads_all(w, &accepts(w, &l)), [0; 8]);
    };
    pair([TWO, CARD], 1, "", a, b, |_| {});
}

/// A program that writes the memory while the bytes are on their way is named in its machine's
/// journal: what is sent again would be the new bytes.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn memory_written_before_the_peer_has_it_is_told() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[SockOpt::ZeroCopy(true)]);
        let (from, memory) = source(w, &text(PAGE));
        for early in [true, false] {
            sends_part(w, &s, &from, 0..PAGE as u64).expect("sent").expect("room");
            if early {
                memory.write_all_at(b"SPX", 8).expect("written");
            }
            w.net().recv_errqueue_by(&s, Timestamp::MAX).expect("read").expect("a report");
            memory.write_all_at(b"VIX", 8).expect("written");
        }
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        assert_eq!(reads_all(w, &accepts(w, &l)).len(), 2 * PAGE);
    };
    let (_, told) = pair([CARD; 2], 1, ", latency: 5ms", a, b, |_| {});
    assert_eq!(told.iter().filter(|l| l.contains("send 0: its bytes at 0 changed before")).count(), 1, "{told:#?}");
    assert_eq!(told.iter().filter(|l| l.contains("changed before")).count(), 1, "{told:#?}");
}
