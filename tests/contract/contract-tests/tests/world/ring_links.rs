//! `AF_XDP` rings and port programs on a link: what becomes of a frame's chunk when the frame is
//! lost, and what a program on a port sees of the kernel's own datagrams.

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use cleantest_contract::{
    SimClock, SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use cleantest_sim::{Arrival, PortProgram, Way};
use worldports::{Frames, NetAddr, Outgoing, Received, XdpBind, XdpMode, XdpUmemConfig, prelude::*};

use crate::support::{expect, world_from, world_on};

const SEEDS: u64 = 100;
const FRAMES: usize = 8;

/// Two ports on `link`, of queues the card reads in place.
fn ports(link: &str) -> String {
    format!(
        "host: {{ own_addresses: over_links, devices: [ {{ nic: {{ ports: [ \
           {{ name: eth0, address: 10.0.0.1/24, zero_copy: true }}, {{ name: eth1, address: 10.0.0.2/24, zero_copy: true }} ] }} }} ] }}\n\
         links: [ {{ cable: [eth0, eth1]{link} }} ]"
    )
}

/// What `body` answers in a run of `yaml`'s world under `seed`.
fn run<T: Send + 'static>(yaml: &str, seed: u64, body: impl Fn(&SimWorld) -> T + Send + 'static) -> T {
    let w = world_from(yaml, "ring-links").expect("a world");
    let out = Arc::new(Mutex::new(None));
    let put = Arc::clone(&out);
    let ran = w.run_scheduled(&RunSettings::seeded(seed), move |w| *put.lock().expect("whole") = Some(body(&w)));
    assert!(matches!(ran.end, RunEnded::Finished), "seed {seed}: {:?}", ran.end);
    out.lock().expect("whole").take().expect("an answer")
}

/// Sends frames from a ring on `eth0` to one on `eth1`: how many chunks came back to the sender
/// within a millisecond, and how many frames arrived.
fn sent_and_back(w: &SimWorld, mode: XdpMode) -> (usize, usize) {
    sent_until(w, mode, Duration::from_millis(1), usize::MAX)
}

/// The same within `within`, or as soon as every chunk is back and `enough` frames have arrived.
fn sent_until(w: &SimWorld, mode: XdpMode, within: Duration, enough: usize) -> (usize, usize) {
    let umem = w.net().xdp_umem(&XdpUmemConfig::default()).expect("a UMEM");
    let bind = |port| {
        let bind = XdpBind {
            mode,
            ..XdpBind::new(w.net().if_nametoindex(port).expect("a port"), 0)
        };
        w.net().xdp_bind(&umem, &bind).expect("bound")
    };
    let ((near, mut tx), (mut rx, _far)) = (bind("eth0"), bind("eth1"));
    // A zero-copy card sends nothing either while its port has no program.
    w.network().steer(&near).expect("steered");
    w.network().steer(&rx).expect("steered");
    let mut spare = Frames::<64>::new(&umem);
    umem.issue(&mut spare);
    let mut out = Outgoing::<64>::new(&umem);
    for n in 0..FRAMES {
        let mut frame = spare.pop().expect("a chunk");
        let bytes = umem.bytes_mut(&mut frame);
        bytes[..60].fill(u8::try_from(n).expect("few"));
        // To everybody: a port takes no frame for another's address.
        bytes[..6].fill(0xff);
        out.push(frame, 0, 60).expect("room");
    }
    let mut empty = Frames::<64>::new(&umem);
    for _ in 0..FRAMES {
        empty.push(spare.pop().expect("a chunk")).expect("room");
    }
    expect(&rx.fill(&mut empty)).eq(FRAMES);
    w.net().xdp_kick_rx(&rx).expect("kicked");
    expect(&tx.transmit(&mut out)).eq(FRAMES);
    w.net().xdp_kick_tx(&tx).expect("kicked");
    let mut back = Frames::<64>::new(&umem);
    let mut got = Received::<64>::new(&umem);
    let (mut came, until) = (0, w.clock().now() + within);
    while w.clock().now() < until && !(back.len() == FRAMES && came == enough) {
        tx.complete(&mut back);
        came += rx.receive(&mut got);
        w.clock().sleep_by(w.clock().now() + Duration::from_micros(5));
    }
    (back.len(), came)
}

/// A card is done with a chunk once its frame has left, whatever becomes of the frame.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_lost_frame_gives_its_chunk_back() {
    for mode in [XdpMode::Copy, XdpMode::ZeroCopy] {
        for seed in 1..=SEEDS {
            expect(&run(&ports(", loss: 100%"), seed, move |w| sent_and_back(w, mode))).eq((FRAMES, 0));
            let cut = move |w: &SimWorld| {
                w.links().cut("eth0", "eth1").expect("two ends");
                sent_and_back(w, mode)
            };
            expect(&run(&ports(""), seed, cut)).eq((FRAMES, 0));
        }
        let some: Vec<_> = (1..=SEEDS).map(|seed| run(&ports(", loss: 30%"), seed, move |w| sent_and_back(w, mode))).collect();
        assert!(some.iter().all(|(back, _)| *back == FRAMES), "{some:?}");
        let came: usize = some.iter().map(|(_, came)| came).sum();
        assert!((FRAMES * 60..FRAMES * 80).contains(&came), "{came} of {} arrived", FRAMES * 100);
    }
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_lost_frame_gives_its_chunk_back_with_no_scheduler() {
    for mode in [XdpMode::Copy, XdpMode::ZeroCopy] {
        // On real time, so the frames that should come have far longer than a busy machine needs.
        let (a_while, long) = (Duration::from_millis(50), Duration::from_secs(5));
        for (link, came, within, enough) in [(", loss: 100%", 0, a_while, usize::MAX), (", latency: 20us", FRAMES, long, FRAMES)] {
            let w = world_on(SimClock::machine(), &ports(link), "ring-links-free").expect("a world");
            expect(&sent_until(&w, mode, within, enough)).eq((FRAMES, came));
        }
    }
}

/// Turns a datagram round: its addresses and ports change places, which changes no checksum.
struct Mirror;

impl PortProgram for Mirror {
    fn decide(&mut self, frame: &mut Arrival<'_>) -> Way {
        if frame.bytes[12..14] != [8, 0] {
            return Way::Stack;
        }
        for (a, b, len) in [(0, 6, 6), (26, 30, 4), (34, 36, 2)] {
            let (head, tail) = frame.bytes.split_at_mut(b);
            head[a..a + len].swap_with_slice(&mut tail[..len]);
        }
        Way::Back
    }
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_program_on_the_far_port_answers_the_kernel_s_datagrams() {
    for seed in 1..=SEEDS {
        run(&ports(""), seed, |w| {
            let port = w.net().if_nametoindex("eth1").expect("a port");
            w.network().attach(port, 1, Box::new(Mirror)).expect("attached");
            let far: SocketAddr = "10.0.0.2:9000".parse().expect("an address");
            let socket = w.net().udp_bind("10.0.0.1:7000".parse().expect("an address"), &[]).expect("bound");
            w.net().send_to(&socket, b"SPX 5912.25", far).expect("sent");
            w.clock().sleep_by(w.clock().now() + Duration::from_millis(1));
            let mut buf = [0; 64];
            let came = w.net().recv_from(&socket, &mut buf).expect("received");
            expect(&came).eq(Some((11, NetAddr::Ip(far))));
            expect(&buf[..11]).eq(*b"SPX 5912.25");
        });
    }
}
