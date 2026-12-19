//! The production-graph lane's own checks: which crates of a graph it bans, and which symbols of a
//! release it refuses.

use super::{
    banned_crates,
    world_only::{graph_refusals, lists_main, symbols_with},
};

#[test]
fn a_toml_reader_in_the_graph_is_found() {
    let crates: Vec<String> = [
        "proc-macro-crate v3.4.0",
        "toml_edit v0.23.7",
        "toml_parser v1.0.4",
        "proc-macro2 v1.0.103",
        "cleantest-macros v0.1.0 (/x/macros)",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(banned_crates(&crates, "cleantest"), ["proc-macro-crate v3.4.0", "toml_edit v0.23.7", "toml_parser v1.0.4"]);
}

#[test]
fn a_yaml_crate_or_proptest_in_the_graph_is_found() {
    let crates: Vec<String> = [
        "serde v1.0.228",
        "serde_yaml_ng v0.10.0",
        "unsafe-libyaml v0.2.11",
        "cleantest-contract v0.1.0 (/x/yaml-free)",
        "proptest v1.12.0",
        "proptest-derive v0.5.0",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(banned_crates(&crates, "cleantest"), ["serde_yaml_ng v0.10.0", "unsafe-libyaml v0.2.11", "proptest v1.12.0"]);
}

#[test]
fn a_test_side_cleantest_crate_in_the_graph_is_found() {
    let crates: Vec<String> = [
        "cleantest v0.1.0 (/x/runner)",
        "cleantest-contract v0.1.0 (/x/contract)",
        "cleantest-loader v0.1.0 (/x/loader)",
        "cleantest-machine v0.1.0 (/x/machine)",
        "cleantest-macros v0.1.0 (proc-macro) (/x/macros)",
        "worldports v0.2.0",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(
        banned_crates(&crates, "cleantest"),
        ["cleantest v0.1.0 (/x/runner)", "cleantest-loader v0.1.0 (/x/loader)", "cleantest-machine v0.1.0 (/x/machine)"]
    );
}

#[test]
fn a_world_only_graph_with_a_cleantest_crate_or_site_tables_is_refused() {
    let tree: Vec<String> = [
        "cleantest-contract v0.1.0 (/x/contract) [default,std]",
        "libc v0.2.191 [default,std]",
        "serde_yaml_ng v0.10.0 []",
        "worldonly v0.0.0 (/x/worldonly) []",
        "worldports v0.2.0 [macros,site_tables,std]",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(
        graph_refusals(&tree, "cleantest"),
        [
            "the production graph holds `cleantest-contract v0.1.0 (/x/contract)`",
            "the production graph holds `serde_yaml_ng v0.10.0`",
            "the production graph turns on `site_tables` on `worldports`",
        ]
    );
}

#[test]
fn a_world_only_graph_needs_worldports_and_passes_without_cleantest() {
    let clean: Vec<String> = ["worldonly v0.0.0 (/x/worldonly) []", "worldports v0.2.0 [macros,std]", "worldports-host v0.2.0 []"]
        .map(String::from)
        .to_vec();
    assert!(graph_refusals(&clean, "cleantest").is_empty());
    let none: Vec<String> = ["worldonly v0.0.0 (/x/worldonly) []", "worldports-host v0.2.0 []"].map(String::from).to_vec();
    assert_eq!(graph_refusals(&none, "cleantest"), ["the production graph holds no `worldports`"]);
}

#[test]
fn a_cleantest_symbol_or_a_site_table_in_a_release_is_found() {
    let nm = "\
worldonly-1.worldonly.2-cgu.0.rcgu.o:
0000000000000000 D worldonly::sites::__WORLDPORTS_SITES
                 U cleantest::fluent::m::contains_substring
000000000005d0c0 D worldports::__private::WORLDPORTS_SITE_TABLES::LINKME_PLEASE
000000000002fde0 t <worldports_host::Host as worldports::World>::fs
0000000000001000 T main
";
    assert_eq!(symbols_with(nm, &["cleantest"]), ["cleantest::fluent::m::contains_substring"]);
    assert_eq!(
        symbols_with(nm, &["site_tables", "worldports_sites", "linkme"]),
        ["worldonly::sites::__WORLDPORTS_SITES", "worldports::__private::WORLDPORTS_SITE_TABLES::LINKME_PLEASE"]
    );
    assert!(symbols_with("worldonly-1.rcgu.o:\n\n0000000000001000 T main\n", &["cleantest"]).is_empty());
}

#[test]
fn a_binary_that_lists_no_main_is_told_from_one_that_does() {
    assert!(lists_main("0000000000001000 T main\n0000000000001100 t helper\n"));
    assert!(!lists_main(""));
    assert!(!lists_main("0000000000001000 T main_loop\n"));
}
