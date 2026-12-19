//! The cases in a window: one window, from its opening to its close.

use core::time::Duration;

use cleantest_conformance::{Stop, SuiteReport};
use devlib_wayland::{Event, Frame, FrameId, Image, Limits, Mode, Rect, RequestError, Seat, Size, States, Window, WindowSpec};
use worldports::{Timestamp, prelude::*};

use super::{
    Case, Pictures, Restores, Rig,
    bench::{Bench, SOON, refused, unmade},
    ensure, failed,
};

const FIRST: Size = Size { width: 800, height: 500 };
/// More than a person's monitor takes to hide, show or resize a window by an animation.
const SETTLED: Duration = Duration::from_millis(600);

/// A picture, and the compositor's image of it.
struct Shown<W: World, P> {
    picture: P,
    image: Image<W>,
}

/// When a frame was on the screen.
#[derive(Clone, Copy, Debug)]
struct Presented {
    at: Option<Timestamp>,
    refresh: Option<Duration>,
}

/// One window, with three pictures as large as it can get.
struct Stage<'w, W: World, P> {
    bench: Bench<'w, W>,
    window: Window<W>,
    shown: Vec<Shown<W, P>>,
    room: Size,
    turn: u64,
}

pub(super) fn run<W: World, P: Pictures<W>>(w: &W, pictures: &P, rig: &Rig, report: &mut SuiteReport) {
    let mut stage = match Stage::open(w, pictures) {
        Ok(stage) => stage,
        Err(stop) => return report.record("window", Err(stop)),
    };
    let stage_ref = &mut stage;
    report.record("window_first_size", stage_ref.first_size());
    report.record("window_shows", stage_ref.shows());
    report.record("window_gives_back", stage_ref.gives_back());
    report.record("window_asks_to_draw", stage_ref.asks_to_draw());
    report.record("window_keeps_pace", stage_ref.keeps_pace());
    report.record("window_burst", stage_ref.burst());
    report.record("window_part_and_damage", stage_ref.part_and_damage());
    report.record("window_set_size", stage_ref.set_size());
    report.record("window_limits_and_title", stage_ref.limits_and_title());
    report.record("window_tiled", stage_ref.tiled(rig));
    report.record("window_minimised", stage_ref.minimised());
    report.record("window_closes", stage.closes());
}

/// The cases of a window that fills the monitor and gets its size back, each in its own window.
pub(super) fn restores<W: World, P: Pictures<W>>(w: &W, pictures: &P, rig: &Rig, report: &mut SuiteReport) {
    let cases: [(_, &[Mode]); 3] = [
        ("window_maximised", &[Mode::Maximised]),
        ("window_fullscreen", &[Mode::Fullscreen]),
        ("window_maximised_then_fullscreen", &[Mode::Maximised, Mode::Fullscreen]),
    ];
    for (name, modes) in cases {
        let case = || {
            let mut stage = Stage::open(w, pictures)?;
            stage.settle()?;
            for mode in modes {
                stage.becomes(*mode, rig.restores)?;
            }
            stage.closes()
        };
        report.record(name, case());
    }
}

impl<'w, W: World, P: super::Picture<W>> Stage<'w, W, P> {
    fn open(w: &'w W, pictures: &impl Pictures<W, Picture = P>) -> Result<Self, Stop> {
        let bench = Bench::connect(w, Seat::KeyboardAndPointer)?;
        let spec = WindowSpec::new("cleantest-conformance", "The conformance cases", FIRST);
        let window = Window::open_by(&bench.comp, spec, bench.soon()).map_err(unmade("the window"))?;
        let window = window.ok_or_else(|| failed("the window got no size"))?;
        // No event tells how large a window may become before it is.
        let (now, most) = (window.pixels(), window.most_pixels().unwrap_or_default());
        let room = Size {
            width: now.width.max(most.width),
            height: now.height.max(most.height),
        };
        let mut stage = Self {
            bench,
            window,
            shown: Vec::new(),
            room,
            turn: 0,
        };
        for _ in 0..3 {
            stage.grow(pictures)?;
        }
        Ok(stage)
    }

    fn grow(&mut self, pictures: &impl Pictures<W, Picture = P>) -> Case {
        let comp = &self.bench.comp;
        let picture = pictures.make(comp, self.room)?;
        // SAFETY: the dma-buf holds an image of that spec, and `show` draws only in a free one.
        let taken = unsafe { comp.import_by(&picture.dma_buf(), picture.spec(), self.bench.soon()) };
        let image = taken.map_err(unmade("the import"))?.ok_or_else(|| failed("no answer to an import"))?;
        self.shown.push(Shown { picture, image });
        Ok(())
    }

    /// The place of the log from which a case's events come.
    fn mark(&self) -> usize {
        self.bench.log.len()
    }

    /// Draws the next picture in a free image and shows it: the frame, and which image.
    fn show(&mut self, asks: bool, changed: Option<&[Rect]>) -> Result<(FrameId, usize), Stop> {
        let by = self.bench.soon();
        let at = loop {
            if let Some(at) = self.shown.iter().position(|s| s.image.is_free()) {
                break at;
            }
            if !self.bench.next(by)? {
                return Err(failed(format!("none of three images came back in {SOON:?}")));
            }
        };
        self.turn += 1;
        let size = self.window.pixels();
        let size = Size {
            width: size.width.min(self.room.width),
            height: size.height.min(self.room.height),
        };
        let Shown { picture, image } = &mut self.shown[at];
        // SAFETY: the compositor has given the image back, or never had it.
        let drawn = unsafe { picture.draw(self.turn, size) };
        let mut frame = drawn.as_ref().map_or_else(Frame::ready, Frame::ready_at).part(Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        });
        if asks {
            frame = frame.ask_draw();
        }
        if let Some(changed) = changed {
            frame = frame.changed(changed);
        }
        let id = self.window.show(image, frame).map_err(refused("a frame"))?;
        ensure(!self.shown[at].image.is_free(), || "an image is free while it is shown".into())?;
        Ok((id, at))
    }

    /// Waits until frame `id` is on the screen.
    fn presented(&mut self, from: usize, id: FrameId) -> Result<Presented, Stop> {
        let answer = self.bench.wait(from, "a frame's time on the screen", |event| match *event {
            Event::Presented { frame, at, refresh, .. } if frame == id => Some(Some(Presented { at, refresh })),
            Event::Skipped { frame, .. } if frame == id => Some(None),
            _ => None,
        })?;
        answer.ok_or_else(|| failed("a frame with no successor was skipped"))
    }

    /// Waits until the frame on the screen is the window's size, after the window has settled.
    fn settle(&mut self) -> Case {
        self.bench.listen(SETTLED)?;
        let from = self.mark();
        let (id, _) = self.show(false, None)?;
        self.presented(from, id).map(drop)
    }

    fn first_size(&mut self) -> Case {
        let (size, pixels, scale) = (self.window.size(), self.window.pixels(), self.window.scale());
        ensure(size.width > 0 && size.height > 0, || format!("the size is {size:?}"))?;
        let near = |units: u32, pixels: u32| (f64::from(units) * scale - f64::from(pixels)).abs() <= 1.0;
        ensure(near(size.width, pixels.width) && near(size.height, pixels.height), || {
            format!("{size:?} at scale {scale} is {pixels:?}")
        })
    }

    fn shows(&mut self) -> Case {
        let from = self.mark();
        let before = self.bench.w.clock().now();
        let (id, _) = self.show(false, None)?;
        let Presented { at, refresh } = self.presented(from, id)?;
        let after = self.bench.w.clock().now();
        let at = at.ok_or_else(|| failed("its time is not on the world's clock"))?;
        // A compositor may tell of a refresh it has just asked for.
        let ahead = refresh.unwrap_or(Duration::from_millis(20));
        ensure(before <= at && at <= after + ahead, || format!("shown at {at:?}, between {before:?} and {after:?}"))
    }

    fn gives_back(&mut self) -> Case {
        let from = self.mark();
        let (first, at) = self.show(false, None)?;
        self.presented(from, first)?;
        let (second, _) = self.show(false, None)?;
        self.presented(from, second)?;
        let image = self.shown[at].image.id();
        let what = "the release of a picture that was replaced";
        let released = self.bench.wait(from, what, |event| match *event {
            Event::Released { frame, image, .. } if frame == first => Some(image),
            _ => None,
        })?;
        ensure(released == image, || format!("{released:?} came back for {image:?}"))?;
        ensure(self.shown[at].image.is_free(), || "it was told of, and is not free".into())
    }

    fn asks_to_draw(&mut self) -> Case {
        // What an earlier frame asked for is not this one's.
        self.settle()?;
        let from = self.mark();
        let (id, _) = self.show(true, None)?;
        self.draw_now(from)?;
        self.presented(from, id)?;
        self.bench.listen(Duration::from_millis(200))?;
        let many = self.draws(from);
        ensure(many == 1, || format!("one question was answered {many} times"))
    }

    fn draw_now(&mut self, from: usize) -> Case {
        self.bench.wait(from, "the time to draw", |event| matches!(event, Event::DrawNow { .. }).then_some(()))
    }

    fn draws(&self, from: usize) -> usize {
        self.bench.log[from..].iter().filter(|e| matches!(e, Event::DrawNow { .. })).count()
    }

    /// A second of frames, each drawn when it is asked for: one answer each, in order, and no two
    /// at one time.
    fn keeps_pace(&mut self) -> Case {
        const FRAMES: usize = 60;
        let from = self.mark();
        let mut ids = Vec::new();
        for _ in 0..FRAMES {
            let asked = self.mark();
            ids.push(self.show(true, None)?.0);
            self.draw_now(asked)?;
        }
        let last = ids[FRAMES - 1];
        let refresh = self.presented(from, last)?.refresh;
        let answered: Vec<_> = self.bench.log[from..]
            .iter()
            .filter_map(|event| match *event {
                Event::Presented { frame, at, .. } => Some((frame, Some(at))),
                Event::Skipped { frame, .. } => Some((frame, None)),
                _ => None,
            })
            .collect();
        let told: Vec<_> = answered.iter().map(|(id, _)| *id).collect();
        ensure(told == ids, || format!("{FRAMES} frames {ids:?} were answered {told:?}"))?;
        let times: Vec<_> = answered.iter().filter_map(|(_, at)| *at).flatten().collect();
        ensure(times.len() * 10 >= FRAMES * 9, || format!("only {} of {FRAMES} frames were on the screen", times.len()))?;
        // Half a refresh: a monitor of a variable rate, and a clock read beside the refresh.
        let least = refresh.unwrap_or_default() / 2;
        let close = times.windows(2).find(|two| two[1] <= two[0] || two[1].saturating_since(two[0]) < least);
        ensure(close.is_none(), || format!("two frames {close:?} apart, with {refresh:?} between refreshes"))?;
        // Some turns are missed on a busy machine, and not every second one.
        let (first, last) = (times[0], times[times.len() - 1]);
        let mean = last.saturating_since(first) / u32::try_from(times.len() - 1).unwrap_or(1);
        let slow = refresh.is_some_and(|refresh| mean * 4 > refresh * 7);
        ensure(!slow, || format!("a frame each {mean:?}, with {refresh:?} between refreshes"))
    }

    /// Three frames at once: each is answered once, the last is seen, and the others come back.
    fn burst(&mut self) -> Case {
        let from = self.mark();
        let mut ids = Vec::new();
        for _ in 0..3 {
            ids.push(self.show(false, None)?);
        }
        let (last, at) = ids[2];
        self.presented(from, last)?;
        for (id, _) in &ids[..2] {
            let what = "the release of an overtaken picture";
            self.bench.wait(from, what, |e| matches!(e, Event::Released { frame, .. } if frame == id).then_some(()))?;
        }
        for (id, _) in &ids {
            let answers = self.bench.log[from..]
                .iter()
                .filter(|e| matches!(e, Event::Presented { frame, .. } | Event::Skipped { frame, .. } if frame == id));
            let many = answers.count();
            ensure(many == 1, || format!("{id:?} was answered {many} times"))?;
        }
        let lit = self.bench.log[from..].iter().filter_map(|e| if let Event::Presented { at, .. } = e { *at } else { None });
        let lit: Vec<_> = lit.collect();
        ensure(lit.windows(2).all(|two| two[0] < two[1]), || format!("two frames became light at once: {lit:?}"))?;
        let refused = {
            let Shown { image, .. } = &self.shown[at];
            image.is_free() || matches!(self.window.show(image, Frame::ready()), Err(RequestError::StillHeld))
        };
        ensure(refused, || "a picture on the screen could be shown again".into())
    }

    fn part_and_damage(&mut self) -> Case {
        let from = self.mark();
        let changed = [Rect { x: 0, y: 0, width: 16, height: 16 }, Rect { x: 32, y: 32, width: 8, height: 8 }];
        let (id, _) = self.show(false, Some(&changed))?;
        self.presented(from, id).map(drop)
    }

    fn set_size(&mut self) -> Case {
        let before = self.window.size();
        for size in [Size { width: 640, height: 400 }, before] {
            self.window.set_size(size).map_err(refused("another size"))?;
            let from = self.mark();
            let (id, _) = self.show(false, None)?;
            self.presented(from, id)?;
            self.bench.listen(Duration::from_millis(200))?;
            ensure(self.window.size() == size, || format!("{:?}, where {size:?} was set", self.window.size()))?;
        }
        Ok(())
    }

    fn limits_and_title(&mut self) -> Case {
        let side = |width, height| Size { width, height };
        self.window.set_title("The conformance cases: limits").map_err(refused("a title"))?;
        self.window.set_limits(Limits::Between(side(400, 300), side(4000, 3000))).map_err(refused("limits"))?;
        self.settle()?;
        let outside = self.window.set_size(side(100, 100));
        ensure(matches!(outside, Err(RequestError::BadSize)), || format!("a size outside the limits: {outside:?}"))?;
        self.window.set_limits(Limits::Free).map_err(refused("no limits"))?;
        self.settle()
    }

    /// The window becomes `mode` and normal again.
    fn becomes(&mut self, mode: Mode, restores: Restores) -> Case {
        let has = |s: States| if mode == Mode::Fullscreen { s.fullscreen } else { s.maximised };
        let before = self.window.size();
        // The sizes told so far, where a compositor may go back to one of them. Not the newest
        // alone: one that is told again after `set_size` is no news, and its event has the size set.
        let goes_back = restores == Restores::AtFirst && mode == Mode::Fullscreen;
        let sizes = self.bench.log.iter().filter_map(|e| if let Event::Resized { size, .. } = e { Some(*size) } else { None });
        let said: Vec<_> = sizes.filter(|_| goes_back).collect();
        let start = self.mark();
        for (mode, wanted) in [(mode, true), (Mode::Normal, false)] {
            let from = self.mark();
            self.window.set_mode(mode).map_err(refused("a mode"))?;
            let what = if wanted { "the larger size" } else { "the normal size" };
            let told = self.bench.wait(from, what, |e| match e {
                Event::Resized { size, states, .. } if has(*states) == wanted => Some(*size),
                _ => None,
            })?;
            ensure(wanted || told == before || said.contains(&told), || {
                format!("{told:?} at first, {before:?} before; told {}", self.bench.sizes(0))
            })?;
            self.settle()?;
            if wanted {
                let now = self.window.size();
                ensure(now.width >= before.width && now.height >= before.height, || format!("{now:?}, from {before:?}"))?;
                let held = self.window.set_size(before);
                ensure(matches!(held, Err(RequestError::SizeHeld)), || format!("another size then: {held:?}"))?;
            }
        }
        if restores == Restores::AtFirst {
            self.window.set_size(before).map_err(refused("its old size"))?;
            self.settle()?;
            self.settle()?;
        }
        let after = self.window.size();
        ensure(after == before, || format!("{after:?} after it, {before:?} before; told {}", self.bench.sizes(start)))
    }

    fn tiled(&self, rig: &Rig) -> Case {
        let tiled = self.window.states().tiled;
        ensure(rig.tiled.is_none_or(|rig| rig == tiled), || format!("tiled: {tiled}, and the rig says {:?}", rig.tiled))
    }

    /// Out of sight, the window is soon asked to draw about once a second, or not at all. Not at
    /// once: the protocol only says that a compositor should avoid it, and one shows how the
    /// window goes, and may take a picture of it for its panel.
    fn minimised(&mut self) -> Case {
        self.window.set_mode(Mode::Minimised).map_err(refused("out of sight"))?;
        self.window.ask_draw().map_err(refused("a question"))?;
        let start = self.bench.w.clock().now();
        let from = self.mark();
        let mut seen = from;
        while self.bench.next(start + Duration::from_secs(6))? {
            if self.draws(seen) > 0 {
                seen = self.mark();
                self.show(true, None)?;
            }
        }
        let asked = self.bench.log.iter().zip(&self.bench.when).skip(from).filter(|(e, _)| matches!(e, Event::DrawNow { .. }));
        let times: Vec<_> = asked.map(|(_, when)| when.saturating_since(start)).collect();
        let late = times.iter().filter(|at| **at >= Duration::from_secs(3)).count();
        ensure(late <= 5, || format!("a window out of sight for 3 s was asked to draw {late} times in the 3 s after: {times:?}"))
    }

    /// Every picture comes back at the close, and the connection ends with nothing left.
    fn closes(self) -> Case {
        let Self { mut bench, window, shown, .. } = self;
        let from = bench.log.len();
        let id = window.id();
        window.begin_close();
        bench.wait(from, "the window's end", |e| matches!(e, Event::Closed { surface } if *surface == id).then_some(()))?;
        ensure(window.is_closed(), || "it was told of, and is not closed".into())?;
        let refused = window.ask_draw();
        ensure(matches!(refused, Err(RequestError::Closed)), || format!("a closed window: {refused:?}"))?;
        drop(window);
        for Shown { image, picture } in shown {
            ensure(image.is_free(), || "an image did not come back".into())?;
            image.destroy().map_err(|e| failed(format!("an image's end: {}", e.error())))?;
            drop(picture);
        }
        bench.close()
    }
}
