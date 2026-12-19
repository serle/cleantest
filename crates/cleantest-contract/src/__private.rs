//! What the macros' expansions and the runner name: hidden, with no semver promise. Every item is
//! `cleantest-report`'s or, with `sim`, `cleantest-sim`'s: the expansions name them through this
//! crate, the one a system under test depends on.

#[cfg(feature = "std")]
pub use cleantest_report::__private::ProbeWorld;
/// serde, as the code `#[sut]` writes names it, so a SUT's crate needs no serde of its own.
#[cfg(feature = "serde")]
pub use cleantest_report::__private::serde;
pub use cleantest_report::__private::{Box, DurationError, IntoStart, NOT_BUILDING, NoTie, SIZE_FORMS, String, Tie, Vec, format, parse_duration, parse_size, traits_only};
#[cfg(feature = "serde")]
pub use cleantest_report::__private::{NoConfig, step_args, typestate};
/// The link of a block of simulated libraries, as `library_fakes!` names it.
#[cfg(feature = "sim")]
pub use cleantest_sim::__link_providers;
/// The fork server `cleantest`'s constructor starts (`enable!`).
#[cfg(feature = "sim")]
pub use cleantest_sim::__private::forkserver;
/// Isolated tests: the table `#[isolated_test]` links each into, the call its expansion makes,
/// and the check `cleantest`'s constructor asks before it starts the fork server.
#[cfg(all(feature = "sim", feature = "sites"))]
pub use cleantest_sim::__private::isolated;
#[cfg(feature = "sim")]
pub use cleantest_sim::__private::{
    ANSWERED_LATER, HOST_KEYS, Host, HostDecl, KEYS, LATER_CAPABILITIES, LATER_ENV, LATER_HOST_KEYS, LATER_WORLD_SUBKEYS, RunnerWorld, TestWorldOf, ViaTie, WorldCall, WorldDecl, WorldTie, catalogue,
    child_calls, child_diverged, child_killed_at, exact_test, executor_idle, executor_woken, hand_over, host_path, is_answered_later, is_same_journal, kill_at, later_env, later_world_subkey,
    name_command, on_scheduled_run, probe, probe_crate, probe_names, region_held, reserved_capability, site_entry, site_hits, sut_callback, sweep_prints, swept_test, test_id, try_sweep, verb_entry,
    verb_test_name, with_host_root, world_depth,
};
/// The isolated tests' link section, as `#[isolated_test]`'s expansion names it.
#[cfg(feature = "sites")]
pub use linkme;
/// worldports, as the code `catalogue!` writes names it (an entry's `Call`).
#[cfg(feature = "std")]
pub use worldports;
