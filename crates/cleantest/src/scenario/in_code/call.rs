//! The sealed calls behind `StepFn` and `AsyncStepFn`: a step's YAML argument read into its closure's.

use serde::de::DeserializeOwned;
use serde_yaml_ng::Value as Y;
use thiserror::Error;

use crate::support::de;

/// Why a step's argument does not fit its closure, in the words of the argument grammar.
#[derive(Debug, Error)]
#[error("{0}")]
pub struct StepArgError(String);

/// Returns why `arg` does not fit the closure, given serde's message `e`, in the words of the argument grammar.
fn misfit(arg: &Y, e: &str) -> String {
    match arg {
        Y::Mapping(_) if e.contains("expected a tuple") => {
            "the closure reads a tuple, which a list fills in order (`[4.1, 4.3]`); a map of names is read by a closure over a struct deriving `Deserialize` whose fields are those names".to_owned()
        }
        Y::Sequence(_) if e.contains("expected struct") => {
            "the closure reads a struct, which a map of its field names fills (`{ bid: 4.1, ask: 4.3 }`); a list in order is read by a closure over a tuple".to_owned()
        }
        _ => e.to_owned(),
    }
}
/// A closure a step calls synchronously, reading its argument from the step's YAML.
pub trait Call<A, R> {
    /// Runs the closure with `arg` read into its argument type.
    ///
    /// # Errors
    ///
    /// Returns [`StepArgError`] when the closure takes no argument and the step has one, or
    /// when `arg` does not deserialize into the closure's argument type.
    fn call(self, arg: Y) -> Result<R, StepArgError>;
}
impl<F: FnOnce() -> R, R> Call<(), R> for F {
    fn call(self, arg: Y) -> Result<R, StepArgError> {
        if !arg.is_null() {
            return Err(StepArgError("the step has an argument, but the closure takes none".to_owned()));
        }
        Ok(self())
    }
}
#[expect(async_fn_in_trait, reason = "sealed: no impl outside this module")]
/// An async closure a step calls, reading its argument from the step's YAML.
pub trait AsyncCall<A, R> {
    /// Runs the closure with `arg` read into its argument type and awaits it.
    ///
    /// # Errors
    ///
    /// Returns [`StepArgError`] when the closure takes no argument and the step has one, or
    /// when `arg` does not deserialize into the closure's argument type.
    async fn call(self, arg: Y) -> Result<R, StepArgError>;
}
impl<F: AsyncFnOnce() -> R, R> AsyncCall<(), R> for F {
    async fn call(self, arg: Y) -> Result<R, StepArgError> {
        if !arg.is_null() {
            return Err(StepArgError("the step has an argument, but the closure takes none".to_owned()));
        }
        Ok(self().await)
    }
}
impl<F: AsyncFnOnce(A) -> R, A: DeserializeOwned, R> AsyncCall<(A,), R> for F {
    async fn call(self, arg: Y) -> Result<R, StepArgError> {
        let a = de(arg.clone()).map_err(|e| StepArgError(misfit(&arg, &e.to_string())))?;
        Ok(self(a).await)
    }
}
impl<F: FnOnce(A) -> R, A: DeserializeOwned, R> Call<(A,), R> for F {
    fn call(self, arg: Y) -> Result<R, StepArgError> {
        let a = de(arg.clone()).map_err(|e| StepArgError(misfit(&arg, &e.to_string())))?;
        Ok(self(a))
    }
}
