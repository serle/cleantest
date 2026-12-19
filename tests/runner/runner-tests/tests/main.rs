//! The runner tier's one integration binary.
//!
//! A module per area, through `cleantest`'s surface and `programs::harness`. The `guide_*`
//! modules are programs of the guide (docs/guide), shown there as written (`cargo xtask readme-sync`).

// The probes of the host's devices are linked because the test names their crate.
use hostcaps as _;

mod against;
mod compile_fail;
mod fluent;
mod goldens;
mod guide_async_data;
mod guide_async_fluent;
mod guide_async_scenario;
mod guide_at_variant;
mod guide_collections;
mod guide_compare;
mod guide_crossing;
mod guide_desk;
mod guide_dir;
mod guide_failure;
mod guide_first;
mod guide_googletest;
mod guide_not_built_in;
mod guide_option_result;
mod guide_partial;
mod guide_refusal;
#[expect(
    clippy::cast_possible_truncation,
    reason = "the guide's program counts a handful of fills; the expect sits here so the page shows the program without it"
)]
mod guide_satisfies;
mod guide_scenario_file;
mod guide_seed;
mod guide_skip;
mod guide_steps;
mod guide_strings;
mod guide_table;
mod guide_test_data;
mod guide_test_only_report;
mod guide_time_backoff;
mod guide_time_heartbeat;
mod guide_time_in_flight;
mod guide_time_production;
mod guide_time_scenario;
mod guide_time_sim;
mod guide_time_tokio;
mod guide_typestate;
mod guide_typestate_block;
mod guide_verbs;
mod guide_world_code;
mod guide_world_declined;
mod guide_world_scenario;
mod isolated;
mod later;
mod must_fail;
mod scenario;
mod seven_programs;
mod support;
mod sut;
mod time;
mod typestate;
mod value;
mod world;
