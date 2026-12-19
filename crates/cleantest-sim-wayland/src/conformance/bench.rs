//! What the cases share: a connection, and the events it told.

use core::{fmt::Display, time::Duration};

use cleantest_conformance::Stop;
use devlib_wayland::{Compositor, CompositorSpec, CreateError, Event, Seat};
use worldports::{Timestamp, prelude::*};

use super::failed;

/// How long the compositor may take for anything.
pub(super) const SOON: Duration = Duration::from_secs(5);

/// `what` was refused.
pub(super) fn refused<E: Display>(what: &str) -> impl FnOnce(E) -> Stop {
    move |error| failed(format!("{what}: {error}"))
}

/// `what` was not made.
pub(super) fn unmade<S>(what: &str) -> impl FnOnce(CreateError<S>) -> Stop {
    move |error| failed(format!("{what}: {}", error.error()))
}

/// A connection, and every event it told, oldest first.
pub(super) struct Bench<'w, W: World> {
    pub(super) w: &'w W,
    pub(super) comp: Compositor<W>,
    pub(super) log: Vec<Event>,
    /// When each was read.
    pub(super) when: Vec<Timestamp>,
}

impl<'w, W: World> Bench<'w, W> {
    pub(super) fn connect(w: &'w W, seat: Seat) -> Result<Self, Stop> {
        let spec = CompositorSpec { seat, node: None };
        let soon = w.clock().now() + SOON;
        let comp = Compositor::connect_by(w, spec, soon).map_err(unmade("the connection"))?;
        let comp = comp.ok_or_else(|| failed("the compositor did not answer"))?;
        Ok(Self {
            w,
            comp,
            log: Vec::new(),
            when: Vec::new(),
        })
    }

    pub(super) fn soon(&self) -> Timestamp {
        self.w.clock().now() + SOON
    }

    /// Waits for `what`, the first event from place `from` of the log on that `pick` answers.
    pub(super) fn wait<T>(&mut self, from: usize, what: &str, mut pick: impl FnMut(&Event) -> Option<T>) -> Result<T, Stop> {
        let by = self.soon();
        let mut at = from;
        loop {
            while let Some(event) = self.log.get(at) {
                if let Some(found) = pick(event) {
                    return Ok(found);
                }
                at += 1;
            }
            if !self.next(by)? {
                return Err(failed(format!("{what} did not come in {SOON:?}; what came: {:?}", &self.log[from..])));
            }
        }
    }

    /// Logs the next event; `false` where none came by `by`.
    pub(super) fn next(&mut self, by: Timestamp) -> Result<bool, Stop> {
        let event = self.comp.poll_by(by).map_err(refused("the connection ended"))?;
        if let Some(event) = event {
            self.log.push(event);
            self.when.push(self.w.clock().now());
        }
        Ok(event.is_some())
    }

    /// Every size and state told from place `from` on, and when, counted from the first event.
    pub(super) fn sizes(&self, from: usize) -> String {
        let told = self.log.iter().zip(&self.when).skip(from).filter_map(|(event, when)| match event {
            Event::Resized { size, states, .. } => Some(format!("{:?} after {:?}: {states:?}", size, when.saturating_since(self.when[0]))),
            _ => None,
        });
        told.collect::<Vec<_>>().join("; ")
    }

    /// Logs what comes for that long.
    pub(super) fn listen(&mut self, for_long: Duration) -> Result<(), Stop> {
        let by = self.w.clock().now() + for_long;
        while self.next(by)? {}
        Ok(())
    }

    pub(super) fn close(self) -> Result<(), Stop> {
        self.comp.close().map_err(|e| failed(format!("the close: {}", e.error())))
    }
}
