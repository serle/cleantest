//! The simulated network: `AF_XDP` sockets over a declared cable, what a close leaves
//! behind (a queue released late, held by another descriptor or taken by another program, and
//! frames that still land), a zero-copy card that runs dry, and a dma-buf's hold on a queue.

use std::{
    io::{self, ErrorKind},
    sync::{Arc, Mutex},
    time::Duration,
};

use cleantest_contract::{
    SimWorld, SimXdpRx, SimXdpTx,
    scheduled::{RunEnded, RunSettings},
};
use worldports::{Frames, MemfdFlags, Outgoing, QueueType, Received, Seals, XdpBind, XdpChunkSize, XdpMode, XdpUmem, XdpUmemConfig, XdpUmemOf, prelude::*};

use crate::support::{expect, world_from};

const CHUNKS: usize = 64;
const QUOTE: &[u8] = b"SPX 5912.25 x 40, sixty bytes of a frame at the very least..";

/// A card of two ports, `eth0` (interface 2) cabled to `eth1` (interface 3), with `far`'s keys
/// on the second and `near`'s on the first.
fn cabled(near: &str, far: &str, name: &str) -> SimWorld {
    let yaml = format!("host: {{ devices: [ {{ nic: {{ ports: [ {{ name: eth0, cable: eth1, {near} }}, {{ name: eth1, {far} }} ] }} }} ] }}");
    world_from(&yaml, name).expect("the card")
}

type Umem = XdpUmemOf<SimWorld>;

fn umem(w: &SimWorld) -> Umem {
    let cfg = XdpUmemConfig {
        chunks: 64,
        chunk_size: XdpChunkSize::K2,
        ..XdpUmemConfig::default()
    };
    w.net().xdp_umem(&cfg).expect("a UMEM")
}

fn bind_as(w: &SimWorld, umem: &Umem, port: &str, queue: u32, mode: XdpMode) -> io::Result<(SimXdpRx, SimXdpTx)> {
    let ifindex = w.net().if_nametoindex(port).expect("the port");
    w.net().xdp_bind(
        umem,
        &XdpBind {
            rx: 16,
            tx: 64,
            fill: 64,
            completion: 64,
            mode,
            ..XdpBind::new(ifindex, queue)
        },
    )
}

fn bind(w: &SimWorld, umem: &Umem, port: &str) -> io::Result<(SimXdpRx, SimXdpTx)> {
    bind_as(w, umem, port, 0, XdpMode::Copy)
}

/// Every chunk of `umem`.
fn chunks(umem: &Umem) -> Frames<CHUNKS> {
    let mut frames = Frames::new(umem);
    expect(&umem.issue(&mut frames)).eq(CHUNKS);
    frames
}

/// Puts `n` quotes on `tx`'s ring.
fn queue_quotes(umem: &Umem, tx: &mut SimXdpTx, spare: &mut Frames<CHUNKS>, n: usize) {
    let mut out = Outgoing::<CHUNKS>::new(umem);
    for _ in 0..n {
        let mut frame = spare.pop().expect("a chunk");
        umem.bytes_mut(&mut frame)[..QUOTE.len()].copy_from_slice(QUOTE);
        out.push(frame, 0, u32::try_from(QUOTE.len()).expect("short")).expect("room");
    }
    expect(&tx.transmit(&mut out)).eq(n);
}

fn errno_of<T>(r: io::Result<T>) -> Option<i32> {
    r.err().and_then(|e| e.raw_os_error())
}

fn journaled(w: &SimWorld, what: &str) -> Vec<String> {
    w.journal().lines().into_iter().filter(|l| l.contains(what)).collect()
}

/// Doors: `net.if_nametoindex`, `net.netdev_queues`, `net.netdev_queue_get`, `net.xdp_bind`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_declared_port_has_its_queues_and_a_bound_one_says_so() {
    let w = cabled("queues: 4", "queues: 2", "net-queues");
    let net = w.net();
    let eth0 = net.if_nametoindex("eth0").expect("eth0");
    expect(&net.netdev_queues(eth0).expect("its queues").len()).eq(8);
    expect(&net.if_nametoindex("eth9").expect_err("no such port").kind()).eq(ErrorKind::NotFound);

    let umem = umem(&w);
    let bound = bind_as(&w, &umem, "eth0", 3, XdpMode::Copy).expect("bound");
    let pool = |queue| net.netdev_queue_get(eth0, queue, QueueType::Rx).expect("the queue").xsk;
    expect(&(pool(3), pool(2))).eq((true, false));
    drop(bound);
    drop(umem);
    expect(&pool(3)).eq(false);
}

/// A declared release delay outlives the close: the queue answers `EBUSY` until it passes, and
/// a frame that comes meanwhile is written into the closed socket's chunk.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_closed_socket_keeps_its_queue_and_its_chunks_until_the_release() {
    let w = cabled("queues: 1", "xsk: { release_delay: 2ms }", "net-late-release");
    let umem = umem(&w);
    let mut spare = chunks(&umem);
    let (_rx0, mut tx0) = bind(&w, &umem, "eth0").expect("eth0");
    let (mut rx1, tx1) = bind(&w, &umem, "eth1").expect("eth1");
    w.network().steer(&rx1).expect("steered");
    let mut lent = Frames::<CHUNKS>::new(&umem);
    lent.push(spare.pop().expect("a chunk")).expect("room");
    expect(&rx1.fill(&mut lent)).eq(1);

    drop((rx1, tx1));
    expect(&errno_of(bind(&w, &umem, "eth1"))).eq(Some(libc::EBUSY));
    queue_quotes(&umem, &mut tx0, &mut spare, 1);
    w.net().xdp_kick_tx(&tx0).expect("kicked");
    // The frame lands at the next look at the network.
    expect(&errno_of(bind(&w, &umem, "eth1"))).eq(Some(libc::EBUSY));
    let late = journaled(&w, "late_frame");
    assert!(matches!(&late[..], [line] if line.contains("written into chunk")), "{late:?}");

    w.clock().advance(Duration::from_millis(2));
    bind(&w, &umem, "eth1").expect("the queue is free after the delay");
    expect(&journaled(&w, "xsk_released").len()).eq(1);
}

/// The same frame, with the closed socket's memory unmapped: the card still has the pages, and
/// nothing of the process is written.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_late_frame_reaches_no_memory_the_program_unmapped() {
    let w = cabled("queues: 1", "xsk: { release_delay: 2ms }", "net-late-unmapped");
    let (near, far) = (umem(&w), umem(&w));
    let mut spare = chunks(&near);
    let (_rx0, mut tx0) = bind(&w, &near, "eth0").expect("eth0");
    let (mut rx1, tx1) = bind(&w, &far, "eth1").expect("eth1");
    w.network().steer(&rx1).expect("steered");
    rx1.fill(&mut chunks(&far));
    drop((rx1, tx1, far));

    queue_quotes(&near, &mut tx0, &mut spare, 1);
    w.net().xdp_kick_tx(&tx0).expect("kicked");
    w.net().xdp_statistics(&tx0).expect("a later call");
    let late = journaled(&w, "late_frame");
    assert!(matches!(&late[..], [line] if line.contains("unmapped")), "{late:?}");
}

/// Another descriptor holds the socket past the program's close and any delay, until it goes;
/// another program then has the queue, until it ends.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn another_holder_and_another_program_keep_a_queue_busy() {
    let w = cabled("queues: 1", "xsk: { extra_ref: true }, queue: { rebind_by_other: at_close }", "net-extra-ref");
    let umem = umem(&w);
    let _first = bind(&w, &umem, "eth0").expect("eth0");
    drop(bind(&w, &umem, "eth1").expect("eth1"));
    w.clock().advance(Duration::from_secs(60));
    expect(&errno_of(bind(&w, &umem, "eth1"))).eq(Some(libc::EBUSY));
    expect(&w.network().end_other_program("eth1", 0).expect("the port")).eq(false);

    expect(&w.network().release_extra_refs("eth1").expect("the port")).eq(1);
    expect(&errno_of(bind(&w, &umem, "eth1"))).eq(Some(libc::EBUSY));
    expect(&w.network().end_other_program("eth1", 0).expect("the port")).eq(true);
    bind(&w, &umem, "eth1").expect("free at last");
}

/// Copy mode sends 32 frames a kick and says there are more; a card without zero-copy refuses it.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_copy_mode_kick_sends_a_batch() {
    let w = cabled("queues: 2", "queues: 2", "net-batch");
    let umem = umem(&w);
    let mut spare = chunks(&umem);
    expect(&errno_of(bind_as(&w, &umem, "eth0", 1, XdpMode::ZeroCopy))).eq(Some(libc::EOPNOTSUPP));
    let (_rx, mut tx) = bind(&w, &umem, "eth0").expect("eth0");
    queue_quotes(&umem, &mut tx, &mut spare, 40);
    expect(&w.net().xdp_kick_tx(&tx).expect("the first batch")).eq(None);
    expect(&tx.complete(&mut spare)).eq(32);
    expect(&w.net().xdp_kick_tx(&tx).expect("the rest")).eq(Some(()));
    expect(&tx.complete(&mut spare)).eq(8);
}

/// A zero-copy card moves nothing with no program attached, and takes no frame after its fill
/// ring ran dry until it is kicked.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_zero_copy_card_that_ran_dry_waits_for_a_kick() {
    let w = cabled("zero_copy: true", "zero_copy: true", "net-zero-copy");
    let umem = umem(&w);
    let mut spare = chunks(&umem);
    let (rx0, mut tx0) = bind_as(&w, &umem, "eth0", 0, XdpMode::ZeroCopy).expect("eth0");
    let (mut rx1, _tx1) = bind_as(&w, &umem, "eth1", 0, XdpMode::ZeroCopy).expect("eth1");
    expect(&(rx1.zero_copy(), tx0.zero_copy())).eq((true, true));
    expect(&errno_of(w.net().xdp_kick_tx(&tx0))).eq(Some(libc::ENETDOWN));
    w.network().steer(&rx0).expect("steered");
    w.network().steer(&rx1).expect("steered");

    let mut got = Received::<CHUNKS>::new(&umem);
    let mut send = |spare: &mut Frames<CHUNKS>| {
        queue_quotes(&umem, &mut tx0, spare, 1);
        w.net().xdp_kick_tx(&tx0).expect("kicked");
    };
    let mut lent = Frames::<CHUNKS>::new(&umem);
    lent.push(spare.pop().expect("a chunk")).expect("room");
    rx1.fill(&mut lent);
    send(&mut spare);
    expect(&rx1.receive(&mut got)).eq(0);
    expect(&rx1.needs_kick()).eq(true);

    w.net().xdp_kick_rx(&rx1).expect("the card looks at the ring");
    expect(&rx1.needs_kick()).eq(false);
    send(&mut spare);
    expect(&rx1.receive(&mut got)).eq(1);
    let frame = got.pop().expect("the frame");
    expect(&frame.bytes(&umem)).eq(QUOTE);
}

/// In a scheduled run a frame takes time, a polling loop lets it pass, and every seed delivers
/// the frames in order; the same seed takes the same time.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn frames_take_a_seeded_time_and_keep_their_order() {
    let took = |seed: u64| {
        let w = cabled("zero_copy: true", "zero_copy: true", &format!("net-seeded-{seed}"));
        let out = Arc::new(Mutex::new(None));
        let put = Arc::clone(&out);
        let ran = w.run_scheduled(&RunSettings::seeded(seed), move |w| {
            let umem = umem(&w);
            let mut spare = chunks(&umem);
            let (rx0, mut tx0) = bind_as(&w, &umem, "eth0", 0, XdpMode::ZeroCopy).expect("eth0");
            let (mut rx1, _tx1) = bind_as(&w, &umem, "eth1", 0, XdpMode::ZeroCopy).expect("eth1");
            w.network().steer(&rx0).expect("steered");
            w.network().steer(&rx1).expect("steered");
            let mut lent = Frames::<CHUNKS>::new(&umem);
            for _ in 0..8 {
                lent.push(spare.pop().expect("a chunk")).expect("room");
            }
            rx1.fill(&mut lent);
            w.net().xdp_kick_rx(&rx1).expect("the card looks");
            // Not the read the scheduler counts: after that one, polling alone holds time a while.
            let start = w.clock().now_unobserved();
            let mut out = Outgoing::<CHUNKS>::new(&umem);
            for n in 0..8u8 {
                let mut frame = spare.pop().expect("a chunk");
                umem.bytes_mut(&mut frame)[..64].fill(n);
                out.push(frame, 0, 64).expect("room");
            }
            tx0.transmit(&mut out);
            w.net().xdp_kick_tx(&tx0).expect("kicked");
            let (mut got, mut seen) = (Received::<CHUNKS>::new(&umem), Vec::new());
            while seen.len() < 8 {
                rx1.receive(&mut got);
                seen.extend(got.drain().map(|f| f.bytes(&umem)[0]));
            }
            let nanos = w.clock().now_unobserved().saturating_since(start).as_nanos();
            *put.lock().expect("the answer") = Some((seen, nanos));
        });
        assert!(matches!(ran.end, RunEnded::Finished), "the run ended {:?}", ran.end);
        out.lock().expect("the answer").take().expect("an answer")
    };
    let runs: Vec<_> = (1..=8).map(took).collect();
    for (seen, nanos) in &runs {
        expect(seen).eq((0..8).collect::<Vec<u8>>());
        assert!((1_000..1_000_000).contains(nanos), "{nanos} ns");
    }
    assert!(runs.iter().any(|r| r.1 != runs[0].1), "every seed took {} ns", runs[0].1);
    expect(&took(1)).eq(runs[0].clone());
}

/// A dma-buf holds the receive queues it is bound to until its netlink socket closes, and a
/// card without devmem refuses it.
///
/// Doors: `net.devmem_bind_rx`, `net.devmem_bind_tx`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_dma_buf_holds_its_queue_until_its_binding_closes() {
    let w = cabled("queues: 2, devmem: true", "queues: 1", "net-devmem");
    let (os, net) = (w.os(), w.net());
    let page = os.page_size().get();
    let fd = os.memfd_create(c"area", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).expect("memfd");
    w.fs().set_len(&fd, 4 * page as u64).expect("its size");
    os.add_seals(&fd, Seals::SHRINK).expect("sealed");
    let buf = os.udmabuf_create(&fd, 0..4 * page).expect("a udmabuf");
    let (eth0, eth1) = (net.if_nametoindex("eth0").expect("eth0"), net.if_nametoindex("eth1").expect("eth1"));
    // SAFETY: nothing maps or refers to the dma-buf's pages in this test.
    let bind_rx = |ifindex, queues: &[u32]| unsafe { net.devmem_bind_rx(ifindex, queues, &buf) };

    expect(&errno_of(bind_rx(eth1, &[0]))).eq(Some(libc::EOPNOTSUPP));
    expect(&errno_of(bind_rx(eth0, &[7]))).eq(Some(libc::ERANGE));
    let held = bind_rx(eth0, &[1]).expect("bound");
    let dmabuf = |kind| net.netdev_queue_get(eth0, 1, kind).expect("the queue").dmabuf;
    expect(&(dmabuf(QueueType::Rx), dmabuf(QueueType::Tx))).eq((Some(held.id()), None));
    expect(&errno_of(bind_rx(eth0, &[0, 1]))).eq(Some(libc::EEXIST));
    expect(&errno_of(bind_as(&w, &umem(&w), "eth0", 1, XdpMode::Copy))).eq(Some(libc::EBUSY));
    let sends = net.devmem_bind_tx(eth0, &buf).expect("a send binding");
    assert_ne!(sends.id(), held.id());
    drop(held);
    expect(&dmabuf(QueueType::Rx)).eq(None);
}

/// A cable with three ends, a port declared twice and an unknown word are refused by name.
#[test]
fn a_card_that_cannot_be_is_refused() {
    let refused = |ports: &str| {
        let yaml = format!("host: {{ devices: [ {{ nic: {{ ports: [ {ports} ] }} }} ] }}");
        world_from(&yaml, "net-refused").expect_err("refused").to_string()
    };
    for (ports, says) in [
        ("{ name: a, cable: b }, { name: b }, { name: c, cable: b }", "two ends"),
        ("{ name: a, cable: z }", "`z` is no other declared port"),
        ("{ name: a }, { name: a }", "names another interface"),
        ("{ name: a, queues: 0 }", "1 to 1024 queues"),
        ("{ name: a, queue: { rebind_by_other: later } }", "not `at_close`"),
    ] {
        let why = refused(ports);
        assert!(why.contains(says), "{ports}: {why}");
    }
}
