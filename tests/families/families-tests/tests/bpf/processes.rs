//! A process that has a program on a port, killed.

use cleantest_contract::{ChildOutcome, SimWorld, verb};
use cleantest_sim_bpf::{Rule, Verdict};
use worldports::{Signal, prelude::*};

use super::{Lib, PROGRAMS, attach, load, world};
use crate::support::{Words, among_processes, has_ended, live_on};

/// Throws every frame of `eth0` away, and stays.
#[verb]
fn drops(w: SimWorld) {
    Rule::of("way", |_| Verdict::Drop).register(&w);
    let lib = Lib::resolve(&w).expect("the library binds");
    let object = load(&lib, PROGRAMS).expect("loaded");
    let port = w.net().if_nametoindex("eth0").expect("a port");
    let _link = attach(&lib, &object, c"way", port).expect("attached");
    Words::open(&w).store(0, 1);
    live_on(&w)
}

/// The dead process's program is off its port, whose frames go their usual way again, and the
/// test's own is on the other still.
fn one_of_two_dies(w: SimWorld) {
    let words = Words::create(&w);
    Rule::of("pass", |_| Verdict::Pass).register(&w);
    let lib = Lib::resolve(&w).expect("the library binds");
    let object = load(&lib, PROGRAMS).expect("loaded");
    let [near, far] = ["eth0", "eth1"].map(|name| w.net().if_nametoindex(name).expect("a port"));
    let _link = attach(&lib, &object, c"pass", far).expect("attached");
    let child = w.child("drops").kill_anywhere().spawn(drops);
    if words.filled(0, || has_ended(&child)).is_some() && !has_ended(&child) {
        w.network().put("eth0", 0, &[1; 60]).expect("a frame");
    }
    child.kill();
    assert_eq!(child.wait(), ChildOutcome::Signalled(Signal::KILL));
    let on = |port| w.network().xdp(port).expect("a port").program.is_some();
    assert_eq!([on(near), on(far)], [false, true]);
    w.network().put("eth0", 0, &[2; 60]).expect("a frame");
    assert_eq!(w.network().taken_by_stack("eth0").expect("a port"), [[2; 60]]);
    let _again = attach(&lib, &object, c"pass", near).expect("the port is free");
}

#[test]
fn a_killed_process_s_program_is_off_its_port() {
    among_processes(500, || world("queues: 1", "", "bpf-killed"), one_of_two_dies);
}
