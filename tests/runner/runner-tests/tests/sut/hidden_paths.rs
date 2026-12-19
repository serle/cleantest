//! The hidden items the macros' expansions name, each at its path: this file compiles, so every
//! path resolves. Nothing here runs.
#![expect(dead_code, unused_imports, reason = "a compile probe: each path only has to resolve")]
use core::future::Future;
use core::pin::Pin;
use core::sync::atomic::AtomicBool;
use core::time::Duration;
use std::path::Path;

use cleantest::{Drive, Operand, Runs, Scenario, Sim, SimClock};
use cleantest_contract::Scripted;
// cleantest-contract
use cleantest_contract::__private;
use cleantest_contract::__private::Box;
use cleantest_contract::__private::String;
use cleantest_contract::__private::Vec;
use cleantest_contract::__private::catalogue;
use cleantest_contract::__private::catalogue::Class;
use cleantest_contract::__private::catalogue::Cond;
use cleantest_contract::__private::catalogue::Need;
use cleantest_contract::__private::catalogue::Row;
use cleantest_contract::__private::catalogue::errno;
use cleantest_contract::__private::catalogue::rows;
use cleantest_contract::__private::format;
use cleantest_contract::__private::is_same_journal;
use cleantest_contract::__private::region_held;
use cleantest_contract::__private::serde;
use cleantest_contract::__private::verb_entry;
use cleantest_contract::__private::verb_test_name;
use cleantest_contract::matcher_name;
// cleantest-report, behind cleantest-contract: the one item the test world's crates alone reach
use cleantest_report::__private::sink_events;
// cleantest
use cleantest::__traits;
use worldports::Timestamp;
/// `cleantest::__private`, beside the traits crate's module of the same name.
mod cleantest_private {
    use cleantest::__private;
}
use cleantest::Loads;

fn cleantest_contract_items<S: Scripted>(c: &SimClock, s: &S, t: Timestamp, fired: &AtomicBool) {
    let _ = S::part_invariants();
    let _ = S::check_part_invariant(s, "a.b", &mut String::new());
    SimClock::begin_advance(c);
    SimClock::end_advance(c, t);
    let _ = SimClock::fire_next(c, t);
    SimClock::in_step(c, 0, || ());
    let _ = SimClock::is_owned(c);
    let _ = SimClock::quiesce(c);
    let _ = SimClock::same(c, c);
    SimClock::set_hook(c, None);
    SimClock::set_owned(c, false);
    SimClock::wait_fired(c, fired);
    let _ = SimClock::waits_on(c, 0);
}

fn cleantest_items<D: Drive, O: Operand, S: Loads, R: Runs>(d: &D, o: &O, sim: &Sim, f: Pin<Box<dyn Future<Output = ()>>>) {
    drop(D::advance_async(d, Duration::ZERO));
    D::advance_now(d, Duration::ZERO);
    let _ = S::load_file(Path::new("x.yaml"));
    let _ = O::operand(o);
    O::operand_report(o, cleantest_contract::Sink::new(&mut |_| {}));
    let _ = R::finish(f);
    let _ = Scenario::<S>::__each_file("x.yaml");
    drop(Sim::idle(sim));
    Sim::run(SimClock::at_zero(), |_| async {});
}

// cleantest-contract: the world's hidden items
use cleantest_contract::__private::DurationError;
use cleantest_contract::__private::HOST_KEYS;
use cleantest_contract::__private::Host;
use cleantest_contract::__private::HostDecl;
use cleantest_contract::__private::IntoStart;
use cleantest_contract::__private::KEYS;
use cleantest_contract::__private::LATER_ENV;
use cleantest_contract::__private::LATER_HOST_KEYS;
use cleantest_contract::__private::LATER_WORLD_SUBKEYS;
use cleantest_contract::__private::NOT_BUILDING;
use cleantest_contract::__private::NoConfig;
use cleantest_contract::__private::NoTie;
use cleantest_contract::__private::ProbeWorld;
use cleantest_contract::__private::RunnerWorld;
use cleantest_contract::__private::SIZE_FORMS;
use cleantest_contract::__private::Tie;
use cleantest_contract::__private::ViaTie;
use cleantest_contract::__private::WorldCall;
use cleantest_contract::__private::WorldDecl;
use cleantest_contract::__private::WorldTie;
use cleantest_contract::__private::child_calls;
use cleantest_contract::__private::child_diverged;
use cleantest_contract::__private::child_killed_at;
use cleantest_contract::__private::exact_test;
use cleantest_contract::__private::executor_idle;
use cleantest_contract::__private::executor_woken;
use cleantest_contract::__private::kill_at;
use cleantest_contract::__private::later_env;
use cleantest_contract::__private::later_world_subkey;
use cleantest_contract::__private::on_scheduled_run;
use cleantest_contract::__private::parse_duration;
use cleantest_contract::__private::parse_size;
use cleantest_contract::__private::sut_callback;
use cleantest_contract::__private::swept_test;
use cleantest_contract::__private::traits_only;
use cleantest_contract::__private::traits_only::PodFields;
use cleantest_contract::__private::traits_only::Report;
use cleantest_contract::__private::with_host_root;
use cleantest_contract::__private::world_depth;
use cleantest_contract::__private::worldports;
use cleantest_contract::__sim;
use cleantest_contract::__verb_gate;

/// A child's hidden calls, which the crash sweep reads.
fn child_items(c: &cleantest_contract::Child, b: cleantest_contract::ChildBuilder<'_>) {
    let _ = child_calls(c);
    let _ = child_diverged(c);
    let _ = child_killed_at(c);
    let _ = kill_at(b, "fs.write", 1, Vec::new());
}

fn world_items<S: Scripted, T: cleantest_contract::Sut>(s: &S, t: &T, w: &cleantest::SimWorld) {
    let _ = S::__in_world();
    let _ = Scripted::__worlds(s);
    let _ = T::__in_world();
    let _ = cleantest_contract::Sut::__worlds(t);
    let id = cleantest_contract::__private::test_id("t", None);
    let _ = SimClock::frozen();
    let _ = SimClock::machine();
    let _ = <cleantest::SimWorld as RunnerWorld>::build(WorldDecl::default(), SimClock::at_zero(), id);
    let _ = <cleantest::SimWorld as RunnerWorld>::building(w, || ());
    let _ = <cleantest::SimWorld as RunnerWorld>::building_now();
    let _ = <cleantest::SimWorld as RunnerWorld>::end_checks(w);
    let _ = cleantest::SimWorld::fork_copy(w, &mut || 0);
    <cleantest::SimWorld as RunnerWorld>::finalise(w, false);
    <cleantest::SimWorld as RunnerWorld>::hold(w);
    <cleantest::SimWorld as RunnerWorld>::set_in_sim(false);
    let _ = <cleantest::SimWorld as RunnerWorld>::declined_count(w);
    <cleantest::SimWorld as RunnerWorld>::release(w);
    <cleantest::SimWorld as RunnerWorld>::mark_scenario(w);
    let _ = <cleantest::SimWorld as RunnerWorld>::take_takeable(w);
    let _ = <cleantest::SimWorld as RunnerWorld>::excerpt(w, 1);
    let _ = <cleantest::SimWorld as RunnerWorld>::has_dir(w);
    let _ = <cleantest::SimWorld as RunnerWorld>::kept_shown(w);
    let _ = <cleantest::SimWorld as RunnerWorld>::ordinal(w);
    let _ = <cleantest::SimWorld as RunnerWorld>::is_same(w, w);
    <cleantest::SimWorld as RunnerWorld>::refuse_start(Box::new(1u8));
}

// the sites a world's journal counts
fn site_items_called(j: &cleantest::Journal) {
    let _ = cleantest_contract::__private::site_hits(j, "desk.save");
}

// cleantest: the world's hidden items
mod cleantest_world_items {
    use cleantest::__sim;
}

// typestate and the derive-free step reader
fn typestate_items<S: Scripted>(s: &S, step: &S::Step) {
    let _ = S::__TYPESTATE;
    let _ = <cleantest::Blocking as cleantest_contract::Mode>::__AWAITED;
    let _ = Scripted::__walk(s, &[]);
    let _ = Scripted::__here(s, step);
}
mod probe_cleantest_contract_typestate_1 {
    use cleantest_contract::__private::typestate::Absent;
    use cleantest_contract::__private::typestate::Arg;
    use cleantest_contract::__private::typestate::ArgError;
    use cleantest_contract::__private::typestate::AwaitedMachine;
    use cleantest_contract::__private::typestate::Back;
    use cleantest_contract::__private::typestate::Declares;
    use cleantest_contract::__private::typestate::EXPECT_AT_END;
    use cleantest_contract::__private::typestate::ErrShape;
    use cleantest_contract::__private::typestate::Fns;
    use cleantest_contract::__private::typestate::Gone;
    use cleantest_contract::__private::typestate::Holds;
    use cleantest_contract::__private::typestate::InvOf;
    use cleantest_contract::__private::typestate::Machine;
    use cleantest_contract::__private::typestate::Next;
    use cleantest_contract::__private::typestate::NextFuture;
    use cleantest_contract::__private::typestate::NoBlock;
    use cleantest_contract::__private::typestate::NoInv;
    use cleantest_contract::__private::typestate::NoStart;
    use cleantest_contract::__private::typestate::OkShape;
    use cleantest_contract::__private::typestate::Pick;
    use cleantest_contract::__private::typestate::Present;
    use cleantest_contract::__private::typestate::Refused;
    use cleantest_contract::__private::typestate::Start;
    use cleantest_contract::__private::typestate::StateBlock;
    use cleantest_contract::__private::typestate::VerbBlock;
    use cleantest_contract::__private::typestate::VerbInfo;
    use cleantest_contract::__private::typestate::VerbStep;
    use cleantest_contract::__private::typestate::ViaBlock;
    use cleantest_contract::__private::typestate::ViaConsumed;
    use cleantest_contract::__private::typestate::ViaGiveBack;
    use cleantest_contract::__private::typestate::ViaInv;
    use cleantest_contract::__private::typestate::ViaStart;
    use cleantest_contract::__private::typestate::WalkError;
    use cleantest_contract::__private::typestate::WalkStep;
    use cleantest_contract::__private::typestate::fields;
    use cleantest_contract::__private::typestate::here;
    use cleantest_contract::__private::typestate::lift;
    use cleantest_contract::__private::typestate::no_argument;
    use cleantest_contract::__private::typestate::read;
    use cleantest_contract::__private::typestate::report_flat;
    use cleantest_contract::__private::typestate::report_gone;
    use cleantest_contract::__private::typestate::run_async;
    use cleantest_contract::__private::typestate::run_sync;
    use cleantest_contract::__private::typestate::settle;
    use cleantest_contract::__private::typestate::verb_names;
    use cleantest_contract::__private::typestate::verb_params;
    use cleantest_contract::__private::typestate::walk;
}
mod probe_cleantest_contract_step_args_2 {
    use cleantest_contract::__private::step_args::Arg;
    use cleantest_contract::__private::step_args::ArgError;
    use cleantest_contract::__private::step_args::field;
    use cleantest_contract::__private::step_args::named;
    use cleantest_contract::__private::step_args::one;
    use cleantest_contract::__private::step_args::unit;
    use cleantest_contract::__private::step_args::unknown_verb;
    use cleantest_contract::__private::step_args::verb_and_arg;
}
mod probe_cleantest_contract_root_3 {
    use cleantest_contract::__private::step_args;
    use cleantest_contract::__private::typestate;
}
mod probe_cleantest_root_4 {}

// The verb rule, the typestate machine, and the reserved names
use cleantest_contract::__private::ANSWERED_LATER;
use cleantest_contract::__private::LATER_CAPABILITIES;
use cleantest_contract::__private::is_answered_later;
use cleantest_contract::__private::reserved_capability;
use cleantest_contract::__private::step_args::Ask;
use cleantest_contract::__private::step_args::AskClone;
use cleantest_contract::__private::step_args::AskDe;
use cleantest_contract::__private::step_args::AskReport;
use cleantest_contract::__private::step_args::AskSame;
use cleantest_contract::__private::step_args::Conv;
use cleantest_contract::__private::step_args::Dup;
use cleantest_contract::__private::step_args::NoClone;
use cleantest_contract::__private::step_args::NoDe;
use cleantest_contract::__private::step_args::NoDup;
use cleantest_contract::__private::step_args::NoOwn;
use cleantest_contract::__private::step_args::NoRead;
use cleantest_contract::__private::step_args::NoReport;
use cleantest_contract::__private::step_args::NoSame;
use cleantest_contract::__private::step_args::NoSameAs;
use cleantest_contract::__private::step_args::NoShow;
use cleantest_contract::__private::step_args::Own;
use cleantest_contract::__private::step_args::ReadAs;
use cleantest_contract::__private::step_args::SameAs;
use cleantest_contract::__private::step_args::Show;
use cleantest_contract::__private::step_args::ViaDe;
use cleantest_contract::__private::step_args::ViaDup;
use cleantest_contract::__private::step_args::ViaOwn;
use cleantest_contract::__private::step_args::ViaSame;
use cleantest_contract::__private::step_args::ViaShow;
use cleantest_contract::__private::step_args::part;
use cleantest_contract::__private::step_args::unknown_in;
use cleantest_contract::__private::typestate::NoRefusal;
use cleantest_contract::__private::typestate::not_a_verb;
use cleantest_contract::AwaitedMachine;
use worldports::{Site, Sites};

fn verb_rule_items<S: Scripted, T: cleantest_contract::Sut>(w: &cleantest::SimWorld) {
    let _ = S::__not_a_verb("x");
    let _ = T::__not_a_verb("x");
    let _ = <cleantest::SimWorld as RunnerWorld>::answered_later(w);
}

// The verb groups decided at each kind, the world a SUT keeps, the scripted gate and the step needs
mod verb_group_items {
    use cleantest_contract::__private::TestWorldOf;
    use cleantest_contract::__private::step_args::AskResult;
    use cleantest_contract::__private::step_args::NoResult;
    use cleantest_contract::__private::step_args::ProbeFallback;
    use cleantest_contract::__private::step_args::ResultProbe;
    use cleantest_contract::__private::step_args::StepArg;
    use cleantest_contract::__private::step_args::StepLent;
    use cleantest_contract::__private::step_args::StepRefusal;
    use cleantest_contract::__private::step_args::StepShow;
    use cleantest_contract::__private::step_args::need_arg;
    use cleantest_contract::__private::step_args::need_lent;
    use cleantest_contract::__private::step_args::need_same;
    use cleantest_contract::__private::step_args::need_show;
    use cleantest_contract::__private::typestate::GiveBackElsewhere;
    use cleantest_contract::__private::typestate::HandsBackHere;
    use cleantest_contract::__private::typestate::NotElsewhere;
    use cleantest_contract::__private::typestate::WalkCursor;
    use cleantest_contract::__private::typestate::drawable;
    use cleantest_contract::__private::typestate::info_of;
    use cleantest_contract::__private::typestate::short;
    use cleantest_contract::__scripted;
    use cleantest_contract::__sut_expand;
}
mod verb_group_cleantest_items {
    use cleantest::__scripted;
    use cleantest::__sut_expand;
    use cleantest::AwaitedMachine;
    use cleantest::TestWorldExt;
}
fn verb_group_calls<S: Scripted, T: cleantest_contract::Sut>(s: &S, c: &mut cleantest_contract::__private::typestate::WalkCursor<'_, S::Step>, w: &cleantest::SimWorld) {
    let _ = Scripted::__drawable(s, c);
    let _ = <S as Scripted>::__world_sut();
    let _ = <T as cleantest_contract::Sut>::__world_sut();
    let _ = <cleantest::SimWorld as RunnerWorld>::sim_clock(w);
    let _ = cleantest::SimWorld::real_library(w);
    let _ = cleantest::RealClockWorld::of(w.clone());
}
mod site_link_items {
    //! The isolated tests' link section crate, and a site's entry as the fault engine reads it.
    use cleantest_contract::__private::linkme;
    use cleantest_contract::__private::site_entry;
}
mod library_block_items {
    //! What `library_fakes!` writes a block into: the rows, the checks its expansion makes of
    //! them, and the link that the test world reads them through.
    use core::marker::PhantomData;

    use cleantest_contract::__private::__link_providers;
    use cleantest_contract::provider::MadeByDefault;
    use cleantest_contract::provider::PROVIDERS;
    use cleantest_contract::provider::hand_over;
    use cleantest_contract::provider::host_path;
    use cleantest_contract::provider::probe;
    use cleantest_contract::provider::probe_crate;
    use cleantest_contract::provider::probe_names;
    use cleantest_contract::provider::rows;
    use cleantest_contract::provider::rows::__AnyRow;
    use cleantest_contract::provider::rows::__Probe;
    use cleantest_contract::provider::rows::__SafeRow;
    use cleantest_contract::provider::rows::__check_fakes;
    use cleantest_contract::provider::rows::__function;
    use cleantest_contract::provider::rows::__same_abi;
    use cleantest_contract::provider::rows::Address;
    use cleantest_contract::provider::rows::DataRow;
    use cleantest_contract::provider::rows::FakeRow;
    use cleantest_contract::provider::rows::First;
    use cleantest_contract::provider::rows::Keys;
    use cleantest_contract::provider::rows::KeysRow;
    use cleantest_contract::provider::rows::LibraryRows;
    use cleantest_contract::provider::rows::MakesFirst;
    use cleantest_contract::provider::rows::ProbeRow;
    use cleantest_contract::provider::rows::Providers;
    use cleantest_contract::provider::rows::ReadsKeys;

    #[derive(serde::Deserialize)]
    struct NoKeys {}
    static FIRST: First<u32> = First(|| 7);
    static KEYS: Keys<NoKeys> = Keys::__new(None);
    fn has() -> bool {
        false
    }
    fn a_block() -> Providers {
        let _ = (Address::__of(core::ptr::null()), DataRow::__of::<u32>("limit", None, &FIRST), KeysRow::__of::<NoKeys>(&KEYS));
        let _ = (FakeRow::__new("open", None, false, Address::__of(core::ptr::null())), ProbeRow::__new("card", has));
        let _ = LibraryRows::__new("libtoy.so.1", KeysRow::__none(), &[], &[], &[], &[]);
        Providers::__new("toy", &[], None, &[], &[])
    }
    fn first_value(first: &dyn MakesFirst, at: *mut u8) {
        MakesFirst::__write(first, at, 4);
    }
    fn keys_read(keys: &dyn ReadsKeys) -> &'static str {
        let _ = ReadsKeys::__read(keys, Default::default());
        ReadsKeys::__type_name(keys)
    }
}
mod linked_probe_items {
    //! What `requires:` asks the linked crates: a probe's answer, its crate and the names there
    //! are; the host a probe looks at; and the blocks a Miri test hands over.
    use cleantest_contract::__private::hand_over;
    use cleantest_contract::__private::host_path;
    use cleantest_contract::__private::probe;
    use cleantest_contract::__private::probe_crate;
    use cleantest_contract::__private::probe_names;
}
mod isolated_items {
    //! `#[isolated_test]`'s expansion: the registry slice (and its macro), its entry, the call
    //! that runs it, and the fork server the constructor starts; and the run with a relay
    //! failure planted after the fork, or the reply planted missing, for the tests that the body
    //! never runs twice.
    use cleantest_contract::__private::forkserver;
    use cleantest_contract::__private::isolated;
    use cleantest_contract::__private::isolated::Entry;
    use cleantest_contract::__private::isolated::TESTS;
    use cleantest_contract::__private::isolated::entry;
    use cleantest_contract::__private::isolated::run;
    use cleantest_contract::__private::isolated::run_relay_failing;
    use cleantest_contract::__private::isolated::run_unanswered;
    use cleantest_contract::__private::isolated::wants_server;
}
mod macros_items {
    use cleantest_macros::__sut_expand;
}
