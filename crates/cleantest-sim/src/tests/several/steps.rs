//! What a test's steps ask of a cluster: addresses, waits, partitions, and what they are told of a
//! program that failed.

use core::{net::SocketAddr, time::Duration};
use std::{io, panic, string::String, vec, vec::Vec};

use cleantest_process::panic_text;
use worldports::{Clock as _, Fs as _, Net as _, Threads as _, Timestamp, World as _};

use super::{cluster, machine};
use crate::{
    SimWorld,
    several::{ClusterDecl, Drift, LinkDecl, MachineDecl, SimCluster, each_seed},
};

const US: Duration = Duration::from_micros(1);
const MS: Duration = Duration::from_millis(1);

fn three() -> ClusterDecl {
    ClusterDecl {
        machines: ["a", "b", "c"].map(MachineDecl::named).into(),
        links: vec![LinkDecl {
            latency: Some(["5us", "50us"].into()),
            ..LinkDecl::switch(["a", "b", "c"])
        }],
        ..ClusterDecl::default()
    }
}

fn at(c: &SimCluster, machine: &str) -> SocketAddr {
    (c.machine(machine).address(), 7000).into()
}

/// What the sweep of `steps` fails with.
fn failure(steps: fn(SimCluster)) -> String {
    let failed = panic::catch_unwind(|| each_seed(2, three, steps)).expect_err("the sweep passed");
    panic_text(&*failed)
}

/// Sends from each machine to both others, and answers who was heard by whom: `ab` is a by b.
fn heard(c: &SimCluster) -> Vec<String> {
    let names = ["a", "b", "c"];
    let heard = |name: &'static str| {
        let own = at(c, name);
        c.start(name, &std::format!("hears{}", c.journal().len()), move |w| {
            let socket = w.net().udp_bind(own, &[]).expect("bound");
            let (mut all, mut room) = (Vec::new(), [0; 8]);
            while let Some((n, _)) = w.net().recv_from_by(&socket, &mut room, w.clock().now() + MS).expect("read") {
                all.push(std::format!("{}{name}", core::str::from_utf8(&room[..n]).expect("text")));
            }
            all
        })
    };
    let hearing = names.map(heard);
    names.iter().for_each(|n| c.wait_until_listening(at(c, n), MS));
    for name in names {
        let w = c.machine(name).world();
        let socket = w.net().udp_bind("0.0.0.0:0".parse().expect("an address"), &[]).expect("bound");
        for other in names.iter().filter(|o| **o != name) {
            w.net().send_to(&socket, name.as_bytes(), at(c, other)).expect("sent");
        }
    }
    let mut all: Vec<String> = hearing.iter().flat_map(|p| listed(&p.value())).collect();
    all.sort_unstable();
    all
}

fn listed(value: &crate::ChildValue) -> Vec<String> {
    let text = std::format!("{value:?}");
    text.split('"').skip(1).step_by(2).map(String::from).collect()
}

/// A partition cuts each way between its side and the rest, and no other; healing opens them.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_partition_cuts_a_side_off_and_no_more() {
    each_seed(10, three, |c| {
        let all = ["ab", "ac", "ba", "bc", "ca", "cb"];
        c.partition(&["a"]);
        assert_eq!(heard(&c), ["bc", "cb"]);
        c.heal_partition(&["a"]);
        assert_eq!(heard(&c), all);
        c.partition(&["a", "b"]);
        assert_eq!(heard(&c), ["ab", "ba"]);
        // A cut of one link is ended by the healing of the side it is at.
        c.links().cut_one_way("c", "a").expect("cut");
        c.heal_partition(&["c"]);
        assert_eq!(heard(&c), all);
    });
}

/// A machine on two links is reached at the address of the one they share.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_machine_is_reached_at_the_address_of_the_link_they_share() {
    const TWO_PORTS: &str = "{ host: { devices: [ { nic: { ports: [ { name: eth0 }, { name: eth1 } ] } } ] } }";
    let declare = || {
        let links = "[ { cable: [a.eth0, b] }, { cable: [a.eth1, c] } ]";
        cluster(vec![machine("a", TWO_PORTS), machine("b", "{}"), machine("c", "{}")], links)
    };
    each_seed(1, declare, |c| {
        let shown = |from: &str, who: &str| std::format!("{}", c.machine(from).address_of(who));
        assert_eq!([shown("b", "a"), shown("c", "a"), shown("a", "c")], ["10.0.0.1", "10.0.1.1", "10.0.1.3"]);
        assert_eq!(std::format!("{:?}", c.machine("b").addresses_of("a")), "[10.0.0.1, 10.0.1.1]");
        assert_eq!(c.machine("a").address(), c.machine("b").address_of("a"));
    });
}

/// The wait ends at the instant a socket takes calls, TCP's or UDP's, at the address it is bound to
/// or at all of its machine's.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_wait_for_a_listener_ends_as_it_listens() {
    each_seed(10, three, |c| {
        let began = c.machine("c").world().clock().now();
        c.start("a", "tcp", |w| {
            w.clock().sleep_by(Timestamp::ZERO + 2 * MS);
            let _listener = w.net().tcp_listen("0.0.0.0:7000".parse().expect("an address"), 1, &[]).expect("listening");
            w.threads().park_by(Timestamp::MAX);
        });
        let own = at(&c, "b");
        c.start("b", "udp", move |w| {
            w.clock().sleep_by(Timestamp::ZERO + 3 * MS);
            let _socket = w.net().udp_bind(own, &[]).expect("bound");
            w.threads().park_by(Timestamp::MAX);
        });
        for (name, after) in [("a", 2 * MS), ("b", 3 * MS)] {
            c.wait_until_listening(at(&c, name), 10 * MS);
            let passed = c.machine("c").world().clock().now() - began;
            assert!(passed >= after && passed < after + 100 * US, "{name}: {passed:?}");
        }
    });
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_wait_for_a_listener_says_what_runs_instead() {
    let said = failure(|c| {
        c.start("a", "main", |_| 7_u8);
        c.start("a", "other", |w| w.threads().park_by(Timestamp::MAX));
        c.wait_until_listening(at(&c, "a"), 5 * MS);
    });
    assert!(said.contains("the steps failed at crates/cleantest-sim/src/tests/several/steps.rs:"), "{said}");
    assert!(said.contains("nothing listens on 10.0.0.1:7000 after 5ms: on `a` `main` has ended: "), "{said}");
    assert!(said.contains(", `other` runs"), "{said}");
}

/// The steps sleep on the run's time, which no machine's drift touches.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn the_steps_sleep_on_the_runs_time() {
    let drifting = || {
        let mut decl = three();
        decl.machines[0].clock.drift = Drift::ppm(1000.0);
        decl.machines[1].clock.drift = Drift::ppm(0.5);
        decl
    };
    each_seed(1, drifting, |c| {
        let began = ["a", "b", "c"].map(|m| c.machine(m).world().clock().now());
        c.sleep(Duration::from_secs(1));
        let ended = ["a", "b", "c"].map(|m| c.machine(m).world().clock().now());
        let passed: Vec<_> = began.iter().zip(ended).map(|(from, to)| to - *from).collect();
        assert_eq!(passed, [1001 * MS, Duration::new(1, 500), Duration::from_secs(1)]);
    });
}

/// What a program returns reaches the test as a child's value does.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_program_returns_what_reports_itself() {
    each_seed(1, three, |c| {
        fn reads(w: SimWorld) -> io::Result<String> {
            w.fs().read_to_string("/price")
        }
        c.machine("a").world().fs().write("/price", "6000").expect("written");
        assert_eq!(c.start("a", "reads", reads).value().ok().and_then(|v| v.as_str().map(String::from)).as_deref(), Some("6000"));
        assert!(c.start("a", "nothing", |_| ()).value().is_null());
        let price = 6000_u32;
        assert_eq!(c.start("a", "captures", move |_| price).value().as_u64(), Some(6000));
    });
}

/// A sweep fails at a program that panicked though nobody waited for it, and ends without one at a
/// server that still runs.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_sweep_fails_at_a_program_that_nobody_waited_for() {
    each_seed(3, three, |c| {
        c.start("a", "server", |w| w.threads().park_by(Timestamp::MAX));
    });
    let panics = failure(|c| {
        c.start("b", "broken", |_| -> () { panic!("SPX") });
        c.sleep(MS);
    });
    assert!(panics.contains("the program `b/broken` panicked at crates/cleantest-sim/src/tests/several/steps.rs:"), "{panics}");
    assert_eq!(panics.matches("SPX").count(), 1, "{panics}");
    let refused = failure(|c| {
        c.start("b", "broken", |w| w.fs().read("/none").map(|b| b.len())).wait();
    });
    assert!(refused.contains("the program `b/broken` returned Err: { kind: NotFound, errno: 2 }"), "{refused}");
    // Its machine's end does not hide it.
    let gone = failure(|c| {
        c.start("b", "broken", |_| -> () { panic!("SPX") }).wait();
        c.power_off("b", crate::several::PowerOff::default());
    });
    assert!(gone.contains("the program `b/broken` panicked at "), "{gone}");
    // Steps that fail for it, too, do not hide it either.
    let both = failure(|c| {
        c.start("b", "broken", |_| -> u8 { panic!("SPX") }).value();
    });
    assert!(
        both.contains("SPX\n") && both.contains("and the steps then failed: `value()` of the program `broken`, which did not return"),
        "{both}"
    );
}
