//! A memory library's `Block<K, S, A>` as data: the stage chain, a refusal that hands the block back,
//! a name that is taken, an attached reader, and a release that ends the value.
use cleantest::prelude::*;
#[cfg(feature = "device")]
use programs::block::Device;
use programs::block::{Anon, AnyBlock, Block, Hugetlb, Mapped, Memfd, Reader, Sharer};

#[test]
fn a_block_walks_its_stages_and_is_released() {
    AnyBlock::<Memfd>::scenario(
        r#"
        sut: { len: 8192 }
        steps:
          - place
          - populate
          - reach
          - prime_zeroed
          - link_as: spx-quotes
          - expect: { state: Live, kind: Memfd, len: 8192, name: spx-quotes, head: { $hex: "00 00 00 00 00 00 00 00" } }
          - share_fd:
            out: 3
          - quiesce
          - release:
            out: { zeroed: false, len: 8192 }
        expect: { state: Gone, by: release }
        "#,
    )
    .run();
}

#[test]
fn a_hugetlb_populate_refused_hands_the_block_back_to_retry() {
    AnyBlock::<Hugetlb>::scenario(
        r"
        sut: { len: 4194304, fail_at: Populate }
        steps:
          - place
          - populate:
            expect_error: { HugePagesUnavailable: { need: 2 } }
          - expect: { state: Placed, .. }
          - populate
          - reach
        expect: { state: Reachable, kind: Hugetlb, len: 4194304, name: null, head: '' }
        ",
    )
    .run();
}

/// `link_as` lives in a block with a method-level `where K: Nameable`: a
/// `Memfd` block has it.
#[test]
fn a_taken_name_hands_the_primed_block_back() {
    AnyBlock::<Memfd>::scenario(
        r"
        sut: { len: 4096, taken: [spx-quotes] }
        steps:
          - place
          - populate
          - reach
          - prime_zeroed
          - link_as: spx-quotes
            expect_error: Exists
          - expect: { state: Primed, .. }
          - link_as: spx-quotes-2
        expect: { state: Live, name: spx-quotes-2, .. }
        ",
    )
    .run();
}

/// A `GiveBack` refusal may hand the value back or keep none: the walk follows both paths, and
/// a checkpoint keeps the one it names. `Alloc` keeps no block.
#[test]
fn a_link_refused_with_no_block_back_ends_the_value() {
    AnyBlock::<Memfd>::scenario(
        r"
        sut: { len: 4096 }
        steps:
          - place
          - populate
          - reach
          - prime_zeroed
          - link_as: ''
            expect_error: { Alloc: { Os: { call: linkat, errno: 2 } } }
        expect: { state: Gone, by: link_as }
        ",
    )
    .run();
}

/// After a refusal that may or may not hand the value back, a checkpoint no path reaches is a
/// load error naming both paths.
#[test]
fn a_checkpoint_neither_path_reaches_is_a_load_error() {
    let f = AnyBlock::<Memfd>::scenario(
        r"
        sut: { len: 4096 }
        steps:
          - place
          - populate
          - reach
          - prime_zeroed
          - link_as: x
            expect_error: Exists
          - expect: { state: Live, .. }
        ",
    )
    .try_run()
    .unwrap_err();
    expect(&f.to_string()).contains_substring(
        "at steps[5] (checkpoint): `state: Live`, but the script is in state Primed (reached by the refused steps[4] `link_as`, which hands the value back), or in state Gone: the refused steps[4] `link_as` took it (its `give_back` kept no value); the check can never pass",
    );
}

/// A kind without `Nameable` has no `link_as`: the verb is written where `K: Nameable` holds, so
/// a script naming it at `AnyBlock<Anon>` is told what the kind lacks.
#[test]
fn an_anon_block_has_no_link_as() {
    let f = AnyBlock::<Anon>::scenario("sut: { len: 4096 }\nsteps: [place, populate, reach, prime_zeroed, link_as: x]")
        .try_run()
        .unwrap_err();
    expect(&f.to_string()).contains_substring(
        "at steps[4] `link_as`: `link_as` is not a verb at this kind: it needs `K: Nameable` (its `where` clause), `LinkError<K>` to hand the value back as `Block<K, Primed>` (`GiveBack`) or to report (its refusal), which this kind does not meet",
    );
}

/// A concrete kind's own block (`impl Block<Device, Reachable>`) is found for that kind, and a
/// device's `unsafe fn quiesce` is unmarked, so no step (marked, it is a compile error: an
/// `unsafe fn` needs its caller's proof).
#[test]
#[cfg(feature = "device")]
fn a_device_block_primes_on_the_device_and_cannot_quiesce_from_a_script() {
    AnyBlock::<Device>::scenario(
        r"
        sut: { len: 2097152 }
        steps: [place, populate, reach, prime_on_device, publish]
        expect: { state: Live, kind: Device, .. }
        ",
    )
    .run();
    let f = AnyBlock::<Device>::scenario("sut: { len: 2097152 }\nsteps: [place, populate, reach, prime_on_device, quiesce]")
        .try_run()
        .unwrap_err();
    expect(&f.to_string()).contains_substring("unknown step `quiesce`");
    // `prime_zeroed` is every kind's; `prime` (a hook) is no verb, and a `Device` has no `as_slice`.
    let f = AnyBlock::<Device>::scenario("sut: { len: 2097152 }\nsteps: [place, populate, reach, prime_zeroed, as_slice]")
        .try_run()
        .unwrap_err();
    expect(&f.to_string()).contains_substring(
        "at steps[4] `as_slice`: unknown step `as_slice`; AnyBlock's steps: place, len, is_empty, pages_off_node, populate, reach, prime_on_device, prime_zeroed, publish, refresh, name, release",
    );
}

/// A `where K::Visibility: CpuVisible` block is found for a host kind: `as_slice` shows the bytes.
#[test]
fn a_where_bounded_block_is_found_for_a_host_kind() {
    AnyBlock::<Anon>::scenario(
        r#"
        sut: { len: 4096 }
        steps:
          - place
          - populate
          - reach
          - prime_zeroed
          - as_slice:
            out: [0, 0, 0, 0, 0, 0, 0, 0]
          - len:
            out: 4096
          - refresh
          - quiesce
          - release_into: spare
            out: { zeroed: true, len: 4096 }
        "#,
    )
    .run();
}

#[test]
fn an_attached_reader_refreshes_and_releases() {
    let reader = Block::<Anon, Mapped, Reader>::attach("spx-quotes", 8192).unwrap();
    AnyBlock::scenario(
        r"
        steps:
          - refresh
          - len:
            out: 8192
          - quiesce
          - release:
            out: { zeroed: false, len: 8192 }
        expect: { state: Gone, by: release }
        ",
    )
    .with_sut(reader)
    .run();
}

/// Generic methods (`address<T>`, a reader's `reach<R>`) and outputs with no `Report`
/// (`atomics`) are no verbs: a script that names one is told why.
#[test]
fn an_unmarked_method_is_no_step() {
    // `atomics` and `address` are unmarked: code calls them, and a script naming one is told the
    // steps there are.
    let sharer = Block::<Anon, Mapped, Sharer>::attach("spx-quotes", 4096).unwrap();
    let _ = sharer.atomics();
    let f = AnyBlock::scenario("steps: [atomics]").with_sut(sharer).try_run().unwrap_err();
    expect(&f.to_string()).contains_substring("unknown step `atomics`");
    let reader = Block::<Anon, Mapped, Reader>::attach("spx-quotes", 4096).unwrap();
    let f = AnyBlock::scenario("steps: [{ address: { start: 0, end: 64 } }]").with_sut(reader).try_run().unwrap_err();
    expect(&f.to_string()).contains_substring("unknown step `address`");
}

#[test]
fn a_verb_after_release_is_a_load_error() {
    let f = AnyBlock::<Anon>::scenario(
        r"
        sut: { len: 4096 }
        steps: [place, populate, reach, prime_zeroed, quiesce, release, quiesce]
        ",
    )
    .try_run()
    .unwrap_err();
    expect(&f.to_string()).contains_substring("at steps[6] `quiesce`: the value is gone: steps[5] `release` took it");
}

#[test]
fn a_skipped_stage_is_a_load_error_naming_where_the_verb_lives() {
    let f = AnyBlock::<Anon>::scenario(
        r"
        sut: { len: 4096 }
        steps: [place, reach]
        ",
    )
    .try_run()
    .unwrap_err();
    expect(&f.to_string()).contains_substring("at steps[1] `reach`: `reach` is not a verb of state Placed (reached by steps[0] `place`); it is a verb of Populated");
}

#[test]
fn expect_error_on_a_stage_that_cannot_be_refused_is_a_load_error() {
    let f = AnyBlock::<Anon>::scenario(
        r"
        sut: { len: 4096 }
        steps:
          - place
          - populate
          - reach
          - prime_zeroed
          - publish:
            expect_error: Exists
        ",
    )
    .try_run()
    .unwrap_err();
    expect(&f.to_string()).contains_substring("at steps[4] `publish`: `expect_error:` on a verb that cannot be refused (`publish` of state Primed returns no `Result`)");
}

#[test]
fn a_refusal_the_script_did_not_expect_stops_the_run_in_the_state_it_left() {
    let f = AnyBlock::<Anon>::scenario(
        r"
        sut: { len: 4096, fail_at: Reach }
        steps: [place, populate, reach, prime_zeroed]
        ",
    )
    .try_run()
    .unwrap_err();
    expect(&f.to_string()).contains_substring("at steps[3] `prime_zeroed`: `prime_zeroed` is not a verb of state Populated, where the run left the value");
}
