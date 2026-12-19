//! The simulated ring's zero-copy receive: a declared card's queue fills an area of the
//! program's, or a dma-buf, and each piece is lent until it is given back.

use core::ptr::NonNull;
use std::{
    fs::File,
    io::ErrorKind,
    net::{Ipv4Addr, SocketAddr},
    os::{fd::AsFd as _, unix::fs::FileExt as _},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use worldports::{
    Completion as _, FixedFile, MapFlags, Mapping as _, MemfdFlags, NetAddr, Prot, QueueType, RingConfig, RingOf, RingOp, Seals, SingleIssuer, TcpOf, Token, ZcrxBuf, ZcrxConfig, ZcrxQueue, prelude::*,
};

use crate::support::{expect, world_from};

const PAGE: usize = 4096;

type Ring = RingOf<SimWorld, SingleIssuer>;
type Stream = TcpOf<SimWorld>;
/// A completion: its answer, whether more come, and the piece it lent.
type Piece = (Result<usize, Option<i32>>, bool, Option<ZcrxBuf>);

fn world(name: &str) -> SimWorld {
    world_from("host: { devices: [ { nic: { ports: [ { name: eth0, queues: 2, devmem: true } ] } } ] }", name).expect("the card")
}

fn small() -> RingConfig {
    RingConfig {
        entries: 8,
        recv_slots: 1,
        send_slots: 1,
        slot_len: 4096,
        files: 2,
        big_entries: false,
        buffers: 0,
        drop_within: Duration::from_secs(1),
        sq_poll: None,
    }
}

fn queue_one(w: &SimWorld, refill_entries: u32) -> ZcrxConfig {
    ZcrxConfig {
        ifindex: w.net().if_nametoindex("eth0").expect("eth0"),
        rxq: 1,
        refill_entries,
    }
}

/// A connection: the sender's end, and the receiver's.
fn connected(w: &SimWorld) -> (Stream, Stream) {
    let l = w.net().tcp_listen(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), 4, &[]).expect("listening");
    let NetAddr::Ip(at) = w.net().local_addr(&l).expect("its address") else {
        panic!("an IP listener")
    };
    let tx = w.net().tcp_connect_start(at, &[]).expect("started");
    let (rx, _) = w.net().tcp_accept(&l).expect("accepted").expect("a connection");
    (tx, rx)
}

fn push(w: &SimWorld, ring: &mut Ring, op: RingOp<'_, SingleIssuer>) {
    w.os().ring_push(ring, op).map_err(|e| e.error).expect("push");
    w.os().ring_submit(ring).expect("submit");
}

/// What the next completion answered, whether more come, and the piece it lent.
fn next(w: &SimWorld, ring: &mut Ring) -> Option<Piece> {
    let mut c = w.os().ring_next(ring).expect("next")?;
    Some((c.result().map_err(|e| e.raw_os_error()), c.more(), c.take_zcrx()))
}

fn send(w: &SimWorld, s: &Stream, bytes: &[u8]) {
    expect(&w.net().send(s, bytes).expect("send")).eq(Some(bytes.len()));
}

fn refill(w: &SimWorld, ring: &mut Ring, buf: ZcrxBuf) {
    w.os().ring_zcrx_refill(ring, buf).map_err(|e| e.error).expect("given back");
}

/// Registers `pages` pages of fresh memory on queue 1, and runs `body` with the ring.
fn over_memory(w: &SimWorld, pages: usize, refill_entries: u32, body: impl FnOnce(&mut Ring, &ZcrxQueue)) {
    let os = w.os();
    let area = os.mmap_anon(pages * PAGE, Prot::READ | Prot::WRITE, MapFlags::PRIVATE).expect("an area");
    let at = NonNull::new(area.as_ptr()).expect("a mapping is never at 0");
    let mut ring = os.ring_setup_single_issuer(small()).expect("ring");
    // SAFETY: the mapping outlives the ring, and only the ring's own calls read it.
    let queue = unsafe { os.ring_zcrx_register(&mut ring, &queue_one(w, refill_entries), at, area.len()) }.expect("registered");
    body(&mut ring, &queue);
    drop(ring);
}

fn give_up(w: &SimWorld, ring: &mut Ring, file: FixedFile<SingleIssuer>) {
    w.os().ring_unregister(ring, file).map_err(|e| e.error).expect("unregister");
}

/// A flow steered to the queue lands in the area a page at a time; with every page lent nothing
/// arrives, until one is given back; the stream's end is the receive's last completion.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_queue_fills_its_area_until_every_page_is_lent() {
    let w = world("ring-zcrx");
    let (os, net) = (w.os(), w.net());
    let (tx, rx) = connected(&w);
    w.network().steer_flow(&rx, "eth0", 1).expect("steered");
    over_memory(&w, 2, 8, |ring, queue| {
        let eth0 = net.if_nametoindex("eth0").expect("eth0");
        let bound = net.netdev_queue_get(eth0, 1, QueueType::Rx).expect("the queue");
        expect(&(bound.io_uring, bound.dmabuf)).eq((true, None));
        let file = os.ring_register(ring, &rx).expect("register");
        push(&w, ring, RingOp::recv_zc(&file, queue, Token(1)));
        assert!(next(&w, ring).is_none(), "nothing has come");

        let sent: Vec<u8> = (0..3 * PAGE).map(|i| u8::try_from(i / PAGE).expect("small") + 1).collect();
        send(&w, &tx, &sent);
        let (n, more, first) = next(&w, ring).expect("a piece");
        let (first, second) = (first.expect("lent"), next(&w, ring).expect("a second").2.expect("lent"));
        expect(&(n, more)).eq((Ok(PAGE), true));
        assert!(next(&w, ring).is_none(), "no page for the third");
        let by = w.clock().now();
        expect(&os.ring_enter_by(ring, 1, by).expect("enter")).eq(None);
        assert!(os.ring_zcrx_bytes(ring, &first).expect("its bytes").iter().all(|b| *b == 1));
        assert!(os.ring_zcrx_bytes(ring, &second).expect("its bytes").iter().all(|b| *b == 2));

        let again = first.offset();
        refill(&w, ring, first);
        let third = next(&w, ring).expect("the third").2.expect("lent");
        expect(&third.offset()).eq(again);
        assert!(os.ring_zcrx_bytes(ring, &third).expect("its bytes").iter().all(|b| *b == 3));
        refill(&w, ring, second);
        refill(&w, ring, third);
        drop(tx);
        let (n, more, piece) = next(&w, ring).expect("the end");
        expect(&(n, more, piece.is_none())).eq((Ok(0), false, true));
        give_up(&w, ring, file);
    });
    let eth0 = net.if_nametoindex("eth0").expect("eth0");
    expect(&net.netdev_queue_get(eth0, 1, QueueType::Rx).expect("the queue").io_uring).eq(false);
}

/// A piece a program does not take goes back with its completion; a full refill ring hands the
/// piece back, and is read at the next receive; a plain read of the queue's own flow is `EFAULT`,
/// a devmem one `ENODEV`, and the queue is bound once.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn pieces_go_back_or_are_handed_back() {
    let w = world("ring-zcrx-back");
    let (os, net) = (w.os(), w.net());
    let (tx, rx) = connected(&w);
    w.network().steer_flow(&rx, "eth0", 1).expect("steered");
    over_memory(&w, 4, 1, |ring, queue| {
        let file = os.ring_register(ring, &rx).expect("register");
        push(&w, ring, RingOp::recv_zc(&file, queue, Token(1)));
        send(&w, &tx, b"SPX 6050.25");
        let c = os.ring_next(ring).expect("next").expect("landed");
        expect(&c.bytes().to_vec()).eq(b"SPX 6050.25".to_vec());
        drop(c);

        send(&w, &tx, &[7; 2 * PAGE]);
        let a = next(&w, ring).expect("one").2.expect("lent");
        let b = next(&w, ring).expect("two").2.expect("lent");
        refill(&w, ring, a);
        let back = os.ring_zcrx_refill(ring, b).expect_err("one entry, taken");
        expect(&back.error.kind()).eq(ErrorKind::WouldBlock);
        send(&w, &tx, b"x");
        let c = next(&w, ring).expect("three").2.expect("lent");
        refill(&w, ring, back.value);
        drop(c);

        os.ring_push(ring, RingOp::cancel(Token(1), Token(2))).map_err(|e| e.error).expect("push");
        os.ring_submit(ring).expect("submit");
        while next(&w, ring).is_some() {}
        send(&w, &tx, b"y");
        expect(&net.recv(&rx, &mut [0; 8]).expect_err("in the area").raw_os_error()).eq(Some(libc::EFAULT));
        expect(&net.recv_devmem(&rx, &mut [0; 8], &mut Vec::new()).expect_err("no devmem binding's").raw_os_error()).eq(Some(libc::ENODEV));

        let spare = os.mmap_anon(PAGE, Prot::READ | Prot::WRITE, MapFlags::PRIVATE).expect("an area");
        let at = NonNull::new(spare.as_ptr()).expect("a mapping is never at 0");
        // SAFETY: refused: nothing is armed.
        let e = unsafe { os.ring_zcrx_register(ring, &queue_one(&w, 1), at, PAGE) }.expect_err("bound already");
        expect(&e.raw_os_error()).eq(Some(libc::EEXIST));
        give_up(&w, ring, file);
    });
}

/// A flow that lands elsewhere is copied in while a page is free, and the copy reads no refill:
/// with none free the receive ends `ENOMEM`, the piece given back or not, as in Linux 7.0. The
/// bytes wait, and land once the flow is the queue's.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_copied_flow_needs_a_page_never_lent() {
    let w = world("ring-zcrx-copied");
    let (tx, rx) = connected(&w);
    over_memory(&w, 1, 8, |ring, queue| {
        let file = w.os().ring_register(ring, &rx).expect("register");
        push(&w, ring, RingOp::recv_zc(&file, queue, Token(1)));
        send(&w, &tx, b"one");
        let piece = next(&w, ring).expect("copied in").2.expect("lent");
        refill(&w, ring, piece);
        send(&w, &tx, b"two");
        let (n, more, _) = next(&w, ring).expect("the end");
        expect(&(n, more)).eq((Err(Some(libc::ENOMEM)), false));
        w.network().steer_flow(&rx, "eth0", 1).expect("steered");
        push(&w, ring, RingOp::recv_zc(&file, queue, Token(2)));
        let piece = next(&w, ring).expect("landed").2.expect("lent");
        expect(&w.os().ring_zcrx_bytes(ring, &piece).expect("its bytes").to_vec()).eq(b"two".to_vec());
        refill(&w, ring, piece);
        give_up(&w, ring, file);
    });
}

/// With the completion queue full a receive ends `ENOSPC`, the bytes it had no room for unread.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_full_completion_queue_ends_the_receive() {
    let w = world("ring-zcrx-full");
    let (tx, rx) = connected(&w);
    w.network().steer_flow(&rx, "eth0", 1).expect("steered");
    over_memory(&w, 32, 32, |ring, queue| {
        let file = w.os().ring_register(ring, &rx).expect("register");
        let sent: Vec<u8> = (0..20 * PAGE).map(|i| u8::try_from(i / PAGE).expect("small")).collect();
        send(&w, &tx, &sent);
        let mut got = Vec::new();
        let mut ends = Vec::new();
        for round in 0..2 {
            push(&w, ring, RingOp::recv_zc(&file, queue, Token(round)));
            while let Some((n, more, piece)) = next(&w, ring) {
                match piece {
                    Some(piece) => {
                        got.extend_from_slice(w.os().ring_zcrx_bytes(ring, &piece).expect("its bytes"));
                        refill(&w, ring, piece);
                    }
                    None => ends.push((n, more)),
                }
            }
        }
        expect(&ends).eq(vec![(Err(Some(libc::ENOSPC)), false)]);
        assert!(got == sent, "a piece was lost");
        give_up(&w, ring, file);
    });
}

/// A dma-buf's pieces are in the buffer, and have no view of the host's; a flow that lands
/// elsewhere cannot be copied into it.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_dma_buf_is_filled_and_not_shown() {
    let w = world("ring-zcrx-dma-buf");
    let (os, net) = (w.os(), w.net());
    let fd = os.memfd_create(c"area", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).expect("memfd");
    w.fs().set_len(&fd, 2 * PAGE as u64).expect("its size");
    os.add_seals(&fd, Seals::SHRINK).expect("sealed");
    let buf = os.udmabuf_create(&fd, 0..2 * PAGE).expect("a udmabuf");
    let mut ring = os.ring_setup_single_issuer(small()).expect("ring");
    // SAFETY: the test maps neither the dma-buf nor its memfd.
    let queue = unsafe { os.ring_zcrx_register_dma_buf(&mut ring, &queue_one(&w, 4), &buf) }.expect("registered");
    let (tx, rx) = connected(&w);
    let file = os.ring_register(&mut ring, &rx).expect("register");
    send(&w, &tx, b"bid 6050.00");
    push(&w, &mut ring, RingOp::recv_zc(&file, &queue, Token(1)));
    let (n, more, _) = next(&w, &mut ring).expect("refused");
    expect(&(n, more)).eq((Err(Some(libc::ENOMEM)), false));

    w.network().steer_flow(&rx, "eth0", 1).expect("steered");
    push(&w, &mut ring, RingOp::recv_zc(&file, &queue, Token(2)));
    let c = os.ring_next(&mut ring).expect("next").expect("a piece");
    expect(&(c.result().expect("landed"), c.bytes().len())).eq((11, 0));
    drop(c);
    send(&w, &tx, b"ask 6050.50");
    let piece = next(&w, &mut ring).expect("a piece").2.expect("lent");
    expect(&os.ring_zcrx_bytes(&ring, &piece).expect_err("no view").kind()).eq(ErrorKind::InvalidInput);
    let mut got = [0u8; 11];
    let memfd = File::from(fd.as_fd().try_clone_to_owned().expect("its file"));
    memfd.read_exact_at(&mut got, piece.offset()).expect("the memfd");
    expect(&got).eq(*b"ask 6050.50");
    refill(&w, &mut ring, piece);
    let e = net.recv(&rx, &mut [0; 8]);
    expect(&e.expect("nothing left")).eq(None);
    give_up(&w, &mut ring, file);
}

/// In a scheduled run the pages are filled in an order the seed draws, the bytes keep theirs,
/// and the queue is another's to bind only once the kernel has restarted it, some time after
/// the ring's drop.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_seed_draws_the_pages_and_the_restart() {
    let late = Arc::new(AtomicU32::new(0));
    for seed in 1..=12 {
        let late = Arc::clone(&late);
        let ran = world(&format!("ring-zcrx-{seed}")).run_scheduled(&RunSettings::seeded(seed), move |w| {
            let (tx, rx) = connected(&w);
            w.network().steer_flow(&rx, "eth0", 1).expect("steered");
            let sent: Vec<u8> = (0..6 * PAGE).map(|i| u8::try_from(i / PAGE).expect("small")).collect();
            over_memory(&w, 4, 8, |ring, queue| {
                let file = w.os().ring_register(ring, &rx).expect("register");
                w.os().ring_push(ring, RingOp::recv_zc(&file, queue, Token(1))).map_err(|e| e.error).expect("push");
                send(&w, &tx, &sent);
                let mut got = Vec::new();
                while got.len() < sent.len() {
                    let by = w.clock().now() + Duration::from_secs(1);
                    w.os().ring_enter_by(ring, 1, by).expect("enter").expect("a piece in time");
                    while let Some((n, more, piece)) = next(&w, ring) {
                        let piece = piece.expect("lent");
                        assert!(more && n.is_ok(), "{n:?}");
                        got.extend_from_slice(w.os().ring_zcrx_bytes(ring, &piece).expect("its bytes"));
                        refill(&w, ring, piece);
                    }
                }
                assert!(got == sent, "the bytes came out of order");
                give_up(&w, ring, file);
            });
            let eth0 = w.net().if_nametoindex("eth0").expect("eth0");
            let bound = || w.net().netdev_queue_get(eth0, 1, QueueType::Rx).expect("the queue").io_uring;
            late.fetch_add(u32::from(bound()), Ordering::Relaxed);
            w.clock().sleep_by(w.clock().now() + Duration::from_millis(3));
            assert!(!bound(), "never restarted");
        });
        assert!(matches!(ran.end, RunEnded::Finished), "seed {seed}: {:?}", ran.end);
    }
    assert!(late.load(Ordering::Relaxed) > 0, "no seed saw the queue bound past the ring's drop");
}

/// Every page was lent and given back; the next bytes come while the ring waits.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn late_bytes_after_a_refill_wake_the_ring() {
    for seed in 1..=20 {
        let ran = world(&format!("late-zcrx-{seed}")).run_scheduled(&RunSettings::seeded(seed), |w| {
            let (tx, rx) = connected(&w);
            w.network().steer_flow(&rx, "eth0", 1).expect("steered");
            over_memory(&w, 2, 8, |ring, queue| {
                let file = w.os().ring_register(ring, &rx).expect("register");
                push(&w, ring, RingOp::recv_zc(&file, queue, Token(1)));
                let two = vec![1; 2 * PAGE];
                let late = w.clone();
                let mut sender = w
                    .threads()
                    .spawn("late", move || {
                        send(&late, &tx, &two);
                        late.clock().sleep_by(late.clock().now() + Duration::from_millis(10));
                        send(&late, &tx, &two);
                        late.clock().sleep_by(late.clock().now() + Duration::from_secs(9));
                    })
                    .expect("spawned");
                let mut got = 0;
                while got < 4 * PAGE {
                    w.os()
                        .ring_enter_by(ring, 1, w.clock().now() + Duration::from_secs(5))
                        .expect("enter")
                        .unwrap_or_else(|| panic!("5 s passed with {got} bytes"));
                    while let Some((n, _, piece)) = next(&w, ring) {
                        got += n.expect("bytes");
                        refill(&w, ring, piece.expect("lent"));
                    }
                }
                give_up(&w, ring, file);
                w.threads().join_by(&mut sender, worldports::Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
            });
        });
        assert!(ran.end == RunEnded::Finished, "seed {seed}: {:?}", ran.end);
    }
}
