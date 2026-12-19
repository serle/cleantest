//! How the machine reports: a value in its state, flat, and a value that is gone.

use alloc::{boxed::Box, string::String};
use core::fmt;

use crate::{Event, Report, Sink};

/// Why a typestate's step was refused: the verb's own refusal, reported as it reports itself.
pub struct Refused(pub Box<dyn Report>);
impl Report for Refused {
    fn report(&self, out: Sink<'_>) {
        self.0.report(out);
    }
}
impl fmt::Debug for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Refused(..)")
    }
}

/// The value is gone: how the machine reports then (`{ state: Gone, by: release }`).
#[derive(Clone, Debug)]
pub struct Gone {
    /// The verb that took it.
    pub by: String,
    /// Whether it was refused (a consuming refusal) or ended (a verb returning no state).
    pub refused: bool,
}

/// Reports `v` in state `name`, flat: `{ state: Calibrated, sensor: t1, … }`. A value that does
/// not report as a map is `{ state: Calibrated, value: … }`.
pub fn report_flat(out: Sink<'_>, name: &str, v: &dyn Report) {
    let f = out.f;
    f(Event::MapStart);
    f(Event::Str("state"));
    f(Event::Word(name));
    let mut depth = 0usize;
    let mut first = true;
    let mut wrapped = false;
    v.report(Sink::new(&mut |e: Event<'_>| {
        if first {
            first = false;
            if matches!(e, Event::MapStart) {
                depth = 1;
                return;
            }
            wrapped = true;
            f(Event::Str("value"));
        }
        if wrapped {
            f(e);
            return;
        }
        match e {
            Event::MapStart | Event::ListStart => depth += 1,
            Event::MapEnd | Event::ListEnd => {
                depth -= 1;
                if depth == 0 {
                    return;
                }
            }
            _ => {}
        }
        f(e);
    }));
    f(Event::MapEnd);
}

/// Reports the gone value.
pub fn report_gone(out: Sink<'_>, g: &Gone) {
    out.map(|m| {
        m.entry_with("state", |s| s.word("Gone"));
        m.entry("by", g.by.as_str());
    });
}
