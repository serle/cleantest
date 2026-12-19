//! A labelled call in a test world: the site is journaled (`site.store.save fs.sync_all`)
//! and, while the call runs on this thread, a fault on the site may fire.

use core::cell::Cell;
use std::{borrow::ToOwned, thread_local};

use super::Journal;

thread_local! {
    /// The site of the labelled call this thread is in, if any.
    static SITE: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// The site of the labelled call this thread is making.
pub(crate) fn current() -> Option<&'static str> {
    SITE.with(Cell::get)
}

/// A labelled call of `call` begins at `site`: journaled, and current on this thread.
pub(crate) fn enter(journal: &Journal, site: &'static str, call: &'static str) {
    journal.record_text("site", site, call.to_owned());
    SITE.with(|c| c.set(Some(site)));
}

/// The labelled call ended.
pub(crate) fn leave() {
    SITE.with(|c| c.set(None));
}
