//! Custom matchers: `Matcher` and the `Tree` it reads.

use alloc::{string::String, vec::Vec};
#[cfg(feature = "alloc")]
use core::time::Duration;

#[cfg(feature = "alloc")]
use self::named::Named;
use crate::Detail;

/// A reported value as a tree: what a custom [`Matcher`] reads. The runner builds it from the
/// value's [`Report`](crate::Report), so a matcher sees exactly what YAML is compared with.
#[cfg(feature = "alloc")]
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Tree {
    /// `None`, `()`, null.
    Null,
    /// A bool.
    Bool(bool),
    /// Any integer.
    Int(i128),
    /// Any float.
    Float(f64),
    /// A string, a word (unit variant), a `Display` text.
    Str(String),
    /// Bytes.
    Bytes(Vec<u8>),
    /// A duration.
    Duration(Duration),
    /// A list.
    List(Vec<Tree>),
    /// A map (struct fields, a tagged variant), in report order.
    Map(Vec<(Tree, Tree)>),
}

#[cfg(feature = "alloc")]
impl Tree {
    /// Returns the value of `key` in a map; `None` when the tree is not a map or lacks it.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Tree> {
        match self {
            Self::Map(m) => m.iter().find(|(k, _)| matches!(k, Self::Str(s) if s == key)).map(|(_, v)| v),
            _ => None,
        }
    }
    /// Returns the items of a list; empty when the tree is not a list.
    #[must_use]
    pub fn items(&self) -> &[Tree] {
        match self {
            Self::List(l) => l,
            _ => &[],
        }
    }
    /// Returns a number as `f64`; `None` when the tree is not a number.
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(i) => Some(*i as f64),
            Self::Float(f) => Some(*f),
            _ => None,
        }
    }
}

/// A custom matcher: a check over the reported tree.
///
/// Registered per type
/// (`#[sut(matchers = [PriceTimeOrdered])]`), it is `$satisfies: price_time_ordered` in YAML
/// (`$satisfies: { on_tick: 0.05 }` with an argument) and `.satisfies(PriceTimeOrdered)` in the
/// fluent chain: one definition for both sides. Its name is its type's, in snake case.
///
/// ```
/// # extern crate cleantest_report as cleantest_contract;
/// use cleantest_contract::{Detail, Matcher, Tree};
///
/// /// Each fill's price is no better than the one before it.
/// pub struct PriceTimeOrdered;
/// impl Matcher for PriceTimeOrdered {
///     fn check(&self, fills: &Tree, why: Detail<'_>) -> bool {
///         let prices: Vec<f64> = fills.items().iter().filter_map(|f| f.get("price")?.as_f64()).collect();
///         let ordered = prices.windows(2).all(|w| w[0] >= w[1]);
///         if !ordered {
///             let _ = write!(why, "prices {prices:?} rise");
///         }
///         ordered
///     }
/// }
///
/// /// The price is a whole number of ticks of the given size.
/// pub struct OnTick;
/// impl Matcher for OnTick {
///     fn check_with(&self, price: &Tree, tick: &Tree, _why: Detail<'_>) -> bool {
///         match (price.as_f64(), tick.as_f64()) {
///             (Some(p), Some(t)) => ((p / t).round() * t - p).abs() < 1e-9,
///             _ => false,
///         }
///     }
/// }
///
/// let mut why = String::new();
/// assert!(OnTick.check_with(&Tree::Float(5100.25), &Tree::Float(0.05), &mut why));
/// assert!(!PriceTimeOrdered.check(&Tree::List(vec![]), &mut why) || why.is_empty());
/// ```
#[cfg(feature = "alloc")]
pub trait Matcher: Sync + Named {
    /// Checks whether `actual` matches: a matcher without an argument implements this.
    ///
    /// On a mismatch, write why: `write!(why, "…")`; the report prints
    /// `path: expected $satisfies name, got <value> (<why>)`. The default fails: the matcher
    /// takes an argument and none was given, or it implements neither method (an empty
    /// `impl Matcher for X {}` compiles, and every check of it fails saying so).
    fn check(&self, actual: &Tree, why: Detail<'_>) -> bool {
        let _ = actual;
        why.write_str("it takes an argument (`$satisfies: { name: argument }`), or implements neither `check` nor `check_with`");
        false
    }
    /// Checks whether `actual` matches, given the argument (`$satisfies: { on_tick: 0.05 }`): a
    /// matcher with an argument implements this instead.
    ///
    /// The default: without an argument,
    /// `check`; with one, it fails, saying the matcher takes none.
    fn check_with(&self, actual: &Tree, arg: &Tree, why: Detail<'_>) -> bool {
        if matches!(arg, Tree::Null) {
            self.check(actual, why)
        } else {
            why.write_str("it takes no argument");
            false
        }
    }
}

/// A matcher's type path, from which its name is made: implemented for every type, so no
/// matcher can override it (a matcher's name is its type's, always).
#[cfg(feature = "alloc")]
pub(super) mod named {
    use core::any::type_name;

    pub trait Named {
        fn type_path(&self) -> &'static str;
    }
    impl<T> Named for T {
        fn type_path(&self) -> &'static str {
            type_name::<T>()
        }
    }
}

/// Returns a matcher's name: its type's, in snake case (`PriceTimeOrdered` is
/// `price_time_ordered`).
#[cfg(feature = "alloc")]
#[doc(hidden)]
#[must_use]
pub fn matcher_name(m: &dyn Matcher) -> String {
    let path = m.type_path();
    let path = path.split('<').next().unwrap_or(path);
    let ident = path.rsplit("::").next().unwrap_or(path);
    let mut out = String::new();
    for (i, c) in ident.chars().enumerate() {
        if c.is_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}
