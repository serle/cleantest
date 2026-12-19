//! The Wayland cases on the simulated compositor, and on the desktop's own under `test_hw`.

mod program;
mod raw;
#[cfg(feature = "test_hw")]
mod real;

use core::time::Duration;
use std::thread;

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use cleantest_sim_wayland::{
    Scene, SimCompositor,
    conformance::{Rig, SimPictures, Suite},
};

use crate::support::world_from;

/// A world with a GPU the compositor draws with, and an address for it.
fn world(name: &str) -> SimWorld {
    let yaml = "{ env: { XDG_RUNTIME_DIR: /run/user/1000, WAYLAND_DISPLAY: wayland-1 }, \
                  host: { devices: [ { gpu: { name: gpu0, driver: nvidia, render_node: renderD128 } } ] } }";
    world_from(yaml, name)
}

/// Runs `test` in scheduled runs of eight seeds, side by side: every one finishes.
#[track_caller]
fn runs(name: &str, test: impl Fn(SimWorld, u64) + Clone + Send + Sync + 'static) {
    let run = |seed| {
        let test = test.clone();
        let ran = world(name).run_scheduled(&RunSettings::seeded(seed), move |w| test(w, seed));
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    };
    thread::scope(|all| {
        let run = &run;
        for seed in 1..=8 {
            all.spawn(move || run(seed));
        }
    });
}

#[track_caller]
fn scene(yaml: &str) -> Scene {
    Scene::from_yaml(yaml).expect("a scene")
}

/// A small monitor: a picture as large as it is looked at whole at every refresh.
const SMALL: &str = "compositor: { screen: [960, 600] }";

#[test]
fn the_suite_passes() {
    runs("wayland-suite", |w, _| {
        for late in [Duration::ZERO, Duration::from_millis(3)] {
            let desktop = SimCompositor::start(&w, scene(SMALL));
            let suite = Suite::new(Rig::from_yaml("tiled: true").expect("a rig"));
            let pictures = SimPictures::new(&w, late);
            let quiet = suite.quiet(&w, &pictures);
            let window = suite.in_a_window(&w, &pictures);
            println!("{quiet}\n{window}");
            quiet.assert_passed();
            window.assert_passed();
            assert_eq!((quiet.cases().len(), window.cases().len()), (7, 15));
            let seen = desktop.stop();
            seen.assert_clean();
            for frame in seen.frames.iter().filter(|f| f.shown.is_some()) {
                assert!(frame.drawn.is_some() && frame.drawn <= frame.shown, "shown before it was drawn: {frame:?}");
            }
        }
    });
}

/// A window that is told the monitor's size again after its own gets its own back by asking.
#[test]
fn a_stale_size_after_a_restore() {
    runs("wayland-stale", |w, _| {
        let failed = |rig: &str| -> Vec<_> {
            let desktop = SimCompositor::start(&w, scene("compositor: { screen: [960, 600] }\nfaults: { stale_restore: true }"));
            let report = Suite::new(Rig::from_yaml(rig).expect("a rig")).in_a_window(&w, &SimPictures::new(&w, Duration::ZERO));
            desktop.stop().assert_clean();
            report.cases().iter().filter(|c| !c.is_accepted()).map(|c| c.name).collect()
        };
        let strict = failed("restores: for_good");
        assert_eq!(strict, ["window_maximised", "window_fullscreen", "window_maximised_then_fullscreen"]);
        assert_eq!(failed("restores: at_first"), [""; 0]);
    });
}
