//! A trade print, a type only tests compare: the library derives its `Report` under its `testkit`
//! feature alone, so a release build compiles none.

/// One trade on the tape.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "testkit", derive(cleantest_contract::Report))]
pub struct Print {
    /// The price traded.
    pub price: f64,
    /// The contracts traded.
    pub qty: u32,
    /// When the venue stamped it, in nanoseconds since the epoch: in no comparison.
    #[cfg_attr(feature = "testkit", report(skip))]
    pub stamp_ns: u64,
}
