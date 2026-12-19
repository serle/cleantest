//! The desk on machines it does not have.

use cleantest::prelude::*;
use desk::reserve_huge_pages;

#[test]
fn a_machine_short_of_memory_gives_fewer_huge_pages_and_no_error() {
    let s = Scenario::from_yaml(
        "
world:
  host:
    user: { uid: 0 }
    numa:
      - { cpus: 0-7, memory: 16GiB, hugepages: { 2MiB: { nr: 0, allocatable: 128 } } }
checks: { pages: 128 }
",
    );
    let pages = reserve_huge_pages(&s.world(), 256).expect("the write is taken");
    s.check("pages", &pages);
}

#[test]
fn a_user_with_no_right_to_them_is_refused() {
    let w = Scenario::from_yaml("world: { host: { user: { uid: 1000 } } }").world();
    let refused = reserve_huge_pages(&w, 256).expect_err("only root may");
    expect(&refused.raw_os_error()).eq(Some(13));
}
