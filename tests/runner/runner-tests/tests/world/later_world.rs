//! The world's later doors are refused, never ignored: each key under `world:` of a later part at
//! load, and each later environment variable when a world is built in code. The lists are read
//! from the runner's and the traits crate's source, so a spelling added there is tested by construction. The runner's
//! own refusals (later keys, steps and variables at a run) are tested in
//! `tests/runner/runner-tests/tests/later.rs`.
#![cfg(not(miri))]

use std::{env, fs, path::Path, process};

use cleantest::{Report, SimWorld, SutExt, sut, verb};
use regex::Regex;
use serde::Deserialize;

use crate::support::load_error;

/// Returns a source file of this workspace, by its path under `crates/`.
///
/// # Panics
///
/// When the file cannot be read.
fn source(path: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../crates").join(path);
    fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// The entries of `const NAME: &[..] = &[ .. ];` in `text`, each a string or a tuple of them, as
/// its strings.
fn const_list(text: &str, name: &str) -> Vec<Vec<String>> {
    let at = text.find(&format!("const {name}:")).unwrap_or_else(|| panic!("`const {name}` in the source"));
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
#[report(crate = ::cleantest)]
struct Tally {
    n: u32,
}

#[sut(crate = ::cleantest)]
impl Tally {
    #[verb]
    pub fn add(&mut self, k: u32) {
        self.n += k;
    }
}

/// Each key under `world:` of a later part is refused at load, naming
/// the part.
#[test]
fn every_later_world_key_is_refused_at_load() {
    let keys = const_list(&source("cleantest/src/scenario/keys.rs"), "LATER_WORLD_KEYS");
    assert!(keys.len() >= 6, "{keys:?}");
    for e in &keys {
        let yaml = format!("sut: {{ n: 0 }}\nworld: {{ {}: {{}} }}\nsteps: [ {{ add: 1 }} ]\nexpect: {{ n: 1 }}\n", e[0]);
        let msg = load_error(|| Tally::scenario(&yaml).try_run().err().map(|f| f.to_string()));
        assert!(msg.contains(&format!("`world.{}:` is not a key of the world: {}", e[0], e[1])), "{msg}");
    }
}

/// Each later environment variable, set, refuses to build a world in code: the test runs itself
/// again with the variable set, and only `a_world_in_code_under_the_environment` (ignored
/// otherwise) runs.
#[test]
fn every_later_environment_variable_refuses_a_world_in_code() {
    let me = env::current_exe().expect("the test binary");
    for e in const_list(&source("cleantest-sim/src/decl.rs"), "LATER_ENV") {
        let body = "world::later_world::a_world_in_code_under_the_environment";
        let out = process::Command::new(&me)
            .args(["--exact", body, "--ignored", "--nocapture"])
            .env(&e[0], "1")
            .output()
            .expect("run the test binary");
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(!out.status.success(), "`{}` set, and {body} passed:\n{text}", e[0]);
        assert!(
            text.contains(&format!("`{}` is set", e[0])) && text.contains("cleantest does not read it: unset it"),
            "`{}`, {body}:\n{text}",
            e[0]
        );
    }
}

#[test]
#[ignore = "run by every_later_environment_variable_refuses_a_world_in_code, with a variable set"]
fn a_world_in_code_under_the_environment() {
    let w = SimWorld::new();
    drop(w);
}
