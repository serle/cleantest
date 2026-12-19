//! The cases that open no window, on the compositor that runs the desktop. The others are the
//! example `wayland_window`, which a person starts.

use cleantest_sim_wayland::conformance::Suite;
use devlib::test_util::absent;
use families_tests::desktop::GpuPictures;
use worldports_host::Host;

#[test]
fn the_desktops_compositor_passes_the_quiet_cases() {
    if devlib_wayland::status(&Host).is_none_or(|socket| !socket.exists()) {
        return absent("a running compositor");
    }
    let report = Suite::default().quiet(&Host, &GpuPictures::default());
    println!("{report}");
    report.assert_passed();
}
