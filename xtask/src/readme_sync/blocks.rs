//! A page's blocks: each `<!-- file: … -->` block is its file, each output block is what the file
//! it names holds, a `<!-- diagram -->` block fits the page, and every fence is one of four, at
//! column 0.

use std::{fs, path::PathBuf};

use super::{
    Page, Report,
    home::{Homes, run_of_lines},
};

const INFO: [&str; 4] = ["rust", "yaml", "text", "toml"];
/// The widest line a diagram may have.
const COLUMNS: usize = 100;

/// Walks the blocks of `page`, recording each problem and each path a block shows.
pub(crate) fn check(page: &Page, homes: &Homes, report: &mut Report) {
    let doc = &page.name;
    let lines: Vec<&str> = page.text.split_inclusive('\n').collect();
    let mut i = 0;
    let mut comment: Option<&str> = None;
    while i < lines.len() {
        let line = lines[i].trim_end_matches('\n');
        let n = i + 1;
        if line.trim_start().starts_with("```") && !line.starts_with("```") {
            report.problem(format!("{doc}:{n}: an indented fence; fences start at column 0"));
        }
        if let Some(c) = line.strip_prefix("<!-- ").and_then(|c| c.strip_suffix(" -->")) {
            comment = Some(c);
            i += 1;
            continue;
        }
        let Some(info) = line.strip_prefix("```") else {
            if !line.trim().is_empty() {
                comment = None;
            }
            i += 1;
            continue;
        };
        if !INFO.contains(&info) {
            report.problem(format!("{doc}:{n}: fence info string {info:?}; it must be exactly one of {INFO:?}"));
        }
        let start = i + 1;
        let mut end = start;
        while end < lines.len() && lines[end].trim_end_matches('\n') != "```" {
            end += 1;
        }
        let body: String = lines[start..end.min(lines.len())].concat();
        match comment.and_then(|c| c.strip_prefix("file: ")) {
            Some(cited) => file_block(doc, n, cited, &body, homes, report),
            None if info == "text" && comment == Some("diagram") => diagram(doc, n, &body, report),
            None if info != "text" => report.problem(format!("{doc}:{n}: a {info} block without `<!-- file: path -->`")),
            None => output_block(doc, n, comment.unwrap_or(""), &body, homes, report),
        }
        comment = None;
        i = end + 1;
    }
}

/// A diagram is drawn for the page, and its lines fit [`COLUMNS`].
fn diagram(doc: &str, n: usize, body: &str, report: &mut Report) {
    for (i, line) in body.lines().enumerate() {
        let wide = line.chars().count();
        if wide > COLUMNS {
            report.problem(format!("{doc}:{}: a diagram's line of {wide} columns, over {COLUMNS}", n + 1 + i));
        }
    }
}

/// `file: path` is the whole file, byte for byte; `file: path lines a-b` is those lines of it.
fn file_block(doc: &str, n: usize, cited: &str, body: &str, homes: &Homes, report: &mut Report) {
    let (path, range) = match cited.split_once(" lines ") {
        Some((p, r)) => (p, r.split_once('-').and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)))),
        None => (cited, None),
    };
    report.shown.push(path.to_owned());
    let Some(file) = homes.resolve(path).and_then(|p| fs::read_to_string(p).ok()) else {
        report.problem(format!("{doc}:{n}: {path}: no such file"));
        return;
    };
    if let Some((a, b)) = range {
        let lines: String = file.split_inclusive('\n').skip(a.saturating_sub(1)).take((b + 1).saturating_sub(a)).collect();
        if lines == body {
            report.checked(format!("{path} lines {a}-{b}"));
        } else {
            let at = run_of_lines(&file, body).map_or_else(|| "nowhere in it".to_owned(), |l| format!("at its line {l}"));
            report.problem(format!("{doc}:{n}: the block differs from {path} lines {a}-{b}; it is {at}"));
        }
    } else if file == body {
        report.checked(path.to_owned());
    } else {
        let line = file.lines().zip(body.lines()).position(|(x, y)| x != y).unwrap_or(file.lines().count().min(body.lines().count())) + 1;
        report.problem(format!("{doc}:{n}: the block differs from {path} at its line {line}"));
    }
}

/// An output names the file that holds it: a golden's capture is the block byte for byte; a run's
/// capture holds the block's lines in order, its timings normalised; a test that asserts the output
/// holds each of its lines.
fn output_block(doc: &str, n: usize, comment: &str, body: &str, homes: &Homes, report: &mut Report) {
    if !comment.starts_with("output: ") {
        report.problem(format!("{doc}:{n}: a text block without `<!-- output: how it was produced -->` or `<!-- diagram -->`"));
        return;
    }
    let held: Vec<(&str, PathBuf)> = comment.split('`').skip(1).step_by(2).filter_map(|p| homes.resolve(p).filter(|f| f.is_file()).map(|f| (p, f))).collect();
    if held.is_empty() {
        report.problem(format!("{doc}:{n}: the output comment names no held file: {comment}"));
    }
    for (path, found) in held {
        let file = fs::read_to_string(found).unwrap_or_default();
        let ok = if path.contains("tests/goldens/") {
            file == body
        } else if path.ends_with(".txt") {
            in_order(body, &file)
        } else {
            body.lines().filter(|l| !l.trim().is_empty()).all(|l| file.contains(l.trim()))
        };
        if !ok {
            report.problem(format!("{doc}:{n}: the output block is not what {path} holds"));
        }
    }
}

/// A run's timing, `[   0.003s]`, read as any timing.
fn untimed(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(at) = rest.find('[') {
        let (head, tail) = rest.split_at(at);
        out.push_str(head);
        match tail.find("s]") {
            Some(end) if tail[1..end].trim().parse::<f64>().is_ok() => {
                out.push_str("[T]");
                rest = &tail[end + 2..];
            }
            _ => {
                out.push('[');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out.trim_end().to_owned()
}

/// Checks that every non-empty line of the block is a line of the capture, in the capture's order.
pub(crate) fn in_order(block: &str, capture: &str) -> bool {
    let mut have = capture.lines().map(untimed);
    block.lines().filter(|l| !l.trim().is_empty()).all(|want| {
        let want = untimed(want);
        have.any(|h| h.trim() == want.trim())
    })
}
