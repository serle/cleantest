//! The suite's world, cable and programs in a test world.

use core::time::Duration;

use cleantest_conformance::Simulated;
use cleantest_sim::SimWorld;
use worldports::{Clock as _, World as _};

use super::{
    Cable, Rig,
    frame::{ASK, END, KIND, NUMBER, TOUCHED},
};
use crate::{Frame, Rule, Verdict};

/// A test world as the suite's, with a rule for each program of `programs.bpf.c`.
#[must_use]
pub fn simulated(world: &SimWorld) -> Simulated<'_> {
    Rule::of("way", way).register(world);
    Rule::of("notify", notify).register(world);
    Rule::of("pass", |_| Verdict::Pass).register(world);
    let why = "0: R1=ctx() R10=fp0\n; return *(__u8 *)(long)ctx->data;\ninvalid access to packet, off=0 size=1, R1(id=0,off=0,r=0)\n";
    Rule::refused("unchecked", why).register(world);
    Simulated::new(world, |_, _, _| false)
}

fn is_the_suites(f: &Frame<'_>) -> bool {
    f.bytes().len() >= END && f.bytes()[12..ASK] == KIND
}

/// What the program `way` does.
fn way(f: &mut Frame<'_>) -> Verdict {
    if !is_the_suites(f) {
        return Verdict::Pass;
    }
    let way = u32::from(f.bytes()[ASK]);
    f.bytes_mut()[TOUCHED] += 1;
    f.add("seen", way, 1);
    f.update("last", &way.to_ne_bytes(), &f.bytes()[NUMBER..END]);
    match way {
        0 => Verdict::Aborted,
        1 => Verdict::Drop,
        3 => Verdict::Tx,
        4 => f.redirect("xsks", f.queue(), Verdict::Pass),
        5 => f.redirect("xsks", f.queue(), Verdict::Drop),
        _ => Verdict::Pass,
    }
}

/// What the program `notify` does.
fn notify(f: &mut Frame<'_>) -> Verdict {
    if is_the_suites(f) {
        let record = [&f.queue().to_ne_bytes()[..], &f.ifindex().to_ne_bytes(), &f.bytes()[NUMBER..END]].concat();
        let full = !f.output("events", &record);
        f.add("stats", full.into(), 1);
    }
    Verdict::Pass
}

/// The cable between two ports of a test world, in a scheduled run: it waits on the world's clock.
#[derive(Clone, Debug)]
pub struct SimCable<'w> {
    world: &'w SimWorld,
    rig: Rig,
    far: String,
}

impl<'w> SimCable<'w> {
    /// The cable from the rig's port to the port called `far`.
    #[must_use]
    pub fn new(world: &'w SimWorld, rig: &Rig, far: &str) -> Self {
        Self {
            world,
            rig: rig.clone(),
            far: far.to_owned(),
        }
    }
    /// What `port` gave its stack, once every frame on the wire has arrived.
    fn taken(&self, port: &str) -> Vec<Vec<u8>> {
        let clock = self.world.clock();
        clock.sleep_by(clock.now() + Duration::from_millis(1));
        self.world.network().taken_by_stack(port).expect("a port of the world")
    }
}

impl Cable for SimCable<'_> {
    fn send(&mut self, frame: &[u8]) {
        self.world.network().put(&self.rig.port, self.rig.queue, frame).expect("a port of the world");
    }
    fn stack(&mut self, _want: usize) -> Vec<Vec<u8>> {
        self.taken(&self.rig.port)
    }
    fn back(&mut self, _want: usize) -> Vec<Vec<u8>> {
        self.taken(&self.far)
    }
}
