//! A card's row in a `library_fakes!` block: its engine, with its type erased.

use core::{any::type_name, fmt};
use std::{boxed::Box, format, string::String};

use serde::{Deserialize as _, Deserializer, de, forward_to_deserialize_any};
use serde_json::Value;

use super::{
    AddressKind, Declared, Engine, Outbox,
    cards::{AnySlot, Rest, Slot},
    fault::PointRow,
};

/// Why a card was not made: the key refused, and what is wrong with it.
pub(crate) struct Unplugged {
    pub(crate) key: String,
    pub(crate) why: String,
}

type Plug = fn(usize, &Declared, Value, &mut Rest) -> Result<Box<dyn AnySlot>, Unplugged>;

/// One engine a block lists under `cards:`.
#[derive(Clone, Copy)]
pub struct CardRow {
    pub(crate) kind: &'static str,
    pub(crate) drivers: &'static [&'static str],
    pub(crate) points: &'static [PointRow],
    pub(crate) engine: fn() -> &'static str,
    /// The keys of an entry it reads; `None` when its keys' type does not list them.
    pub(crate) keys: fn() -> Option<&'static [&'static str]>,
    pub(crate) plug: Plug,
    pub(crate) each_process: bool,
    pub(crate) speaks: &'static [&'static str],
    pub(crate) address: Option<AddressKind>,
}

impl fmt::Debug for CardRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CardRow({}: {})", self.kind, (self.engine)())
    }
}

impl CardRow {
    /// The row of engine `E`; `library_fakes!` writes it.
    #[doc(hidden)]
    #[must_use]
    pub const fn __of<E: Engine>() -> Self {
        const { assert!(!E::EACH_PROCESS || E::SPEAKS.is_empty(), "an engine each process has one of its own of speaks on no link") };
        Self {
            kind: E::KIND,
            drivers: E::DRIVERS,
            points: E::POINTS,
            engine: type_name::<E>,
            keys: keys::<E>,
            plug: plug::<E>,
            each_process: E::EACH_PROCESS,
            speaks: E::SPEAKS,
            address: E::ADDRESS,
        }
    }
    /// Whether the engine serves an entry of `kind` whose driver is `driver`.
    pub(crate) fn serves(&self, kind: &str, driver: Option<&str>) -> bool {
        self.kind == kind && (self.drivers.is_empty() || driver.is_some_and(|d| self.drivers.contains(&d)))
    }
}

fn plug<E: Engine>(at: usize, card: &Declared, keys: Value, rest: &mut Rest) -> Result<Box<dyn AnySlot>, Unplugged> {
    let keys: E::Keys = serde_json::from_value(keys).map_err(|e| Unplugged {
        key: String::new(),
        why: format!("{e}"),
    })?;
    let mut held = std::collections::BTreeMap::new();
    let mut out = Outbox { at, held: &mut held, rest };
    let engine = E::plug(card, keys, &mut out).map_err(|e| Unplugged {
        key: e.key().into(),
        why: e.why().into(),
    })?;
    Ok(Box::new(Slot { engine, held }))
}

/// Asks a type which fields it reads, and gives it nothing: serde hands a structure's field names
/// over before it reads a value.
struct Fields<'a>(&'a mut Option<&'static [&'static str]>);

impl<'de> Deserializer<'de> for Fields<'_> {
    type Error = de::value::Error;

    fn deserialize_any<V: de::Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
        Err(de::Error::custom("nothing to read"))
    }
    fn deserialize_struct<V: de::Visitor<'de>>(self, _: &'static str, fields: &'static [&'static str], _: V) -> Result<V::Value, Self::Error> {
        *self.0 = Some(fields);
        Err(de::Error::custom("nothing to read"))
    }
    fn deserialize_newtype_struct<V: de::Visitor<'de>>(self, _: &'static str, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_newtype_struct(self)
    }
    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf option
        unit unit_struct seq tuple tuple_struct map enum identifier ignored_any
    }
}

fn keys<E: Engine>() -> Option<&'static [&'static str]> {
    let mut fields = None;
    let _ = E::Keys::deserialize(Fields(&mut fields));
    fields
}
