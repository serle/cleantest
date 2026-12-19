//! The point engine: every fault checked at load against its entry's catalogue row (or its
//! site's table), then each call counted and the first fault whose condition holds fired, one
//! order for every thread.

use std::{
    borrow::ToOwned,
    collections::BTreeSet,
    format,
    path::Path,
    string::String,
    sync::{
        Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
    vec,
    vec::Vec,
};

use worldports::{Call, Point, Sites};

use super::{
    arrival::Declared,
    decl::{APPLIES, FaultDecl, FaultsDecl, LATER_ACTIONS, LATER_PARTS, LIE_ENTRIES, SHORT_ENTRIES},
    durability::{Flush, flush_of},
    sites::{is_part_name, site_entry},
    wire::DATAGRAM,
};
use crate::{
    WorldError,
    catalogue::{self, Need, errno::ERRNOS},
    device::{CardDecl, card_of},
    error::refused,
    fs::{model_path, parts},
    provider::{self, Refusals},
};

/// When a fault fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum When {
    /// From the first matching call.
    Always,
    /// From the Nth matching call (from 1).
    Nth(u64),
    /// From this long after the clock's start.
    After(Duration),
}

/// A fault, checked: its point, what it matches, when and how often it fires, the errno it gives.
#[derive(Debug)]
pub(crate) struct Fault {
    /// Its place under `world.faults`, for messages (`world.faults.fs.rename[1]`).
    at: String,
    /// The catalogue entry (`fs.sync_all`) or the library site (`store.save`) it names.
    point: String,
    /// The path it matches, normalised; every path when `None`.
    path: Option<String>,
    /// The process of a scheduled run whose calls alone it counts; every process's when `None`.
    of: Option<String>,
    when: When,
    /// How many calls it fires on; unbounded when `None`.
    times: Option<u64>,
    /// The errno, and its name as declared.
    pub(crate) errno: i32,
    pub(crate) errno_name: String,
    /// May never fire.
    optional: bool,
    /// Whether the point is a library's site, tried before the entries' faults.
    site: bool,
    /// The entry a site's table labels it with: a site's fault fires only on that call, not on
    /// another world call made while the labelled call runs.
    entry: Option<&'static str>,
    /// The call's arguments the errno needs (`flock`'s `EWOULDBLOCK` only with `LOCK_NB`); a call
    /// without them is not a match.
    need: Option<Need>,
    /// The calls that matched its point and path but not its `need`.
    outside: AtomicU64,
    seen: AtomicU64,
    fired: AtomicU64,
    /// The matching calls another fault fired on while this one's condition held, and that
    /// fault's place, for the world's end report.
    shadowed: AtomicU64,
    shadowed_by: OnceLock<String>,
    /// A transfer action in place of `fail:`; `None` for a fault that fails the call.
    transfer: Option<Transfer>,
    /// A failed cache flush (`flush:`), with what it does beyond failing the call.
    pub(crate) flush: Option<Flush>,
    /// Whether the call runs first and is then reported failed: a library call's fault only.
    after_run: AtomicBool,
}

/// What a `short:` or `truncate:` fault does to the call it fires on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Transfer {
    /// The call transfers at most this many bytes.
    Short(usize),
    /// `recv_fds` delivers the bytes and drops the descriptors, as `MSG_CTRUNC` reports.
    TruncateFds,
    /// The socket's peer is the process it is, run by this user.
    User(u32),
    /// A durability point answers `Ok` and makes nothing durable.
    Lie,
}

/// A `fail:`, `short:` or `truncate:` fault of the test's, as a child's world carries it: what a
/// call must be to match it, so the child refuses that call instead of letting it pass unfaulted
/// (a child's world does not take the test's faults).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Foreign {
    /// Its place under `world.faults` in the test's world.
    pub(crate) at: String,
    /// Its point: a catalogue entry, or a library's site.
    pub(crate) point: String,
    /// The path it matches, normalised; every path when `None`.
    pub(crate) path: Option<String>,
    /// The entry a site's fault is labelled with; `None` for an entry's fault.
    pub(crate) entry: Option<String>,
}

impl Foreign {
    /// Whether a call of `entry` (labelled `site`) on the model path `path` would match it.
    fn matches(&self, entry: &str, site: Option<&str>, path: Option<&String>) -> bool {
        let point = match &self.entry {
            Some(e) => e == entry && site == Some(self.point.as_str()),
            None => self.point == entry,
        };
        point && self.path.as_ref().is_none_or(|p| Some(p) == path)
    }
}

/// The world's faults, one list for every part.
#[derive(Debug, Default)]
pub(crate) struct Faults {
    list: Vec<Fault>,
    /// In a child's world, the test's faults, which it does not take: a call one would match is
    /// refused.
    foreign: Vec<Foreign>,
    /// The parks and kills, which act in children (each child reads them at its arrivals).
    declared: Vec<Declared>,
    /// Held over a call's whole count-and-select, so concurrent calls take one order.
    order: Mutex<()>,
    /// The library calls a test refuses as it runs (`w.refuse_next`).
    next: Refusals,
}

impl Faults {
    /// Checks `world.faults`: every point an entry of a part the world builds or a library's
    /// site, every errno in its entry's catalogue row. A library's site is checked against every
    /// `sites!` table the test binary links ([`Sites::linked`](crate::world::Sites::linked)).
    ///
    /// # Errors
    ///
    /// Returns a [`WorldError`] for the first point or fault refused, naming its key.
    ///
    /// A point of one of `cards` is the card's, armed there; the datagrams' is the network's
    /// ([`WireFaults`](super::WireFaults)). `in_one` says the world's processes all run inside this
    /// one, sharing its faults, so a fault may name whose calls it fails.
    pub(crate) fn new(decl: &FaultsDecl, cards: &[CardDecl], in_one: bool) -> Result<Self, WorldError> {
        let mut list = vec![];
        let mut declared = vec![];
        for (point, under) in &decl.0 {
            if card_of(cards, point).is_some() || point == DATAGRAM {
                continue;
            }
            let faults = under.calls.as_ref().map_err(|e| refused(format!("world.faults.{point}"), e))?;
            let one = faults.0.len() == 1;
            for (i, d) in faults.0.iter().enumerate() {
                let at = if one { format!("world.faults.{point}") } else { format!("world.faults.{point}[{i}]") };
                match (d.park, d.kill) {
                    (None, None) => {
                        refuse_narrowed(d, &at, in_one)?;
                        list.push(Fault::new(point, d, at)?);
                    }
                    (park, kill) => declared.push(declared_of(point, d, park, kill, at)?),
                }
            }
        }
        Ok(Self {
            list,
            foreign: Vec::new(),
            declared,
            order: Mutex::new(()),
            next: Refusals::default(),
        })
    }
    /// A child's world's faults: none of its own, and the test's `foreign` ones, refused at the
    /// first call one would match.
    pub(crate) fn for_child(foreign: Vec<Foreign>) -> Self {
        Self { foreign, ..Self::default() }
    }
    /// The faults that fail or shorten a call, as a child's descriptor carries them.
    pub(crate) fn foreign(&self) -> Vec<Foreign> {
        self.list
            .iter()
            .map(|f| Foreign {
                at: f.at.clone(),
                point: f.point.clone(),
                path: f.path.clone(),
                entry: f.site.then(|| f.entry.map(ToOwned::to_owned)).flatten(),
            })
            .collect()
    }
    /// The refusals a test arms as it runs.
    pub(crate) fn next(&self) -> &Refusals {
        &self.next
    }
    /// The declared parks and kills, for each child to read.
    pub(crate) fn declared(&self) -> &[Declared] {
        &self.declared
    }
    /// The fault that fires for a call the process `by` makes of `entry` (labelled `site`, if the
    /// SUT named one) on `path` at `since` after the clock's start, with the call's `flags` where a condition reads
    /// them: the call is counted in every fault whose point, process, path and needed flags match; the
    /// site's faults are tried before the entry's, each in declared order, and the first whose
    /// condition holds fires. The whole step holds one lock, so concurrent calls are counted in
    /// the order they take it.
    pub(crate) fn fire(&self, by: &str, entry: &str, site: Option<&str>, path: Option<&Path>, since: Duration, flags: Option<i32>) -> Option<&Fault> {
        self.choose(by, entry, site, path, since, flags, false, &BTreeSet::new())
    }
    /// The fault that fires for a durability point `entry` on `path`, whose file is on the block
    /// devices `devices` (its filesystem's, and each under that): chosen as [`fire`] chooses,
    /// with a fault that names a `device:` matching only a call on it.
    ///
    /// [`fire`]: Faults::fire
    pub(crate) fn fire_on(&self, by: &str, entry: &str, site: Option<&str>, path: Option<&Path>, since: Duration, devices: &BTreeSet<String>) -> Option<&Fault> {
        self.choose(by, entry, site, path, since, None, false, devices)
    }
    /// Each fault's `device:`, with the fault's place, for the world to check against its
    /// machine's block devices.
    pub(crate) fn devices(&self) -> impl Iterator<Item = (&str, &str)> {
        self.list.iter().filter_map(|f| Some((f.at.as_str(), f.flush.as_ref()?.device.as_deref()?)))
    }
    /// The `short:` or `truncate:` fault that fires for a call of `entry`, chosen as [`fire`]
    /// chooses among the faults that fail.
    ///
    /// [`fire`]: Faults::fire
    pub(crate) fn fire_transfer(&self, by: &str, entry: &str, site: Option<&str>, path: Option<&Path>, since: Duration) -> Option<Transfer> {
        self.choose(by, entry, site, path, since, None, true, &BTreeSet::new()).and_then(|f| f.transfer)
    }
    #[expect(clippy::too_many_arguments, reason = "one private chooser behind the three public entries, each naming what it passes")]
    fn choose(&self, by: &str, entry: &str, site: Option<&str>, path: Option<&Path>, since: Duration, flags: Option<i32>, transfer: bool, devices: &BTreeSet<String>) -> Option<&Fault> {
        // A fake's own call of the world is its library's own: no fault fires on it.
        if (self.list.is_empty() && self.foreign.is_empty()) || provider::quiet() {
            return None;
        }
        let path = path.map(|p| model_path(&parts(p)));
        if let Some(f) = self.foreign.iter().find(|f| f.matches(entry, site, path.as_ref())) {
            panic!(
                "{}: this child's `{entry}` call would match the test's fault, and a child's world does not take the test's `fail:`, `short:` or `truncate:` faults, so the call would pass unfaulted; it is refused instead: fault a call the test process makes, or narrow the fault's `path:` to one only the test's calls use",
                f.at
            );
        }
        let _order = self.order.lock().unwrap_or_else(PoisonError::into_inner);
        let on_site = self.list.iter().filter(|f| f.site && f.entry == Some(entry) && site.is_some_and(|s| f.point == s));
        let on_entry = self.list.iter().filter(|f| !f.site && f.point == entry);
        let mut hit: Option<&Fault> = None;
        for f in on_site.chain(on_entry).filter(|f| f.transfer.is_some() == transfer) {
            if f.of.as_ref().is_some_and(|of| of != by) {
                continue;
            }
            if f.path.as_ref().is_some_and(|p| Some(p) != path.as_ref()) {
                continue;
            }
            if f.flush.as_ref().and_then(|x| x.device.as_ref()).is_some_and(|d| !devices.contains(d)) {
                continue;
            }
            if f.need.is_some_and(|n| !n.met(flags)) {
                f.outside.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let n = f.seen.fetch_add(1, Ordering::Relaxed) + 1;
            if !f.holds(n, since) {
                continue;
            }
            if let Some(h) = hit {
                f.shadowed.fetch_add(1, Ordering::Relaxed);
                let _ = f.shadowed_by.set(h.at.clone());
                continue;
            }
            f.fired.fetch_add(1, Ordering::Relaxed);
            hit = Some(f);
        }
        hit
    }
    /// What the world's end reports: each fault that never fired, and why.
    /// Makes the faults on the library entry `point` run the call first and report it failed
    /// after: what the conformance check arms. No key of a scenario says it yet.
    pub(crate) fn report_after_run(&self, point: &str) {
        for f in self.list.iter().filter(|f| f.point == point) {
            f.after_run.store(true, Ordering::Release);
        }
    }
    /// One line for each armed fault, in the declared order: its place, how often its point was
    /// reached, and how often it fired.
    pub(crate) fn reached(&self) -> Vec<String> {
        let line = |f: &Fault| format!("{}: reached {} time(s), fired {}", f.at, f.seen.load(Ordering::Relaxed), f.fired.load(Ordering::Relaxed));
        self.list.iter().map(line).collect()
    }
    pub(crate) fn unfired(&self) -> Vec<String> {
        self.list
            .iter()
            .filter(|f| !f.optional && f.fired.load(Ordering::Relaxed) == 0)
            .map(|f| {
                let seen = f.seen.load(Ordering::Relaxed);
                let shadowed = f.shadowed.load(Ordering::Relaxed);
                let outside = f.outside.load(Ordering::Relaxed);
                match (f.shadowed_by.get(), f.need) {
                    (Some(by), _) => format!(
                        "{}: the fault never fired: it matched {seen} call(s); on {shadowed} its condition held and `{by}`'s fault took the call first (a site's fault is tried before its entry's, then the declared order); mark it `optional: true` if it may not",
                        f.at
                    ),
                    (None, Some(need)) if seen == 0 && outside > 0 => format!(
                        "{}: the fault never fired: {} is returned only to {}, and the {outside} call(s) of `{}` it would match {}; mark it `optional: true` if it may not",
                        f.at,
                        f.errno_name,
                        need.only(),
                        f.entry.unwrap_or(&f.point),
                        need.lacking()
                    ),
                    (None, _) if seen > 0 => format!("{}: the fault never fired: it matched {seen} call(s), and its condition held on none; mark it `optional: true` if it may not", f.at),
                    (None, _) => format!("{}: the fault never fired (no matching call); mark it `optional: true` if it may not", f.at),
                }
            })
            .chain(self.next.unanswered())
            .collect()
    }
}

/// A park or kill, checked: one action of `true`, a point the world or a linked table knows, and
/// `of:` naming who it acts in (the test process never parks or dies at a point).
fn declared_of(point: &str, d: &FaultDecl, park: Option<bool>, kill: Option<bool>, at: String) -> Result<Declared, WorldError> {
    let action = match (park, kill) {
        (Some(true), None) => true,
        (None, Some(true)) => false,
        (Some(_), Some(_)) => return Err(refused(&at, "a fault takes one action: `park: true` or `kill: true`, not both")),
        _ => {
            return Err(refused(
                &at,
                "`park:` and `kill:` take only `true`: an action that does nothing is a declaration nobody uses; remove it",
            ));
        }
    };
    if d.fail.is_some() || d.short.is_some() || d.truncate.is_some() || d.user.is_some() || d.lie.is_some() || d.flush.is_some() {
        return Err(refused(
            &at,
            "a fault takes one action: `fail:`, `short:`, `truncate:`, `user:`, `lie:`, `flush:`, `park: true` or `kill: true`",
        ));
    }
    if d.after.is_some() || d.path.is_some() {
        return Err(refused(
            &at,
            "a park or kill is selected by `of:`, `thread:`, `nth:` and `times:`; `after:` and `path:` select a `fail:`",
        ));
    }
    if d.nth == Some(0) {
        return Err(refused(format!("{at}.nth"), "arrivals count from 1"));
    }
    if d.times == Some(0) {
        return Err(refused(format!("{at}.times"), "a park or kill acts on at least one arrival"));
    }
    if d.thread.as_deref().is_some_and(|t| t != "0") {
        return Err(refused(
            format!("{at}.thread"),
            "a spawn path other than `0` (the main thread) names a thread started through the world, which a child does not record yet",
        ));
    }
    let Some(of) = d.of.clone() else {
        return Err(refused(&at, "park and kill act in a child or a peer, and this world declares neither: name the child with `of:`"));
    };
    if point_index(point).is_none() {
        return Err(refused(&at, format!("`{point}` is no entry of the catalogue and no site of the `sites!` tables this test links")));
    }
    Ok(Declared {
        at,
        point: point.to_owned(),
        park: action,
        of: Some(of),
        nth: d.nth.unwrap_or(1),
        times: d.times.unwrap_or(1),
        optional: d.optional,
    })
}

/// Refuses a fault that fails a call narrowed to one participant or thread: a child's world takes
/// the test's parks and kills, not its `fail:` faults, and a `fail:` counts a process's calls, not
/// a thread's, so the narrowing would be ignored. The processes of a run on simulated time are
/// `in_one`, where `of:` acts.
fn refuse_narrowed(d: &FaultDecl, at: &str, in_one: bool) -> Result<(), WorldError> {
    if d.of.is_some() && !in_one {
        return Err(refused(
            format!("{at}.of"),
            "`of:` names a child or a peer, and a child's world does not take the test's `fail:` faults, so the fault would never fire there: a `fail:` acts in the test process; in a child, park or kill at the point instead",
        ));
    }
    if d.thread.is_some() {
        return Err(refused(
            format!("{at}.thread"),
            "`thread:` narrows a fault to one thread, and a `fail:` counts the whole process's calls, so it would fire on any thread's: remove `thread:`",
        ));
    }
    Ok(())
}

/// The transfer action `d` declares for a call of `entry`, checked: one action, on a call that
/// transfers what it cuts.
fn transfer_of(d: &FaultDecl, entry: &str, at: &str) -> Result<Option<Transfer>, WorldError> {
    if let Some(lie) = d.lie {
        if !lie {
            return Err(refused(
                format!("{at}.lie"),
                "`lie:` takes only `true`: an action that does nothing is a declaration nobody uses; remove it",
            ));
        }
        if d.short.is_some() || d.truncate.is_some() || d.user.is_some() || d.fail.is_some() || d.flush.is_some() {
            return Err(refused(at, "a fault is one action: `lie: true` answers `Ok`, so it stands alone"));
        }
        if !LIE_ENTRIES.contains(&entry) {
            return Err(refused(
                format!("{at}.lie"),
                format!(
                    "`lie: true` applies to a durability point, which it answers `Ok` having made nothing durable: {}",
                    LIE_ENTRIES.join(", ")
                ),
            ));
        }
        return Ok(Some(Transfer::Lie));
    }
    if let Some(user) = d.user {
        if d.short.is_some() || d.truncate.is_some() || d.fail.is_some() || d.flush.is_some() {
            return Err(refused(at, "a fault is one action: `user:` answers the call, so it stands alone"));
        }
        if entry != "net.peer_credentials" {
            return Err(refused(
                format!("{at}.user"),
                "`user:` applies to `net.peer_credentials`: the peer is the process it is, run by that user",
            ));
        }
        return Ok(Some(Transfer::User(user)));
    }
    let t = match (d.short, d.truncate.as_deref()) {
        (None, None) => return Ok(None),
        (Some(_), Some(_)) => return Err(refused(at, "a fault is one action: `short:` or `truncate:`, not both")),
        (Some(0), None) => return Err(refused(format!("{at}.short"), "a short transfer moves at least one byte; a call that moves none is `fail:`")),
        (Some(n), None) => {
            if !SHORT_ENTRIES.contains(&entry) {
                return Err(refused(format!("{at}.short"), format!("`short:` applies to a call that transfers bytes: {}", SHORT_ENTRIES.join(", "))));
            }
            Transfer::Short(usize::try_from(n).unwrap_or(usize::MAX))
        }
        (None, Some("fds")) if matches!(entry, "net.recv_fds" | "net.unix_stream_recv_fds") => Transfer::TruncateFds,
        (None, Some(_)) => {
            return Err(refused(
                format!("{at}.truncate"),
                "`truncate: fds` applies to `net.recv_fds` and `net.unix_stream_recv_fds`: the message's descriptors dropped (`MSG_CTRUNC`)",
            ));
        }
    };
    if d.fail.is_some() {
        return Err(refused(at, "a fault is one action: `fail:`, or a transfer's `short:` or `truncate:`"));
    }
    Ok(Some(t))
}

/// A point's index: its row's place in the catalogue, else the catalogue's length plus its place
/// among the linked tables' sites. A child runs the test's own binary, so the index names the
/// same point in both.
pub(crate) fn point_index(point: &str) -> Option<u32> {
    let rows = catalogue::rows().count();
    let i = catalogue::rows()
        .position(|r| r.entry == point)
        .or_else(|| Sites::linked().iter().flat_map(Sites::rows).position(|(s, _)| *s == point).map(|i| rows + i))
        .or_else(|| {
            let sites = Sites::linked().iter().flat_map(Sites::rows).count();
            provider::call_row(point).map(|(i, _)| rows + sites + i)
        })?;
    u32::try_from(i).ok()
}

impl Fault {
    /// Whether the call runs first and is then reported failed.
    pub(crate) fn runs_first(&self) -> bool {
        self.after_run.load(Ordering::Acquire)
    }
    /// The fault, checked; a site's against the linked tables.
    fn new(point: &str, d: &FaultDecl, at: String) -> Result<Self, WorldError> {
        let (part, rest) = point.split_once('.').ok_or_else(|| {
            refused(
                &at,
                "a point is `<part>.<method>` (`fs.sync_all`), `<part>.<resource>.<method>` (`fs.file.read`) or a library's site (`store.save`)",
            )
        })?;
        if d.loss.is_some() || d.reorder.is_some() {
            return Err(refused(
                &at,
                format!("`loss:` and `reorder:` are what UDP datagrams meet on their way, and no call's: write them under `{DATAGRAM}`"),
            ));
        }
        for (k, instead) in APPLIES {
            let set = match *k {
                "latency" => d.latency.is_some(),
                "reset" => d.reset.is_some(),
                "timeout" => d.timeout.is_some(),
                _ => d.conflict.is_some(),
            };
            if set {
                return Err(refused(&at, format!("`{k}:` is no action of a call's fault: {instead}")));
            }
        }
        let given = [d.signal.is_some()];
        if let Some((k, what)) = LATER_ACTIONS.iter().zip(given).find(|(_, set)| *set).map(|(a, _)| *a) {
            return Err(refused(&at, format!("`{k}:` is no action of a fault: {what}")));
        }
        if d.call.is_some() {
            return Err(refused(&at, format!("`call:` is the point itself, the key this fault sits under (`{point}`)")));
        }
        if d.errno.is_some() {
            return Err(refused(&at, "the action is `fail: <ERRNO>` (`fail: EIO`), not `errno:`"));
        }
        if let Some((_, row)) = provider::call_row(point) {
            return Self::library(point, d, at, row, None);
        }
        if let Some((_, why)) = LATER_PARTS.iter().find(|(p, _)| *p == part) {
            return Err(refused(&at, format!("a fault on {why} never fires")));
        }
        // The namespaces: a point under a part's name is that part's entry; any other point is
        // a library's site, found in the tables the test binary links.
        let site = !is_part_name(part);
        if !site && catalogue::row(point).is_none() {
            return Err(refused(&at, format!("`{rest}` is not a call of {part}; its calls: {}", catalogue::entries(part).join(", "))));
        }
        if site && !point.split('.').all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
            return Err(refused(&at, "a library's site is `<library>.<site>` (`store.save`), as its `sites!` table names it"));
        }
        let entry = if site {
            let e = site_entry(&at, point)?;
            if e == <Point as Call>::ENTRY {
                return Err(refused(
                    &at,
                    format!("`{point}` is a point, where the library calls nothing, so it cannot fail; it takes `park: true` or `kill: true` in a child, or a hook in code (`w.on`)"),
                ));
            }
            // A site that labels a library's entry is a fault point of that entry's codes.
            if let Some((_, row)) = provider::call_row(e) {
                return Self::library(point, d, at, row, Some(e));
            }
            if catalogue::row(e).is_none() {
                return Err(refused(
                    &at,
                    format!("`{point}` labels `{e}`, which returns no errno, so no fault can fire on it; count it with `expect_sites:`"),
                ));
            }
            Some(e)
        } else {
            None
        };
        let when = match (d.nth, d.after) {
            (Some(_), Some(_)) => return Err(refused(&at, "`nth:` and `after:` both say when; keep one")),
            (Some(0), None) => return Err(refused(format!("{at}.nth"), "calls count from 1")),
            (Some(n), None) => When::Nth(n),
            (None, Some(t)) => When::After(t),
            (None, None) => When::Always,
        };
        if d.times == Some(0) {
            return Err(refused(format!("{at}.times"), "a fault fires on at least one call"));
        }
        let checked = entry.unwrap_or(point);
        let transfer = transfer_of(d, checked, &at)?;
        if let Some(t) = transfer {
            return Ok(Self::with(point, d, at, when, site, entry, t));
        }
        let flush = flush_of(d, checked, &at)?;
        let declared = match &flush {
            Some(_) => d.flush.clone(),
            None => d.fail.clone(),
        }
        .ok_or_else(|| {
            refused(
                &at,
                "a fault says what the call does: `fail: <ERRNO>` (`fail: EIO`), `short: <bytes>`, `truncate: fds`, `user: <ID>`, or at a durability point `lie: true` or `flush: EIO`",
            )
        })?;
        let errno = ERRNOS.iter().find(|(n, _)| *n == declared).map(|(_, v)| *v).ok_or_else(|| {
            let names: Vec<&str> = ERRNOS.iter().map(|(n, _)| *n).collect();
            refused(format!("{at}.fail"), format!("`{declared}` is not an errno cleantest knows; it knows: {}", names.join(", ")))
        })?;
        // An errno is named by any alias of its value (`EWOULDBLOCK` for `EAGAIN`); the row's
        // spelling is the one messages use.
        let name = match catalogue::armable(checked, errno) {
            Ok(spelling) => spelling.to_owned(),
            Err(why) => return Err(refused(format!("{at}.fail"), catalogue::refusal(checked, &declared, why))),
        };
        Ok(Self {
            at,
            point: point.to_owned(),
            path: d.path.as_deref().map(|p| model_path(&parts(Path::new(p)))),
            of: d.of.clone(),
            when,
            times: d.times.or(matches!(when, When::Nth(_)).then_some(1)),
            errno,
            errno_name: name,
            optional: d.optional,
            site,
            entry,
            need: catalogue::need(checked, errno),
            outside: AtomicU64::new(0),
            seen: AtomicU64::new(0),
            fired: AtomicU64::new(0),
            shadowed: AtomicU64::new(0),
            shadowed_by: OnceLock::new(),
            transfer: None,
            flush,
            after_run: AtomicBool::new(false),
        })
    }
    /// A transfer fault: no errno, the call's own outcome changed.
    fn with(point: &str, d: &FaultDecl, at: String, when: When, site: bool, entry: Option<&'static str>, t: Transfer) -> Self {
        Self {
            at,
            point: point.to_owned(),
            path: d.path.as_deref().map(|p| model_path(&parts(Path::new(p)))),
            of: d.of.clone(),
            when,
            times: d.times.or(matches!(when, When::Nth(_)).then_some(1)),
            errno: 0,
            errno_name: String::new(),
            optional: d.optional,
            site,
            entry,
            need: None,
            outside: AtomicU64::new(0),
            seen: AtomicU64::new(0),
            fired: AtomicU64::new(0),
            shadowed: AtomicU64::new(0),
            shadowed_by: OnceLock::new(),
            transfer: Some(t),
            flush: None,
            after_run: AtomicBool::new(false),
        }
    }
    /// A fault on a library's entry (`quote.cq_post`), or on a site that labels one (`labels`
    /// is then the entry): `fail:` names one of the codes its row in the table of calls lists,
    /// which the call answers by the entry's convention.
    fn library(point: &str, d: &FaultDecl, at: String, row: &'static worldports::LibraryRow, labels: Option<&'static str>) -> Result<Self, WorldError> {
        let entry = row.entry();
        if d.path.is_some() {
            return Err(refused(format!("{at}.path"), format!("`{entry}` is a C library's entry, which takes no path")));
        }
        if d.short.is_some() || d.truncate.is_some() || d.user.is_some() || d.lie.is_some() || d.flush.is_some() {
            return Err(refused(
                &at,
                format!("`{entry}` is a C library's entry: its one action is `fail: <CODE>`, one of the codes its row lists"),
            ));
        }
        let when = match (d.nth, d.after) {
            (Some(_), Some(_)) => return Err(refused(&at, "`nth:` and `after:` both say when; keep one")),
            (Some(0), None) => return Err(refused(format!("{at}.nth"), "calls count from 1")),
            (Some(n), None) => When::Nth(n),
            (None, Some(t)) => When::After(t),
            (None, None) => When::Always,
        };
        if d.times == Some(0) {
            return Err(refused(format!("{at}.times"), "a fault fires on at least one call"));
        }
        if row.codes().is_empty() {
            return Err(refused(
                &at,
                format!("`{entry}` cannot fail (its row lists no code): arm `park: true` or `kill: true` on it, in a child"),
            ));
        }
        let named = d
            .fail
            .clone()
            .ok_or_else(|| refused(&at, format!("a fault on `{entry}` says what the call does: `fail: <CODE>`, one of the codes its row lists")))?;
        let codes: Vec<&str> = row.codes().iter().map(|(n, _)| *n).collect();
        let Some(&(name, errno)) = row.codes().iter().find(|(n, _)| *n == named) else {
            return Err(refused(format!("{at}.fail"), format!("`{named}` is not a code of `{entry}`; its row lists: {}", codes.join(", "))));
        };
        Ok(Self {
            at,
            point: point.to_owned(),
            path: None,
            of: d.of.clone(),
            when,
            times: d.times.or(matches!(when, When::Nth(_)).then_some(1)),
            errno: errno.get(),
            errno_name: name.to_owned(),
            optional: d.optional,
            site: labels.is_some(),
            entry: labels,
            need: None,
            outside: AtomicU64::new(0),
            seen: AtomicU64::new(0),
            fired: AtomicU64::new(0),
            shadowed: AtomicU64::new(0),
            shadowed_by: OnceLock::new(),
            transfer: None,
            flush: None,
            after_run: AtomicBool::new(false),
        })
    }
    /// Whether the fault fires on its `n`th matching call at `since`: within its `nth:` window,
    /// after its `after:` instant, and under its `times:`.
    fn holds(&self, n: u64, since: Duration) -> bool {
        if self.times.is_some_and(|t| self.fired.load(Ordering::Relaxed) >= t) {
            return false;
        }
        match self.when {
            When::Always => true,
            When::Nth(k) => n >= k && n - k < self.times.unwrap_or(u64::MAX),
            When::After(t) => since >= t,
        }
    }
}
