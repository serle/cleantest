//! The figures the pages quote from a file of the repository, each re-derived from it.

use std::{fs, path::Path};

use fancy_regex::{Captures, Regex, RegexBuilder};
use serde::Deserialize;

use super::{Page, Report};
use crate::{
    error::{Error, PatternError},
    files,
};

/// The figures' rows, under the workspace root.
const FIGURES: &str = "xtask/readme-sync/figures.yaml";
/// The number words a figure may be written as, from zero.
const WORDS: [&str; 11] = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];

/// A figure a page quotes, and where it comes from.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Figure {
    /// A pattern over a paragraph with its line breaks joined; its groups are the figures.
    quote: String,
    from: From,
}

/// A file and the pattern that gives the figures.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct From {
    /// Whether the figure is the number of lines `pattern` matches, not its groups.
    #[serde(default)]
    lines: bool,
    file: String,
    pattern: String,
}

/// Checks every row of [`FIGURES`] against `pages`.
pub(crate) fn check(root: &Path, pages: &[Page], report: &mut Report) -> Result<(), Error> {
    let rows: Vec<Figure> = files::yaml(&root.join(FIGURES))?;
    report.problems.extend(wrong(root, pages, &rows)?);
    report.checked.push(format!("{FIGURES}: {} figure(s)", rows.len()));
    Ok(())
}

/// Returns one problem per quote that differs from its file, and per row no page quotes.
pub(crate) fn wrong(root: &Path, pages: &[Page], rows: &[Figure]) -> Result<Vec<String>, Error> {
    let mut problems = vec![];
    for row in rows {
        let want = derived(root, &row.from)?;
        let quote = pattern(&row.quote)?;
        let mut quoted = 0;
        let paragraphs = pages.iter().flat_map(|page| page.text.split("\n\n").map(move |p| (&page.name, p.replace('\n', " "))));
        for (doc, paragraph) in paragraphs {
            for said in quote.captures_iter(paragraph.as_str()).filter_map(Result::ok) {
                quoted += 1;
                let said = groups(&said);
                if said != want {
                    problems.push(format!("{doc}: `{}` says {said:?}, and {} gives {want:?} ({FIGURES})", row.quote, row.from.file));
                }
            }
        }
        if quoted == 0 {
            problems.push(format!("no page matches `{}`, a row of {FIGURES}", row.quote));
        }
    }
    Ok(problems)
}

/// The figures `from` gives.
fn derived(root: &Path, from: &From) -> Result<Vec<String>, Error> {
    let path = root.join(&from.file);
    let text = fs::read_to_string(&path).map_err(Error::io(&path))?;
    let pattern = pattern(&from.pattern)?;
    if from.lines {
        return Ok(vec![text.lines().filter(|l| pattern.is_match(l).unwrap_or(false)).count().to_string()]);
    }
    Ok(pattern.captures(text.as_str()).ok().flatten().map(|c| groups(&c)).unwrap_or_default())
}

/// Each group of `c`, a number word as its digits.
fn groups(c: &Captures<'_, str>) -> Vec<String> {
    let digits = |g: &str| WORDS.iter().position(|w| *w == g).map_or_else(|| g.to_owned(), |n| n.to_string());
    c.iter().skip(1).flatten().map(|g| digits(g.as_str())).collect()
}

/// Compiles a row's pattern.
fn pattern(text: &str) -> Result<Regex, Error> {
    RegexBuilder::new(text).build().map_err(|source| {
        Error::Pattern(PatternError {
            pattern: text.to_owned(),
            source: Box::new(source),
        })
    })
}
