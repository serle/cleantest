//! The refusals a run makes at its start, before it builds the SUT: the document's keys that
//! need a clock or a type, `requires:`, `invariants:` and `relations:`.

use core::any::type_name;

use cleantest_contract::{
    __private::{later_env, probe, probe_crate, probe_names, reserved_capability},
    Capability, Scripted,
};
use serde_yaml_ng::Value as Y;

use crate::{
    Scenario,
    ledger::record_skip,
    scenario::{
        drive::{Halt, refuse},
        load::needs_clock,
    },
    value::{parse_path, yaml_text},
    world::world_decl,
};

impl<S: Scripted> Scenario<S> {
    /// Checks the keys the run refuses before anything is built, and positions a sim's clock at
    /// the file's `world: { clock: { at } }`.
    ///
    /// # Errors
    ///
    /// Returns the first load error: the scenario's own, an environment variable on the later
    /// list, a start given twice, a step that needs an undeclared clock, a clock that would run
    /// backwards, a `type:` that is not this one, or a capability with a reserved name.
    pub(super) async fn check_start(&mut self) -> Result<(), Halt> {
        if let Some(e) = self.load_error.take() {
            return Err(e.into());
        }
        if let Some(e) = later_env() {
            return Err(e.into());
        }
        if self.start.is_some() && self.doc.contains_key("sut") {
            return Err(refuse("`sut:` and `.with_sut(..)` both give the start; keep one"));
        }
        if self.clock.is_none()
            && let Some(e) = needs_clock(&self.doc)
        {
            return Err(refuse(e));
        }
        // Under `run_in`, the file's `world: { clock: { at } }` positions the sim's clock: one home.
        if let (Some(sim), Some(at)) = (self.sim.clone(), self.clock_at) {
            let now = sim.clock().wall_now_unobserved();
            if at < now {
                return Err(refuse(format!(
                    "world.clock: at: {at} is earlier than the sim's clock ({now}); a scenario's clock never runs backwards"
                )));
            }
            sim.advance(at.saturating_since(now)).await;
        }
        if let Some(t) = self.doc.get("type").and_then(Y::as_str) {
            let full = type_name::<S>();
            // The last path segment, without its generic arguments.
            let short = full.rsplit("::").next().unwrap_or(full);
            let short = short.split('<').next().unwrap_or(short);
            if t != short && t != full {
                return Err(refuse(format!("type: `{t}`, but this scenario drives `{short}`")));
            }
        }
        // The type's own capabilities may not take a later built-in name.
        if let Some(e) = S::CAPABILITIES.iter().find_map(|c| reserved_capability(c.name())) {
            return Err(refuse(format!("the type's capabilities: {e}")));
        }
        Ok(())
    }

    /// Checks `requires:`: each name a capability of the type or a probe of a linked crate, and
    /// present on this host.
    ///
    /// # Errors
    ///
    /// Returns [`Halt::Skipped`] when the host lacks a required capability (the skip is
    /// recorded), or a load error naming a reserved, ambiguous or unknown name.
    pub(super) fn check_requires(&self) -> Result<(), Halt> {
        let req = match self.doc.get("requires") {
            Some(Y::Sequence(req)) => req.as_slice(),
            _ => &[],
        };
        for r in req {
            let n = r.as_str().unwrap_or_default();
            if let Some(e) = reserved_capability(n) {
                return Err(refuse(format!("requires: {} (not in cleantest)", e.split("; ").next().unwrap_or(&e))));
            }
            // One namespace: the type's capabilities and the probes of the linked crates.
            let theirs = S::CAPABILITIES.iter().find(|c| c.name() == n);
            if theirs.is_some()
                && let Some(krate) = probe_crate(n)
            {
                return Err(refuse(format!(
                    "requires: `{n}` is both a capability of this type and a probe of a linked crate (`{krate}` has a probe of that name); a name means one thing: rename the type's"
                )));
            }
            let present = match theirs {
                Some(c) => c.is_present(),
                None => probe(n).ok_or_else(|| {
                    let have: Vec<_> = S::CAPABILITIES.iter().map(Capability::name).collect();
                    let linked = probe_names();
                    let none = |list: Vec<&str>| if list.is_empty() { "none".to_owned() } else { list.join(", ") };
                    refuse(format!(
                        "requires: `{n}` is not a capability of this type or a probe of a linked crate; the type has: {}; the linked probes: {}. A crate is linked only if the test names it: write `use <the crate> as _;` in the test file",
                        none(have),
                        none(linked)
                    ))
                })?,
            };
            if !present {
                record_skip("requires", &format!("requires {n}, which this host lacks"));
                return Err(Halt::Skipped);
            }
        }
        // A library under `backend: software` requires its software device, as
        // `requires:` naming it would: a host without it skips the scenario.
        if let Some(m) = self.doc.get("world").and_then(Y::as_mapping)
            && let Ok(decl) = world_decl(m)
            && let Some((_, why)) = decl.missing_software()
        {
            record_skip("requires", &why);
            return Err(Halt::Skipped);
        }
        Ok(())
    }

    /// Returns the full names of the invariants the run checks: every one the type declares
    /// (a composite's parts' included, named by part path, `cap.within_two`), unless
    /// `invariants:` narrows the set (a list of names) or opts out (`invariants: none`).
    ///
    /// # Errors
    ///
    /// Returns a load error for an empty list, a value of another shape, or a name that is no
    /// invariant of the type or names several.
    pub(super) fn invariant_names(&self) -> Result<Vec<String>, Halt> {
        let all: Vec<String> = S::LIFTED_INVARIANTS.iter().map(|i| i.0.to_owned()).chain(S::part_invariants()).collect();
        let named: Vec<String> = match self.doc.get("invariants") {
            None => all.clone(),
            Some(Y::String(n)) if n == "none" => vec![],
            Some(Y::Sequence(s)) if !s.is_empty() && s.iter().all(|y| y.as_str().is_some()) => s.iter().filter_map(Y::as_str).map(str::to_owned).collect(),
            Some(Y::Sequence(s)) if s.is_empty() => {
                return Err(refuse(
                    "invariants: an empty list; every invariant of the type is checked by default: to check none, write `invariants: none`",
                ));
            }
            Some(_) => {
                return Err(refuse(
                    "invariants: a list of the type's invariant names (to check only those), or `none`; leave it out to check every invariant the type declares",
                ));
            }
        };
        // A listed name is an invariant's full name, or its last segment when one invariant
        // alone ends with it (`within_two` for `cap.within_two`).
        let mut resolved = Vec::with_capacity(named.len());
        for n in &named {
            if all.contains(n) {
                resolved.push(n.clone());
                continue;
            }
            let ends: Vec<&String> = all.iter().filter(|a| a.rsplit('.').next() == Some(n.as_str())).collect();
            match ends.as_slice() {
                [one] => resolved.push((*one).clone()),
                [] => {
                    return Err(refuse(format!(
                        "invariants: `{n}` is not an invariant of this type; it has: {}",
                        if all.is_empty() { "none".to_owned() } else { all.join(", ") }
                    )));
                }
                many => {
                    return Err(refuse(format!(
                        "invariants: `{n}` names {}: write the one you mean",
                        many.iter().map(|m| format!("`{m}`")).collect::<Vec<_>>().join(" and ")
                    )));
                }
            }
        }
        Ok(resolved)
    }

    /// Returns `relations:`: each path of the report and the matcher it must meet.
    ///
    /// # Errors
    ///
    /// Returns a load error when `relations:` is not a map, or a path does not parse.
    pub(super) fn relations(&self) -> Result<Vec<(String, Y)>, Halt> {
        let relations: Vec<(String, Y)> = match self.doc.get("relations") {
            None => vec![],
            Some(Y::Mapping(m)) => m.iter().map(|(k, v)| (yaml_text(k).trim_matches('"').to_owned(), v.clone())).collect(),
            Some(_) => return Err(refuse("relations: a map of path to matcher")),
        };
        for (p, _) in &relations {
            if let Err(e) = parse_path(p) {
                return Err(refuse(format!("relations: {e}")));
            }
        }
        Ok(relations)
    }
}
