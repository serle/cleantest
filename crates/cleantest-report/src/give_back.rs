//! How a typestate's transition hands its value back when it refuses.

use crate::Report;

/// The error of a typestate transition (`fn(self) -> Result<Next, E>`) that may hand the value
/// back when it refuses: an error that holds the value at the state it reached.
///
/// `give_back` returns the value and the refusal: `Some(value)` keeps it (the scenario goes on
/// in `Value`'s state), `None` means the refusal took it (the value is gone, reported as
/// `{ state: Gone, by: <verb> }`). An error may do either, case by case (one variant hands the
/// value back, another takes it), so a scenario's load check follows both. `(T, E)` is one, always handing `T` back. An error that is not one
/// takes the value whenever it refuses.
///
/// ```
/// # extern crate cleantest_report as cleantest_contract;
/// # use cleantest_contract::GiveBack;
/// # struct Block;
/// enum LinkError { Exists(Block), Failed }
/// impl GiveBack for LinkError {
///     type Value = Block;
///     type Refusal = &'static str;
///     fn give_back(self) -> (Option<Block>, &'static str) {
///         match self {
///             Self::Exists(b) => (Some(b), "exists"), // kept: the scenario goes on
///             Self::Failed => (None, "failed"),       // taken: the value is gone
///         }
///     }
/// }
/// ```
#[diagnostic::on_unimplemented(message = "`{Self}` does not hand a value back", note = "implement `GiveBack` for it, or return `(Prev, E)` as the error")]
pub trait GiveBack {
    /// The value it hands back: a declared state.
    type Value;
    /// What `expect_error:` matches.
    type Refusal: Report + 'static;
    /// Splits the refusal into the value, when it kept it (`None`: the refusal took it), and
    /// what `expect_error:` matches.
    fn give_back(self) -> (Option<Self::Value>, Self::Refusal);
}
impl<T, E: Report + 'static> GiveBack for (T, E) {
    type Value = T;
    type Refusal = E;
    fn give_back(self) -> (Option<T>, E) {
        (Some(self.0), self.1)
    }
}
