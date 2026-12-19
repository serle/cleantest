//! Run modes: `Blocking` and `Awaited`.

pub(super) mod sealed {
    pub trait Sealed {}
}

/// How a `Scripted` type's scenario runs: [`Blocking`] or [`Awaited`]. Sealed.
pub trait Mode: sealed::Sealed + 'static {
    /// Whether this mode's run is awaited.
    #[doc(hidden)]
    const __AWAITED: bool;
}

/// Every verb is a plain `fn`: `T::scenario(..).run()` returns `()`.
#[derive(Debug)]
pub enum Blocking {}
/// Some verb is an `async fn`: `T::scenario(..).run()` is a future, `.run().await`.
#[derive(Debug)]
pub enum Awaited {}
impl sealed::Sealed for Blocking {}
impl sealed::Sealed for Awaited {}
impl Mode for Blocking {
    const __AWAITED: bool = false;
}
impl Mode for Awaited {
    const __AWAITED: bool = true;
}

/// The mode of a composite: `Awaited` when any part is.
pub trait JoinMode<M: Mode>: Mode {
    /// The joined mode.
    type Out: Mode;
}
impl JoinMode<Blocking> for Blocking {
    type Out = Blocking;
}
impl JoinMode<Awaited> for Blocking {
    type Out = Awaited;
}
impl JoinMode<Blocking> for Awaited {
    type Out = Awaited;
}
impl JoinMode<Awaited> for Awaited {
    type Out = Awaited;
}
