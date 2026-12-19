//! The lane's pure pieces: cfg answers, the walk's paths, exclusion matching, the scans.

use std::{env, fs, path::Path, process};

use super::{
    cfg::{Answer, Target},
    data::Sources,
    deny, features, nm, pin_problems, pins_against, scan,
    walk::{Kind, Tree},
};
use crate::error::Error;

#[test]
fn cfg_answers_for_the_target() {
    let t = Target { set: vec!["linux_raw".into()] };
    let eval = |s: &str| t.eval(s.parse().expect("a predicate"));
    assert_eq!(eval("target_os = \"linux\""), Answer::True);
    assert_eq!(eval("windows"), Answer::False);
    assert_eq!(eval("all(unix, not(target_env = \"musl\"))"), Answer::True);
    assert_eq!(eval("any(target_os = \"macos\", linux_raw)"), Answer::True);
    assert_eq!(eval("feature = \"fs\""), Answer::Maybe);
    assert_eq!(eval("not(test)"), Answer::True);
}

#[test]
fn the_walk_names_each_export_by_its_shortest_public_path() {
    let dir = env::temp_dir().join(format!("world-lint-walk-{}", process::id()));
    let src = dir.join("src");
    fs::create_dir_all(src.join("inner")).expect("a scratch folder");
    fs::write(
        src.join("lib.rs"),
        "mod inner;\npub use inner::*;\npub mod fs { pub fn open() {} pub struct File; impl File { pub fn sync(&self) {} fn private(&self) {} } }\n#[cfg(windows)] pub fn win() {}\nunsafe extern \"C\" { pub fn getpid() -> i32; }\n",
    )
    .expect("write");
    fs::write(src.join("inner/mod.rs"), "pub fn helper() {}\npub(crate) fn hidden() {}\npub trait Ext { fn ext(&self); }\n").expect("write");
    let tree = Tree::walk_crate(&src.join("lib.rs"), Target::default()).expect("walks");
    let got: Vec<(String, Kind)> = tree.exports("k").into_iter().map(|e| (e.path, e.kind)).collect();
    fs::remove_dir_all(&dir).ok();
    let paths: Vec<&str> = got.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(paths, ["k::Ext::ext", "k::fs::File::sync", "k::fs::open", "k::getpid", "k::helper"], "{got:?}");
    assert!(got.contains(&("k::getpid".to_owned(), Kind::Extern)));
}

#[test]
fn an_exclusion_covers_its_path_or_its_type_methods_and_names_what_is_stale() {
    let sources: Sources = serde_yaml_ng::from_str("target: t\ncrates: []\nstd: { modules: [] }\ndefault_reason: r\nreasons: [{ prefix: \"std::fs::\", reason: files }]\n").expect("sources");
    let u = deny::Universe {
        candidates: ["std::fs::Metadata::len", "std::fs::read", "std::fs::Metadata2::x"]
            .iter()
            .map(|p| deny::Candidate {
                path: (*p).to_owned(),
                kind: Kind::Method,
                allow_invalid: false,
            })
            .collect(),
        inputs: Vec::new(),
    };
    let ex = vec![super::data::Exclusion {
        reason: "values".into(),
        items: vec!["std::fs::Metadata::*".into(), "std::fs::gone".into()],
    }];
    let (entries, stale) = deny::apply(&u, &ex, &sources);
    let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["std::fs::Metadata2::x", "std::fs::read"]);
    assert_eq!(entries[1].reason, "files");
    assert_eq!(stale, ["std::fs::gone"]);
}

#[test]
fn the_rendered_list_reads_back_and_diffs() {
    let entries = vec![deny::Entry {
        path: "libc::open".into(),
        reason: "a \"door\"".into(),
        allow_invalid: false,
    }];
    let text = deny::render(&entries, &["libc 0.2".into()], "x86_64-unknown-linux-gnu");
    assert_eq!(deny::listed_paths(&text).into_iter().collect::<Vec<_>>(), ["libc::open"]);
    assert!(deny::diff(&text, &text).is_empty());
    assert_eq!(deny::diff(&text, &text.replace("libc::open", "libc::openat")).len(), 2);
}

#[test]
fn the_scan_finds_extern_libc_symbols_and_asm_system_calls() {
    let rules = scan::Rules {
        libc_symbols: ["open".to_owned(), "syscall".to_owned()].into(),
        provider_module: None,
    };
    let found = |text: &str, module: &[&str]| scan::scan_text(Path::new("t.rs"), text, &module.iter().map(|m| (*m).to_owned()).collect::<Vec<_>>(), &rules).expect("parses");
    assert_eq!(found("unsafe extern \"C\" { #[link_name = \"syscall\"] fn raw(n: i64) -> i64; }", &["ffi"]).len(), 1);
    assert!(found("unsafe extern \"C\" { fn price(x: f64) -> f64; }", &["ffi"]).is_empty());
    assert_eq!(found("fn f() { unsafe { std::arch::asm!(\"int 0x80\") } }", &[]).len(), 1);
    assert!(found("fn f() { unsafe { std::arch::asm!(\"pause\") } }", &[]).is_empty());
}

/// A generator input walking `libc` at version `0.2.1`.
fn pinned_libc() -> Sources {
    serde_yaml_ng::from_str("target: x86_64-unknown-linux-gnu\ncrates: [{ name: libc, version: 0.2.1 }]\nstd: { modules: [] }\nreasons: []\ndefault_reason: none\n")
        .expect("a well-formed generator input")
}

#[test]
fn the_pin_check_fails_closed_when_cargo_lock_cannot_be_read() {
    let root = env::temp_dir().join(format!("world-lint-no-lock-{}", process::id()));
    fs::create_dir_all(&root).expect("a scratch folder");
    let found = pin_problems(&root, &pinned_libc());
    let _ = fs::remove_dir_all(&root);
    assert!(matches!(found, Err(Error::Io { .. })), "an unreadable Cargo.lock must fail the lane: {found:?}");
}

#[test]
fn a_pin_cargo_lock_does_not_resolve_is_a_problem() {
    let lock = |v: &str| format!("[[package]]\nname = \"libc\"\nversion = \"{v}\"\n");
    assert!(pins_against(&lock("0.2.1"), &pinned_libc()).is_empty());
    let found = pins_against(&lock("0.2.2"), &pinned_libc());
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("Cargo.lock resolves libc 0.2.2, sources.yaml pins 0.2.1"), "{}", found[0]);
}

/// `cargo tree -e normal,features -i tokio --prefix depth -f '{p}'` of a SUT on tokio's `rt`
/// whose adapter crate turns on `net` and `time`.
const VIA_ADAPTER: &str = "\
0tokio v1.54.1
1tokio feature \"libc\"
2tokio feature \"net\"
3cleantest-plant-tokio v0.0.0 (/w/adapter)
4cleantest-plant-tokio feature \"default\"
5sut v0.0.0 (/w/sut)
6sut feature \"default\" (command-line)
1tokio feature \"net\" (*)
1tokio feature \"rt\"
2sut v0.0.0 (/w/sut) (*)
1tokio feature \"time\"
2cleantest-plant-tokio v0.0.0 (/w/adapter) (*)
";

#[test]
fn a_kernel_feature_passes_only_through_an_adapter_crate() {
    let kernel: Vec<String> = ["net", "time", "fs"].map(String::from).to_vec();
    assert!(features::reaches(VIA_ADAPTER, "tokio", &kernel, &["cleantest-plant-tokio".to_owned()]).is_empty());
    let refused = features::reaches(VIA_ADAPTER, "tokio", &kernel, &[]);
    let got: Vec<(&str, &str)> = refused.iter().map(|r| (r.feature.as_str(), r.via.as_str())).collect();
    assert_eq!(
        got,
        [
            ("net", "sut -> cleantest-plant-tokio -> tokio feature \"net\""),
            ("time", "sut -> cleantest-plant-tokio -> tokio feature \"time\"")
        ]
    );
}

#[test]
fn the_nm_proof_finds_an_entry_point_under_either_mangling() {
    let symbols = "\
00000000000384f0 T tokio::time::sleep::sleep
0000000000026580 t core::ptr::drop_glue::<<tokio::net::tcp::stream::TcpStream>::connect<&str>::{closure#0}>
0000000000026830 t core::ptr::drop_glue::<tokio::time::sleep::Sleep>
";
    let entries: Vec<String> = ["tokio::time::sleep::sleep", "tokio::net::tcp::stream::TcpStream::connect", "tokio::time::interval::interval"]
        .map(String::from)
        .to_vec();
    let hits = nm::hits(symbols, &entries);
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert!(hits[0].starts_with("`tokio::net::tcp::stream::TcpStream::connect`"));
    assert!(nm::hits("0000000000001000 T tokio::runtime::builder::Builder::build\n", &entries).is_empty());
}

#[test]
fn the_run_process_calls_are_found_by_path_and_held_to_the_list() {
    use std::{collections::BTreeMap, path::PathBuf};

    use super::run_calls::{RunCalls, calls_in, compare};

    let source = "use crate::kernel;\n// libc::fork() in a comment is not a call\nfn arm() { unsafe { libc::prctl(1, 2) }; crate::kernel::futex_wake(&w, 1); let c = libc::c_int::MAX; my_libc::open(); }\nfn ids() { sys::reap(p); unsafe { core::arch::asm!(\"syscall\") } }\n#[cfg(test)]\nmod tests { fn t() { libc::getpid(); } }\n";
    let found: Vec<String> = calls_in(source).into_iter().collect();
    assert_eq!(found, ["asm!", "kernel::futex_wake", "libc::prctl", "sys::reap"]);

    let made = BTreeMap::from([(PathBuf::from("trap.rs"), calls_in(source))]);
    let listed = |calls: &[&str]| {
        vec![RunCalls {
            file: PathBuf::from("trap.rs"),
            calls: calls.iter().map(|c| String::from(*c)).collect(),
            why: String::from("the trap's own calls"),
        }]
    };
    let dir = Path::new("run");
    assert!(compare(&made, &listed(&["asm!", "kernel::futex_wake", "libc::prctl", "sys::reap"]), dir).is_empty());
    let unlisted = compare(&made, &listed(&["asm!", "kernel::futex_wake", "libc::prctl"]), dir);
    assert!(unlisted.len() == 1 && unlisted[0].contains("calls `sys::reap`"), "{unlisted:?}");
    let stale = compare(&made, &listed(&["asm!", "kernel::futex_wake", "libc::prctl", "sys::reap", "libc::kill"]), dir);
    assert!(stale.len() == 1 && stale[0].contains("no longer calls"), "{stale:?}");
}
