//! Bare and payload points in a test world: `w.at(sites::IN_LOCK).reach()` is one arrival
//! at the point, counted, journaled and parked or killed there when armed; at a payload point the
//! hooks a test registered with [`SimWorld::on`] then change the payload.

use core::{any::Any, fmt, panic::Location};
use std::{
    borrow::ToOwned,
    sync::{Arc, Mutex, PoisonError},
    vec::Vec,
};

use worldports::{Point, Site};

use crate::{Process, SimWorld, fs::AFTER_END, os::declined_panic};

/// A hook's closure, its payload's type behind `dyn Any`.
type HookFn = Arc<dyn Fn(&mut dyn Any) + Send + Sync>;
/// One hook: the point's name and its closure.
type Hook = (&'static str, HookFn);

/// The hooks this process registered, by point, in registration order.
#[derive(Default)]
pub(crate) struct Hooks {
    list: Mutex<Vec<Hook>>,
}

impl fmt::Debug for Hooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hooks").finish_non_exhaustive()
    }
}

impl Hooks {
    /// The hooks registered for `point`, cloned out so none runs under the list's lock.
    fn of(&self, point: &str) -> Vec<HookFn> {
        let list = self.list.lock().unwrap_or_else(PoisonError::into_inner);
        list.iter().filter(|(p, _)| *p == point).map(|(_, h)| Arc::clone(h)).collect()
    }
}

impl Process {
    /// One arrival at the point `point`: refused after the world's end; journaled
    /// (`site.<point> point`), counted, and parked or killed there when armed; then, at a payload
    /// point, each of its hooks runs on `payload`, outside every world lock.
    #[track_caller]
    pub(crate) fn reach(&self, point: &'static str, payload: Option<&mut dyn Any>) {
        if self.journal.is_closed() {
            let msg = self.journal.decline("site", point.to_owned(), AFTER_END.to_owned(), Location::caller());
            declined_panic(msg);
            return;
        }
        self.journal.record_text("site", point, "point".to_owned());
        self.arrive(point, None, None);
        if let Some(p) = payload {
            for hook in self.hooks.of(point) {
                hook(p);
            }
        }
    }
}

impl SimWorld {
    /// Registers `hook` at the payload point `site`: each arrival in this process at
    /// `w.at(site).reach_with(&mut payload)` then runs it on the payload, after any park
    /// armed there is released.
    ///
    /// The door a library's `harness` builds its perturbations on
    /// (`w.on(sites::BEFORE_QUOTE, |q: &mut Quote| q.price = stale)`). A hook runs in the process
    /// that registered it, so a child's verb registers its own; it runs outside every world
    /// lock, so it may make world calls, counted and journaled like the code under test's. Hooks
    /// at one point run in the order they were registered.
    ///
    /// # Panics
    ///
    /// After the world's end, and on the parent's world in a child `fork_with` forked.
    #[track_caller]
    pub fn on<T: 'static>(&self, site: Site<Point<T>>, hook: impl Fn(&mut T) + Send + Sync + 'static) {
        let process = self.process();
        process.journal.guard().check("w.on()");
        let erased: HookFn = Arc::new(move |p: &mut dyn Any| {
            // A point's payload type is its site's, so every arrival's payload is a `T`.
            if let Some(t) = p.downcast_mut::<T>() {
                hook(t);
            }
        });
        process.hooks.list.lock().unwrap_or_else(PoisonError::into_inner).push((site.name(), erased));
    }
}
