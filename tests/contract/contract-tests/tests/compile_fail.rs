//! The macros' misuse cases: each fixture under `compile_fail/` fails to build with the error its
//! `.stderr` holds, and each line marked `//~ text` has an error pointing at it that says `text`.

use std::{collections::BTreeMap, fs, path::Path};

use worldports::{NoOs, Os};

#[test]
fn each_misuse_fails_with_its_recorded_error() {
    trybuild::TestCases::new().compile_fail("tests/compile_fail/*.rs");
}

/// A part is reached through `w.os()`, never as `&dyn Os`: `Os` requires `Sized`, or this would not
/// compile. A trait that requires it has no trait object.
#[test]
fn every_system_call_part_is_sized() {
    const fn sized<T>() {}
    #[expect(clippy::needless_maybe_sized, reason = "that `Os` makes it needless is what the test shows")]
    const fn part<P: Os + ?Sized>() {
        sized::<P>();
    }
    part::<NoOs>();
}

#[test]
fn each_marked_line_has_an_error_that_says_its_mark() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/compile_fail");
    let mut missed = Vec::new();
    let mut marks = 0;
    for entry in fs::read_dir(&dir).expect("the fixtures") {
        let path = entry.expect("an entry").path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).expect("a UTF-8 name").to_owned();
        let source = fs::read_to_string(&path).expect("the fixture");
        let stderr = fs::read_to_string(path.with_extension("stderr")).unwrap_or_default();
        let said = errors_by_line(&stderr, &name);
        for (i, line) in source.lines().enumerate() {
            let Some((_, want)) = line.split_once("//~ ") else { continue };
            marks += 1;
            let want = want.trim();
            if !said.get(&(i + 1)).is_some_and(|es| es.iter().any(|e| e.contains(want))) {
                missed.push(format!("{name}:{}: no error says `{want}`", i + 1));
            }
        }
    }
    assert!(marks > 0, "no marked line in {}", dir.display());
    assert!(missed.is_empty(), "{}", missed.join("\n"));
}

/// Each error's words (its message, labels and notes, never the quoted source), by the lines of
/// `file` it points at: its `-->` and each quoted line a label underlines.
fn errors_by_line(stderr: &str, file: &str) -> BTreeMap<usize, Vec<String>> {
    let mut by_line: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let lines: Vec<&str> = stderr.lines().collect();
    let starts: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| l.starts_with("error")).map(|(i, _)| i).collect();
    for (n, &s) in starts.iter().enumerate() {
        let block = &lines[s..starts.get(n + 1).copied().unwrap_or(lines.len())];
        let mut touched = Vec::new();
        let mut in_file = false;
        for (j, l) in block.iter().enumerate() {
            let t = l.trim_start();
            if let Some(at) = t.strip_prefix("--> ").or_else(|| t.strip_prefix("::: ")) {
                in_file = at.contains(file);
                if in_file && let Some(line) = at.split(':').nth(1).and_then(|n| n.parse().ok()) {
                    touched.push(line);
                }
            } else if in_file
                && let Some((num, _)) = t.split_once(" |")
                && let Ok(line) = num.trim().parse::<usize>()
                && block.get(j + 1).is_some_and(|next| underlines(next))
            {
                touched.push(line);
            }
        }
        let words: Vec<&str> = block.iter().copied().filter(|l| !quotes_source(l)).collect();
        let words = words.join("\n");
        for line in touched {
            by_line.entry(line).or_default().push(words.clone());
        }
    }
    by_line
}

/// A quoted source line: `12 |     code`.
fn quotes_source(l: &str) -> bool {
    l.trim_start()
        .split_once(" |")
        .is_some_and(|(n, _)| !n.trim().is_empty() && n.trim().chars().all(|c| c.is_ascii_digit()))
}

/// A label's underline: `   |     ^^^^ text` or `---`.
fn underlines(l: &str) -> bool {
    l.trim_start().strip_prefix('|').is_some_and(|rest| rest.trim_start().starts_with(['^', '-']))
}
