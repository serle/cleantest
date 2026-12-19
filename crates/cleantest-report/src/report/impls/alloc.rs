//! `Report` for the `alloc` types: strings, boxes, shared pointers and the collections.

use alloc::{
    borrow::{Cow, ToOwned},
    boxed::Box,
    collections::{BTreeMap, BTreeSet, VecDeque},
    rc::Rc,
    string::String,
    sync::Arc,
    vec::Vec,
};

use crate::{Report, Sink};

impl Report for String {
    fn report(&self, out: Sink<'_>) {
        out.str(self);
    }
}
impl<T: Report> Report for Vec<T> {
    fn report(&self, out: Sink<'_>) {
        self.as_slice().report(out);
    }
}
impl<T: Report> Report for VecDeque<T> {
    fn report(&self, out: Sink<'_>) {
        out.list(|l| {
            for v in self {
                l.item(v);
            }
        });
    }
}
impl<T: Report> Report for BTreeSet<T> {
    fn report(&self, out: Sink<'_>) {
        out.list(|l| {
            for v in self {
                l.item(v);
            }
        });
    }
}
impl<K: Report, V: Report> Report for BTreeMap<K, V> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            for (k, v) in self {
                m.pair(k, v);
            }
        });
    }
}
impl<T: Report + ?Sized> Report for Box<T> {
    fn report(&self, out: Sink<'_>) {
        (**self).report(out);
    }
}
impl<T: Report + ?Sized> Report for Rc<T> {
    fn report(&self, out: Sink<'_>) {
        (**self).report(out);
    }
}
impl<T: Report + ?Sized> Report for Arc<T> {
    fn report(&self, out: Sink<'_>) {
        (**self).report(out);
    }
}
impl<T: Report + ToOwned + ?Sized> Report for Cow<'_, T> {
    fn report(&self, out: Sink<'_>) {
        (**self).report(out);
    }
}
