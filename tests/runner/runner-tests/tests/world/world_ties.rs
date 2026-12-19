//! A start built in another world than the scenario's is refused for every world SUT:
//! one that holds its world, one that holds only a part's resource (a mapped region), a
//! typestate of either, and one whose `Report` is written by hand and names its world field
//!. A world SUT is known by its bound, so its own world's clock is its.
use core::marker::PhantomData;

use cleantest::{Sink, prelude::*};
use worldports::{PageSize, Shm, ShmRegion, World};
use worldports_host::Host;

/// A publisher that stores only its region, never the world.
#[derive(Report)]
#[report(crate = ::cleantest)]
struct Pub<W: World = Host> {
    #[report(skip)]
    region: <W::Shm as Shm>::Region,
    writes: u32,
}
impl<W: World> Pub<W> {
    fn open(w: &W) -> Self {
        Self {
            region: w.shm().create("orders", 4096, PageSize::Base).expect("a region"),
            writes: 0,
        }
    }
}
#[sut(crate = ::cleantest)]
impl<W: World> Pub<W> {
    /// Writes one byte to the region.
    #[verb]
    pub fn touch(&mut self) {
        // SAFETY: the region is 4096 bytes, mapped, and this SUT's alone.
        unsafe { self.region.as_ptr().write(1) };
        self.writes += 1;
    }
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn a_root_that_holds_only_a_region_runs_in_its_own_world_with_a_clock() {
    let s = Pub::scenario("world: { clock: { at: 0 } }\nsteps: [touch]\nexpect: { writes: 1 }");
    let start = Pub::open(&s.world());
    s.with_sut(start).run();
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn a_root_that_holds_only_a_region_of_another_world_is_refused() {
    let other = SimWorld::new();
    let f = Pub::scenario("steps: [touch]").with_sut(Pub::open(&other)).try_run().unwrap_err().to_string();
    expect(&f).contains_substring(
        "`.with_sut(..)`: the start holds a resource (a mapped region) of another world than this scenario's (which `s.world()` never made): build it from `s.world()` on this scenario",
    );
}

#[test]
fn a_world_sut_without_in_world_is_told_the_constructor_sut_builds_through() {
    let f = Pub::scenario("world: { clock: { at: 0 } }\nsut: {}\nsteps: [touch]").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("`Pub` is generic over its world and has no `in_world(w)` or `in_world(w, cfg)`, the constructor `sut:` builds a world SUT through");
}

/// Free.
#[derive(Debug)]
pub enum Free {}
/// Held.
#[derive(Debug)]
pub enum Held {}
/// A segment that stores its region, never the world.
#[sut(states = [Free, Held], crate = ::cleantest)]
#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
pub struct Seg<S, W: World = Host> {
    #[report(skip)]
    region: <W::Shm as Shm>::Region,
    #[report(skip)]
    _s: PhantomData<S>,
}
#[sut(state, crate = ::cleantest)]
impl<W: World> Seg<Free, W> {
    /// A free segment, mapped in world `w`.
    pub fn open(w: &W) -> Self {
        Self {
            region: w.shm().create("seg", 4096, PageSize::Base).expect("a region"),
            _s: PhantomData,
        }
    }
    /// Takes the segment.
    #[verb]
    pub fn hold(self) -> Seg<Held, W> {
        Seg { region: self.region, _s: PhantomData }
    }
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn a_typestate_that_holds_only_a_region_is_refused_from_another_world() {
    let s = AnySeg::scenario("steps: [hold]\nexpect: { state: Held }");
    let start = Seg::open(&s.world());
    s.with_sut(start).run();
    let other = SimWorld::new();
    let f = AnySeg::scenario("steps: [hold]").with_sut(Seg::open(&other)).try_run().unwrap_err().to_string();
    expect(&f).contains_substring("the start holds a resource (a mapped region) of another world than this scenario's");
}

/// A counter whose `Report` is written by hand: it names its world field.
struct Hand<W: World = Host> {
    w: W,
    n: u32,
}
impl<W: World> Report for Hand<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("n", &self.n);
        });
    }
}
#[sut(crate = ::cleantest, world = w)]
impl<W: World> Hand<W> {
    /// Adds one.
    #[verb]
    pub fn bump(&mut self) {
        let _ = &self.w;
        self.n += 1;
    }
}

#[test]
fn a_hand_report_world_sut_names_its_world_field_and_is_refused_from_another_world() {
    let s = Hand::scenario("steps: [bump]\nexpect: { n: 1 }");
    let start = Hand { w: s.world(), n: 0 };
    s.with_sut(start).run();
    let f = Hand::scenario("steps: [bump]").with_sut(Hand { w: SimWorld::new(), n: 0 }).try_run().unwrap_err().to_string();
    expect(&f).contains_substring("`.with_sut(..)`: the start was built in the world of");
}

/// Open, for a typestate whose `Report` is written by hand.
#[derive(Debug)]
pub enum Open {}
/// A tap whose `Report` is written by hand: the struct names its world field.
#[sut(states = [Open], world = w, crate = ::cleantest)]
#[derive(Debug)]
pub struct Tap<S, W: World = Host> {
    w: W,
    n: u32,
    _s: PhantomData<S>,
}
impl<S, W: World> Report for Tap<S, W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("n", &self.n);
        });
    }
}
#[sut(state, crate = ::cleantest)]
impl<W: World> Tap<Open, W> {
    /// Adds one.
    #[verb]
    pub fn bump(&mut self) {
        let _ = &self.w;
        self.n += 1;
    }
}

#[test]
fn a_hand_report_typestate_names_its_world_field_and_is_refused_from_another_world() {
    let s = AnyTap::scenario("steps: [bump]\nexpect: { state: Open, n: 1 }");
    let start = Tap { w: s.world(), n: 0, _s: PhantomData };
    s.with_sut(start).run();
    let f = AnyTap::scenario("steps: [bump]")
        .with_sut(Tap {
            w: SimWorld::new(),
            n: 0,
            _s: PhantomData,
        })
        .try_run()
        .unwrap_err()
        .to_string();
    expect(&f).contains_substring("`.with_sut(..)`: the start was built in the world of");
}
