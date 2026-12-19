//! The zerocost lane's program: a production binary of the stage chain, a probe, a feed on the
//! real machine (a SUT generic over its world, at `Host`) and a labelled call (a site). The
//! lane builds it four ways (the `#[sut]` and `#[verb]` marks and the site labels removed or as
//! written, each without and with `cleantest-contract`' `sim`) and compares the binaries'
//! functions.

#![allow(missing_docs, dead_code, unused_imports)]

use core::hint::black_box;

#[cfg_attr(feature = "none", path = "none/block/mod.rs")]
mod block;
#[cfg_attr(feature = "none", path = "none/feed.rs")]
mod feed;
#[cfg_attr(feature = "none", path = "none/probe.rs")]
mod probe;
#[cfg_attr(feature = "none", path = "none/store.rs")]
mod store;

fn main() {
    let plan = block::Plan::<block::Memfd>::new(black_box(8192));
    let b = block::Block::reserve(&plan).expect("aligned");
    let b = b.place().ok().expect("placed").populate().ok().expect("populated").reach().ok().expect("reached");
    let b = b.prime_zeroed().ok().expect("primed");
    let b = match b.link_as(black_box("spx-quotes")) {
        Ok(l) => l,
        Err(_) => return,
    };
    let r = b.quiesce().release().expect("released");
    black_box(r);
    let p = probe::Probe::new(black_box("t1"), black_box(-0.5)).calibrate(black_box(0.25));
    black_box(p.read(black_box(72.0)));
    let f = feed::Feed::new(feed::FeedConfig {
        strikes: "/etc/desk/strikes.txt".into(),
    });
    if let Ok(mut o) = f.open() {
        let _ = o.watch(black_box(5050));
        black_box(o.close());
    }
    black_box(store::save(black_box("/etc/desk/strikes.txt")).is_ok());
}

// With the marks written and `sim` on, the machines exist: the build that must add no function.
#[cfg(all(not(feature = "none"), feature = "sim"))]
const _: usize = size_of::<probe::AnyProbe>() + size_of::<block::AnyBlock<block::Memfd>>();
