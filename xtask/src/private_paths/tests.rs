use std::path::PathBuf;

use super::{
    citations,
    matchers::{NOTES, Private, climbs_out, private},
    tracked::{Content, Tracked},
};

fn file(path: &str, text: &str) -> Tracked {
    Tracked {
        path: PathBuf::from(path),
        content: Content::Bytes(text.as_bytes().to_vec()),
        staged: false,
    }
}

fn link(path: &str, target: String) -> Tracked {
    Tracked {
        path: PathBuf::from(path),
        content: Content::Link(target),
        staged: false,
    }
}

#[test]
fn a_citation_is_caught_in_any_file_and_the_ignore_rule_passes_only_in_gitignore() {
    let rule = format!("/{NOTES}/\n");
    let cited = format!("see {NOTES}/fold/map.md\n");
    let files = [
        file(".gitignore", &rule),
        file("docs/README.md", &cited),
        file("ignore.md", &rule),
        file("README.md", "the design notes are private\n"),
    ];
    let found = citations(&files);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].starts_with("docs/README.md:1: "), "{found:?}");
    assert!(found[1].starts_with("ignore.md:1: "), "{found:?}");
}

#[test]
fn a_tracked_path_under_the_notes_and_a_symlink_out_are_caught() {
    let found = citations(&[file(&format!("{NOTES}/a.md"), "nothing\n"), link("x", format!("{}home/u/y", '/'))]);
    assert_eq!(found.len(), 2, "{found:?}");
}

#[test]
fn a_relative_symlink_is_caught_only_where_it_climbs_out() {
    let up = "..";
    let found = citations(&[link("a/b/out", format!("{up}/{up}/{up}/srv/x")), link("a/b/in", format!("{up}/{up}/docs/x"))]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("a/b/out: is a symlink that climbs out of the repository"), "{found:?}");
    assert!(climbs_out(std::path::Path::new("x"), &format!("{up}/y")));
    assert!(!climbs_out(std::path::Path::new("x/y"), &format!("./{up}/z")));
}

#[test]
fn a_copy_only_the_index_holds_says_so_and_a_repeat_is_said_once() {
    let cited = format!("see {NOTES}/fold/map.md\n");
    let mut staged = file("a.md", &cited);
    staged.staged = true;
    let found = citations(&[staged, file("b.md", &cited), file("b.md", &cited)]);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].contains(" (as staged in the index), "), "{found:?}");
}

#[test]
fn a_home_path_is_caught_where_it_starts_a_path_and_names_something() {
    let t = '~';
    let s = '/';
    let d = '$';
    let caught = [
        (format!("{t}/projects/rust/x"), Private::Home),
        (format!("({s}home/u/src)"), Private::Home),
        (format!("{t}/…/projects/rust/x"), Private::Home),
        (format!("{t}u/projects"), Private::Home),
        (format!("{d}HOME{s}projects/x"), Private::Home),
        (format!("{d}{{HOME}}{s}projects/x"), Private::Home),
        (format!("cd \"{d}HOME\"{s}projects/x"), Private::Home),
        (format!("{d}{{HOME:-/root}}{s}projects/x"), Private::Home),
        (format!("'{d}{{HOME}}'{s}projects/x"), Private::Home),
        (format!("{s}home/{d}USER/projects"), Private::Home),
        (format!("file://{s}home/u/x"), Private::Home),
        (format!("{s}home{s}/u/x"), Private::Home),
        (format!("\"\\{s}home\\{s}u\\{s}x\""), Private::Home),
        (format!("%7E{s}projects/x"), Private::Home),
        (format!("%2F{}%2Fu%2Fx", "home"), Private::Home),
        (format!("the `{NOTES}` folder"), Private::Notes),
        (format!("Path::new(\"{NOTES}\").join(\"w\")"), Private::Notes),
        (format!("see %2E{}%2Fworld", &NOTES[1..]), Private::Notes),
        (format!("see docs{s}{}/00-context.md", "spec"), Private::Design),
        (format!("docs{s}{s}{}", "spec"), Private::Design),
        ("the order is fixed (\u{a7}4.1)".to_owned(), Private::Design),
        (format!("device: roce{}", "p1s0f0"), Private::Device),
        (format!("sparse+http:{s}{s}registry:8000/api/v1/crates/"), Private::Host),
        (format!("see https:{s}{s}wiki"), Private::Host),
    ];
    for (line, want) in caught {
        assert_eq!(private(&line), Some(want), "{line}");
    }
    for line in [
        "awk '$3~/[tT]/{print}'",
        "expands `~/…` under the home directory",
        "strip_prefix(\"~/\")",
        "/srv/home/u is not a home directory's",
        "about ~50 ms per op/s",
        "my.notes.txt and notes/ are not the folder",
        "$HOME alone names no path",
        "$HOMEDIR/x is another variable",
        "https://example.org/a//b at 100%",
        "http://localhost:8080/ and http://127.0.0.1/",
        "split at http:// first",
        "a 50%7Eish share",
        "the specification's own arithmetic",
        "a roceport",
    ] {
        assert_eq!(private(line), None, "{line}");
    }
}
