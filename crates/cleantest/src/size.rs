//! `Size`, a size as YAML writes it.

use cleantest_contract::{
    __private::{SIZE_FORMS, parse_size},
    Report, Sink,
};
use serde::{Deserialize, Deserializer, de};
use serde_yaml_ng::Value as Y;

/// A size as YAML writes it: `512`, `4k`, `2m`, `1g`, or `4KiB`, `2MiB`, `1GiB` (powers of 1024),
/// as the world's declarations read theirs. Reports as its byte count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Size(pub u64);
impl Report for Size {
    fn report(&self, out: Sink<'_>) {
        out.uint(self.0.into());
    }
}
impl<'de> Deserialize<'de> for Size {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let y = <Y as Deserialize>::deserialize(d)?;
        match &y {
            Y::Number(n) => n.as_u64().map(Size).ok_or_else(|| de::Error::custom("a size is a whole number of bytes")),
            Y::String(s) => parse_size(s).map(Size).ok_or_else(|| de::Error::custom(format!("`{s}` is not a size: {SIZE_FORMS}"))),
            _ => Err(de::Error::custom(format!("a size is a number or text: {SIZE_FORMS}"))),
        }
    }
}
