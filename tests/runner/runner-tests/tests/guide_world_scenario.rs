//! A scenario builds a world SUT from `sut:` in its world; a declared fault
//! makes a read fail, and the start returns that `Err`.
use cleantest::prelude::*;
use programs::limits::Limits;

#[test]
fn the_limits_load_and_rise() {
    Limits::scenario(
        r#"
        world:
          env: { DESK_REGION: us-east }
          fs: { files: { /etc/desk/limits.txt: "50" } }
        sut: { file: /etc/desk/limits.txt }
        steps:
          - raise: 10
        expect: { region: us-east, per_strike: 60 }
        "#,
    )
    .run();
}

#[test]
fn an_unreadable_file_refuses_the_start() {
    let f = Limits::scenario(
        r#"
        world:
          env: { DESK_REGION: us-east }
          fs:
            files: { /etc/desk/limits.txt: "50" }
          faults:
            fs.read_to_string: { fail: EIO, path: /etc/desk/limits.txt }
        sut: { file: /etc/desk/limits.txt }
        steps:
          - raise: 10
        "#,
    )
    .try_run()
    .unwrap_err();
    expect(&f.to_string()).contains_substring("the start: `Limits::in_world` refused with Unreadable { errno: 5 }");
}
