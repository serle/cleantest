//! What counts as private: the notes folder, a design document's folder or section number, a home
//! directory's path, a host of a private network, a network card's device name on one machine;
//! each looked for in a line as written and as it reads once unescaped (JSON's `\/`,
//! percent-encoding, a doubled slash).

use std::borrow::Cow;

/// The design-notes folder's name. Each needle here is built from parts, so this file does not
/// name what it refuses.
pub(super) const NOTES: &str = concat!(".", "notes");
/// A design document's folder, and the sign its sections are cited by.
const DESIGN: [&str; 2] = [concat!("docs/", "spec"), "\u{a7}"];
/// How an RDMA device's name starts where the kernel names it by its place on the bus.
const RDMA: &str = concat!("roce", "p");

/// What a line or path names that no clone has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Private {
    /// The design-notes folder.
    Notes,
    /// A path from a home directory: `~/…`, `~user/…`, `$HOME/…`, or under `/home/<user>`.
    Home,
    /// A design document, or a section of one.
    Design,
    /// A URL of a host with no domain, which only a private network resolves.
    Host,
    /// A network card's device name, which holds its place on one machine's bus.
    Device,
    /// A place out of the repository, which a relative symlink climbs to.
    Outside,
}

impl Private {
    /// What the refusal says the line names.
    pub(super) const fn says(self) -> &'static str {
        match self {
            Self::Notes => "cites the private design notes",
            Self::Home => "names a path in a home directory",
            Self::Design => "cites a private design document",
            Self::Host => "names a host on a private network",
            Self::Device => "names one machine's device",
            Self::Outside => "climbs out of the repository",
        }
    }
}

/// What private path `line` names, if any, as written or unescaped.
pub(super) fn private(line: &str) -> Option<Private> {
    let unescaped = unescaped(line);
    let mut readings = vec![line];
    if unescaped != line {
        readings.push(&unescaped);
    }
    readings.into_iter().find_map(|l| {
        if notes(l) {
            Some(Private::Notes)
        } else if DESIGN.iter().any(|d| l.contains(d)) {
            Some(Private::Design)
        } else if home(l) {
            Some(Private::Home)
        } else if private_host(l) {
            Some(Private::Host)
        } else if device(l) {
            Some(Private::Device)
        } else {
            None
        }
    })
}

/// Whether `line` names an RDMA device by its place on the bus.
fn device(line: &str) -> bool {
    line.match_indices(RDMA).any(|(i, _)| line[i + RDMA.len()..].starts_with(|c: char| c.is_ascii_digit()))
}

/// Whether `line` holds a URL whose host is a bare name: neither a domain, nor an address, nor
/// this machine (`localhost`).
fn private_host(line: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        line.match_indices(scheme).any(|(i, _)| {
            let rest = &line[i + scheme.len()..];
            let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))).unwrap_or(rest.len());
            let (host, after) = rest.split_at(end);
            !host.is_empty() && !host.contains('.') && host != "localhost" && (after.is_empty() || after.starts_with([':', '/', '"', '`', '\'', ' ', ')', '>']))
        })
    })
}

/// `line` as a path in it reads once unescaped: each `%XX` decoded, JSON's `\/` a slash, and a
/// run of slashes one.
fn unescaped(line: &str) -> Cow<'_, str> {
    if !line.contains(['%', '\\']) && !line.contains("//") {
        return Cow::Borrowed(line);
    }
    let bytes = line.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| char::from(b).to_digit(16);
        match (bytes[i], bytes.get(i + 1).copied().and_then(hex), bytes.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(hi), Some(lo)) => {
                decoded.push(u8::try_from(hi * 16 + lo).unwrap_or(b'%'));
                i += 3;
            }
            (b'\\', ..) if bytes.get(i + 1) == Some(&b'/') => {
                decoded.push(b'/');
                i += 2;
            }
            (b, ..) => {
                decoded.push(b);
                i += 1;
            }
        }
    }
    let mut out = String::with_capacity(decoded.len());
    for c in String::from_utf8_lossy(&decoded).chars() {
        if !(c == '/' && out.ends_with('/')) {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// Whether a character can be part of a name in a path.
fn named(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '$')
}

/// Whether `line` names the notes folder: the folder's name as a whole path component, with or without
/// a slash after it.
fn notes(line: &str) -> bool {
    line.match_indices(NOTES).any(|(i, _)| {
        let before = line[..i].chars().next_back();
        let after = line[i + NOTES.len()..].chars().next();
        before.is_none_or(|c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))) && after.is_none_or(|c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
    })
}

/// Whether `line` names a path from a home directory: `~/` or `~user/` starting a path, then a
/// name (a `…` placeholder passes only where no path continues after it); the home variable
/// (`$HOME`, `${HOME}`, `${HOME:-…}`, any of them quoted) then a slash and a name; or `/home/`
/// starting a path (after `file://` too) then a user's name, a variable's included.
fn home(line: &str) -> bool {
    let starts = |i: usize| line[..i].chars().next_back().is_none_or(|c| !(named(c) || matches!(c, '~' | '/' | '{'))) || line[..i].ends_with("file://");
    // A name follows; past a `…`, a slash or a name does.
    let then_name = |rest: &str| {
        let past = rest.trim_start_matches('…');
        if past.len() < rest.len() {
            past.starts_with('/') || past.chars().next().is_some_and(named)
        } else {
            rest.chars().next().is_some_and(named)
        }
    };
    let tilde = line.match_indices('~').any(|(i, _)| {
        if !starts(i) {
            return false;
        }
        let rest = &line[i + 1..];
        let user = rest.find('/').unwrap_or(rest.len());
        let user_ok = user == 0
            || (rest[..user].chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-')) && rest[..user].starts_with(|c: char| c.is_ascii_lowercase() || c == '_'));
        user_ok && user < rest.len() && then_name(&rest[user + 1..])
    });
    let var = line.match_indices('$').any(|(i, _)| {
        let rest = &line[i + 1..];
        let past = if let Some(r) = rest.strip_prefix("{HOME") {
            // `${HOME}` or a default's form, `${HOME:-…}`, `${HOME-…}`.
            if r.starts_with(['}', ':', '-']) { r.find('}').map(|end| &r[end + 1..]) } else { None }
        } else {
            rest.strip_prefix("HOME").filter(|r| !r.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
        };
        past.map(|p| p.strip_prefix(['"', '\'']).unwrap_or(p)).and_then(|p| p.strip_prefix('/')).is_some_and(then_name)
    });
    let under = line
        .match_indices("/home/")
        .any(|(i, _)| starts(i) && line[i + 6..].trim_start_matches('/').chars().next().is_some_and(named));
    tilde || var || under
}

/// Whether a relative symlink at `path` (relative to the repository's root) with `target` climbs
/// out of the repository: more `..` than the directories it sits under.
pub(super) fn climbs_out(path: &std::path::Path, target: &str) -> bool {
    if target.starts_with('/') {
        return false;
    }
    let mut depth = path.parent().map_or(0, |p| p.components().count());
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." if depth == 0 => return true,
            ".." => depth -= 1,
            _ => depth += 1,
        }
    }
    false
}
