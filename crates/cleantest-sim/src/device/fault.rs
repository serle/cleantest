//! Faults on a card: a point is an enum whose variants are what can happen there, armed from a
//! scenario's `world.faults:` under the card's name.
//!
//! ```text
//!  world.faults:  { mlx5_0.cqe: { nth: 2, retry_exceeded: true } }
//!  engine:        match out.reach::<Cqe>() { Some(Cqe::RetryExceeded) => .., _ => .. }
//!  journal:       mlx5_0.cqe → retry_exceeded (world.faults)
//! ```

use core::{any::Any, fmt};
use std::{boxed::Box, format, string::String, string::ToString, vec, vec::Vec};

use serde::Deserializer;
use serde_json::{Map, Value};

/// A place in a card where a scenario may put a fault; the enum's variants are its outcomes.
///
/// ```
/// use cleantest_sim::device::FaultPoint;
/// use serde::{Deserialize, Deserializer, de::Error as _};
///
/// #[derive(Clone, Debug, PartialEq)]
/// enum Cqe { Drop, RetryExceeded }
///
/// impl FaultPoint for Cqe {
///     const NAME: &'static str = "cqe";
///     const OUTCOMES: &'static [&'static str] = &["drop", "retry_exceeded"];
///     fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
///         if !bool::deserialize(value)? {
///             return Err(D::Error::custom(format!("`{key}` has no value: write `{key}: true`")));
///         }
///         Ok(if key == "drop" { Self::Drop } else { Self::RetryExceeded })
///     }
/// }
/// assert_eq!(Cqe::ROW.outcomes(), ["drop", "retry_exceeded"]);
/// ```
pub trait FaultPoint: Clone + Send + Sync + Sized + 'static {
    /// The point's name in a fault's key: `cqe`.
    const NAME: &'static str;
    /// The keys of its outcomes, in the enum's order. None may be a word that says when or how a
    /// fault strikes, which a fault keeps for itself: `nth`, `after`, `times`, `path`, `of`,
    /// `thread`, `optional`, `fail`, `park`, `kill`, `short`, `truncate`, `at`, `when`, `lasts`,
    /// `chance`.
    ///
    /// ```compile_fail,E0080
    /// use cleantest_sim::device::{FaultPoint, PointRow};
    /// use serde::Deserializer;
    ///
    /// #[derive(Clone)]
    /// struct Late;
    /// impl FaultPoint for Late {
    ///     const NAME: &'static str = "late";
    ///     const OUTCOMES: &'static [&'static str] = &["lasts"];
    ///     fn outcome<'de, D: Deserializer<'de>>(_: &str, _: D) -> Result<Self, D::Error> {
    ///         Ok(Self)
    ///     }
    /// }
    /// const ROW: PointRow = Late::ROW;
    /// ```
    const OUTCOMES: &'static [&'static str];
    /// What [`Engine::POINTS`](super::Engine::POINTS) lists: `&[Cqe::ROW]`.
    const ROW: PointRow = PointRow::of::<Self>();

    /// Reads one outcome: `key` is one of [`OUTCOMES`](FaultPoint::OUTCOMES), and `value` is
    /// what the YAML has beside it, `true` for a variant with no field.
    ///
    /// # Errors
    ///
    /// When the value is not one the outcome takes.
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error>;
}

/// Reads an outcome of `P` into the world's armed list.
type Read = fn(&str, Value) -> Result<Box<dyn Any + Send + Sync>, String>;

/// One point of an engine, as [`Engine::POINTS`](super::Engine::POINTS) lists it.
#[derive(Clone, Copy)]
pub struct PointRow {
    name: &'static str,
    outcomes: &'static [&'static str],
    read: Read,
}

impl fmt::Debug for PointRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PointRow").field("name", &self.name).field("outcomes", &self.outcomes).finish()
    }
}

fn read<P: FaultPoint>(key: &str, value: Value) -> Result<Box<dyn Any + Send + Sync>, String> {
    P::outcome(key, value).map(|p| Box::new(p) as Box<dyn Any + Send + Sync>).map_err(|e| e.to_string())
}

impl PointRow {
    /// Returns the row of point `P`.
    ///
    /// # Panics
    ///
    /// When an outcome of `P` is a word of the fault itself ([`FaultPoint::OUTCOMES`]): a compile
    /// error where the row is a constant, as [`FaultPoint::ROW`] is.
    #[must_use]
    pub const fn of<P: FaultPoint>() -> Self {
        let mut i = 0;
        while i < P::OUTCOMES.len() {
            assert!(
                !is_reserved(P::OUTCOMES[i]),
                "an outcome of a card's fault may not be named `nth`, `after`, `times`, `path`, `of`, `thread`, `optional`, `fail`, `park`, `kill`, `short`, `truncate`, `at`, `when`, `lasts` or `chance`: those words say when and how a fault strikes"
            );
            i += 1;
        }
        Self {
            name: P::NAME,
            outcomes: P::OUTCOMES,
            read: read::<P>,
        }
    }
    /// Returns the point's name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }
    /// Returns the keys of its outcomes.
    #[must_use]
    pub const fn outcomes(&self) -> &'static [&'static str] {
        self.outcomes
    }
}

/// A fault armed on a card's point: the arrival it hits (every one without `nth`), the outcome's
/// key for the journal, and the outcome.
#[derive(Debug)]
pub(crate) struct Armed {
    pub(crate) point: &'static str,
    pub(crate) nth: Option<u64>,
    pub(crate) key: String,
    pub(crate) outcome: Box<dyn Any + Send + Sync>,
}

/// The keys of a fault that say when and how it strikes: none may be an outcome's. A card's fault
/// reads `nth` of them, a call's fault most, and `at`, `when`, `lasts` and `chance` none yet.
const RESERVED: [&str; 16] = [
    "nth", "after", "times", "path", "of", "thread", "optional", "fail", "park", "kill", "short", "truncate", "at", "when", "lasts", "chance",
];

/// Whether `key` is one of [`RESERVED`].
const fn is_reserved(key: &str) -> bool {
    let mut i = 0;
    while i < RESERVED.len() {
        if same(key.as_bytes(), RESERVED[i].as_bytes()) {
            return true;
        }
        i += 1;
    }
    false
}

const fn same(a: &[u8], b: &[u8]) -> bool {
    let mut i = 0;
    while i < a.len() && i < b.len() && a[i] == b[i] {
        i += 1;
    }
    i == a.len() && i == b.len()
}

/// Reads the faults declared at a card's point: one fault or a list,
/// each `nth` and one outcome of the point's.
pub(crate) fn arm(row: &PointRow, value: Value) -> Result<Vec<Armed>, String> {
    let list = match value {
        Value::Array(list) => list,
        one => vec![one],
    };
    let mut armed: Vec<Armed> = Vec::new();
    for fault in list {
        let Value::Object(mut fault) = fault else {
            return Err(format!("a fault is a mapping (`{{ nth: 2, {}: .. }}`)", row.outcomes.first().copied().unwrap_or("..")));
        };
        let nth = match fault.remove("nth") {
            None => None,
            Some(v) => match v.as_u64() {
                Some(n @ 1..) => Some(n),
                _ => return Err("`nth` counts arrivals from 1".to_string()),
            },
        };
        if let Some(k) = fault.keys().find(|k| is_reserved(k)) {
            return Err(format!(
                "`{k}` is reserved in a fault and no card reads it; a card's fault takes `nth` and one outcome of {:?}",
                row.outcomes
            ));
        }
        let (key, outcome) = one_outcome(row, fault)?;
        if armed.iter().any(|a| a.nth == nth || a.nth.is_none() || nth.is_none()) {
            return Err("two faults of the list hit one arrival".to_string());
        }
        let outcome = (row.read)(&key, outcome).map_err(|e| format!("`{key}`: {e}"))?;
        armed.push(Armed { point: row.name, nth, key, outcome });
    }
    Ok(armed)
}

fn one_outcome(row: &PointRow, mut fault: Map<String, Value>) -> Result<(String, Value), String> {
    let mut keys = fault.keys().cloned();
    let (Some(key), None) = (keys.next(), keys.next()) else {
        return Err(format!("needs one outcome of {:?}", row.outcomes));
    };
    if !row.outcomes.contains(&key.as_str()) {
        return Err(format!("`{key}` is no outcome of `{}`; it has {:?}", row.name, row.outcomes));
    }
    let value = fault.remove(&key).unwrap_or(Value::Null);
    if value == Value::Bool(false) {
        return Err(format!("`{key}` has no value: write `{key}: true`, or leave the fault out"));
    }
    Ok((key, value))
}

#[cfg(test)]
mod tests {
    use core::any::Any;
    use std::{boxed::Box, format, string::String};

    use serde_json::{Value, json};

    use super::{PointRow, arm};

    fn any(_: &str, _: Value) -> Result<Box<dyn Any + Send + Sync>, String> {
        Ok(Box::new(()))
    }

    const LINK: PointRow = PointRow {
        name: "link",
        outcomes: &["down"],
        read: any,
    };

    #[test]
    fn a_cards_fault_reads_no_word_of_when_but_nth() {
        assert!(arm(&LINK, json!({ "nth": 2, "down": true })).is_ok());
        for key in ["after", "times", "at", "when", "lasts", "chance"] {
            let said = arm(&LINK, json!({ key: 1, "down": true })).expect_err(key);
            assert!(said.contains(&format!("`{key}` is reserved in a fault")), "{said}");
        }
    }
}
