//! What goes wrong with UDP datagrams between their sender and their receiver, declared at one
//! point that is no call: `world.faults: { net.datagram: { loss: 1%, reorder: 2 } }`.

use std::{format, string::String};

use serde::Deserialize;

use super::decl::FaultsDecl;
use crate::{WorldError, error::refused};

/// The point, under `world.faults`.
pub(super) const DATAGRAM: &str = "net.datagram";

/// How many parts a draw of a loss is out of: one is 0.0001%.
pub(crate) const WHOLE: u32 = 1_000_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    loss: Option<String>,
    reorder: Option<u8>,
}

/// The faults of the datagrams' way. The default does nothing, and draws nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WireFaults {
    /// The part of the datagrams lost, of [`WHOLE`].
    pub(crate) loss: u32,
    /// The most later datagrams that overtake one.
    pub(crate) reorder: u8,
}

impl WireFaults {
    /// Reads what `world.faults` says of datagrams.
    pub(crate) fn of(decl: &FaultsDecl) -> Result<Self, WorldError> {
        let Some((_, value)) = decl.raw().find(|(point, _)| *point == DATAGRAM) else {
            return Ok(Self::default());
        };
        let at = |key: &str| format!("world.faults.{DATAGRAM}{key}");
        let w = Written::deserialize(value).map_err(|e| refused(at(""), format!("{e}; write `{{ loss: 1%, reorder: 2 }}`, either or both")))?;
        if w.loss.is_none() && w.reorder.is_none() {
            return Err(refused(at(""), "it says nothing: write `{ loss: 1%, reorder: 2 }`, either or both"));
        }
        if w.reorder == Some(0) {
            return Err(refused(at(".reorder"), "at least one later datagram overtakes; without the key none does"));
        }
        let loss = match w.loss {
            Some(text) => parts_of(&text).ok_or_else(|| refused(at(".loss"), format!("`{text}` is no part of the datagrams: write a percentage from 0.0001% to 100%")))?,
            None => 0,
        };
        Ok(Self {
            loss,
            reorder: w.reorder.unwrap_or(0),
        })
    }

    /// Whether anything is declared.
    pub(crate) fn any(self) -> bool {
        self != Self::default()
    }
}

/// `1%` or `0.05%` in parts of [`WHOLE`]: above none, at most all, to four decimals.
pub(crate) fn parts_of(text: &str) -> Option<u32> {
    let (whole, part) = text.strip_suffix('%')?.split_once('.').unwrap_or((text.strip_suffix('%')?, "0"));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || !digits(part) || part.len() > 4 {
        return None;
    }
    let parts = whole.parse::<u32>().ok()?.checked_mul(WHOLE / 100)?.checked_add(format!("{part:0<4}").parse().ok()?)?;
    (1..=WHOLE).contains(&parts).then_some(parts)
}

#[cfg(test)]
mod tests {
    use super::{WHOLE, parts_of};

    #[test]
    fn a_loss_is_a_percentage_above_none_and_at_most_all() {
        assert_eq!(["1%", "0.05%", "100%", "0.0001%"].map(parts_of), [Some(10_000), Some(500), Some(WHOLE), Some(1)]);
        assert_eq!(["0%", "101%", "100.1%", "1", "-1%", "%", ".5%", "1.%", "0.00001%", "1e1%"].map(parts_of), [None; 10]);
    }
}
