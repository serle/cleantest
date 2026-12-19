//! The monitor: which commit it shows at each refresh, what it tells of that, and when a picture
//! goes back to the program.

use core::time::Duration;
use std::sync::Arc;

use devlib_wayland::wire::{wl_callback, wp_presentation_feedback};
use worldports::Timestamp;

use super::{Peer, Shared};
use crate::{
    kit::{Picture, Point},
    scene::{Order, ReleaseFault},
    seen::FrameSeen,
};

/// How often a window that cannot be seen is told to draw.
const HIDDEN: Duration = Duration::from_secs(1);

/// One commit that is not on the screen yet.
#[derive(Debug)]
pub(super) struct Commit {
    /// The frame that takes the place of the one before, or none on purpose.
    pub(super) attached: Option<Option<u32>>,
    pub(super) feedback: Vec<u32>,
    pub(super) callbacks: Vec<u32>,
}

/// What a frame shows, for the test's report.
pub(super) struct Shows {
    pub(super) app: String,
    pub(super) size: [i32; 2],
    pub(super) part: Option<[f64; 4]>,
    pub(super) damage: u32,
}

/// Where a picture on loan is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// Committed.
    Waits,
    /// On the screen, or the next to be.
    Shown,
    /// Replaced, and kept for that many refreshes more.
    Leaves(u32),
}

/// A picture on loan, from its commit to its release.
#[derive(Debug)]
pub(super) struct Held {
    frame: u32,
    of: u32,
    picture: Arc<Picture>,
    acquire: Point,
    release: Point,
    /// Whether its drawing is done, and what it held then.
    drawn: bool,
    mark: Option<u64>,
    place: Place,
    fault: Option<ReleaseFault>,
    /// Given back already, by a fault, though it may still be shown.
    early: bool,
}

impl Peer {
    /// Takes a picture on loan: its frame's number.
    pub(super) fn lend(&mut self, shared: &mut Shared, of: u32, picture: Arc<Picture>, (acquire, release): (Point, Point), shows: Shows) -> u32 {
        let now = self.now;
        let frame = {
            let mut seen = shared.seen();
            let frame = u32::try_from(seen.frames.len()).unwrap_or(u32::MAX - 1) + 1;
            seen.frames.push(FrameSeen {
                number: frame,
                app: shows.app,
                picture: picture.size,
                size: shows.size,
                part: shows.part,
                damage: shows.damage,
                committed: now,
                drawn: None,
                shown: None,
                released: None,
            });
            frame
        };
        let fault = shared.faults().release.iter().find(|f| f.frame == frame).map(|f| f.is);
        shared.arm.push(acquire.clone());
        if let Some(at) = shared.faults().die_at.filter(|at| at.commit == frame) {
            shared.dies = Some(at.how);
        }
        let mut held = Held {
            frame,
            of,
            picture,
            acquire,
            release,
            drawn: false,
            mark: None,
            place: Place::Waits,
            fault,
            early: false,
        };
        look(shared, &mut held, now);
        if fault == Some(ReleaseFault::Early) {
            shared.kit.raise(&held.release);
            held.early = true;
            note(shared, frame, |seen| seen.released = Some(now));
        }
        self.held.push(held);
        frame
    }

    /// Looks at what is drawn by now.
    pub(crate) fn look(&mut self, shared: &Shared, now: Timestamp) {
        for held in self.held.iter_mut().filter(|h| !h.drawn) {
            look(shared, held, now);
        }
    }

    /// Whether a surface's oldest commit can be shown: it has no picture, or a drawn one.
    fn is_ready(&self, commit: &Commit) -> bool {
        match commit.attached {
            Some(Some(frame)) => self.held.iter().any(|h| h.frame == frame && h.drawn),
            _ => true,
        }
    }

    /// When the monitor has something to do next, with `refresh` between two refreshes.
    pub(crate) fn next_refresh(&self, now: Timestamp, refresh: Duration) -> Option<Timestamp> {
        let soon = after(now, refresh);
        let waits = self.held.iter().any(|h| matches!(h.place, Place::Leaves(_)) && h.fault != Some(ReleaseFault::Never));
        let mut next = waits.then_some(soon);
        for (of, surface) in &self.surfaces {
            let ready = surface.queue.front().is_some_and(|c| self.is_ready(c));
            let told = !surface.callbacks.is_empty() || !surface.feedback.is_empty() && !self.hands.moves(*of);
            let at = if ready || told && surface.mapped && !surface.standing.hidden {
                Some(soon)
            } else if surface.mapped && !surface.callbacks.is_empty() {
                let due = surface.told_hidden + HIDDEN;
                Some(after(now.max(due - Duration::from_nanos(1)), refresh))
            } else {
                None
            };
            next = next.into_iter().chain(at).chain(surface.stale_at.iter().copied()).min();
        }
        next
    }

    /// One refresh of the monitor.
    pub(crate) fn refresh(&mut self, shared: &mut Shared, now: Timestamp) {
        self.now = now;
        for held in &mut self.held {
            look(shared, held, now);
        }
        let surfaces: Vec<u32> = self.surfaces.keys().copied().collect();
        for of in surfaces {
            while self.surfaces.get(&of).and_then(|s| s.queue.front()).is_some_and(|c| self.is_ready(c)) {
                let Some(commit) = self.surface(of).queue.pop_front() else { break };
                self.apply(shared, of, commit);
            }
            self.tell_shown(shared, of, now);
            let surface = self.surface(of);
            if surface.stale_at.extract_if(.., |at| *at <= now).count() > 0 {
                surface.standing.size = surface.size;
                self.configure(shared, of);
            }
        }
        self.give_back(shared, now);
    }

    /// Puts a commit in the place of the one before it.
    fn apply(&mut self, shared: &mut Shared, of: u32, commit: Commit) {
        let Commit { attached, feedback, callbacks } = commit;
        if let Some(next) = attached {
            for held in self.held.iter_mut().filter(|h| h.of == of) {
                if Some(held.frame) == next {
                    held.place = Place::Shown;
                } else if held.place == Place::Shown {
                    // One that was never shown was not read, and nothing keeps it.
                    let shown = shared.seen().frames[held.frame as usize - 1].shown.is_some();
                    let hold = if shown { shared.scene.compositor.release.hold } else { crate::scene::Span { least: 0, most: 0 } };
                    let late = if let Some(ReleaseFault::Late(n)) = held.fault { n } else { 0 };
                    held.place = Place::Leaves(shared.draw(hold) + late);
                }
            }
            if next.is_some() {
                self.surface(of).mapped = true;
            } else {
                self.unmapped(of);
            }
        }
        let replaced = core::mem::replace(&mut self.surface(of).feedback, feedback);
        for on in replaced {
            self.tell(on, &wp_presentation_feedback::Event::discarded {});
            self.end(shared, on);
        }
        self.surface(of).callbacks.extend(callbacks);
    }

    /// Tells a window that what it has is on the screen.
    fn tell_shown(&mut self, shared: &mut Shared, of: u32, now: Timestamp) {
        let moves = self.hands.moves(of);
        let surface = self.surface(of);
        if !surface.mapped {
            return;
        }
        if surface.standing.hidden {
            if now.saturating_since(surface.told_hidden) >= HIDDEN {
                surface.told_hidden = now;
                self.draw_now(shared, of, now);
            }
            return;
        }
        if let Some(held) = self.held.iter().find(|h| h.of == of && h.place == Place::Shown) {
            note(shared, held.frame, |seen| seen.shown = seen.shown.or(Some(now)));
        }
        self.draw_now(shared, of, now);
        // As `cosmic-comp`: a window that is being moved is drawn, and not told when.
        if !moves {
            for on in core::mem::take(&mut self.surface(of).feedback) {
                self.present(shared, on, now);
            }
        }
    }

    fn draw_now(&mut self, shared: &Shared, of: u32, now: Timestamp) {
        let callback_data = millis(now);
        for on in core::mem::take(&mut self.surface(of).callbacks) {
            self.tell(on, &wl_callback::Event::done { callback_data });
            self.end(shared, on);
        }
    }

    fn present(&mut self, shared: &Shared, on: u32, now: Timestamp) {
        use wp_presentation_feedback::kind;
        let (nanos, refresh) = (now.as_nanos(), shared.scene.compositor.refresh.0);
        let [seconds, below] = [nanos / 1_000_000_000, nanos % 1_000_000_000];
        let word = |n: u64| u32::try_from(n & 0xffff_ffff).unwrap_or(0);
        let count = nanos / nanos_of(refresh);
        let event = wp_presentation_feedback::Event::presented {
            tv_sec_hi: word(seconds >> 32),
            tv_sec_lo: word(seconds),
            tv_nsec: word(below),
            refresh: word(nanos_of(refresh)),
            seq_hi: word(count >> 32),
            seq_lo: word(count),
            flags: kind::VSYNC | kind::HW_CLOCK | kind::HW_COMPLETION,
        };
        self.tell(on, &event);
        self.end(shared, on);
    }

    /// Gives back the pictures whose time is up, the oldest first.
    fn give_back(&mut self, shared: &Shared, now: Timestamp) {
        let in_order = shared.scene.compositor.release.order == Order::InOrder;
        let mut kept: Vec<(u32, u32)> = Vec::new();
        let mut back = Vec::new();
        for at in 0..self.held.len() {
            let held = &self.held[at];
            let Place::Leaves(more) = held.place else { continue };
            let next_is_held = self.held.iter().any(|h| h.of == held.of && h.frame == held.frame + 1);
            let waits = match held.fault {
                Some(ReleaseFault::Never) => true,
                Some(ReleaseFault::Reversed) => next_is_held,
                _ => more > 0 || in_order && kept.iter().any(|(of, _)| *of == held.of),
            };
            // What a fault keeps is nobody else's to wait for.
            if waits && !matches!(held.fault, Some(ReleaseFault::Never | ReleaseFault::Reversed)) {
                kept.push((held.of, held.frame));
            }
            if !waits {
                back.push(at);
            }
            self.held[at].place = Place::Leaves(more.saturating_sub(1));
        }
        for at in back.into_iter().rev() {
            let held = self.held.remove(at);
            release(shared, &held, now);
        }
    }

    /// A surface is destroyed: its pictures go back, and what it was to be told is dropped.
    pub(super) fn gone(&mut self, shared: &Shared, of: u32) {
        let now = self.now;
        self.hands_off(of);
        if let Some(surface) = self.surfaces.remove(&of) {
            let waiting = surface.queue.into_iter().flat_map(|c| c.feedback);
            for on in surface.feedback.into_iter().chain(waiting).chain(surface.pending.feedback) {
                self.tell(on, &wp_presentation_feedback::Event::discarded {});
                self.end(shared, on);
            }
        }
        let theirs: Vec<Held> = self.held.extract_if(.., |h| h.of == of).collect();
        for held in theirs.iter().filter(|h| h.fault != Some(ReleaseFault::Never)) {
            release(shared, held, now);
        }
    }

    /// The compositor exits: what it holds is given back first, or never.
    pub(crate) fn drop_all(&mut self, shared: &Shared, releases: bool, now: Timestamp) {
        for mut held in self.held.drain(..).filter(|h| releases && h.fault != Some(ReleaseFault::Never)) {
            // The program knows by now that the connection ended, and may have its images back.
            held.mark = None;
            release(shared, &held, now);
        }
    }

    /// Looks for a write into any picture still on loan.
    pub(crate) fn check_all(&mut self, shared: &Shared) {
        for held in self.held.iter_mut().filter(|h| h.drawn && !h.early) {
            check(shared, held);
        }
    }
}

/// Sees whether a picture is drawn by now, and looks for a write since the last look.
fn look(shared: &Shared, held: &mut Held, now: Timestamp) {
    if held.early {
        held.drawn = held.drawn || shared.kit.is_raised(&held.acquire);
        return;
    }
    if held.drawn {
        check(shared, held);
    } else if shared.kit.is_raised(&held.acquire) {
        held.drawn = true;
        held.mark = shared.kit.mark(&held.picture);
        note(shared, held.frame, |seen| seen.drawn = Some(now));
    }
}

/// Reports a picture that changed while the compositor was reading it.
fn check(shared: &Shared, held: &mut Held) {
    let Some(mark) = held.mark else { return };
    if shared.kit.mark(&held.picture) != Some(mark) {
        held.mark = None;
        shared.find(format!(
            "image {} was written while the compositor had it: it was lent with frame {}, whose release point {} is not raised yet",
            held.picture.number, held.frame, held.release.at
        ));
    }
}

fn release(shared: &Shared, held: &Held, now: Timestamp) {
    if held.early {
        return;
    }
    if let Some(mark) = held.mark.filter(|_| held.drawn)
        && shared.kit.mark(&held.picture) != Some(mark)
    {
        shared.find(format!("image {} was written while the compositor had it, with frame {}", held.picture.number, held.frame));
    }
    // Noted first: the program may look as soon as the point is raised.
    note(shared, held.frame, |seen| seen.released = Some(now));
    shared.kit.raise(&held.release);
}

fn note(shared: &Shared, frame: u32, how: impl FnOnce(&mut FrameSeen)) {
    if let Some(seen) = shared.seen().frames.get_mut(frame as usize - 1) {
        how(seen);
    }
}

fn nanos_of(refresh: Duration) -> u64 {
    u64::try_from(refresh.as_nanos()).unwrap_or(u64::MAX).max(1)
}

/// The first refresh after `now`.
fn after(now: Timestamp, refresh: Duration) -> Timestamp {
    let refresh = nanos_of(refresh);
    Timestamp::from_nanos((now.as_nanos() / refresh + 1) * refresh)
}

fn millis(now: Timestamp) -> u32 {
    u32::try_from((now.as_nanos() / 1_000_000) & 0xffff_ffff).unwrap_or(0)
}
