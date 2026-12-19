//! The lane's own checks.

use std::path::Path;

use super::{
    Program, measure,
    vocabulary::{defined, listed},
};

#[test]
fn a_program_is_a_block_or_a_file_never_both() {
    let text = |source: &str| {
        let row = format!("{{ name: a, lines: 1, terms: 1, names: [expect], {source} }}");
        let program: Program = serde_yaml_ng::from_str(&row).expect("a program");
        program.text(Path::new("/nowhere")).ok().flatten()
    };
    assert_eq!(text("block: x").as_deref(), Some("x"));
    assert_eq!(text("block: x, file: y.rs"), None);
}

#[test]
fn a_planted_turbofish_ignored_argument_and_registration_are_counted() {
    let block = "use cleantest::prelude::*;\n\n#[test]\nfn t() {\n    let v = s.get::<u32>(\"x::<y>\");\n    table(|_ctx: u8, n: u8| n, \"[]\");\n    s.register(m);\n}\n";
    assert_eq!(measure::turbofish(block), 1);
    assert_eq!(measure::ignored(block), 1);
    assert_eq!(measure::registrations(block), 1);
    assert_eq!(measure::count(block), 7);
}

#[test]
fn a_term_is_listed_by_its_spelling() {
    let terms = ["Scenario::from_yaml", "types:", "build", "checks:", "check", ".eq"].map(str::to_owned).into();
    for t in ["from_yaml", "types:", "build", "check", "checks:", "eq"] {
        assert!(listed(&terms, t), "{t}");
    }
    assert!(!listed(&terms, "expect"));
    assert!(!listed(&terms, "types"));
}

#[test]
fn a_blocks_own_names_are_its_own() {
    let own = defined("#[repr(u8)]\nenum Right {\n    /// Call.\n    Call = 1,\n    Put,\n}\nstruct Quote { right: Right }\nfn t() {}\n");
    assert!(["Right", "Call", "Put", "Quote", "t"].iter().all(|n| own.contains(*n)), "{own:?}");
    assert!(!own.contains("right"));
}
