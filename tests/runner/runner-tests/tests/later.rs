//! Every spelling that cleantest keeps and does not read is refused, never ignored: each such key
//! and step at load, a generated clock advance at load, and each such environment variable at a
//! run. A refusal says what to do instead, and promises nothing. The lists are read from the runner's source (`keys.rs`), so a spelling
//! added there is tested by construction.
#![cfg(not(miri))]

use std::{env, fs, path::Path, process};

use cleantest::{Report, Scenario, SutExt, sut, verb};
use regex::Regex;
use serde::Deserialize;

use crate::support::load_error;

/// The runner's source of its lists of later keys.
const KEYS: &str = "cleantest/src/scenario/keys.rs";
/// Where the world's declaration and the later variables live.
const DECL: &str = "cleantest-sim/src/decl.rs";

/// A source file of a shipping crate, by its path under `crates/`.
fn source(path: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../crates").join(path);
    fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// The entries of `const NAME: &[..] = &[ .. ];` in `text`, each a string or a tuple of them, as
/// its strings.
fn const_list(text: &str, name: &str) -> Vec<Vec<String>> {
    let at = text.find(&format!("const {name}:")).unwrap_or_else(|| panic!("`const {name}` in the runner"));
    let body = &text[at..];
    let open = Regex::new(r"=\s*&\[").expect("a list's start").find(body).expect("a list");
    let body = &body[open.end()..];
    let body = &body[..body.find("];").expect("the list's end")];
    let entry = Regex::new(r#"\([^()]*\)|"[^"]*""#).expect("an entry");
    let lit = Regex::new(r#""([^"]*)""#).expect("a string");
    entry.find_iter(body).map(|e| lit.captures_iter(e.as_str()).map(|l| l[1].to_owned()).collect()).collect()
}

/// A type with one verb, to load scenarios against.
#[derive(Deserialize, Report, Default)]
struct Tally {
    n: u32,
}

#[sut]
impl Tally {
    /// Adds `k`.
    #[verb]
    pub fn add(&mut self, k: u32) {
        self.n += k;
    }
}

/// A refusal is true of the version that prints it: it names no other.
fn promises_nothing(msg: &str) {
    for word in ["(later)", "later version", "planned", "not yet", "future"] {
        assert!(!msg.contains(word), "`{word}` in: {msg}");
    }
}

/// No message of the shipped crates promises a version, wherever it is written.
#[test]
fn no_string_of_the_source_promises_a_later_version() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../crates");
    let mut dirs = vec![root];
    let mut found = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).expect("a source directory").map(|e| e.expect("an entry").path()) {
            if entry.is_dir() {
                dirs.push(entry);
            } else if entry.extension().is_some_and(|e| e == "rs") {
                let text = fs::read_to_string(&entry).expect("a source file");
                let promises = |l: &&str| l.contains("(later)") || l.contains("later version");
                found.extend(text.lines().filter(promises).map(|l| format!("{}: {}", entry.display(), l.trim())));
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn every_later_key_is_refused_at_load() {
    let keys: Vec<String> = const_list(&source(KEYS), "LATER_KEYS").into_iter().map(|mut e| e.swap_remove(0)).collect();
    assert!(keys.len() >= 9, "{keys:?}");
    for k in &keys {
        let yaml = format!("sut: {{ n: 0 }}\nsteps: [ {{ add: 1 }} ]\nexpect: {{ n: 1 }}\n{k}: 1\n");
        let msg = load_error(|| Tally::scenario(&yaml).try_run().err().map(|f| f.to_string()));
        assert!(msg.contains(&format!("`{k}:`")), "`{k}:`: {msg}");
        assert!(msg.contains(&format!("`{k}:` is not a key of a scenario: ")), "`{k}:`: {msg}");
        promises_nothing(&msg);
    }
}

#[test]
fn every_later_step_and_generated_advance_is_refused_at_load() {
    for e in const_list(&source(KEYS), "LATER_STEPS") {
        let yaml = format!("sut: {{ n: 0 }}\nsteps: [ {{ add: 1 }}, {{ {}: x }} ]\nexpect: {{ n: 1 }}\n", e[0]);
        let msg = load_error(|| Tally::scenario(&yaml).try_run().err().map(|f| f.to_string()));
        assert!(msg.contains(&format!("`{}`", e[0])) && msg.contains("in code"), "`{}`: {msg}", e[0]);
        promises_nothing(&msg);
    }
    let yaml = "sut: { n: 0 }\nworld: { clock: { at: 0 } }\nsteps: [ { add: 1 }, { clock.advance: { $int: 1..10 } } ]\nexpect: { n: 1 }\n";
    let msg = load_error(|| Tally::scenario(yaml).try_run().err().map(|f| f.to_string()));
    assert!(msg.contains("write the duration (`250ms`)"), "{msg}");
    promises_nothing(&msg);
}

/// Each later environment variable, set, refuses the run: the test runs itself again with the
/// variable set, and only the ignored body it names runs.
#[test]
fn every_later_environment_variable_is_refused_at_a_run() {
    let me = env::current_exe().expect("the test binary");
    let vars = const_list(&source(DECL), "LATER_ENV");
    assert!(vars.len() >= 3, "{vars:?}");
    for e in vars {
        // Refused in both modes: a run of steps as data, and a scenario in code.
        for body in ["later::a_run_under_the_environment", "later::a_scenario_in_code_under_the_environment"] {
            let out = process::Command::new(&me)
                .args(["--exact", body, "--ignored", "--nocapture", "--test-threads=1"])
                .env(&e[0], "1")
                .output()
                .expect("run the test binary");
            let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(text.contains("1 passed") || text.contains("1 failed"), "`{}`, {body} did not run:\n{text}", e[0]);
            assert!(!out.status.success(), "`{}` set, and {body} passed:\n{text}", e[0]);
            assert!(
                text.contains(&format!("`{}` is set", e[0])) && text.contains("cleantest does not read it: unset it"),
                "`{}`, {body}:\n{text}",
                e[0]
            );
        }
    }
}

#[test]
#[ignore = "run by every_later_environment_variable_is_refused_at_a_run, with a variable set"]
fn a_scenario_in_code_under_the_environment() {
    let s = Scenario::from_yaml("checks: { n: 1 }");
    s.check("n", &1);
}

#[test]
#[ignore = "run by every_later_environment_variable_is_refused_at_a_run, with a variable set"]
fn a_run_under_the_environment() {
    Tally::scenario("sut: { n: 0 }\nsteps: [ { add: 1 } ]\nexpect: { n: 1 }\n").run();
}
