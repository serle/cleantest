//! What a test writes of its compositor: how it behaves, what its user does and when, and what
//! goes wrong ([`Scene`]).

use core::{fmt, ops::RangeInclusive, str::FromStr, time::Duration};
use std::collections::BTreeMap;

use cleantest_sim::device::duration;
use serde::{Deserialize, Deserializer, de::Error as _};
use serde_yaml_ng::{Value, with::singleton_map_recursive};

use crate::keys::KeyName;

/// A scene that could not be read; the message names the key.
#[derive(Debug, thiserror::Error)]
#[error("the scene could not be read: {source}")]
pub struct SceneError {
    #[from]
    source: serde_yaml_ng::Error,
}

/// A compositor, the script its user plays, and its faults.
///
/// ```
/// use cleantest_sim_wayland::Scene;
///
/// let scene = Scene::from_yaml(
///     "
///     compositor:
///       refresh: 72Hz
///       release: { order: seeded, hold: 0..3 }
///     script:
///       - { at: 50ms, focus: memory-viewer }
///       - { at: 60ms, key: { press: KEY_RIGHT, for: 900ms } }
///       - { at: 80ms, click: { at: [412, 80], button: left } }
///       - { at: 100ms, resize: { to: [1200, 700], states: [maximised] } }
///     faults:
///       release: [ { frame: 3, is: never } ]
///     ",
/// )?;
/// assert_eq!(scene.script.len(), 4);
/// let error = Scene::from_yaml("script: [ { at: 1ms, focuss: viewer } ]").expect_err("no such step");
/// assert!(error.to_string().contains("focuss"));
/// # Ok::<(), cleantest_sim_wayland::SceneError>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Scene {
    /// How it behaves.
    pub compositor: Desktop,
    /// What its user does, by the world's clock, counted from the compositor's start.
    pub script: Vec<Step>,
    /// What goes wrong.
    pub faults: Faults,
}

impl Scene {
    /// Reads a scene from YAML, in the shape of this type.
    ///
    /// # Errors
    ///
    /// YAML that does not parse, or a key or step this type does not have; the message names it.
    pub fn from_yaml(text: &str) -> Result<Self, SceneError> {
        let value = Value::deserialize(serde_yaml_ng::Deserializer::from_str(text))?;
        if value.is_null() {
            return Ok(Self::default());
        }
        Ok(singleton_map_recursive::deserialize(value)?)
    }
}

/// How the compositor behaves. The defaults are those of `cosmic-comp`, where it was seen.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Desktop {
    /// How often its monitor is refreshed: `72Hz`.
    pub refresh: Refresh,
    /// When it gives a picture back.
    pub release: Release,
    /// What it answers a window that asks for a title bar.
    pub title_bar: TitleBar,
    /// Its keyboard and pointer.
    pub seat: Seat,
    /// Whether it calls every window tiled on all four sides, as `cosmic-comp` does by default.
    pub all_tiled: bool,
    /// The globals it does not offer.
    pub absent: Vec<String>,
    /// The monitor, in a window's units.
    pub screen: [u32; 2],
    /// The monitor's scale: 1.5 shows a window of 100 units on 150 pixels.
    pub scale: f64,
    /// The size its first configure says; `[0, 0]` leaves it to the window.
    pub first_size: [u32; 2],
    /// What its draws start from.
    pub seed: u64,
}

impl Default for Desktop {
    fn default() -> Self {
        Self {
            refresh: Refresh(Duration::from_nanos(16_666_667)),
            release: Release::default(),
            title_bar: TitleBar::Granted,
            seat: Seat::default(),
            all_tiled: true,
            absent: Vec::new(),
            screen: [2560, 1440],
            scale: 1.0,
            first_size: [0, 0],
            seed: 0,
        }
    }
}

/// The time between two refreshes, written as a frequency: `60Hz`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refresh(pub Duration);

impl<'de> Deserialize<'de> for Refresh {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        let hertz = text.strip_suffix("Hz").and_then(|n| n.trim().parse::<f64>().ok());
        match hertz.filter(|n| (1.0..=1000.0).contains(n)) {
            Some(n) => Ok(Self(Duration::from_secs_f64(1.0 / n))),
            None => Err(D::Error::custom(format!("`{text}` is no refresh rate, as `60Hz` is"))),
        }
    }
}

/// A least and a most count, both included: `0..3`, or one number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// The least.
    pub least: u32,
    /// The most.
    pub most: u32,
}

impl Span {
    /// The counts of it.
    #[must_use]
    pub const fn range(self) -> RangeInclusive<u32> {
        self.least..=self.most
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.least, self.most)
    }
}

impl FromStr for Span {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        let (least, most) = text.split_once("..").unwrap_or((text, text));
        match (least.trim().parse(), most.trim().parse()) {
            (Ok(least), Ok(most)) if least <= most => Ok(Self { least, most }),
            _ => Err(format!("`{text}` is no count or range, as `0..3` is")),
        }
    }
}

impl<'de> Deserialize<'de> for Span {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Value::deserialize(d)? {
            Value::Number(n) => n.to_string().parse(),
            Value::String(text) => text.parse(),
            other => Err(format!("{other:?} is no count or range")),
        }
        .map_err(D::Error::custom)
    }
}

/// When a picture is given back, once its successor is on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Release {
    /// Whether one may overtake another.
    pub order: Order,
    /// How many more refreshes it is kept, drawn for each from the seed.
    pub hold: Span,
}

impl Default for Release {
    fn default() -> Self {
        Self {
            order: Order::InOrder,
            hold: Span { least: 0, most: 0 },
        }
    }
}

/// The order pictures are given back in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    /// As they were shown.
    InOrder,
    /// Each when its own time is up.
    Seeded,
}

/// What a window that asks for a title bar is answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleBar {
    /// What it asked for.
    Granted,
    /// "Draw it yourself."
    Refused,
}

/// The keyboard and the pointer.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Seat {
    /// The name of the keyboard's layout. The keymap sent holds the name and no keys.
    pub keymap: String,
    /// How a held key is to repeat: the client's work.
    pub repeat: Repeat,
}

impl Default for Seat {
    fn default() -> Self {
        Self {
            keymap: "gb".into(),
            repeat: Repeat::default(),
        }
    }
}

/// How a held key repeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repeat {
    /// Times a second; 0 for never.
    pub rate: u16,
    /// After how long.
    #[serde(deserialize_with = "duration::deserialize")]
    pub delay: Duration,
}

impl Default for Repeat {
    fn default() -> Self {
        Self {
            rate: 25,
            delay: Duration::from_millis(600),
        }
    }
}

/// One step of the script: when, and what.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// When, counted from the compositor's start.
    pub at: Duration,
    /// What happens.
    pub act: Act,
}

impl<'de> Deserialize<'de> for Step {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct At(#[serde(deserialize_with = "duration::deserialize")] Duration);
        let mut keys = BTreeMap::<String, Value>::deserialize(d)?;
        let at = keys.remove("at").ok_or_else(|| D::Error::missing_field("at"))?;
        let At(at) = At::deserialize(at).map_err(D::Error::custom)?;
        if keys.len() != 1 {
            let names: Vec<_> = keys.into_keys().collect();
            return Err(D::Error::custom(format!("a step is `at:` and one thing that happens, not {names:?}")));
        }
        // One that takes nothing is written alone: `{ at: 1s, point_away }`.
        let act = match keys.pop_first() {
            Some((name, Value::Null)) => Value::String(name),
            other => Value::Mapping(other.into_iter().map(|(k, v)| (Value::String(k), v)).collect()),
        };
        let act = singleton_map_recursive::deserialize(act).map_err(D::Error::custom)?;
        Ok(Self { at, act })
    }
}

/// A place in a window, in its units, from its upper left corner.
pub type At = [f32; 2];

/// What happens: what the user does, and what the compositor does of itself.
///
/// A window is named by its program (`app`). Where `on` is left out, it is the one the pointer is
/// over, or else the first that was opened.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Act {
    /// The window has the keyboard.
    Focus(String),
    /// The window has it no more.
    Unfocus(String),
    /// A key goes down, and up again after a time.
    Key(KeyPress),
    /// The pointer comes to a place.
    Point(Point),
    /// The pointer leaves every window.
    PointAway,
    /// A button goes down and up at a place.
    Click(Press),
    /// A button goes down at a place, and stays.
    Press(Press),
    /// A button goes up: what the user was moving or resizing is dropped.
    Lift(Button),
    /// The wheel turns, or two fingers slide.
    Scroll(Scroll),
    /// The window gets a size and states.
    Resize(Resize),
    /// The window goes out of sight.
    Hide(String),
    /// It can be seen again.
    Show(String),
    /// The user presses its close button.
    CloseAsked(String),
    /// The monitor gets another scale.
    Rescale(f64),
    /// The compositor asks whether the program is alive, and ends the connection where no answer
    /// comes for that long.
    #[serde(deserialize_with = "duration::deserialize")]
    Ping(Duration),
    /// The seat loses its keyboard or its pointer, or gets it back.
    SeatHas(SeatHas),
    /// A global is taken back.
    Withdraw(String),
    /// The compositor refuses something the program did not do.
    Error(Refuse),
    /// It sends what is no message of the protocol.
    Malformed(Malformed),
    /// It reads nothing for that long.
    #[serde(deserialize_with = "duration::deserialize")]
    StopReading(Duration),
    /// The pointer moves that often at once, with a key down and up at the end.
    InputFlood(u32),
    /// It exits: every connection closes. A new one starts after the time given.
    Die(Die),
}

/// A key that goes down and up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyPress {
    /// Which, by the kernel's name: `KEY_RIGHT`.
    pub press: KeyName,
    /// How long it is held.
    #[serde(default = "tap", rename = "for", deserialize_with = "duration::deserialize")]
    pub held: Duration,
}

const fn tap() -> Duration {
    Duration::from_millis(50)
}

/// Where the pointer comes to.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    /// The place.
    pub to: At,
    /// The window's program.
    #[serde(default)]
    pub on: Option<String>,
}

/// Where a button goes down.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Press {
    /// The place.
    pub at: At,
    /// Which.
    #[serde(default)]
    pub button: Button,
    /// The window's program.
    #[serde(default)]
    pub on: Option<String>,
}

/// A button of the pointer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    /// The left one.
    #[default]
    Left,
    /// The right one.
    Right,
    /// The wheel.
    Middle,
}

impl Button {
    pub(crate) const fn code(self) -> u32 {
        match self {
            Self::Left => 0x110,
            Self::Right => 0x111,
            Self::Middle => 0x112,
        }
    }
}

/// How far something scrolls: right and down are positive.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scroll {
    /// The wheel, by steps of it.
    Wheel([i32; 2]),
    /// Two fingers on a touchpad, by a distance, and lifted.
    Fingers([f32; 2]),
}

/// A size and states a window gets.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resize {
    /// The size; `[0, 0]` leaves it to the window.
    pub to: [u32; 2],
    /// What the window is from then on.
    #[serde(default)]
    pub states: Vec<State>,
    /// The window's program.
    #[serde(default)]
    pub on: Option<String>,
}

/// What a window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// It fills the desktop, and must have the size it is given.
    Maximised,
    /// It fills the monitor.
    Fullscreen,
    /// Its user drags an edge.
    Resizing,
}

impl State {
    pub(crate) const fn code(self) -> u32 {
        use devlib_wayland::wire::xdg_toplevel::state;
        match self {
            Self::Maximised => state::MAXIMIZED,
            Self::Fullscreen => state::FULLSCREEN,
            Self::Resizing => state::RESIZING,
        }
    }
}

/// What the seat has from now on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatHas {
    /// A keyboard.
    pub keyboard: bool,
    /// A pointer.
    pub pointer: bool,
}

/// A protocol error out of nowhere.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refuse {
    /// The interface of the object it is about.
    pub interface: String,
    /// The error's number there.
    pub code: u32,
}

/// Bytes or descriptors that are not the protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Malformed {
    /// A message shorter than its own header.
    ShortLength,
    /// A message its interface does not have.
    UnknownOpcode,
    /// A message about an object nobody made.
    UnknownObject,
    /// A format table without its file.
    NoDescriptor,
    /// More descriptors at once than any message has.
    ExtraDescriptors,
    /// A format outside the table.
    TableIndex,
}

/// How the compositor exits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Die {
    /// After how long a new one listens; none for never.
    #[serde(deserialize_with = "some_duration")]
    pub back_after: Option<Duration>,
    /// Whether it raises the release points of what it holds first.
    pub releases: bool,
}

fn some_duration<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Duration>, D::Error> {
    duration::deserialize(d).map(Some)
}

/// What goes wrong by count rather than by time. Frames and images are counted from 1, over the
/// compositor's life.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Faults {
    /// How a frame's picture is given back.
    pub release: Vec<FrameFault>,
    /// The images that are refused.
    pub import_failed: Vec<u32>,
    /// The commit with a picture at which the compositor exits, and how.
    pub die_at: Option<DieAt>,
    /// How many bytes it sends at once.
    pub split: Option<Span>,
    /// Whether a destroyed object gets one more event, with a descriptor where it has such.
    pub late_event_after_destroy: bool,
    /// Whether a window that stops being maximised or fullscreen is told, 30 ms after its old
    /// size, the size of its last picture, whatever that is. `cosmic-comp` does so as its panel
    /// changes height: a program that has not drawn its old size by then is left with the
    /// monitor's. And whether a window that leaves fullscreen gets the size it was last told
    /// before, as there, and not the one it then had.
    pub stale_restore: bool,
}

/// How one frame's picture is given back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameFault {
    /// Which frame.
    pub frame: u32,
    /// How.
    pub is: ReleaseFault,
}

/// How a picture is given back, where it is not as it should be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseFault {
    /// Not at all.
    Never,
    /// At the commit, before the picture is drawn: as by a compositor that never reads it.
    Early,
    /// After the next frame's.
    Reversed,
    /// That many refreshes late.
    Late(u32),
}

/// An exit at a commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DieAt {
    /// The commit with a picture, from 1.
    pub commit: u32,
    /// How.
    #[serde(default)]
    pub how: Die,
}
