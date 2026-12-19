//! The suite on a real kernel and a real port, in the host's world: frames go out of the cable's
//! far end, and come back to it and to the port's stack, through packet sockets.
//!
//! | variable | for | |
//! |---|---|---|
//! | `CLEANTEST_BPF_RIG` | the suite | the rig, as `Rig` reads it; without it the suite is not run |
//! | `CLEANTEST_BPF_PEER` | both | the path of a Unix socket, where the far end is in another network namespace |
//! | `CLEANTEST_BPF_FAR` | the far end | its interface; without it there is no far end to be |
//!
//! Where the rig names `far`, both ends are in the suite's namespace. Otherwise the far end is a
//! second process of this test binary, which gives the suite its packet socket and waits: a
//! socket stays in the namespace it was made in.

use std::{env, sync::Arc, time::Duration};

use cleantest_conformance::{Armed, Told};
use cleantest_sim_bpf::conformance::{Cable, Judged, Rig, Suite};
use devlib::test_util::absent;
use worldports_host::observed;

use super::packets::{Packets, give, second_queue, taken};
use crate::support::Counted;

/// The host's world and the observer it tells.
struct Kernel<W> {
    world: W,
    watch: Arc<Counted>,
}

impl<W: worldports::World> Armed for Kernel<W> {
    type World = W;

    fn world(&self) -> &W {
        &self.world
    }
    fn refuse_next(&self, entry: &'static str, reason: &'static str) {
        self.watch.refuse_next(entry, reason);
    }
    fn told(&self, entry: &'static str) -> Told {
        self.watch.told(entry)
    }
}

/// The suite's frames, and the probes that ask whether the cable is up, which every program passes.
const KIND: [u8; 2] = [0x88, 0xb5];
const PROBE: [u8; 2] = [0x88, 0xb6];
const LONGEST: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_millis(30);

struct Cabled {
    near: Packets,
    far: Packets,
}

fn came(at: &Packets, want: usize) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    while let Some(frame) = at.next(KIND, if frames.len() < want { LONGEST } else { QUIET }) {
        frames.push(frame);
    }
    frames
}

impl Cable for Cabled {
    fn send(&mut self, frame: &[u8]) {
        self.far.send(frame).expect("the far end sends");
    }
    fn stack(&mut self, want: usize) -> Vec<Vec<u8>> {
        came(&self.near, want)
    }
    fn back(&mut self, want: usize) -> Vec<Vec<u8>> {
        came(&self.far, want)
    }
    fn ready(&mut self) {
        let mut probe = [0; 60];
        probe[..6].fill(0xff);
        probe[6..12].copy_from_slice(&[0x02, 0, 0, 0, 0, 0x01]);
        probe[12..14].copy_from_slice(&PROBE);
        for _ in 0..500 {
            // Refused while the link is down.
            let _ = self.far.send(&probe);
            if self.near.next(PROBE, Duration::from_millis(20)).is_some() {
                while self.near.next(PROBE, QUIET).is_some() {}
                return;
            }
        }
        panic!("the cable carries nothing ten seconds after a program was attached or taken off");
    }
}

fn judge(armed: &impl Judged, rig: Rig, cable: &mut Cabled) {
    let report = Suite::new(rig).run(armed, cable);
    println!("{report}");
    report.assert_passed();
}

#[test]
fn a_real_port_passes_the_suite() {
    let Ok(rig) = env::var("CLEANTEST_BPF_RIG") else {
        return absent("no rig is named in CLEANTEST_BPF_RIG");
    };
    let rig = Rig::from_yaml(&rig).expect("the rig reads");
    let far = match (&rig.far, env::var("CLEANTEST_BPF_PEER")) {
        (Some(far), _) => Packets::on(far),
        (None, Ok(peer)) => taken(&peer),
        (None, Err(_)) => panic!("the rig names no far end, and CLEANTEST_BPF_PEER no socket to reach it by"),
    };
    if rig.far.is_some() {
        second_queue(&rig.port).expect("a second queue on the veth");
    }
    let mut cable = Cabled {
        near: Packets::on(&rig.port).expect("a packet socket on the port"),
        far: far.expect("a packet socket on the far end"),
    };
    let watch = Counted::new();
    let kernel = Kernel {
        world: observed! { observer: watch.clone() },
        watch,
    };
    judge(&kernel, rig, &mut cable);
}

/// Is the far end until the suite hangs up.
#[test]
fn the_far_end_of_the_cable() {
    let (Ok(name), Ok(peer)) = (env::var("CLEANTEST_BPF_FAR"), env::var("CLEANTEST_BPF_PEER")) else {
        return absent("no interface is named in CLEANTEST_BPF_FAR and CLEANTEST_BPF_PEER");
    };
    let far = Packets::on(&name).expect("a packet socket");
    give(&peer, &far).expect("the suite takes the socket");
}
