//! The canonical value both sides of a comparison become, and the comparison itself.
//!
//! One engine: a YAML literal is read into a [`Canon`] once, a Rust operand
//! is a [`Canon`] already (never written out as YAML text), and both meet in [`v_eq`] and
//! [`v_ord`]. A string operand is read by the actual's type there, the same way from either
//! side: as a duration against a duration, an integer or size against an integer, hex against
//! bytes.

use core::{fmt, time::Duration};

use crate::value::compare::{printable, spaced_hex};

/// The canonical value: what a `Report` writes and a YAML expectation is read into, so the
/// engine compares the two as one kind of value.
#[derive(Clone, Debug, PartialEq)]
#[doc(hidden)]
pub enum Canon {
    Null,
    Bool(bool),
    /// Every integer that fits `i128`.
    Int(i128),
    /// An integer above `i128::MAX` (a `u128`): never clamped, compared exactly.
    Big(u128),
    Float(f64),
    Str(String),
    /// A value that reported as text (`Sink::text`, `Sink::ordered`): equal by its text,
    /// ordered only by its own type's `PartialOrd`. The type's name, when known.
    Text(String, &'static str),
    Bytes(Vec<u8>),
    Dur(Duration),
    Slot(&'static str, u32),
    List(Vec<Canon>),
    Map(Vec<(Canon, Canon)>),
    /// A `Report` that wrote nothing: every comparison with it fails, naming the type.
    Unwritten(&'static str),
}

impl fmt::Display for Canon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => f.write_str("null"),
            Self::Bool(b) => write!(f, "{b}"),
            Self::Int(i) => write!(f, "{i}"),
            Self::Big(u) => write!(f, "{u}"),
            Self::Float(x) => write!(f, "{x:?}"),
            Self::Str(s) | Self::Text(s, _) => f.write_str(s),
            // A quoted string when every byte is printable ASCII or `\r`, `\n`, `\t`;
            // spaced hex otherwise, as `{ $hex: "…" }` writes it.
            Self::Bytes(b) => match printable(b) {
                Some(s) => write!(f, "{s:?}"),
                None => f.write_str(&spaced_hex(b)),
            },
            Self::Dur(d) => f.write_str(&show_duration(*d)),
            Self::Slot(c, n) => write!(f, "{c}#{n}"),
            Self::List(l) => {
                f.write_str("[")?;
                for (i, v) in l.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{v}")?;
                }
                f.write_str("]")
            }
            Self::Unwritten(t) => write!(f, "nothing (`{t}`'s Report wrote no value)"),
            Self::Map(m) => {
                f.write_str("{ ")?;
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{k}: {v}")?;
                }
                f.write_str(" }")
            }
        }
    }
}

impl Canon {
    /// The text of a string-like value: a string, or a value reported as text.
    fn text(&self) -> Option<&str> {
        match self {
            Self::Str(s) | Self::Text(s, _) => Some(s),
            _ => None,
        }
    }
    /// An unsigned integer, without clamping.
    fn uint(u: u128) -> Self {
        i128::try_from(u).map_or(Self::Big(u), Self::Int)
    }
}

mod canon;
mod compare;
mod convert;
mod engine;
mod grammar;
mod layout;
#[cfg(feature = "zerocopy")]
pub(crate) use self::canon::encode;
pub(crate) use self::{
    canon::{of, yaml_text},
    compare::compare,
    convert::{UNKNOWN_MATCHER, from_yaml, satisfies_arg, satisfies_names, tree, unknown_matcher},
    engine::{sym, v_eq, v_ord},
    grammar::{Ctx, OPERATORS, Seg, at, check_operators, holds, parse_duration, parse_int, parse_path, parse_size, render_path, show_duration, show_v, to_yaml},
    layout::{act, lay_out, show_value},
};

#[cfg(test)]
mod tests;
