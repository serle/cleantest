//! The world a suite runs in: [`Armed`].

use worldports::World;

/// How often the world was told of one entry, by how the call ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Told {
    /// Calls announced, the refused ones included.
    pub entered: u32,
    /// Calls made that succeeded.
    pub succeeded: u32,
    /// Calls made that failed.
    pub failed: u32,
    /// Calls the world refused: the library was not called.
    pub refused: u32,
}

/// A world in which a suite can have a call refused, ask what was told, and ask for a condition
/// that only the world's owner can bring about.
///
/// On a real library it is the host's world with an observer; in a simulator, a scenario with
/// its faults and its journal. A world that tells nobody of its calls cannot implement it.
///
/// ```
/// use cleantest_conformance::{Armed, Told};
/// use worldports::World;
///
/// /// A world that counts nothing: enough for a suite that arms nothing.
/// struct Plain<W>(W);
///
/// impl<W: World> Armed for Plain<W> {
///     type World = W;
///     fn world(&self) -> &W {
///         &self.0
///     }
///     fn refuse_next(&self, entry: &'static str, _reason: &'static str) {
///         unimplemented!("this world refuses nothing: {entry}")
///     }
///     fn told(&self, _entry: &'static str) -> Told {
///         Told::default()
///     }
/// }
/// # fn main() {}
/// ```
pub trait Armed {
    /// The world's type.
    type World: World;

    /// The world the suite makes every call in.
    fn world(&self) -> &Self::World;

    /// Refuses the next call of `entry` (`"toy.post"`), once, with the reason of that
    /// name (`"ENOMEM"`): the library is not called.
    fn refuse_next(&self, entry: &'static str, reason: &'static str);

    /// What the world was told of `entry` since it was made.
    fn told(&self, entry: &'static str) -> Told;

    /// Brings about `condition` on `device`, and answers whether it did. The conditions are each
    /// family's to name, and its suite says what must follow; a case whose condition is not
    /// brought about is reported as owed, not failed.
    fn provoke(&self, device: &str, condition: &str) -> bool {
        let _ = (device, condition);
        false
    }
}
