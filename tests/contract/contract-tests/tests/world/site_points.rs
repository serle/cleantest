//! Bare and payload points: a site where the library calls nothing. `Host`
//! reaches it as nothing; a test world counts and journals each arrival, parks or kills a child
//! armed there, and at a payload point runs the test's hooks on the payload. A point never fails.

use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use cleantest_contract::{ChildOutcome, ChildState, SimWorld, verb};
use worldports::{Fs as _, Os, Point, Signal, Site, World, WorldExt as _};
use worldports_host::Host;

use crate::support::{expect, world_from};

mod desk {
    worldports::sites! {
        desk.after_publish: point,
        desk.before_quote: point(u32),
        desk.save: fs.sync_all,
    }
    pub use self::sites::*;
}

/// What a library's production code writes: a bare point after its publish, a payload point
/// before it prices.
fn publish<W: World>(w: &W) -> u32 {
    w.fs().write("/spx", "4800").expect("the publish");
    w.at(desk::AFTER_PUBLISH).reach();
    let mut quote = 4800;
    w.at(desk::BEFORE_QUOTE).reach_with(&mut quote);
    quote
}

#[verb]
fn publisher(w: SimWorld) -> u32 {
    publish(&w)
}

/// The sites' types: a bare point is `Site<Point>`, a payload point `Site<Point<T>>`, and their
/// table rows name no call.
#[test]
fn a_point_is_typed_by_its_payload_and_its_row_names_no_call() {
    let _: Site<Point> = desk::AFTER_PUBLISH;
    let _: Site<Point<u32>> = desk::BEFORE_QUOTE;
    expect(&desk::TABLE.rows()).eq(&[("desk.after_publish", "point"), ("desk.before_quote", "point"), ("desk.save", "fs.sync_all")][..]);
}

/// On `Host` a point is nothing: the payload stays as it was.
#[test]
fn system_reaches_a_point_as_nothing() {
    let mut quote = 4800;
    Host.at(desk::AFTER_PUBLISH).reach();
    Host.at(desk::BEFORE_QUOTE).reach_with(&mut quote);
    expect(&quote).eq(4800);
}

/// A test world journals and counts each arrival at a point.
#[test]
#[cfg_attr(miri, ignore = "names a site: Miri cannot read the link section")]
fn a_test_world_counts_each_arrival_at_a_point() {
    let w = SimWorld::new();
    expect(&publish(&w)).eq(4800);
    publish(&w);
    expect(&w.journal().hits(desk::AFTER_PUBLISH)).eq(2);
    expect(&w.journal().hits(desk::BEFORE_QUOTE)).eq(2);
    expect(&w.journal().lines().iter().any(|l| l.contains("site.desk.after_publish point"))).eq(true);
}

/// A hook at a payload point changes the payload; it runs outside every world lock, so it makes
/// world calls of its own, and hooks at one point run in the order they were registered.
#[test]
#[cfg_attr(miri, ignore = "names a site: Miri cannot read the link section")]
fn a_hook_at_a_payload_point_changes_the_payload() {
    let w = SimWorld::new();
    let seen = Arc::new(AtomicU32::new(0));
    let inner = w.clone();
    let count = Arc::clone(&seen);
    w.on(desk::BEFORE_QUOTE, move |q: &mut u32| {
        *q -= 50;
        // A world call from the hook: the world's locks are not held here.
        count.store(inner.os().getpid().as_raw().cast_unsigned(), Ordering::Relaxed);
    });
    w.on(desk::BEFORE_QUOTE, |q: &mut u32| *q *= 2);
    expect(&publish(&w)).eq((4800 - 50) * 2);
    expect(&seen.load(Ordering::Relaxed)).eq(w.os().getpid().as_raw().cast_unsigned());
}

/// A child armed at a bare point parks there, after the publish and before the quote.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_child_parks_at_a_bare_point() {
    let w = SimWorld::new();
    let c = w.child("publisher").park_at(desk::AFTER_PUBLISH).spawn(publisher);
    expect(&c.state()).eq(ChildState::Parked {
        point: "desk.after_publish".to_owned(),
    });
    expect(&w.fs().read_to_string("/spx").ok()).eq(Some("4800".to_owned()));
    c.release();
    expect(&c.value().as_u64()).eq(Some(4800));
}

/// `world.faults` arms a kill at a bare point: the child dies there, its publish done.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_child_is_killed_at_a_bare_point() {
    let w = world_from("faults: { desk.after_publish: { kill: true, of: publisher } }", "kill_at_point").expect("a world");
    let c = w.child("publisher").spawn(publisher);
    expect(&c.wait()).eq(ChildOutcome::Signalled(Signal::KILL));
    expect(&w.fs().read_to_string("/spx").ok()).eq(Some("4800".to_owned()));
}

/// A point is no call: `fail:` on it is refused when the world is built, naming what it takes.
#[test]
#[cfg_attr(miri, ignore = "names a site: Miri cannot read the link section")]
fn a_point_cannot_fail() {
    let e = world_from("faults: { desk.after_publish: { fail: EIO } }", "fail_at_point").map(drop).expect_err("refused").to_string();
    expect(&e).contains_substring("`desk.after_publish` is a point, where the library calls nothing, so it cannot fail");
}
