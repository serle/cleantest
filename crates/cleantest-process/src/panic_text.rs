//! A panic's payload as the text a report shows.

use core::any::Any;
use std::{
    borrow::ToOwned,
    boxed::Box,
    error::Error,
    io,
    string::{String, ToString},
};

/// A panic's payload as text: a `&str` or `String` (every `panic!` with a message), a boxed error
/// or an `io::Error` (`panic_any` of an error) by its `Display`. Any other type reaches here only
/// as `dyn Any`, which names no `Display` and not even the type's name, so its text says so.
pub fn panic_text(p: &(dyn Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        return (*s).to_owned();
    }
    if let Some(s) = p.downcast_ref::<String>() {
        return s.clone();
    }
    if let Some(e) = p.downcast_ref::<Box<dyn Error + Send + Sync>>() {
        return e.to_string();
    }
    if let Some(e) = p.downcast_ref::<Box<dyn Error + Send>>() {
        return e.to_string();
    }
    if let Some(e) = p.downcast_ref::<io::Error>() {
        return e.to_string();
    }
    "a panic whose payload is neither text nor a boxed error (`panic_any` of another type), which `dyn Any` cannot show".to_owned()
}
