//! The production side. `Session::new` reads the system clock; the code
//! never names a clock.
use core::time::Duration;

use cleantest::prelude::*;
use programs::session::Session;

#[test]
fn production_code_names_no_clock() {
    let session = Session::new(Duration::from_secs(3));
    expect(&session.is_connected()).eq(true);
}
