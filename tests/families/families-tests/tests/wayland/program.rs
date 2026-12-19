//! What a program meets: its user, by a script ([`input`], [`windows`]), and a compositor that
//! goes wrong ([`faults`]).

mod faults;
mod input;
mod processes;
mod windows;

use core::time::Duration;

use cleantest_contract::SimWorld;
use cleantest_sim_wayland::{
    Seen, SimCompositor,
    conformance::{Picture as _, Pictures as _, SimPicture, SimPictures},
};
use devlib_wayland::{Compositor, CompositorSpec, Event, Frame, FrameId, Image, PollError, RequestError, Seat, Size, Window, WindowSpec};
use worldports::{Timestamp, prelude::*};

use super::{runs, scene};

/// Runs `test` with the compositor of `yaml`, over eight seeds.
#[track_caller]
fn with(name: &str, yaml: &'static str, test: impl Fn(&SimWorld, &SimCompositor) + Clone + Send + Sync + 'static) {
    with_seen(name, yaml, move |w, desktop| {
        test(w, &desktop);
        desktop.stop().assert_clean();
    });
}

/// As [`with`], for a test that looks at what was found.
#[track_caller]
fn with_seen(name: &str, yaml: &'static str, test: impl Fn(&SimWorld, SimCompositor) + Clone + Send + Sync + 'static) {
    runs(name, move |w, _| {
        let desktop = SimCompositor::start(&w, scene(yaml));
        test(&w, desktop);
    });
}

const SIZE: Size = Size::new(240, 150);
/// The pictures' size: small, for a compositor that looks at all of one at every refresh.
const ROOM: Size = Size::new(450, 300);

/// A program with one window and three pictures.
struct Program {
    w: SimWorld,
    shown: Vec<(SimPicture, Image<SimWorld>)>,
    window: Window<SimWorld>,
    comp: Compositor<SimWorld>,
    /// A turn to draw that found no picture free.
    owes: bool,
    turn: u64,
}

fn soon(w: &SimWorld) -> Timestamp {
    w.clock().now() + Duration::from_secs(5)
}

fn connect(w: &SimWorld) -> Compositor<SimWorld> {
    let spec = CompositorSpec {
        seat: Seat::KeyboardAndPointer,
        node: None,
    };
    Compositor::connect_by(w, spec, soon(w)).expect("a compositor").expect("in time")
}

impl Program {
    /// Its window, with a first picture shown.
    fn open(w: &SimWorld) -> Self {
        let comp = connect(w);
        let spec = WindowSpec::new("options", "SPX options", SIZE);
        let window = Window::open_by(&comp, spec, soon(w)).expect("a window").expect("in time");
        let pictures = SimPictures::new(w, Duration::ZERO);
        let shown = (0..3).map(|_| {
            let picture = pictures.make(&comp, ROOM).expect("a picture");
            // SAFETY: the picture is kept beside its image, and drawn only while that is free.
            let image = unsafe { comp.import_by(&picture.dma_buf(), picture.spec(), soon(w)) };
            (picture, image.expect("taken").expect("in time"))
        });
        let shown = shown.collect();
        let mut program = Self {
            w: w.clone(),
            shown,
            window,
            comp,
            owes: false,
            turn: 0,
        };
        program.show().expect("the first picture");
        program
    }

    /// Shows a free picture, and asks for the next turn to draw.
    fn show(&mut self) -> Result<FrameId, RequestError> {
        let size = self.window.pixels();
        let (picture, image) = self.shown.iter_mut().find(|(_, image)| image.is_free()).expect("a free picture");
        self.turn += 1;
        // SAFETY: the image is free.
        let fence = unsafe { picture.draw(self.turn, size) };
        assert!(fence.is_none(), "drawn at once");
        let part = devlib_wayland::Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        self.window.show(image, Frame::ready().part(part).ask_draw())
    }

    /// Reads events for that long, drawing at each turn: those that came.
    fn live(&mut self, for_long: Duration) -> Result<Vec<Event>, PollError> {
        let by = self.w.clock().now() + for_long;
        let mut came = Vec::new();
        while let Some(event) = self.comp.poll_by(by)? {
            self.owes |= matches!(event, Event::DrawNow { .. });
            if self.owes && self.shown.iter().any(|(_, image)| image.is_free()) {
                // The next look says why, where it could not be sent.
                self.owes = self.show().is_err();
            }
            came.push(event);
        }
        Ok(came)
    }

    /// Lives until the connection ends: why it did.
    fn die(&mut self) -> PollError {
        self.live(Duration::from_secs(5)).expect_err("the connection ends")
    }
}

/// Runs a program for three seconds: what came, and what the compositor saw.
fn lived(w: &SimWorld, desktop: SimCompositor) -> (Vec<Event>, Seen) {
    let mut program = Program::open(w);
    let came = program.live(Duration::from_secs(3)).expect("a connection");
    drop(program);
    (came, desktop.stop())
}
