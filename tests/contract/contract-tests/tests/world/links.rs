//! Datagrams over the links of a machine: what a cable and a switch carry, lose, delay and cut,
//! and what the kernel makes of it at either end.

use std::{
    fmt::Debug,
    io, iter,
    net::{IpAddr, SocketAddr},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex},
    time::Duration,
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use worldports::{Event, Interest, MtuDiscover, Net, NetAddr, Os as _, RecvMsg, SendMeta, SendMsg, SockOpt, Timestamp, Token, World};

use crate::support::{expect, world_from};

type UdpSocket = <<SimWorld as World>::Net as Net>::UdpSocket;

const SEEDS: u64 = 300;
const ONE: &str = "10.0.0.1:7000";
const OTHER: &str = "10.0.0.2:7000";

/// Two ports of one machine on `link`, and what one address sends to the other going over it.
fn two_ports(link: &str) -> String {
    format!(
        "{{ host: {{ own_addresses: over_links, devices: [ {{ nic: {{ ports: [ {{ name: eth0, address: 10.0.0.1/24 }}, {{ name: eth1, address: 10.0.0.2/24 }} ] }} }} ] }}, \
         links: [ {{ cable: [eth0, eth1]{link} }} ] }}"
    )
}

fn at(text: &str) -> SocketAddr {
    text.parse().expect("an address")
}

fn bound(w: &SimWorld, to: &str, opts: &[SockOpt]) -> UdpSocket {
    w.net().udp_bind(at(to), opts).expect("bound")
}

fn errno_of<T>(r: io::Result<T>) -> Option<i32> {
    r.err().and_then(|e| e.raw_os_error())
}

/// Every datagram that comes within `wait`.
fn heard(w: &SimWorld, rx: &UdpSocket, wait: Duration) -> Vec<Vec<u8>> {
    let until = w.clock().now() + wait;
    let mut all = Vec::new();
    let mut buf = vec![0; 65_536];
    loop {
        match w.net().recv(rx, &mut buf).expect("received") {
            Some(n) => all.push(buf[..n].to_vec()),
            None if w.clock().now() >= until => return all,
            None => drop(w.net().poll_by(rx, Interest::READABLE, until).expect("waited")),
        }
    }
}

/// What `body` answers in a run under `seed`.
fn run<T: Send + 'static>(yaml: &str, seed: u64, body: impl Fn(&SimWorld) -> T + Send + 'static) -> T {
    let w = world_from(yaml, "links").expect("a world");
    let out = Arc::new(Mutex::new(None));
    let put = Arc::clone(&out);
    let ran = w.run_scheduled(&RunSettings::seeded(seed), move |w| *put.lock().expect("whole") = Some(body(&w)));
    assert!(matches!(ran.end, RunEnded::Finished), "seed {seed}: {:?}", ran.end);
    out.lock().expect("whole").take().expect("an answer")
}

/// What `body` answers under every seed: the same again for the same seed, and not the same for all.
fn every_seed<T: PartialEq + Debug + Send + 'static>(yaml: &str, body: impl Fn(&SimWorld) -> T + Clone + Send + 'static) -> Vec<T> {
    let all: Vec<T> = (1..=SEEDS).map(|seed| run(yaml, seed, body.clone())).collect();
    for (seed, first) in (1..=SEEDS / 10).zip(&all) {
        assert_eq!(run(yaml, seed, body.clone()), *first, "seed {seed} again");
    }
    assert!(all.iter().any(|a| *a != all[0]), "every seed gave {:?}", all[0]);
    all
}

/// Sends `count` datagrams, each its own number, and answers what arrived, in its order.
fn numbers(count: u8) -> impl Fn(&SimWorld) -> Vec<u8> + Clone + Send + 'static {
    move |w| {
        let (tx, rx) = (bound(w, ONE, &[]), bound(w, OTHER, &[]));
        for n in 0..count {
            assert_eq!(w.net().send_to(&tx, &[n; 100], at(OTHER)).expect("sent"), Some(100));
        }
        heard(w, &rx, Duration::from_millis(5)).iter().map(|d| d[0]).collect()
    }
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_lossless_cable_delivers_every_datagram_in_order_after_its_latency() {
    let sent = Duration::from_micros(40);
    let all = every_seed(&two_ports(", latency: [40us, 90us]"), move |w| {
        let start = w.clock().now();
        let (tx, rx) = (bound(w, ONE, &[]), bound(w, OTHER, &[]));
        for n in 0..6 {
            w.net().send_to(&tx, &[n], at(OTHER)).expect("sent");
        }
        assert!(w.net().recv(&rx, &mut [0; 8]).expect("looked").is_none() || w.clock().now() >= start + sent);
        let first = w
            .net()
            .poll_by(&rx, Interest::READABLE, Timestamp::MAX)
            .map(|_| w.clock().now().saturating_since(start))
            .expect("ready");
        (first, heard(w, &rx, Duration::from_millis(1)).concat())
    });
    for (first, numbers) in all {
        assert!(first >= sent, "the first came after {first:?}");
        expect(&numbers).eq(vec![0, 1, 2, 3, 4, 5]);
    }
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_cable_loses_repeats_and_reorders_frames_as_declared() {
    let all = every_seed(&two_ports(", datagram: { loss: 10%, reorder: 2, duplicate: 10% }"), numbers(20));
    let (mut lost, mut twice, mut late) = (0, 0, 0);
    for seen in &all {
        for n in 0..20 {
            let came = seen.iter().filter(|s| **s == n).count();
            lost += usize::from(came == 0);
            twice += came.saturating_sub(1);
            let overtook = seen.iter().position(|s| *s == n).map_or(0, |k| seen[..k].iter().filter(|s| **s > n).count());
            // Each of two that overtake may come twice.
            assert!(overtook <= 4, "{overtook} overtook {n}: {seen:?}");
            late += usize::from(overtook > 0);
        }
    }
    let sent = all.len() * 20;
    for (what, n) in [("lost", lost), ("twice", twice)] {
        assert!((sent * 7 / 100..sent * 13 / 100).contains(&n), "{n} of {sent} {what}");
    }
    assert!(late > sent / 10, "{late} of {sent} late");
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_datagram_over_the_mtu_travels_in_fragments_and_arrives_whole_or_not_at_all() {
    let one: Vec<u8> = (0..=u8::MAX).cycle().take(4000).collect();
    let whole = one.clone();
    let all = every_seed(&two_ports(", datagram: { loss: 15%, reorder: 2 }"), move |w| {
        let (tx, rx) = (bound(w, ONE, &[SockOpt::MtuDiscover(MtuDiscover::Dont)]), bound(w, OTHER, &[]));
        w.net().send_to(&tx, &one, at(OTHER)).expect("sent");
        (heard(w, &rx, Duration::from_millis(1)), w.links().traffic("eth0").expect("an end").sent)
    });
    let came = all.iter().filter(|(d, _)| !d.is_empty()).count();
    for (datagrams, frames) in &all {
        expect(frames).eq(3);
        assert!(datagrams.iter().all(|d| *d == whole), "a datagram in part");
    }
    let part = came * 100 / all.len();
    assert!((50..73).contains(&part), "{part}% came, of 61% expected");
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_datagram_that_may_not_be_cut_is_refused_over_the_mtu() {
    let sent = |link: &str, how: MtuDiscover, len: usize| {
        let w = world_from(&two_ports(link), "links-df").expect("a world");
        let (tx, rx) = (bound(&w, ONE, &[SockOpt::MtuDiscover(how)]), bound(&w, OTHER, &[]));
        let sent = errno_of(w.net().send_to(&tx, &vec![7; len], at(OTHER)));
        (sent, w.net().recv(&rx, &mut [0; 10_000]).expect("looked"))
    };
    for how in [MtuDiscover::Do, MtuDiscover::Probe] {
        expect(&sent("", how, 1472)).eq((None, Some(1472)));
        expect(&sent("", how, 1473)).eq((Some(libc::EMSGSIZE), None));
        expect(&sent(", mtu: 9000", how, 8972)).eq((None, Some(8972)));
    }
    expect(&sent("", MtuDiscover::Dont, 1473)).eq((None, Some(1473)));
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_segmented_send_is_a_frame_for_each_segment_and_a_receiver_may_take_them_joined() {
    let all = every_seed(&two_ports(""), |w| {
        let (tx, rx) = (bound(w, ONE, &[]), bound(w, OTHER, &[SockOpt::UdpGro(true)]));
        let bytes: Vec<u8> = (0..10).flat_map(|n| [n; 1000]).take(9_500).collect();
        let meta = SendMeta {
            to: Some(at(OTHER)),
            segment: Some(1000),
            ..SendMeta::default()
        };
        w.net().send_msg(&tx, &SendMsg { bytes: &bytes, meta }).expect("sent");
        expect(&w.links().traffic("eth0").expect("an end").sent).eq(10);
        let (mut reads, mut came) = (Vec::new(), Vec::new());
        while came.len() < bytes.len() {
            let mut buf = vec![0; 65_536];
            let mut m = RecvMsg::new(&mut buf);
            match w.net().recv_msg(&rx, &mut m).expect("received") {
                Some(n) => {
                    reads.push((n, m.meta.stride));
                    came.extend_from_slice(&buf[..n]);
                }
                None => drop(w.net().poll_by(&rx, Interest::READABLE, Timestamp::MAX).expect("waited")),
            }
        }
        assert_eq!(came, bytes);
        let over = SendMeta { segment: Some(1473), ..meta };
        expect(&errno_of(w.net().send_msg(&tx, &SendMsg { bytes: &bytes, meta: over }))).eq(Some(libc::EMSGSIZE));
        reads
    });
    assert!(all.iter().flatten().any(|(n, stride)| *n > 1000 && *stride == Some(1000)), "none was joined");
    assert!(all.iter().all(|reads| reads.iter().all(|(n, stride)| *n <= 1000 || stride.is_some())));
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_connected_sender_learns_over_the_link_that_nobody_has_the_port() {
    let all = every_seed(&two_ports(", loss: 20%"), |w| {
        let tx = bound(w, ONE, &[]);
        w.net().udp_connect(&tx, at(OTHER)).expect("connected");
        w.net().send(&tx, b"quote").expect("sent");
        let until = w.clock().now() + Duration::from_millis(1);
        w.net().poll_by(&tx, Interest::READABLE, until).expect("waited");
        errno_of(w.net().recv(&tx, &mut [0; 8]))
    });
    let told = all.iter().filter(|e| **e == Some(libc::ECONNREFUSED)).count();
    expect(&all.iter().all(|e| e.is_none_or(|e| e == libc::ECONNREFUSED))).eq(true);
    let part = told * 100 / all.len();
    assert!((52..76).contains(&part), "{part}% were told, of 64% expected");
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_full_queue_loses_the_newest_and_a_lossless_line_makes_them_wait() {
    // 142 bytes are 166 on the wire: at 1 Gb/s, 1.328 us each.
    let link = ", latency: 1us, bandwidth: 1Gb/s, queue: 1000";
    let w = world_from(&two_ports(link), "links-queue").expect("a world");
    // No time passes: the first six have the queue to themselves.
    let (tx, rx) = (bound(&w, ONE, &[]), bound(&w, OTHER, &[]));
    for n in 0..20 {
        w.net().send_to(&tx, &[n; 100], at(OTHER)).expect("sent");
    }
    w.clock().advance(Duration::from_micros(3));
    expect(&w.net().recv(&rx, &mut [0; 100]).expect("looked")).eq(Some(100));
    expect(&w.net().recv(&rx, &mut [0; 100]).expect("looked")).eq(None);
    w.clock().advance(Duration::from_millis(1));
    expect(&iter::from_fn(|| w.net().recv(&rx, &mut [0; 100]).expect("looked")).count()).eq(5);
    let lossless = run(&two_ports(&format!("{link}, lossless: true")), 1, numbers(20));
    expect(&lossless).eq((0..20).collect::<Vec<u8>>());
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_cut_loses_what_is_on_the_way_and_what_is_sent_until_it_heals() {
    let w = world_from(&two_ports(", latency: 10us"), "links-cut").expect("a world");
    let (tx, rx) = (bound(&w, ONE, &[]), bound(&w, OTHER, &[]));
    let mut buf = [0; 8];
    let mut send = |from: &UdpSocket, to: &UdpSocket, dest: &str| {
        w.net().send_to(from, b"a", at(dest)).expect("sent");
        w.clock().advance(Duration::from_micros(10));
        w.net().recv(to, &mut buf).expect("looked").is_some()
    };
    expect(&send(&tx, &rx, OTHER)).eq(true);
    w.links().cut_one_way("eth0", "eth1").expect("cut");
    expect(&(send(&tx, &rx, OTHER), send(&rx, &tx, ONE))).eq((false, true));
    w.links().heal("eth0", "eth1").expect("healed");
    expect(&send(&tx, &rx, OTHER)).eq(true);
    w.links().set_carrier("eth1", false).expect("pulled");
    expect(&(send(&tx, &rx, OTHER), send(&rx, &tx, ONE))).eq((false, false));
    w.links().set_carrier("eth1", true).expect("plugged in");
    // A cut that came and went while the frame was on its way lost it.
    w.net().send_to(&tx, b"a", at(OTHER)).expect("sent");
    w.links().cut("eth0", "eth1").expect("cut");
    w.links().heal("eth0", "eth1").expect("healed");
    w.clock().advance(Duration::from_micros(10));
    expect(&w.net().recv(&rx, &mut [0; 8]).expect("looked")).eq(None);
    expect(&w.links().traffic("eth0").expect("an end").lost).eq(3);
    expect(&w.links().cut("eth0", "eth9").expect_err("no such end").to_string()).eq("`eth9` is no port of the world, and no card that speaks on a link; its ends are: eth0, eth1".to_owned());
}

/// A plug that turns everything round has one way, which a cut and a pull break as they do others.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_loopback_plug_loses_what_is_on_its_way_when_it_is_cut_or_pulled() {
    let w = world_from(
        "{ host: { devices: [ { nic: { ports: [ { name: eth0, address: 10.0.0.1/24 } ] } } ] }, links: [ { cable: [eth0, eth0], latency: 10us } ] }",
        "links-loopback",
    )
    .expect("a world");
    let tx = bound(&w, ONE, &[SockOpt::MulticastLoop(false)]);
    let comes_back = |meanwhile: &dyn Fn()| {
        let arrived = || w.links().traffic("eth0").expect("an end").arrived;
        let before = arrived();
        w.net().send_to(&tx, b"tick", at("239.1.1.1:9000")).expect("sent");
        meanwhile();
        w.clock().advance(Duration::from_micros(10));
        arrived() - before
    };
    expect(&comes_back(&|| {})).eq(1);
    expect(&comes_back(&|| {
        w.links().set_carrier("eth0", false).expect("pulled");
        w.links().set_carrier("eth0", true).expect("plugged in");
    }))
    .eq(0);
    expect(&comes_back(&|| w.links().cut("eth0", "eth0").expect("cut"))).eq(0);
    expect(&comes_back(&|| {})).eq(0);
    w.links().heal("eth0", "eth0").expect("healed");
    expect(&comes_back(&|| {})).eq(1);
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_cut_where_no_link_leads_is_refused_by_name() {
    let ports: Vec<String> = (0..4).map(|n| format!("{{ name: eth{n} }}")).collect();
    let decl = format!(
        "{{ host: {{ devices: [ {{ nic: {{ ports: [ {} ] }} }} ] }}, links: [ {{ cable: [eth0, eth1] }}, {{ cable: [eth2, eth2] }} ] }}",
        ports.join(", ")
    );
    let w = world_from(&decl, "links-no-way").expect("a world");
    for (from, to) in [("eth0", "eth2"), ("eth3", "eth0"), ("eth0", "eth0"), ("eth3", "eth3")] {
        let why = format!("no link leads from `{from}` to `{to}`, so there is nothing to cut or to heal");
        for refused in [w.links().cut(from, to), w.links().cut_one_way(from, to), w.links().heal(from, to)] {
            expect(&refused.expect_err("no way between them").to_string()).eq(why.clone());
        }
    }
}

/// Four ports of one machine on a switch, each with an address.
fn switched(link: &str) -> String {
    let ports: Vec<String> = (0..4).map(|n| format!("{{ name: eth{n}, address: 10.0.0.{}/24 }}", n + 1)).collect();
    format!(
        "{{ host: {{ own_addresses: over_links, devices: [ {{ nic: {{ ports: [ {} ] }} }} ] }}, links: [ {{ switch: [eth0, eth1, eth2, eth3]{link} }} ] }}",
        ports.join(", ")
    )
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_switch_sends_by_address_and_a_group_to_the_ends_that_joined() {
    let w = world_from(&switched(", join_delay: 2ms"), "links-switch").expect("a world");
    let sockets: Vec<UdpSocket> = (1..=4).map(|n| bound(&w, &format!("10.0.0.{n}:7000"), &[])).collect();
    w.net().send_to(&sockets[0], b"a", at("10.0.0.3:7000")).expect("sent");
    let came = |s: &UdpSocket| w.net().recv(s, &mut [0; 8]).expect("looked").is_some();
    expect(&sockets.iter().map(came).collect::<Vec<_>>()).eq(vec![false, false, true, false]);
    let arrived = |end: &str| w.links().traffic(end).expect("an end").arrived;
    expect(&["eth1", "eth2", "eth3"].map(arrived)).eq([0, 1, 0]);

    let group: IpAddr = "239.1.1.1".parse().expect("a group");
    let member = bound(&w, "0.0.0.0:9000", &[SockOpt::MulticastJoin { group, interface: 0 }]);
    w.net().setsockopt(&sockets[0], SockOpt::MulticastLoop(false)).expect("set");
    let tell = || w.net().send_to(&sockets[0], b"tick", SocketAddr::new(group, 9000)).expect("sent");
    tell();
    expect(&came(&member)).eq(false);
    w.clock().advance(Duration::from_millis(2));
    tell();
    expect(&came(&member)).eq(true);
    w.net().setsockopt(&member, SockOpt::MulticastLeave { group, interface: 0 }).expect("left");
    let before = arrived("eth1");
    tell();
    expect(&arrived("eth1")).eq(before);
}

/// Three senders at once for one receiver: each has a line of its own to the switch, and the one
/// line to the receiver carries a frame after the other.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn the_line_from_a_switch_to_an_end_is_shared_by_all_who_send_there() {
    let w = world_from(&switched(", latency: 0s, bandwidth: 1Gb/s, queue: 200"), "links-incast").expect("a world");
    let sockets: Vec<UdpSocket> = (1..=4).map(|n| bound(&w, &format!("10.0.0.{n}:7000"), &[])).collect();
    for s in &sockets[1..] {
        w.net().send_to(s, &[0; 100], at(ONE)).expect("sent");
    }
    let came = || iter::from_fn(|| w.net().recv(&sockets[0], &mut [0; 100]).expect("looked")).count();
    // A frame is 166 bytes on the wire, so 1.328 us on each line; the queue has room for one.
    w.clock().advance(Duration::from_nanos(2 * 1328));
    expect(&came()).eq(1);
    w.clock().advance(Duration::from_millis(1));
    expect(&came()).eq(0);
    let lost: u64 = (1..4).map(|n| w.links().traffic(&format!("eth{n}")).expect("an end").lost).sum();
    expect(&lost).eq(2);
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn an_address_nobody_has_is_asked_for_and_its_datagrams_wait() {
    let w = world_from(&switched(""), "links-arp").expect("a world");
    let tx = bound(&w, ONE, &[]);
    w.net().send_to(&tx, b"a", at("10.0.0.9:7000")).expect("sent");
    let asked = w.network().taken_by_stack("eth2").expect("a port");
    expect(&asked.len()).eq(1);
    assert_eq!(asked[0][..6], [0xff; 6], "it goes to every station");
    assert_eq!(asked[0][12..14], [0x08, 0x06], "it is ARP");
    // Its owner answers: the datagram goes to the address it gives.
    let mut answer = [&[2, 0, 10, 0, 0, 1][..], &[2, 9, 9, 9, 9, 9], &[8, 6, 0, 1, 8, 0, 6, 4, 0, 2]].concat();
    answer.extend([2, 9, 9, 9, 9, 9, 10, 0, 0, 9, 2, 0, 10, 0, 0, 1, 10, 0, 0, 1]);
    w.network().put("eth0", 0, &answer).expect("put");
    expect(&w.links().traffic("eth0").expect("an end").sent).eq(2);
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn damage_that_no_checksum_shows_reaches_the_program() {
    let w = world_from(&two_ports(", corrupt: { slips_past: 100% }"), "links-corrupt").expect("a world");
    let (tx, rx) = (bound(&w, ONE, &[]), bound(&w, OTHER, &[]));
    w.net().send_to(&tx, &[0; 64], at(OTHER)).expect("sent");
    let mut buf = [0; 64];
    expect(&w.net().recv(&rx, &mut buf).expect("received")).eq(Some(64));
    expect(&buf.iter().map(|b| b.count_ones()).sum::<u32>()).eq(1);
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn an_address_is_reached_inside_the_machine_over_a_link_or_not_at_all() {
    let yaml = two_ports("").replace("own_addresses: over_links, ", "");
    let w = world_from(&yaml, "links-inside").expect("a world");
    let (tx, rx) = (bound(&w, ONE, &[]), bound(&w, OTHER, &[]));
    w.net().send_to(&tx, b"a", at(OTHER)).expect("sent");
    expect(&w.net().recv(&rx, &mut [0; 8]).expect("received")).eq(Some(1));
    expect(&w.links().traffic("eth0").expect("an end").sent).eq(0);
    expect(&errno_of(w.net().send_to(&tx, b"a", at("192.168.7.1:7000")))).eq(Some(libc::ENETUNREACH));
    expect(&errno_of(w.net().udp_bind(at("10.0.0.3:1"), &[]))).eq(Some(libc::EADDRNOTAVAIL));
    expect(&errno_of(w.net().send_to(&tx, b"a", at("10.0.0.255:7000")))).eq(Some(libc::EACCES));
    let free = bound(&w, "0.0.0.0:0", &[]);
    w.net().udp_connect(&free, at("10.0.0.9:1")).expect("connected");
    let NetAddr::Ip(own) = w.net().local_addr(&free).expect("its address") else {
        panic!("an IP address")
    };
    expect(&own.ip()).eq("10.0.0.1".parse::<IpAddr>().expect("an address"));
}

/// Where threads run free, a frame arrives when the clock reaches it, and a poller is told.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_free_world_s_clock_carries_the_frames() {
    let w = world_from(&two_ports(", latency: 10us"), "links-free").expect("a world");
    let (tx, rx) = (bound(&w, ONE, &[]), bound(&w, OTHER, &[]));
    let poller = w.os().poller_create().expect("a poller");
    w.os().poller_add(&poller, &rx, Interest::READABLE, Token(1)).expect("added");
    w.net().send_to(&tx, b"a", at(OTHER)).expect("sent");
    let looked = || {
        let mut events = [Event::default(); 2];
        w.os().poller_wait_by(&poller, &mut events, w.clock().now()).expect("waited").map_or(0, <[Event]>::len)
    };
    w.clock().advance(Duration::from_micros(9));
    expect(&looked()).eq(0);
    w.clock().advance(Duration::from_micros(1));
    expect(&looked()).eq(1);
}

#[test]
fn a_link_that_cannot_be_is_refused_by_its_key() {
    let host = "host: { devices: [ { nic: { ports: [ { name: a, cable: b }, { name: b }, { name: c }, { name: d } ] } } ] }";
    for (link, key, why) in [
        ("{ cable: [a, c] }", "world.links[0]", "`a` is joined by another link already"),
        ("{ cable: [c, e] }", "world.links[0].cable", "`e` is no port"),
        ("{ switch: [c] }", "world.links[0].switch", "two ends or more"),
        ("{ switch: [c, c] }", "world.links[0].switch", "names an end twice"),
        ("{ latency: 1us }", "world.links[0]", "one of the two"),
        ("{ cable: [c, d], latency: soon }", "world.links[0].latency", "no duration"),
        ("{ cable: [c, d], latency: [2us, 1us] }", "world.links[0].latency", "past the most"),
        ("{ cable: [c, d], bandwidth: fast }", "world.links[0].bandwidth", "no rate"),
        ("{ cable: [c, d], queue: 9 }", "world.links[0]", "go with a `bandwidth:`"),
        ("{ cable: [c, d], mtu: 100 }", "world.links[0].mtu", "576 to 9978"),
        ("{ cable: [c, d], loss: 0% }", "world.links[0].loss", "a percentage"),
        ("{ cable: [c, d], datagram: { reorder: 0 } }", "world.links[0].datagram.reorder", "at least one"),
        ("{ cable: [c, d], join_delay: 1ms }", "world.links[0].join_delay", "no groups"),
    ] {
        let said = world_from(&format!("{{ {host}, links: [ {link} ] }}"), "links-refused").expect_err(link).to_string();
        assert!(said.contains(key) && said.contains(why), "{link}: {said}");
    }
    for (port, why) in [
        ("{ name: a, address: 10.0.0.1 }", "its network's length"),
        ("{ name: a, address: 239.0.0.1/24 }", "no IPv4 address of one port"),
        ("{ name: a, mac: 02:00:00:00:00:01 }", "declare both"),
        ("{ name: a, address: 10.0.0.1/24, mac: 01:00:00:00:00:01 }", "no Ethernet address"),
        ("{ name: a, address: 10.0.0.1/24 }, { name: b, address: 10.0.0.1/24 }", "has it too"),
    ] {
        let said = world_from(&format!("host: {{ devices: [ {{ nic: {{ ports: [ {port} ] }} }} ] }}"), "links-refused")
            .expect_err(port)
            .to_string();
        assert!(said.contains(why), "{port}: {said}");
    }
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_link_that_would_lose_and_carries_nothing_fails_its_test() {
    let w = world_from(&two_ports(", loss: 1%"), "links-unused").expect("a world");
    let said = catch_unwind(AssertUnwindSafe(|| drop(w))).expect_err("the world's end says so");
    let said = said.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(said.contains("world.links[0]: nothing was sent over the link"), "{said}");
}
