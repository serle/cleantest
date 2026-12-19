//! The signature matrix: one method of each shape production types use (and other
//! shapes a step may take), in ordinary `#[sut]` blocks. A shape
//! that can be a step is marked `#[verb]` here and runs; a shape that cannot is left unmarked
//! here, compiles as written, and is no step. Marked, each of those is the spanned compile error
//! the compile-fail cases `compile_fail/verb_syntax.rs` and `compile_fail/verb_types.rs` give
//! (`//~` on its line; this file checks the cases name every one). `Untouched` holds every shape
//! with none marked: an unmarked method is never read.
#![expect(
    dead_code,
    clippy::needless_arbitrary_self_type,
    clippy::boxed_local,
    reason = "the matrix writes each shape as production code does, and an unmarked shape is never called"
)]

use std::{borrow::Cow, future::Future, io, path::Path, pin::Pin, sync::Arc};

use cleantest::prelude::*;
use cleantest_contract::{Report, Sut, sut};
use serde::Deserialize;

/// An order: reads from a step and reports.
#[derive(Clone, Debug, Deserialize, Report)]
pub struct Order {
    /// The strike.
    pub strike: u32,
}
/// An order with no `Clone`.
#[derive(Debug, Deserialize, Report)]
pub struct Unique {
    /// Its id.
    pub id: u32,
}
/// A value with neither `Deserialize` nor `Report`.
#[derive(Clone, Debug)]
pub struct Opaque;
/// A leg: no `Report`.
#[derive(Clone, Debug)]
pub struct Leg;
/// The matrix's refusal.
#[derive(Debug, Report)]
pub enum Refused {
    /// Full.
    Full,
}
/// Another refusal type that reports.
#[derive(Debug, Report)]
pub enum Other {
    /// Gone.
    Gone,
}
/// A `Result` under another name.
pub type Outcome<T> = Result<T, Refused>;
/// A strike, by alias.
pub type Strike = u32;

/// One method of each shape.
#[derive(Clone, Debug, Default, Deserialize, Report)]
pub struct Shapes {
    n: u32,
    buf: Vec<u8>,
    name: String,
    #[serde(skip)]
    #[report(skip)]
    legs: Vec<Leg>,
}
#[sut]
impl Shapes {
    pub fn new() -> Self {
        Self::default()
    }
    #[verb]
    pub fn bump(&mut self) {
        self.n += 1;
    }
    #[verb]
    pub fn n(&self) -> u32 {
        self.n
    }
    #[verb]
    pub fn typed_ref(self: &Self) -> u32 {
        self.n
    }
    #[verb]
    pub fn typed_mut(self: &mut Self) {
        self.n += 10;
    }
    pub fn finish(self) -> u32 {
        self.n
    }
    pub fn pinned(self: Pin<&mut Self>) {}
    pub fn shared(self: Arc<Self>) -> u32 {
        self.n
    }
    pub fn boxed_self(self: Box<Self>) {}
    #[verb]
    pub fn set(&mut self, x: u32) {
        self.n = x;
    }
    #[verb]
    pub fn rename(&mut self, s: &str) {
        s.clone_into(&mut self.name);
    }
    #[verb]
    pub fn load(&mut self, b: &[u8]) {
        self.buf = b.to_vec();
    }
    #[verb]
    pub fn at(&mut self, p: &Path) {
        self.name = p.display().to_string();
    }
    #[verb]
    pub fn place(&mut self, o: &Order) {
        self.n = o.strike;
    }
    #[verb]
    pub fn place_owned(&mut self, o: Order) {
        self.n = o.strike;
    }
    #[verb]
    pub fn fill(&mut self, out: &mut Vec<u8>) -> usize {
        out.extend_from_slice(&self.buf);
        out.len()
    }
    #[verb]
    pub fn fill_slice(&mut self, out: &mut [u8]) -> usize {
        out.len()
    }
    pub fn find(&self, name: Option<&str>) -> u32 {
        u32::from(name.is_some())
    }
    pub fn tag(&mut self, what: &'static str) {
        self.name = what.to_owned();
    }
    #[verb]
    pub fn label(&mut self, s: Cow<'_, str>) {
        self.name = s.into_owned();
    }
    pub fn on(&mut self, f: &dyn Fn(u32)) {
        f(self.n);
    }
    pub fn on_box(&mut self, f: Box<dyn Fn(u32)>) {
        f(self.n);
    }
    pub fn on_fn(&mut self, f: fn(u32)) {
        f(self.n);
    }
    pub fn on_impl(&mut self, f: impl Fn(u32)) {
        f(self.n);
    }
    pub fn on_ref_impl(&mut self, f: &impl Fn(u32)) {
        f(self.n);
    }
    pub fn generic<T: Into<u32>>(&mut self, x: T) {
        self.n = x.into();
    }
    #[verb]
    pub fn lookup<'a>(&'a self, name: &'a str) -> Option<&'a String> {
        (self.name == name).then_some(&self.name)
    }
    #[verb]
    pub fn ignore(&mut self, _: u32) {}
    #[verb]
    pub fn pair(&mut self, (a, b): (u32, u32)) {
        self.n = a + b;
    }
    pub fn two_wild(&mut self, a: u32, _: u32) {
        self.n = a;
    }
    #[verb]
    pub fn mutarg(&mut self, mut x: u32) {
        x += 1;
        self.n = x;
    }
    pub fn no_de(&mut self, _o: Opaque) {}
    pub fn no_clone(&mut self, u: Unique) {
        self.n = u.id;
    }
    #[verb]
    pub fn no_clone_ref(&mut self, u: &Unique) {
        self.n = u.id;
    }
    pub fn raw(&mut self, p: *const u8) {
        self.n = u32::from(p.is_null());
    }
    #[verb]
    pub fn arr(&mut self, a: [u8; 4]) {
        self.buf = a.to_vec();
    }
    #[verb]
    pub fn tuple_arg(&mut self, t: (u32, String)) {
        self.n = t.0;
        self.name = t.1;
    }
    #[verb]
    pub fn absorb(&mut self, other: Self) {
        self.n += other.n;
    }
    #[verb]
    pub fn maybe(&mut self, x: Option<u32>) {
        self.n = x.unwrap_or(0);
    }
    #[verb]
    pub fn maybe_ref(&mut self, x: &Option<u32>) {
        self.n = x.unwrap_or(0);
    }
    #[verb]
    pub fn strike(&mut self, x: Strike) {
        self.n = x;
    }
    #[verb]
    pub fn two(&mut self, a: u32, b: String) {
        self.n = a;
        self.name = b;
    }
    #[verb]
    pub fn name(&self) -> &str {
        &self.name
    }
    #[verb]
    pub fn buf(&self) -> &[u8] {
        &self.buf
    }
    #[verb]
    pub fn buf_mut(&mut self) -> &mut [u8] {
        &mut self.buf
    }
    #[verb]
    pub fn chain(&mut self) -> &mut Self {
        self
    }
    #[verb]
    pub fn chain_named(&mut self) -> &mut Shapes {
        self
    }
    #[verb]
    pub fn me(&self) -> Self {
        self.clone()
    }
    #[verb]
    pub fn first(&self) -> Option<&u8> {
        self.buf.first()
    }
    pub fn leg(&self) -> Option<&Leg> {
        self.legs.first()
    }
    pub fn iter(&self) -> impl Iterator<Item = &u8> + '_ {
        self.buf.iter()
    }
    pub fn ptr(&self) -> *const u8 {
        self.buf.as_ptr()
    }
    #[verb]
    pub fn try_add(&mut self, x: u32) -> Result<(), Refused> {
        if x > 9 { Err(Refused::Full) } else { Ok(()) }
    }
    #[verb]
    pub fn try_get(&self) -> Result<u32, Refused> {
        Ok(self.n)
    }
    #[verb]
    pub fn try_ref(&self) -> Result<&u32, Refused> {
        Ok(&self.n)
    }
    pub fn open(&mut self, _p: String) -> Result<(), Other> {
        Err(Other::Gone)
    }
    pub fn opaque_err(&mut self) -> Result<(), Opaque> {
        Err(Opaque)
    }
    pub fn io(&mut self) -> io::Result<u32> {
        Ok(1)
    }
    pub fn outcome(&mut self) -> Outcome<u32> {
        Ok(self.n)
    }
    pub fn try_self(self) -> Result<Self, Refused> {
        Ok(self)
    }
    #[verb]
    pub fn tuple_out(&self) -> (u32, u32) {
        (self.n, self.n)
    }
    pub fn boxed(&self) -> Box<dyn Fn()> {
        Box::new(|| {})
    }
    pub fn fut(&self) -> Pin<Box<dyn Future<Output = ()> + '_>> {
        Box::pin(async {})
    }
    #[verb]
    pub const fn cn(&self) -> u32 {
        self.n
    }
    /// An `unsafe fn`: no step can call it (unmarked here; marked, a compile error).
    ///
    /// # Safety
    ///
    /// None to uphold: the body does nothing; the shape is what the matrix lists.
    pub unsafe fn danger(&mut self) {}
    #[verb]
    pub fn with_where(&self) -> u32
    where
        Self: Sized,
    {
        self.n
    }
    pub fn expect(&self, why: String) -> u32 {
        u32::try_from(why.len()).unwrap_or(0)
    }
    pub fn out(&self) -> u32 {
        self.n
    }
    pub fn never(&self) -> ! {
        panic!("never")
    }
    #[verb]
    pub fn as_report(&self) -> &dyn Report {
        &self.n
    }
    #[verb]
    pub fn text<'a>(&'a self) -> Cow<'a, str> {
        Cow::Borrowed(&self.name)
    }
    #[cfg(any())]
    #[verb]
    pub fn compiled_out(&mut self) {}
    fn private(&self) -> u32 {
        self.n
    }
}

/// Every shape again, none marked: `#[sut]` writes nothing for an unmarked method.
#[derive(Clone, Debug, Default, Deserialize, Report)]
pub struct Untouched {
    n: u32,
    buf: Vec<u8>,
    name: String,
    #[serde(skip)]
    #[report(skip)]
    legs: Vec<Leg>,
}
#[sut]
impl Untouched {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn bump(&mut self) {
        self.n += 1;
    }
    pub fn n(&self) -> u32 {
        self.n
    }
    pub fn typed_ref(self: &Self) -> u32 {
        self.n
    }
    pub fn typed_mut(self: &mut Self) {
        self.n += 10;
    }
    pub fn finish(self) -> u32 {
        self.n
    }
    pub fn pinned(self: Pin<&mut Self>) {}
    pub fn shared(self: Arc<Self>) -> u32 {
        self.n
    }
    pub fn boxed_self(self: Box<Self>) {}
    pub fn set(&mut self, x: u32) {
        self.n = x;
    }
    pub fn rename(&mut self, s: &str) {
        s.clone_into(&mut self.name);
    }
    pub fn load(&mut self, b: &[u8]) {
        self.buf = b.to_vec();
    }
    pub fn at(&mut self, p: &Path) {
        self.name = p.display().to_string();
    }
    pub fn place(&mut self, o: &Order) {
        self.n = o.strike;
    }
    pub fn place_owned(&mut self, o: Order) {
        self.n = o.strike;
    }
    pub fn fill(&mut self, out: &mut Vec<u8>) -> usize {
        out.extend_from_slice(&self.buf);
        out.len()
    }
    pub fn fill_slice(&mut self, out: &mut [u8]) -> usize {
        out.len()
    }
    pub fn find(&self, name: Option<&str>) -> u32 {
        u32::from(name.is_some())
    }
    pub fn tag(&mut self, what: &'static str) {
        self.name = what.to_owned();
    }
    pub fn label(&mut self, s: Cow<'_, str>) {
        self.name = s.into_owned();
    }
    pub fn on(&mut self, f: &dyn Fn(u32)) {
        f(self.n);
    }
    pub fn on_box(&mut self, f: Box<dyn Fn(u32)>) {
        f(self.n);
    }
    pub fn on_fn(&mut self, f: fn(u32)) {
        f(self.n);
    }
    pub fn on_impl(&mut self, f: impl Fn(u32)) {
        f(self.n);
    }
    pub fn on_ref_impl(&mut self, f: &impl Fn(u32)) {
        f(self.n);
    }
    pub fn generic<T: Into<u32>>(&mut self, x: T) {
        self.n = x.into();
    }
    pub fn lookup<'a>(&'a self, name: &'a str) -> Option<&'a String> {
        (self.name == name).then_some(&self.name)
    }
    pub fn ignore(&mut self, _: u32) {}
    pub fn pair(&mut self, (a, b): (u32, u32)) {
        self.n = a + b;
    }
    pub fn two_wild(&mut self, a: u32, _: u32) {
        self.n = a;
    }
    pub fn mutarg(&mut self, mut x: u32) {
        x += 1;
        self.n = x;
    }
    pub fn no_de(&mut self, _o: Opaque) {}
    pub fn no_clone(&mut self, u: Unique) {
        self.n = u.id;
    }
    pub fn no_clone_ref(&mut self, u: &Unique) {
        self.n = u.id;
    }
    pub fn raw(&mut self, p: *const u8) {
        self.n = u32::from(p.is_null());
    }
    pub fn arr(&mut self, a: [u8; 4]) {
        self.buf = a.to_vec();
    }
    pub fn tuple_arg(&mut self, t: (u32, String)) {
        self.n = t.0;
        self.name = t.1;
    }
    pub fn absorb(&mut self, other: Self) {
        self.n += other.n;
    }
    pub fn maybe(&mut self, x: Option<u32>) {
        self.n = x.unwrap_or(0);
    }
    pub fn maybe_ref(&mut self, x: &Option<u32>) {
        self.n = x.unwrap_or(0);
    }
    pub fn strike(&mut self, x: Strike) {
        self.n = x;
    }
    pub fn two(&mut self, a: u32, b: String) {
        self.n = a;
        self.name = b;
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn buf(&self) -> &[u8] {
        &self.buf
    }
    pub fn buf_mut(&mut self) -> &mut [u8] {
        &mut self.buf
    }
    pub fn chain(&mut self) -> &mut Self {
        self
    }
    pub fn chain_named(&mut self) -> &mut Untouched {
        self
    }
    pub fn me(&self) -> Self {
        self.clone()
    }
    pub fn first(&self) -> Option<&u8> {
        self.buf.first()
    }
    pub fn leg(&self) -> Option<&Leg> {
        self.legs.first()
    }
    pub fn iter(&self) -> impl Iterator<Item = &u8> + '_ {
        self.buf.iter()
    }
    pub fn ptr(&self) -> *const u8 {
        self.buf.as_ptr()
    }
    pub fn try_add(&mut self, x: u32) -> Result<(), Refused> {
        if x > 9 { Err(Refused::Full) } else { Ok(()) }
    }
    pub fn try_get(&self) -> Result<u32, Refused> {
        Ok(self.n)
    }
    pub fn try_ref(&self) -> Result<&u32, Refused> {
        Ok(&self.n)
    }
    pub fn open(&mut self, _p: String) -> Result<(), Other> {
        Err(Other::Gone)
    }
    pub fn opaque_err(&mut self) -> Result<(), Opaque> {
        Err(Opaque)
    }
    pub fn io(&mut self) -> io::Result<u32> {
        Ok(1)
    }
    pub fn outcome(&mut self) -> Outcome<u32> {
        Ok(self.n)
    }
    pub fn try_self(self) -> Result<Self, Refused> {
        Ok(self)
    }
    pub fn tuple_out(&self) -> (u32, u32) {
        (self.n, self.n)
    }
    pub fn boxed(&self) -> Box<dyn Fn()> {
        Box::new(|| {})
    }
    pub fn fut(&self) -> Pin<Box<dyn Future<Output = ()> + '_>> {
        Box::pin(async {})
    }
    pub const fn cn(&self) -> u32 {
        self.n
    }
    /// An `unsafe fn`: no step can call it (unmarked here; marked, a compile error).
    ///
    /// # Safety
    ///
    /// None to uphold: the body does nothing; the shape is what the matrix lists.
    pub unsafe fn danger(&mut self) {}
    pub fn with_where(&self) -> u32
    where
        Self: Sized,
    {
        self.n
    }
    pub fn expect(&self, why: String) -> u32 {
        u32::try_from(why.len()).unwrap_or(0)
    }
    pub fn out(&self) -> u32 {
        self.n
    }
    pub fn never(&self) -> ! {
        panic!("never")
    }
    pub fn as_report(&self) -> &dyn Report {
        &self.n
    }
    pub fn text<'a>(&'a self) -> Cow<'a, str> {
        Cow::Borrowed(&self.name)
    }
    #[cfg(any())]
    pub fn compiled_out(&mut self) {}
    fn private(&self) -> u32 {
        self.n
    }
}

/// What the matrix says of each shape: a verb (`None`), or the error marking it gives, in part.
const MATRIX: &[(&str, Option<&str>)] = &[
    ("new", Some("`new` has no `self`: a function of `Shapes`, not a step")),
    ("bump", None),
    ("n", None),
    ("typed_ref", None),
    ("typed_mut", None),
    ("finish", Some("it takes `self`")),
    ("pinned", Some("its receiver is `self: Pin<&mut Self>`")),
    ("shared", Some("its receiver is `self: Arc<Self>`")),
    ("boxed_self", Some("its receiver is `self: Box<Self>`")),
    ("set", None),
    ("rename", None),
    ("load", None),
    ("at", None),
    ("place", None),
    ("place_owned", None),
    ("fill", None),
    ("fill_slice", None),
    ("find", Some("its argument `name` is `Option<&str>`, which holds a borrow")),
    ("tag", Some("its argument `what` is `&'static str`, a borrow that must outlive the step")),
    ("label", None),
    ("on", Some("its argument `f` is `&dyn Fn(u32)`, a trait object")),
    ("on_box", Some("its argument `f` is `Box<dyn Fn(u32)>`, a trait object")),
    ("on_fn", Some("its argument `f` is `fn(u32)`, a function")),
    ("on_impl", Some("its argument `f` is an `impl Trait`")),
    ("on_ref_impl", Some("its argument `f` is an `impl Trait`")),
    ("generic", Some("it is generic")),
    ("lookup", None),
    ("ignore", None),
    ("pair", None),
    ("two_wild", Some("its argument 2 has no name")),
    ("mutarg", None),
    ("no_de", Some("`Opaque` has no `Deserialize`, so a step cannot hold this `#[verb]`'s argument")),
    ("no_clone", Some("`Unique` is not `Clone`, so a step cannot lend this `#[verb]` its argument")),
    ("no_clone_ref", None),
    ("raw", Some("its argument `p` is `*const u8`, a pointer")),
    ("arr", None),
    ("tuple_arg", None),
    ("absorb", None),
    ("maybe", None),
    ("maybe_ref", None),
    ("strike", None),
    ("two", None),
    ("name", None),
    ("buf", None),
    ("buf_mut", None),
    ("chain", None),
    ("chain_named", None),
    ("me", None),
    ("first", None),
    ("leg", Some("`Leg` has no `Report`")),
    ("iter", Some("it returns an `impl Trait`")),
    ("ptr", Some("`*const u8` has no `Report`, so a step cannot show this `#[verb]`'s output")),
    ("try_add", None),
    ("try_get", None),
    ("try_ref", None),
    ("open", Some("this `#[verb]` refuses with `Other`, and the SUT's refusal is `Refused`")),
    ("opaque_err", Some("this `#[verb]` refuses with `Opaque`, and the SUT's refusal is `Refused`")),
    ("io", Some("its `Result` is an alias")),
    ("outcome", Some("its output `Outcome<u32>` is a `Result` under another name")),
    ("try_self", Some("it takes `self`")),
    ("tuple_out", None),
    ("boxed", Some("`dyn Fn()` has no `Report`")),
    ("fut", Some("`Pin<Box<dyn Future<Output = ()>>>` has no `Report`, so a step cannot show this `#[verb]`'s output")),
    ("cn", None),
    ("danger", Some("an `unsafe fn`")),
    ("with_where", None),
    ("expect", Some("`expect` is a word of the scenario language")),
    ("out", Some("`out` is a word of the scenario language")),
    ("never", Some("it never returns")),
    ("as_report", None),
    ("text", None),
];

#[test]
fn the_marked_shapes_are_the_verbs() {
    let verbs = <Shapes as Sut>::verb_names();
    let want: Vec<&str> = MATRIX.iter().filter(|(_, w)| w.is_none()).map(|(m, _)| *m).collect();
    let mut got: Vec<&str> = verbs.iter().map(String::as_str).collect();
    got.sort_unstable();
    let mut want_sorted = want.clone();
    want_sorted.sort_unstable();
    assert_eq!(got, want_sorted);
}

#[test]
fn every_refused_shape_has_its_error_in_a_fixture() {
    let fixtures = [include_str!("../compile_fail/verb_syntax.rs"), include_str!("../compile_fail/verb_types.rs")].concat();
    let mut missing = vec![];
    for (m, w) in MATRIX.iter().filter_map(|(m, w)| w.map(|w| (m, w))) {
        let marked = fixtures.lines().any(|l| l.contains(&format!("fn {m}")) && l.contains(&format!("//~ {w}")));
        if !marked {
            missing.push(format!("{m}: `//~ {w}`"));
        }
    }
    assert!(missing.is_empty(), "not marked in compile_fail/verb_*.rs: {}", missing.join("\n"));
}

#[test]
fn an_unmarked_method_is_no_step_and_is_left_as_written() {
    assert!(<Untouched as Sut>::verb_names().is_empty());
    // Each unmarked shape is callable as written.
    let mut u = Untouched::new();
    u.set(3);
    assert_eq!(u.n(), 3);
    assert!(!u.ptr().is_null() || u.buf.is_empty());
    // A script naming an unmarked method is told the steps there are.
    for (m, _) in MATRIX.iter().filter(|(_, w)| w.is_some()) {
        let f = Shapes::scenario(&format!("steps: [{m}]")).with_sut(Shapes::new()).try_run().unwrap_err().to_string();
        assert!(f.contains(&format!("`{m}`")), "{m}: {f}");
    }
}

#[test]
fn the_verbs_run() {
    Shapes::scenario(
        r#"
        steps:
          - set: 3
          - rename: spx
          - load: [1, 2]
          - at: /tmp/x
          - place: { strike: 5800 }
          - place_owned: { strike: 5850 }
          - fill: [9]
            out: 3
          - fill_slice: [0, 0, 0]
            out: 3
          - label: desk
          - lookup: desk
            out: desk
          - ignore: 7
          - pair: [2, 3]
          - mutarg: 4
          - no_clone_ref: { id: 6 }
          - arr: [1, 2, 3, 4]
          - tuple_arg: [7, leg]
          - maybe: 8
          - maybe_ref: null
          - strike: 5900
          - two: { a: 1, b: one }
          - name:
            out: one
          - buf:
            out: [1, 2, 3, 4]
          - buf_mut:
            out: [1, 2, 3, 4]
          - first:
            out: 1
          - try_add: 3
          - try_add: 30
            expect_error: Full
          - try_get:
            out: 1
          - try_ref:
            out: 1
          - tuple_out:
            out: [1, 1]
          - cn:
            out: 1
          - with_where:
            out: 1
          - as_report:
            out: 1
          - text:
            out: one
          - typed_mut
          - typed_ref:
            out: 11
          - absorb: { n: 4, buf: [], name: x }
          - n:
            out: 15
        "#,
    )
    .with_sut(Shapes::new())
    .run();
}
