//! A C library opened on two machines of one run: a call names no world, so it is the calling
//! thread's machine that answers.

use std::{collections::BTreeSet, sync::atomic::Ordering, time::Duration};

use cleantest_contract::{
    __private::test_id,
    SimWorld,
    several::{ClusterDecl, MachineDecl, PowerOff, SimCluster, each_seed},
};
use cleantest_sim::provider::hand_over;
use toycard::Toy;
use toycard_more::{BLOWN, Lamps};
use worldports::{Timestamp, prelude::*};

use crate::support::expect;

/// A machine whose one card is named after it.
fn with_card(name: &str) -> MachineDecl {
    let world = format!("{{ host: {{ devices: [ {{ nic: {{ name: toy_{name}, driver: toy_nic }} }} ] }}, libraries: {{ libtoycard.so.1: {{}} }} }}");
    MachineDecl {
        world: serde_yaml_ng::from_str(&world).expect("a world block"),
        ..MachineDecl::named(name)
    }
}

/// Opens both cards by their names, on a thread that the program's own starts and that loads no
/// library itself.
fn opens(w: &SimWorld) -> [bool; 2] {
    let toy = Toy::load(w);
    let opened = move || [c"toy_a", c"toy_b"].map(|card| toy.open(card).is_ok());
    let mut thread = w.threads().spawn("worker", opened).expect("a thread");
    let joined = w.threads().join_by(&mut thread, Timestamp::MAX).expect("a join");
    joined.expect("in time").expect("no panic")
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_library_call_reaches_the_card_of_its_threads_machine() {
    let declare = || ClusterDecl {
        machines: ["a", "b"].map(with_card).into(),
        ..ClusterDecl::default()
    };
    each_seed(20, declare, |c| {
        for (machine, own) in [("a", [true, false]), ("b", [false, true])] {
            c.start(machine, "opener", move |w| {
                expect(&opens(&w)).eq(own);
            });
        }
        c.sleep(Duration::from_secs(1));
        assert!(["a", "b"].iter().all(|m| c.machine(m).world().clock().now() > Timestamp::ZERO));
    });
}

/// Two machines with a GPU in the same slots: no UUID is another's, but one that both declare.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn gpus_of_two_machines_have_uuids_of_their_own() {
    const SAID: &str = "GPU-7e0cbf16-3c7c-11f1-b0c4-0242ac120002";
    let machine = |name: &str| {
        let world = format!("{{ host: {{ devices: [ {{ gpu: {{ model: L4 }} }}, {{ gpu: {{ model: L4 }} }}, {{ gpu: {{ model: L4, uuid: {SAID} }} }} ] }} }}");
        MachineDecl {
            world: serde_yaml_ng::from_str(&world).expect("a world block"),
            ..MachineDecl::named(name)
        }
    };
    let uuids = || {
        let decl = ClusterDecl {
            machines: ["a", "b"].map(machine).into(),
            ..ClusterDecl::default()
        };
        let machines = SimCluster::build(decl, &test_id("gpus", None)).expect("the machines");
        ["a", "b"].map(|name| machines.machine(name).world().memories().gpus())
    };
    let [a, b] = uuids();
    expect(&(a[2].as_str(), b[2].as_str())).eq((SAID, SAID));
    let own: BTreeSet<_> = a[..2].iter().chain(&b[..2]).collect();
    assert_eq!(own.len(), 4, "{a:?} and {b:?}");
    assert!(own.iter().all(|uuid| uuid.len() == SAID.len()), "{own:?}");
    expect(&uuids()).eq([a, b]);
}

/// A card with two ports on each machine, the second machine's ends counted after the first's: what
/// comes off a cable, and the cable's loss, are told of the port that the cable is in.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_card_with_two_ports_is_told_which_one_by_its_own_count() {
    hand_over(&[&toycard_more::PROVIDERS]);
    let declare = || {
        let machine = |name: &str| {
            let world = "{ host: { devices: [ { nic: { name: lamps, driver: toy_lamps, ports: [ { name: left }, { name: right } ] } } ] } }";
            MachineDecl {
                world: serde_yaml_ng::from_str(world).expect("a world block"),
                ..MachineDecl::named(name)
            }
        };
        ClusterDecl {
            machines: ["a", "b", "c"].map(machine).into(),
            // Crossed, so that a port's place is never its far end's.
            links: serde_yaml_ng::from_str("[ { cable: [a.left, b.right] }, { cable: [b.left, c.right] }, { cable: [c.left, a.right] } ]").expect("links"),
            ..ClusterDecl::default()
        }
    };
    each_seed(1, declare, |c| {
        let on = |name: &str| {
            let w = c.machine(name).world().clone();
            let card = w.cards::<Lamps>()[0].1;
            (w, card)
        };
        for (name, number) in [("a", 10), ("b", 20), ("c", 30)] {
            let (w, card) = on(name);
            w.on_card(card, |lamps, out| [0, 1].map(|port| lamps.flash(port, number + port as u64, out)));
        }
        c.sleep(Duration::from_millis(1));
        c.links().set_carrier("b.right", false).expect("an end");
        let told = |name: &str| {
            let (w, card) = on(name);
            w.on_card(card, |lamps, _| {
                lamps.seen.sort_unstable();
                (lamps.seen.clone(), lamps.cables.clone())
            })
        };
        expect(&told("a")).eq((vec![(0, 21), (1, 30)], vec![(0, false)]));
        expect(&told("b")).eq((vec![(0, 31), (1, 10)], vec![(1, false)]));
        expect(&told("c")).eq((vec![(0, 11), (1, 20)], vec![]));
    });
}

/// A card refuses to be plugged in as its machine boots: the machine stays as down as it was, with
/// its clock where it stood, refuses the same way again, and boots once the card is whole.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_machine_whose_boot_fails_stays_down() {
    hand_over(&[&toycard_more::PROVIDERS]);
    let declare = || {
        let lamps = |name: &str, more: &str| format!("{{ nic: {{ name: {name}, driver: toy_lamps, ports: [ {{ name: {name}_port }} ]{more} }} }}");
        let world = format!("{{ host: {{ devices: [ {}, {} ] }} }}", lamps("first", ""), lamps("fused", ", fuse: true"));
        ClusterDecl {
            machines: vec![MachineDecl {
                world: serde_yaml_ng::from_str(&world).expect("a world block"),
                ..MachineDecl::named("a")
            }],
            ..ClusterDecl::default()
        }
    };
    each_seed(1, declare, |c| {
        let (w, ms) = (c.machine("a").world(), Duration::from_millis(1));
        let reads = || (w.clock().now(), w.clock().wall_now());
        c.sleep(5 * ms);
        c.power_off("a", PowerOff::default());
        let stood = reads();
        BLOWN.store(true, Ordering::Relaxed);
        for _ in 0..2 {
            c.sleep(ms);
            let refused = c.try_boot("a").expect_err("a blown fuse").to_string();
            assert!(refused.contains("fuse") && refused.contains("it is blown"), "{refused}");
            assert_eq!(reads(), stood);
            let down = c.try_start("a", "program", |_| ()).expect_err("a machine that is down").to_string();
            assert!(down.contains("the machine is down"), "{down}");
        }
        BLOWN.store(false, Ordering::Relaxed);
        c.boot("a");
        assert_eq!(w.clock().now(), Timestamp::ZERO);
        assert_eq!(w.cards::<Lamps>().len(), 2);
        c.start("a", "program", |_| ()).wait();
    });
}
