//! The SUT a run starts from: built from `sut:` (or taken from `.with_sut(..)`), and tied to the
//! scenario's world and clock.

use core::any::type_name;

use cleantest_contract::{
    __private::{RunnerWorld, is_same_journal, region_held},
    Journal, Scripted, SimWorld,
};
use serde_yaml_ng::{Mapping, Value as Y};
use worldports::World;

use crate::{
    Failure, FailureKind, Scenario,
    failure::{WorldKeep, render},
    scenario::drive::{Halt, refuse},
    support::{short_type, sut_strict},
    value::{of, show_value},
};

impl<S: Scripted> Scenario<S> {
    /// Returns the SUT the run starts from: the start built in code, or one read from `sut:`
    /// (with `seed:` written into the type's seed key, and a composite's omitted parts as empty
    /// maps); a world SUT is built through `in_world` in this scenario's world.
    ///
    /// # Errors
    ///
    /// Returns a load error when the seed is given twice, the world cannot be built, or `sut:`
    /// does not read; [`Halt::Refused`] when `in_world` refuses the start.
    pub(super) fn build_sut(&mut self) -> Result<S, Halt> {
        if let Some(s) = self.start.take() {
            return Ok(s);
        }
        let mut y = self.doc.get("sut").cloned().unwrap_or(Y::Mapping(Mapping::new()));
        // `seed:` is written into the type's declared seed key (`#[sut(seed = "key")]`).
        if let (Some(key), Some(seed), Y::Mapping(m)) = (S::SEED, self.doc.get("seed").cloned(), &mut y) {
            if m.contains_key(key) {
                return Err(refuse(format!("seed: and sut.{key} both set the seed: write it once, as `seed:`")));
            }
            m.insert(Y::from(key), seed);
        }
        // A composite's part that `sut:` leaves out reads as an empty map, as an
        // omitted `sut:` does for a single SUT.
        if let Y::Mapping(m) = &mut y {
            for p in S::parts() {
                if !m.contains_key(*p) {
                    m.insert(Y::from(*p), Y::Mapping(Mapping::new()));
                }
            }
        }
        let built = if S::__in_world() {
            // A world SUT: `sut:` is its configuration, and its `Deserialize` builds it
            // through `in_world` in this scenario's world.
            let w = self.world_or()?;
            let (built, refused) = w.building(|| sut_strict::<S>(y, "sut"));
            if let Some(r) = refused {
                let msg = format!("the start: `{}::in_world` refused with {}, and a refused start ends the run", short_type::<S>(), show_value(&of(&*r)));
                let f = vec![(FailureKind::Refused, msg)];
                return Err(Halt::Refused(Failure {
                    kind: FailureKind::Refused,
                    report: self.with_world(render(&self.source, &f)),
                    lines: f,
                    world: self.world.get().cloned().map(WorldKeep::new),
                }));
            }
            built
        } else {
            sut_strict::<S>(y, "sut")
        };
        match built {
            Ok(s) => Ok(s),
            Err(e) if e.to_string().starts_with("sut.") => Err(e.into()),
            Err(e) => Err(refuse(format!("sut: {e}"))),
        }
    }

    /// Ties the SUT to the scenario's world: a start built in another world is refused, and a
    /// world SUT takes its world's clock. Returns whether the runner made the clock (the
    /// scenario's world declares none: it is frozen at 0 and the runner holds it, so a step
    /// that waits on it goes in flight and is named where the run waits for it).
    ///
    /// # Errors
    ///
    /// Returns a load error when the start holds a resource or a world of another scenario, or
    /// the world declares a clock that a SUT outside a world cannot read.
    pub(super) fn tie_to_world(&mut self, sys: &S) -> Result<bool, Halt> {
        // A world SUT's world is the scenario's: a start the test built in another world (another
        // scenario's) is refused before any step, since its clock and files are not this one's.
        // A part's resource (a mapped region) is tied to its world by the world's journal.
        let ties = sys.__worlds();
        if ties
            .iter()
            .filter_map(|w| w.downcast_ref::<Journal>())
            .any(|j| !self.world.get().is_some_and(|o| is_same_journal(&o.journal(), j)))
            || ties.iter().filter_map(|w| region_held(*w, self.world.get())).any(|held| !held)
        {
            let note = if self.world.get().is_none() { " (which `s.world()` never made)" } else { "" };
            return Err(refuse(format!(
                "`.with_sut(..)`: the start holds a resource (a mapped region) of another world than this scenario's{note}: build it from `s.world()` on this scenario"
            )));
        }
        for theirs in ties.into_iter().filter_map(|w| w.downcast_ref::<SimWorld>()) {
            match self.world.get() {
                Some(ours) if ours.is_same(theirs) => {}
                ours => {
                    // Two worlds of one test differ by their ordinal, so a message naming only
                    // the test would name the same world twice.
                    let same_test = ours.is_some_and(|o| o.test_id() == theirs.test_id());
                    let whose = if same_test {
                        format!("this test's world {}", theirs.ordinal())
                    } else {
                        format!("the world of {}", theirs.test_id())
                    };
                    let note = match ours {
                        None => " (which `s.world()` never made)".to_owned(),
                        Some(o) if same_test => format!(" (its world {})", o.ordinal()),
                        Some(o) => format!(" ({})", o.test_id()),
                    };
                    return Err(refuse(format!(
                        "`.with_sut(..)`: the start was built in {whose}, not this scenario's{note}: build it with `in_world(s.world(), ..)` on this scenario"
                    )));
                }
            }
        }
        if S::__world_sut() {
            if let Some(w) = self.world.get()
                && self.clock.is_none()
            {
                self.clock = Some(World::clock(w));
                return Ok(true);
            }
        } else if self.clock.is_some() {
            // A SUT reads time only through its world, so a declared clock needs a SUT built in one.
            return Err(refuse(format!(
                "the scenario's world declares a clock, and `{}` is not built in a world: a SUT that reads time takes its world, `W: World = Host`, and reads `w.clock()`",
                type_name::<S>()
            )));
        }
        Ok(false)
    }
}
