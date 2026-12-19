//! One device that two libraries drive, as a GPU is CUDA's and Vulkan's: an engine for each, on
//! one entry. [`Left`] and [`Right`] share the driver `toy_pair`; two more engines clash with
//! `Left` on drivers of their own, one over a key and one over a fault point.

use core::marker::PhantomData;

use cleantest_sim::{
    device::{Declared, Engine, FaultPoint, Outbox, PointRow, Turn},
    provider::KeysError,
};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};

/// What sets one engine of the device apart from another.
pub trait Side: Send + 'static {
    /// Its keys in the device's entry.
    type Keys: DeserializeOwned + Into<u64>;
    /// The drivers it serves.
    const DRIVERS: &'static [&'static str];
    /// Its fault points.
    const POINTS: &'static [PointRow];
}

/// One library's half of the device: it holds what its key said, and draws one number.
#[derive(Debug)]
pub struct Half<S> {
    /// What its key said.
    pub key: u64,
    /// A number of its own stream.
    pub drawn: u64,
    /// How many pieces of work have run.
    pub ran: u32,
    side: PhantomData<fn() -> S>,
}

impl<S: Side> Engine for Half<S> {
    const KIND: &'static str = "nic";
    const DRIVERS: &'static [&'static str] = S::DRIVERS;
    const POINTS: &'static [PointRow] = S::POINTS;
    type Keys = S::Keys;
    type Work = ();

    fn plug(_: &Declared, keys: S::Keys, out: &mut Outbox<'_, Self>) -> Result<Self, KeysError> {
        Ok(Self {
            key: keys.into(),
            drawn: out.draw(0..u64::MAX),
            ran: 0,
            side: PhantomData,
        })
    }
    fn look(&mut self, _: &Turn<'_>, _: &mut Outbox<'_, Self>) {}
    fn run(&mut self, (): (), _: &mut Outbox<'_, Self>) {
        self.ran += 1;
    }
}

macro_rules! sides {
    ($($(#[$doc:meta])* $name:ident: { drivers: $drivers:expr, key: $keys:ident { $key:ident }, point: $point:ident $at:literal })*) => {$(
        $(#[$doc])*
        #[derive(Debug)]
        pub enum $name {}

        /// Its one key.
        #[derive(Debug, Default, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct $keys {
            $key: u64,
        }
        impl From<$keys> for u64 {
            fn from(keys: $keys) -> Self {
                keys.$key
            }
        }

        /// Its one fault point, whose one outcome is `stop`.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct $point;
        impl FaultPoint for $point {
            const NAME: &'static str = $at;
            const OUTCOMES: &'static [&'static str] = &["stop"];
            fn outcome<'de, D: Deserializer<'de>>(_: &str, value: D) -> Result<Self, D::Error> {
                bool::deserialize(value).map(|_| Self)
            }
        }

        impl Side for $name {
            type Keys = $keys;
            const DRIVERS: &'static [&'static str] = &$drivers;
            const POINTS: &'static [PointRow] = &[$point::ROW];
        }
    )*};
}

sides! {
    /// The first library's half.
    Left: { drivers: ["toy_pair", "toy_one_key", "toy_one_point"], key: LeftKeys { left }, point: LeftPoint "left" }
    /// The second library's half.
    Right: { drivers: ["toy_pair"], key: RightKeys { right }, point: RightPoint "right" }
    /// It reads a key that `Left` reads.
    SameKey: { drivers: ["toy_one_key"], key: SameKeyKeys { left }, point: SameKeyPoint "other" }
    /// It has a fault point that `Left` has.
    SamePoint: { drivers: ["toy_one_point"], key: SamePointKeys { other }, point: SamePointPoint "left" }
}
