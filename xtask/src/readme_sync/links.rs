//! The pages' relative links: each leads to a file of the repository, and to a heading of it where
//! the link names one; the index links every page of the guide. A link to another site is not
//! followed.

use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
};

use super::{GUIDE, INDEX, Page, Report};

/// Checks every relative link of `pages`.
pub(crate) fn check(root: &Path, pages: &[Page], report: &mut Report) {
    let mut indexed = BTreeSet::new();
    let mut links = 0;
    for page in pages {
        let folder = Path::new(&page.name).parent().unwrap_or(Path::new(""));
        for (n, target) in targets(&page.text) {
            if target.contains("://") || target.starts_with("mailto:") {
                continue;
            }
            links += 1;
            let (file, heading) = target.split_once('#').map_or((target, None), |(f, h)| (f, Some(h)));
            let name = if file.is_empty() { PathBuf::from(&page.name) } else { normal(&folder.join(file)) };
            if page.name == INDEX {
                indexed.insert(name.clone());
            }
            if !root.join(&name).exists() {
                report.problem(format!("{}:{n}: the link `{target}` leads to {}, which does not exist", page.name, name.display()));
                continue;
            }
            let Some(heading) = heading else { continue };
            let text = pages.iter().find(|p| Path::new(&p.name) == name).map(|p| p.text.clone());
            let text = text.or_else(|| fs::read_to_string(root.join(&name)).ok()).unwrap_or_default();
            if !anchors(&text).contains(heading) {
                report.problem(format!("{}:{n}: the link `{target}` names a heading {} does not have", page.name, name.display()));
            }
        }
    }
    for page in pages.iter().filter(|p| p.name.starts_with(GUIDE)) {
        if !indexed.contains(Path::new(&page.name)) {
            report.problem(format!("{INDEX}: no link to {}", page.name));
        }
    }
    report.checked(format!("{links} relative link(s)"));
}

/// Returns the lines of `text` outside its fences, each with its number.
fn prose(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut fenced = false;
    text.lines().enumerate().filter_map(move |(i, line)| {
        if line.starts_with("```") {
            fenced = !fenced;
            return None;
        }
        (!fenced).then_some((i + 1, line))
    })
}

/// Returns the target of every `[text](target)` outside the fences and the code spans, with its line.
fn targets(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    for (n, line) in prose(text) {
        let mut rest = line;
        while let Some(at) = rest.find("](") {
            let after = &rest[at + 2..];
            let Some(end) = after.find(')') else { break };
            let in_code = line[..line.len() - rest.len() + at].matches('`').count() % 2 == 1;
            let target = &after[..end];
            if !target.contains(' ') && !in_code {
                out.push((n, target));
            }
            rest = &after[end + 1..];
        }
    }
    out
}

/// Returns the anchors a reader of `text` can be sent to: each heading's, as GitHub writes it.
fn anchors(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (_, line) in prose(text) {
        let title = line.trim_start_matches('#');
        if title.len() == line.len() || !title.starts_with(' ') {
            continue;
        }
        let kept = title.trim().to_lowercase();
        let slug: String = kept
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
            .map(|c| if c == ' ' { '-' } else { c })
            .collect();
        let mut name = slug.clone();
        let mut again = 0;
        while !out.insert(name) {
            again += 1;
            name = format!("{slug}-{again}");
        }
    }
    out
}

/// Returns `path` with its `..` and `.` taken out.
fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => drop(out.pop()),
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}
