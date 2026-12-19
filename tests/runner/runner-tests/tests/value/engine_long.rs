//! A long actual (a list or map past the report's width, or one holding lists or
//! maps) ends its line at `got:` and follows as an indented YAML block, one item per line.
use std::path::PathBuf;
// A plan's fallback steps: a list of maps holding lists, as a memory planner writes them.
use std::process::id;

use cleantest::{Report, Scenario, expect, m};

use crate::support::caught;

#[derive(Debug, Report)]
enum Got {
    Base,
    Never,
}
#[derive(Debug, Report)]
enum Asked {
    Now,
}
#[derive(Debug, Report)]
enum Peer {
    PeerShrink,
}
#[derive(Debug, Report)]
enum Step {
    Pages { asked: &'static str, got: Got },
    Lock { asked: Asked, got: Got },
    Backing { dir: PathBuf },
    Residency { added: Vec<Peer> },
}

/// A plan with real values: the dir is `Scratch::new(CARGO_TARGET_TMPDIR, "ci")`, that is
/// `…/target/tmp/store-ci-<pid>`, and the field is `asked`. Planted: a lock step that
/// locked (`got: Now`) expected among the plan's.
#[test]
fn a_list_of_nested_maps_is_written_as_a_block() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("store-ci-{}", id()));
    let steps = vec![
        Step::Pages { asked: "1g", got: Got::Base },
        Step::Lock { asked: Asked::Now, got: Got::Never },
        Step::Backing { dir },
        Step::Residency { added: vec![Peer::PeerShrink] },
    ];
    let r = caught(|| {
        let s = Scenario::from_yaml(
            r"
            checks:
              steps: { $all_of: [{ $contains: { Pages: { got: Base, .. } } }, { $contains: { Lock: { got: Now, .. } } }, { $contains: { Backing: { .. } } }, { $contains: { Residency: { added: { $contains: PeerShrink } } } }] }
            ",
        );
        s.check("steps", &steps);
    });
    let line = r.lines().find(|l| l.starts_with("  checks.steps:")).unwrap_or_default();
    assert!(line.ends_with(", got:"), "{r}");
    assert!(
        r.contains("\n      - { Pages: { asked: 1g, got: Base } }\n      - { Lock: { asked: Now, got: Never } }\n      - { Backing: { dir: "),
        "{r}"
    );
    assert!(r.contains(&format!("/tmp/store-ci-{} }} }}\n", id())), "{r}");
    assert!(r.contains(" } }\n      - { Residency: { added: [PeerShrink] } }\n"), "{r}");
    for l in r.lines().filter(|l| l.starts_with("      - ")) {
        assert!(l.len() < 200, "{l}");
    }
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn contains_superset_subset_and_len_print_the_items() {
    let fills: Vec<(u32, &str)> = (0..6).map(|i| (5000 + 5 * i, "SPXW 241220C05000000")).collect();
    let r = caught(|| {
        expect(&fills)
            .contains(m::eq((4990, "SPXW 241220C04990000")))
            .superset_of([(4990, "x")])
            .subset_of([(5000, "SPXW 241220C05000000")])
            .len(2);
    });
    assert!(
        r.contains("  fills: expected containing [4990, SPXW 241220C04990000], got:\n      - [5000, SPXW 241220C05000000]\n"),
        "{r}"
    );
    assert!(
        r.contains("  fills: expected a superset of [[4990, x]] (missing: [4990, x]), got:\n      - [5000, SPXW 241220C05000000]\n"),
        "{r}"
    );
    assert!(
        r.contains("  fills: expected a subset of [[5000, SPXW 241220C05000000]] (not in it: [5005, SPXW 241220C05000000], "),
        "{r}"
    );
    assert!(r.contains("  fills: expected length 2, got 6 items:\n      - [5000, SPXW 241220C05000000]\n"), "{r}");
    // A short flat list stays on its line.
    let r = caught(|| {
        expect(&vec![1, 2, 3]).len(2);
    });
    assert!(r.contains("  vec![1, 2, 3]: expected length 2, got 3 ([1, 2, 3])\n"), "{r}");
    // A long flat list goes to a block, past the width (100 columns, indent included).
    let strikes: Vec<u32> = (0..30).map(|i| 4000 + 50 * i).collect();
    let r = caught(|| {
        expect(&strikes).contains(9999);
    });
    assert!(r.contains("  strikes: expected containing 9999, got:\n      - 4000\n      - 4050\n"), "{r}");
}
