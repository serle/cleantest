//! `invariants!` writes a type's table for every impl a SUT needs: a plain type, a generic one
//! with several bounds (`C: Clock + Send`, a SUT with worker threads), a const-generic
//! one, and checks named by a path. Each check is named after its
//! function's identifier.
use cleantest::{invariants, prelude::*};
use cleantest_contract::{Detail, Invariants};
use worldports::Clock;

/// A worker pool over a clock that spawns threads.
#[derive(Debug)]
pub struct Pool<C: Clock + Send> {
    clock: C,
    busy: u32,
}
fn bounded<C: Clock + Send>(p: &Pool<C>, _why: Detail<'_>) -> bool {
    let _ = &p.clock;
    p.busy < 10
}
invariants!(impl<C: Clock + Send> Pool<C>: bounded);

/// A ring of `N` slots.
#[derive(Debug)]
pub struct Ring<const N: usize> {
    len: usize,
}
fn len_in_capacity<const N: usize>(r: &Ring<N>, _why: Detail<'_>) -> bool {
    r.len <= N
}
invariants!(impl<const N: usize> Ring<N>: len_in_capacity);

/// A two-sided book.
#[derive(Debug)]
pub struct Book {
    bid: u32,
    ask: u32,
}
mod checks {
    use super::{Book, Detail};
    pub fn ordered(b: &Book, _why: Detail<'_>) -> bool {
        b.bid <= b.ask
    }
}
fn quoted(b: &Book, _why: Detail<'_>) -> bool {
    b.ask > 0
}
invariants!(Book: checks::ordered, quoted);

#[test]
fn every_form_names_each_check_by_its_function() {
    let names = |t: &[(&str, bool)]| t.iter().map(|(n, _)| (*n).to_owned()).collect::<Vec<_>>();
    let pool = Pool { clock: SimClock::at_zero(), busy: 3 };
    let ring = Ring::<4> { len: 5 };
    let book = Book { bid: 2, ask: 3 };
    let mut why = String::new();
    let p: Vec<(&str, bool)> = <Pool<SimClock> as Invariants>::INVARIANTS.iter().map(|(n, f)| (*n, f(&pool, &mut why))).collect();
    let r: Vec<(&str, bool)> = <Ring<4> as Invariants>::INVARIANTS.iter().map(|(n, f)| (*n, f(&ring, &mut why))).collect();
    let b: Vec<(&str, bool)> = <Book as Invariants>::INVARIANTS.iter().map(|(n, f)| (*n, f(&book, &mut why))).collect();
    expect(&names(&p)).eq(["bounded"]);
    expect(&names(&r)).eq(["len_in_capacity"]);
    expect(&names(&b)).eq(["ordered", "quoted"]);
    expect(&r[0].1).eq(false);
    expect(&b.iter().all(|(_, ok)| *ok)).eq(true);
}
