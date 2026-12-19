//! The steps of the desk's code that a test can name.

worldports::sites! {
    desk.half: point,
    desk.stage: fs.write,
    desk.publish: fs.rename,
}
pub use self::sites::*;
