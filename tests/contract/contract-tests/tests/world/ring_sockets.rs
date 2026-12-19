//! The ring's socket operations: an accept into the fixed-file table, a connect, a send with an
//! address or metadata, and a receive with what came beside the bytes. Each body runs on `Host`
//! and on `SimWorld`, and answers alike; the seeded order is the simulated ring's alone.

use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use worldports::{Completion as _, Ecn, FixedFile, IpFamily, NetAddr, OpKind, OpenOptions, RingConfig, RingOf, RingOp, RwFlags, SendFlags, SendMeta, SockOpt, SyncKind, Token, prelude::*};
use worldports_host::Host;

use crate::support::{expect, world_from};

fn small(entries: u32, files: u32) -> RingConfig {
    RingConfig {
        entries,
        recv_slots: 32,
        send_slots: 4,
        slot_len: 4096,
        files,
        big_entries: false,
        buffers: 0,
        drop_within: Duration::from_secs(1),
        sq_poll: None,
    }
}

fn loopback() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, 0))
}

fn ip(addr: io::Result<NetAddr>) -> SocketAddr {
    match addr.expect("its address") {
        NetAddr::Ip(at) => at,
        other => panic!("not an IP address: {other:?}"),
    }
}

/// A completion as a test reads it: its token, its answer, its bytes and whether more come.
type Seen = (u64, Result<usize, i32>, Vec<u8>, bool);

fn push<W: World>(w: &W, ring: &mut RingOf<W>, op: RingOp<'_>) {
    w.os().ring_push(ring, op).map_err(|e| e.error).expect("push");
}

/// Submits, waits for `n` completions, and takes them with the accepted sockets among them.
fn taken<W: World>(w: &W, ring: &mut RingOf<W>, n: u32) -> (Vec<Seen>, Vec<FixedFile>) {
    let by = w.clock().now() + Duration::from_secs(5);
    w.os().ring_enter_by(ring, n, by).expect("enter").expect("the completions in time");
    let (mut seen, mut files) = (Vec::new(), Vec::new());
    while let Some(mut c) = w.os().ring_next(ring).expect("next") {
        let accepted = c.take_fixed_file();
        // An accept answers the entry's number, which is the ring's to choose.
        let answer = c.result().map(|n| if accepted.is_some() { 0 } else { n }).map_err(|e| e.raw_os_error().unwrap_or(-1));
        files.extend(accepted);
        seen.push((c.token().0, answer, c.bytes().to_vec(), c.more()));
    }
    seen.sort_by_key(|s| s.0);
    (seen, files)
}

fn filled<W: World>(w: &W, ring: &mut RingOf<W>, bytes: &[u8]) -> worldports::Slot {
    let mut slot = w.os().ring_take_slot(ring).expect("take").expect("a send slot");
    expect(&w.os().ring_fill(ring, &mut slot, bytes).expect("fill")).eq(bytes.len());
    slot
}

fn unregister<W: World>(w: &W, ring: &mut RingOf<W>, file: FixedFile) {
    w.os().ring_unregister(ring, file).map_err(|e| e.error).expect("unregister");
}

/// A multishot accept takes two connections, made by a connect of the ring's and by one of the
/// program's, and bytes cross the accepted socket by its table entry alone.
fn accepts_and_connects<W: World>(w: &W) {
    let (os, net) = (w.os(), w.net());
    let listener = net.tcp_listen(loopback(), 8, &[]).expect("listening");
    let at = ip(net.local_addr(&listener));
    let mut ring = os.ring_setup(small(8, 4)).expect("ring");
    let door = os.ring_register(&mut ring, &listener).expect("register");
    push(w, &mut ring, RingOp::accept_multishot(&door, Token(1)));

    let mine = net.tcp_socket(IpFamily::V4, &[]).expect("a socket");
    let dialler = os.ring_register(&mut ring, &mine).expect("register");
    push(w, &mut ring, RingOp::connect(&dialler, at, Token(2)));
    let (seen, mut first) = taken(w, &mut ring, 2);
    expect(&seen).eq(vec![(1, Ok(0), vec![], true), (2, Ok(0), vec![], false)]);

    let other = net.tcp_connect_by(at, &[], w.clock().now() + Duration::from_secs(5)).expect("a connect").expect("connected");
    let (seen, second) = taken(w, &mut ring, 1);
    expect(&seen).eq(vec![(1, Ok(0), vec![], true)]);

    let theirs = first.pop().expect("the accepted socket");
    let group = os.ring_recv_group(&ring).expect("the pool");
    let slot = filled(w, &mut ring, b"SPX 6050.25");
    push(w, &mut ring, RingOp::send(&dialler, slot, Token(3)));
    push(w, &mut ring, RingOp::recv(&theirs, group, Token(4)));
    let (seen, _) = taken(w, &mut ring, 2);
    expect(&seen).eq(vec![(3, Ok(11), vec![], false), (4, Ok(11), b"SPX 6050.25".to_vec(), false)]);

    // The program gives the second connection up; its peer reads the end.
    for file in second {
        unregister(w, &mut ring, file);
    }
    let mut buf = [0u8; 8];
    let ended = net.recv_by(&other, &mut buf, w.clock().now() + Duration::from_secs(5));
    expect(&ended.expect("the end")).eq(Some(0));

    push(w, &mut ring, RingOp::cancel(Token(1), Token(5)));
    let (seen, _) = taken(w, &mut ring, 2);
    expect(&seen).eq(vec![(1, Err(libc::ECANCELED), vec![], false), (5, Ok(0), vec![], false)]);
    for file in [theirs, dialler, door] {
        unregister(w, &mut ring, file);
    }
}

/// An accepted socket the program does not take is closed as its completion is dropped, and its
/// entry is free; a connection that finds every entry taken is lost, and ends the accept.
fn accepts_without_room<W: World>(w: &W) {
    let (os, net) = (w.os(), w.net());
    let listener = net.tcp_listen(loopback(), 8, &[]).expect("listening");
    let at = ip(net.local_addr(&listener));
    let mut ring = os.ring_setup(small(8, 1)).expect("ring");
    let door = os.ring_register(&mut ring, &listener).expect("register");
    let by = || w.clock().now() + Duration::from_secs(5);
    let dial = || net.tcp_connect_by(at, &[], by()).expect("a connect").expect("connected");

    let dropped = dial();
    push(w, &mut ring, RingOp::accept(&door, Token(1)));
    os.ring_enter_by(&mut ring, 1, by()).expect("enter").expect("accepted");
    let c = os.ring_next(&mut ring).expect("next").expect("the accept's");
    assert!(c.result().is_ok() && !c.more());
    drop(c);
    expect(&net.recv_by(&dropped, &mut [0u8; 8], by()).expect("the end")).eq(Some(0));

    let (_a, _b) = (dial(), dial());
    push(w, &mut ring, RingOp::accept_multishot(&door, Token(2)));
    let (seen, files) = taken(w, &mut ring, 2);
    expect(&seen).eq(vec![(2, Ok(0), vec![], true), (2, Err(libc::ENFILE), vec![], false)]);
    for file in files {
        unregister(w, &mut ring, file);
    }
    unregister(w, &mut ring, door);
}

/// A connect nobody listens for is refused, and cancels the send linked after it, whose slot
/// comes back; an accept on a socket that does not listen is `EINVAL`.
fn refusals<W: World>(w: &W) {
    let (os, net) = (w.os(), w.net());
    let gone = {
        let listener = net.tcp_listen(loopback(), 1, &[]).expect("listening");
        ip(net.local_addr(&listener))
    };
    let mut ring = os.ring_setup(small(8, 4)).expect("ring");
    let mine = net.tcp_socket(IpFamily::V4, &[]).expect("a socket");
    let file = os.ring_register(&mut ring, &mine).expect("register");
    let slot = filled(w, &mut ring, b"lost");
    let chain = [RingOp::connect(&file, gone, Token(1)), RingOp::send(&file, slot, Token(2))];
    os.ring_push_chain(&mut ring, chain).map_err(|e| e.error).expect("push");
    let (seen, _) = taken(w, &mut ring, 2);
    expect(&seen).eq(vec![(1, Err(libc::ECONNREFUSED), vec![], false), (2, Err(libc::ECANCELED), vec![], false)]);
    expect(&os.ring_stats(&ring).expect("stats").lent).eq(0);

    let deaf = net.tcp_socket(IpFamily::V4, &[]).expect("a socket");
    let deaf = os.ring_register(&mut ring, &deaf).expect("register");
    push(w, &mut ring, RingOp::accept(&deaf, Token(3)));
    let (seen, _) = taken(w, &mut ring, 1);
    expect(&seen).eq(vec![(3, Err(libc::EINVAL), vec![], false)]);
    for f in [file, deaf] {
        unregister(w, &mut ring, f);
    }
}

/// A datagram sent to an address, and one sent with a codepoint and a source beside it, arrive
/// with their sender and what the receiver asked for; one longer than a slot is cut and says so.
fn datagrams<W: World>(w: &W) {
    let (os, net) = (w.os(), w.net());
    let quotes = net.udp_bind(loopback(), &[SockOpt::PktInfo(true), SockOpt::RecvTos(true)]).expect("bound");
    let feed = net.udp_bind(loopback(), &[]).expect("bound");
    let (to, from) = (ip(net.local_addr(&quotes)), ip(net.local_addr(&feed)));
    let mut ring = os.ring_setup(small(8, 4)).expect("ring");
    let group = os.ring_recv_group(&ring).expect("the pool");
    let (rx, tx) = (os.ring_register(&mut ring, &quotes).expect("register"), os.ring_register(&mut ring, &feed).expect("register"));
    let heard = |ring: &mut RingOf<W>| {
        push(w, ring, RingOp::recv_msg(&rx, group, Token(9)));
        os.ring_enter_by(ring, 1, w.clock().now() + Duration::from_secs(5)).expect("enter").expect("heard");
        let c = os.ring_next(ring).expect("next").expect("the receive's");
        let m = *c.meta().expect("what came beside it");
        (c.bytes().to_vec(), m.len, m.from, m.dst, m.ecn, m.truncated)
    };

    // The receive waits for the send.
    push(w, &mut ring, RingOp::recv_msg(&rx, group, Token(1)));
    let slot = filled(w, &mut ring, b"bid 6050.00");
    push(w, &mut ring, RingOp::send_to(&tx, slot, to, Token(2)));
    let (seen, _) = taken(w, &mut ring, 2);
    expect(&seen).eq(vec![(1, Ok(11), b"bid 6050.00".to_vec(), false), (2, Ok(11), vec![], false)]);

    let meta = SendMeta {
        to: Some(to),
        src: Some(from.ip()),
        ecn: Ecn::Ect0,
        ..SendMeta::default()
    };
    let slot = filled(w, &mut ring, b"ask 6050.50");
    push(w, &mut ring, RingOp::send_msg(&tx, slot, meta, Token(3)));
    expect(&taken(w, &mut ring, 1).0).eq(vec![(3, Ok(11), vec![], false)]);
    expect(&heard(&mut ring)).eq((b"ask 6050.50".to_vec(), 11, Some(from), Some(to.ip()), Ecn::Ect0, false));

    expect(&net.send_to(&feed, &[7; 5000], to).expect("sent")).eq(Some(5000));
    let (bytes, _, sender, _, _, truncated) = heard(&mut ring);
    expect(&(bytes.len(), sender, truncated)).eq((4096, Some(from), true));

    // No world's ring has a zero-copy send: the push hands the slot back.
    let slot = filled(w, &mut ring, b"x");
    let zero = SendMeta { flags: SendFlags::ZEROCOPY, ..meta };
    let back = os.ring_push(&mut ring, RingOp::send_msg(&tx, slot, zero, Token(4))).expect_err("no zero-copy send");
    expect(&back.error.kind()).eq(io::ErrorKind::Unsupported);
    let (OpKind::Send { slot, .. }, _) = back.value.into_parts() else { panic!("the send back") };
    os.ring_give_back(&mut ring, slot).map_err(|e| e.error).expect("give back");
    for f in [rx, tx] {
        unregister(w, &mut ring, f);
    }
}

/// A multishot receive that finds the completion queue full posts once more, says no more come,
/// and loses nothing: a new one takes the rest.
fn overflows<W: World>(w: &W) {
    let (os, net) = (w.os(), w.net());
    let (a, b) = net.unix_seqpacket_pair().expect("pair");
    let mut ring = os.ring_setup(small(4, 2)).expect("ring");
    let group = os.ring_recv_group(&ring).expect("the pool");
    let file = os.ring_register(&mut ring, &b).expect("register");
    for n in 0..12u8 {
        net.send_fds(&a, &[], &[n]).expect("send").expect("sent");
    }
    let mut heard = Vec::new();
    for round in 0..2 {
        push(w, &mut ring, RingOp::recv_multishot(&file, group, Token(round)));
        let (seen, _) = taken(w, &mut ring, 3);
        heard.extend(seen.iter().flat_map(|s| s.2.clone()));
        if round == 0 {
            assert!(heard.len() < 12 && !seen.last().expect("one").3, "{seen:?}");
        }
    }
    expect(&heard).eq((0..12).collect::<Vec<u8>>());
    unregister(w, &mut ring, file);
}

macro_rules! dual {
    ($($body:ident)*) => {
        mod on_host {
            $(#[test]
            #[cfg_attr(miri, ignore = "a real ring")]
            fn $body() {
                super::$body(&super::Host);
            })*
        }
        mod on_sim_world {
            $(#[test]
            #[cfg_attr(miri, ignore = "real sockets")]
            fn $body() {
                super::$body(&super::world_from("{}", concat!("ring-sockets-", stringify!($body))).expect("world"));
            })*
        }
    };
}

dual! { accepts_and_connects accepts_without_room refusals datagrams overflows }

/// The order in which six operations of one class complete, in a run of `seed`.
fn order(class: &'static str, timing: &str, seed: u64) -> Vec<u64> {
    let w = world_from(&format!("host: {{ kernel: {{ {timing} }} }}"), &format!("ring-class-{class}-{seed}")).expect("world");
    let out = Arc::new(Mutex::new(Vec::new()));
    let theirs = Arc::clone(&out);
    let ran = w.run_scheduled(&RunSettings::seeded(seed), move |w: SimWorld| {
        let (os, net) = (w.os(), w.net());
        let mut ring = os.ring_setup(RingConfig { send_slots: 6, ..small(8, 2) }).expect("ring");
        let socket = net.udp_bind(loopback(), &[]).expect("bound");
        let to = ip(net.local_addr(&socket));
        let file = match class {
            "socket" => os.ring_register(&mut ring, &socket),
            _ => os.ring_register(&mut ring, &w.fs().open("/book", OpenOptions::new().create(true).write(true)).expect("a file")),
        }
        .expect("register");
        for t in 0..6 {
            let op = match class {
                "nop" => RingOp::nop(Token(t)),
                "file" => RingOp::write(&file, Some(t), filled(&w, &mut ring, b"x"), RwFlags::empty(), Token(t)),
                "sync" => RingOp::fsync(&file, SyncKind::Data, Token(t)),
                _ => RingOp::send_to(&file, filled(&w, &mut ring, b"x"), to, Token(t)),
            };
            push(&w, &mut ring, op);
        }
        os.ring_enter_by(&mut ring, 6, w.clock().now() + Duration::from_secs(1)).expect("enter").expect("all six");
        let mut seen = Vec::new();
        while let Some(c) = os.ring_next(&mut ring).expect("next") {
            c.result().expect("done");
            seen.push(c.token().0);
        }
        unregister(&w, &mut ring, file);
        *theirs.lock().expect("the order") = seen;
    });
    assert!(matches!(ran.end, RunEnded::Finished), "{:?}", ran.end);
    let seen = out.lock().expect("the order").clone();
    expect(&seen.len()).eq(6);
    seen
}

/// Each class of operation completes in an order its seed draws, the same again for the same
/// seed; with each class's one latency it completes as it was submitted.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn each_class_completes_in_its_seeds_order() {
    let fixed = "io_uring: { exec: 0s, latency: { nop: 1us, file: 8us, sync: 850us, socket: 10us } }";
    for class in ["nop", "file", "sync", "socket"] {
        let orders: Vec<_> = (1..=8).map(|seed| order(class, "", seed)).collect();
        expect(&order(class, "", 3)).eq(orders[2].clone());
        assert!(orders.iter().any(|o| *o != orders[0]), "{class}: every seed gave {:?}", orders[0]);
        expect(&order(class, fixed, 3)).eq((0..6).collect::<Vec<u64>>());
    }
}
