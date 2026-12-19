//! The whole way of a picture from CUDA to the screen, on the simulated GPU and compositor. The
//! example `grid_window` takes it on a desktop.

pub mod chain;

use std::sync::atomic::{AtomicU32, Ordering};

use chain::Acquire;
use cleantest_contract::SimWorld;
use cleantest_sim_wayland::{Scene, SimCompositor};
use devlib_wayland::Size;

use crate::{
    cuda_vulkan::bench,
    support::{each_seed, world_from},
};

/// A world whose one GPU draws for the program and for the compositor.
fn world(name: &str) -> SimWorld {
    let yaml = "{ env: { XDG_RUNTIME_DIR: /run/user/1000, WAYLAND_DISPLAY: wayland-1 }, \
                  host: { devices: [ { gpu: { name: gpu0, driver: nvidia, render_node: renderD128 } } ] }, \
                  libraries: { libcuda.so.1: {}, libvulkan.so.1: {} } }";
    world_from(yaml, name)
}

fn desktop(w: &SimWorld) -> SimCompositor {
    SimCompositor::start(w, Scene::from_yaml("compositor: { screen: [960, 600] }").expect("a scene"))
}

/// Small: the compositor looks at the whole of a picture at every refresh.
const SIZE: Size = Size::new(96, 48);

#[test]
fn a_grid_goes_from_cuda_to_the_screen() {
    each_seed(
        500,
        || world("grid"),
        |w, _| {
            let desktop = desktop(w);
            chain::runs(w, SIZE, 8, Acquire::Given);
            let seen = desktop.stop();
            seen.assert_clean();
            assert_eq!(seen.frames.len(), 8);
            for frame in seen.frames.iter().filter(|f| f.shown.is_some()) {
                assert!(frame.drawn.is_some() && frame.drawn <= frame.shown, "shown before it was drawn: {frame:?}");
            }
        },
    );
}

/// The fault the acquire point is there for: without it the compositor reads a picture that the
/// GPU is still drawing.
#[test]
fn without_the_acquire_point_a_half_drawn_grid_is_read() {
    static EARLY: AtomicU32 = AtomicU32::new(0);
    each_seed(
        500,
        || world("grid-no-acquire"),
        |w, _| {
            let desktop = desktop(w);
            // One picture for each image: none is drawn again while the compositor has it.
            chain::runs(w, SIZE, 3, Acquire::LeftOut);
            let seen = desktop.stop();
            let early = seen.findings.iter().any(|f| f.contains("was written while the compositor had it"));
            EARLY.fetch_add(early.into(), Ordering::Relaxed);
        },
    );
    let early = EARLY.load(Ordering::Relaxed);
    assert!(early > 0, "no seed shows that the acquire point was left out");
}
