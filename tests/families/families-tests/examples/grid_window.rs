//! A grid of option prices in a window of the running desktop, for some ten seconds: CUDA writes
//! it, Vulkan copies it into an image of the compositor's, and the compositor shows it. It needs
//! nobody's hands, and the window in sight.
//!
//! ```text
//! cargo run -p families-tests --features test_hw --example grid_window
//! ```

#[path = "../tests/cuda_vulkan/bench.rs"]
#[expect(dead_code, reason = "the tests use the rest")]
mod bench;
#[path = "../tests/grid/chain.rs"]
#[expect(dead_code, reason = "the fault is for the simulated compositor alone")]
mod chain;

use chain::Acquire;
use devlib_wayland::Size;
use worldports_host::Host;

fn main() {
    chain::runs(&Host, Size::new(960, 480), 600, Acquire::Given);
    println!("passed: 600 pictures, and the last of each image is the one CUDA wrote");
}
