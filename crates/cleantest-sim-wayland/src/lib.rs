//! A Wayland compositor in a cleantest world, for a program written on `devlib-wayland`.
//!
//! [`SimCompositor`] speaks the protocol on the world's own socket, reads the pictures it is lent
//! through the world's kernel, and refuses what the protocol forbids. A [`Scene`] says how it
//! behaves, what its user does and when, and what goes wrong; [`Seen`] is what it saw.
//!
//! ```yaml
//! world:
//!   env: { XDG_RUNTIME_DIR: /run/user/1000, WAYLAND_DISPLAY: wayland-1 }
//!   host: { devices: [ { gpu: { name: gpu0, driver: nvidia, render_node: renderD128 } } ] }
//! ```
//!
//! ```
//! use cleantest_sim::SimWorld;
//! use cleantest_sim_wayland::{Scene, SimCompositor};
//! use devlib_wayland::{Compositor, CompositorSpec};
//! use worldports::Timestamp;
//!
//! /// The body of a test in that world.
//! fn connects(w: &SimWorld) {
//!     let scene = Scene::from_yaml("compositor: { refresh: 72Hz }").expect("a scene");
//!     let desktop = SimCompositor::start(w, scene);
//!     let comp = Compositor::connect_by(w, CompositorSpec::default(), Timestamp::MAX).expect("a compositor").expect("in time");
//!     comp.close().expect("no image is left");
//!     desktop.stop().assert_clean();
//! }
//! # let _ = connects;
//! ```
//!
//! # What it finds
//!
//! A picture on loan is the compositor's from the moment its drawing is done (its acquire point)
//! to its release point. The compositor looks at the picture's bytes at the first of these, at
//! every refresh between, and before it raises the second; bytes that changed are a finding. A
//! write of equal bytes, or one before the compositor's thread first ran after the drawing was
//! done, is not seen.
//!
//! Each protocol error is the protocol's own, by its number, and ends the connection as a real
//! one does.
//!
//! # As `cosmic-comp` does
//!
//! Every window is called tiled on all four sides (`all_tiled`), and while a window is being moved
//! no presentation time is told for it, though it is asked to draw.
//! A fault, `stale_restore`, copies one thing more: a window that stops being maximised can be told
//! the monitor's size again, where it has not drawn its old one by then. The fault does it always.
//!
//! # What is not there
//!
//! - Popups, insets (`wl_subsurface`), leases, `wl_shm`, the clipboard and touch.
//! - The keymap sent names its layout and holds no keys.
//! - A write into a picture on loan is found by its bytes: one before the compositor's first look,
//!   or of the bytes that were there, is not.
//! - A picture without explicit sync is refused, and `unsupported_buffer` is never raised.
//! - Its own calls are calls of the world: a world's `faults:` and journal count them with the
//!   program's.

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest-sim-wayland runs on Linux only");

#[cfg(feature = "conformance")]
pub mod conformance;
mod keys;
mod kit;
mod peer;
mod run;
mod scene;
mod seen;

pub use keys::KeyName;
pub use run::SimCompositor;
pub use scene::{
    Act, At, Button, Desktop, Die, DieAt, Faults, FrameFault, KeyPress, Malformed, Order, Point, Press, Refresh, Refuse, Release, ReleaseFault, Repeat, Resize, Scene, SceneError, Scroll, Seat,
    SeatHas, Span, State, Step, TitleBar,
};
pub use seen::{FrameSeen, Refused, Seen};
