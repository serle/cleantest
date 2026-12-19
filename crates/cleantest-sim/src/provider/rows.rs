//! What a `library_fakes!` block leaves: the rows of each library file, and the block's probes.
//!
//! Every field that states a type, a layout or a first value is private, and the one constructor
//! of each row takes them from a typed value, so a row made outside the macro cannot state what
//! rustc has not checked.
//!
//! ```text
//!  Providers ─┬─ LibraryRows "libtoy.so.1" ─┬─ KeysRow        the type the file's entry is read into, and its check
//!             │                             ├─ needs          the files whose handle its fakes ask for
//!             │                             ├─ FakeRow ..     symbol, node, default, the function's address
//!             │                             └─ DataRow ..     exports and thread-locals: symbol, node, type, first value
//!             ├─ calls                      the `library_calls!` tables its fakes answer
//!             └─ ProbeRow ..                a name and a function that looks at the machine
//! ```

use core::{
    alloc::Layout,
    any::{Any, TypeId, type_name},
    fmt,
    marker::PhantomData,
};
use std::{alloc, boxed::Box, string::String, vec::Vec};

use serde::de::DeserializeOwned;
#[doc(hidden)]
use worldports::LibraryCalls;

use super::{Accepted, KeysError};
use crate::device::CardRow;

/// What one `library_fakes!` block says a crate simulates: its library files, with their fakes
/// and data, and its probes. Only a block makes one; a Miri test hands it to its scenario.
#[derive(Debug)]
pub struct Providers {
    krate: &'static str,
    libraries: &'static [LibraryRows],
    calls: Option<&'static [LibraryCalls]>,
    cards: &'static [CardRow],
    probes: &'static [ProbeRow],
}

impl Providers {
    /// The block's rows; `library_fakes!` writes it.
    #[doc(hidden)]
    #[must_use]
    pub const fn __new(krate: &'static str, libraries: &'static [LibraryRows], calls: Option<&'static [LibraryCalls]>, cards: &'static [CardRow], probes: &'static [ProbeRow]) -> Self {
        Self {
            krate,
            libraries,
            calls,
            cards,
            probes,
        }
    }
    /// The crate the block is written in.
    pub(crate) fn krate(&self) -> &'static str {
        self.krate
    }
    pub(crate) fn libraries(&self) -> &'static [LibraryRows] {
        self.libraries
    }
    pub(crate) fn calls(&self) -> Option<&'static [LibraryCalls]> {
        self.calls
    }
    pub(crate) fn cards(&self) -> &'static [CardRow] {
        self.cards
    }
    pub(crate) fn probes(&self) -> &'static [ProbeRow] {
        self.probes
    }
}

/// The address of a fake: read from the function's item, and handed to the loader's lookup alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address(*const ());

// SAFETY: the address of a function, which nothing here reads or writes through.
unsafe impl Sync for Address {}
// SAFETY: as for `Sync`: a number that names a function.
unsafe impl Send for Address {}

impl Address {
    /// The address `at`.
    #[doc(hidden)]
    #[must_use]
    pub const fn __of(at: *const ()) -> Self {
        Self(at)
    }
    pub(crate) fn get(self) -> *const () {
        self.0
    }
}

/// Passes a function item through: a function item has no size, and a `static`, a constant or a
/// `fn` pointer has one.
#[doc(hidden)]
#[must_use]
pub const fn __function<F: Copy>(f: F) -> F {
    assert!(size_of::<F>() == 0, "library_fakes!: a `fakes:` row names a function, by its name or its path");
    f
}

/// A row's function, with its signature as a type: a safe function's is read through `Fn`.
#[doc(hidden)]
#[derive(Debug)]
pub struct __Probe<F, Args>(pub F, pub PhantomData<Args>);

/// A safe function of up to twelve parameters: the `extern "C"` pointer of its own signature.
#[doc(hidden)]
pub trait __SafeRow {
    /// The `extern "C"` pointer type of the function's signature.
    type Ptr;
    /// The pointer type, as a value to compare the function against.
    fn __ct_abi(&self) -> PhantomData<Self::Ptr> {
        PhantomData
    }
}

/// Any other function (an `unsafe` one implements no `Fn`): its own type, so nothing is compared.
#[doc(hidden)]
pub trait __AnyRow {
    /// The function's own type.
    type Ptr;
    /// The function's type, as a value.
    fn __ct_abi(&self) -> PhantomData<Self::Ptr> {
        PhantomData
    }
}

macro_rules! arity {
    ($($a:ident),*) => {
        impl<F: Fn($($a),*) -> R, R, $($a),*> __SafeRow for __Probe<F, (R, $($a,)*)> {
            type Ptr = extern "C" fn($($a),*) -> R;
        }
    };
}
arity!();
arity!(A);
arity!(A, B);
arity!(A, B, C);
arity!(A, B, C, D);
arity!(A, B, C, D, E);
arity!(A, B, C, D, E, G);
arity!(A, B, C, D, E, G, H);
arity!(A, B, C, D, E, G, H, I);
arity!(A, B, C, D, E, G, H, I, J);
arity!(A, B, C, D, E, G, H, I, J, K);
arity!(A, B, C, D, E, G, H, I, J, K, L);
arity!(A, B, C, D, E, G, H, I, J, K, L, M);
impl<F> __AnyRow for &__Probe<F, ()> {
    type Ptr = F;
}

/// Coerces the row's function to the pointer type its signature gives: a safe function of
/// another ABI does not coerce, which is E0308 at the row.
#[doc(hidden)]
pub fn __same_abi<P>(_: PhantomData<P>, _: P) {}

/// One row of `fakes:`: a C symbol, the version node it is bound to, and the function's address.
#[derive(Debug)]
pub struct FakeRow {
    pub(crate) symbol: &'static str,
    pub(crate) node: Option<&'static str>,
    pub(crate) default: bool,
    pub(crate) address: Address,
}

impl FakeRow {
    /// The row; `library_fakes!` writes it.
    #[doc(hidden)]
    #[must_use]
    pub const fn __new(symbol: &'static str, node: Option<&'static str>, default: bool, address: Address) -> Self {
        Self { symbol, node, default, address }
    }
}

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn same_node(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => same(a, b),
        _ => false,
    }
}

/// Judges the rows that stand in this build, which the macro cannot where a `#[cfg]` is on one:
/// two rows of one symbol and node, two defaults, a row without a node beside one with a node.
///
/// # Panics
///
/// At compile time, for each of the three.
#[doc(hidden)]
pub const fn __check_fakes(rows: &[FakeRow]) {
    let mut i = 0;
    while i < rows.len() {
        let mut j = 0;
        while j < i {
            if same(rows[i].symbol, rows[j].symbol) {
                assert!(!same_node(rows[i].node, rows[j].node), "library_fakes!: two rows of one symbol and node stand in this build");
                assert!(
                    rows[i].node.is_some() && rows[j].node.is_some(),
                    "library_fakes!: a symbol has a row without a node and a row with one in this build"
                );
                assert!(!(rows[i].default && rows[j].default), "library_fakes!: two rows of one symbol are `default: true` in this build");
            }
            j += 1;
        }
        i += 1;
    }
}

/// The first value of a data row, as a function that makes it: each world's copy and each
/// thread's instance is made by calling it on the thread whose instance it is, so a type that is
/// `Copy` and not `Send` never crosses a thread.
#[doc(hidden)]
pub struct First<T>(pub fn() -> T);

impl<T> fmt::Debug for First<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("First(..)")
    }
}

/// Writes a row's first value into fresh memory of the row's layout.
#[doc(hidden)]
pub trait MakesFirst: Sync + fmt::Debug {
    /// Writes the first value at `at`, memory of `size` bytes.
    #[doc(hidden)]
    fn __write(&self, at: *mut u8, size: usize);
}

impl<T: Copy + 'static> MakesFirst for First<T> {
    fn __write(&self, at: *mut u8, size: usize) {
        assert!(size == size_of::<T>(), "invariant: a row writes its own type");
        let value = (self.0)();
        // SAFETY: `at` is fresh memory of `T`'s layout: `DataRow::instance` allocated it from the
        // layout the row took from `T` (checked above), and nothing else holds it yet.
        unsafe { at.cast::<T>().write(value) };
    }
}

/// One row of `exports:` or `thread_locals:`: a data symbol, its type's layout and identity, and
/// the function that makes its first value.
#[derive(Debug)]
pub struct DataRow {
    pub(crate) symbol: &'static str,
    pub(crate) node: Option<&'static str>,
    layout: Layout,
    type_id: fn() -> TypeId,
    type_name: fn() -> &'static str,
    first: &'static dyn MakesFirst,
}

impl DataRow {
    /// The row of a `T`; `library_fakes!` writes it. `T: Copy`, as a C value is: a fork copies
    /// the bytes of a world's copy and of a thread's instance.
    #[doc(hidden)]
    #[must_use]
    pub const fn __of<T: Copy + 'static>(symbol: &'static str, node: Option<&'static str>, first: &'static First<T>) -> Self {
        Self {
            symbol,
            node,
            layout: Layout::new::<T>(),
            type_id: TypeId::of::<T>,
            type_name: type_name::<T>,
            first,
        }
    }
    pub(crate) fn is<T: 'static>(&self) -> bool {
        (self.type_id)() == TypeId::of::<T>()
    }
    pub(crate) fn type_name(&self) -> &'static str {
        (self.type_name)()
    }
    pub(crate) fn layout(&self) -> Layout {
        self.layout
    }
    /// One new instance: memory of the row's layout, holding its first value, made on the calling
    /// thread. The caller frees it with the row's layout.
    pub(crate) fn instance(&self) -> *mut u8 {
        if self.layout.size() == 0 {
            return self.layout.dangling_ptr().as_ptr();
        }
        // SAFETY: the layout has a size (checked above).
        let at = unsafe { alloc::alloc(self.layout) };
        if at.is_null() {
            alloc::handle_alloc_error(self.layout);
        }
        self.first.__write(at, self.layout.size());
        at
    }
}

/// Why a file's entry did not read into its `keys:` type, or was not accepted.
#[derive(Debug)]
pub(crate) enum KeysRefusal {
    /// The entry did not read into the type: serde's text.
    Unread(String),
    /// `check:` refused the keys.
    Refused(KeysError),
}

/// A block's `check:`: it judges the keys a scenario wrote for one file.
type Check<K> = fn(&K) -> Result<Accepted, KeysError>;

/// What a file's keys read into: the family's value, and what its `check:` accepted.
type ReadKeys = (Box<dyn Any + Send + Sync>, Accepted);

/// The typed half of a `keys:` row: the family's type, and its `check:`.
#[doc(hidden)]
pub struct Keys<K> {
    check: Option<Check<K>>,
}

impl<K> Keys<K> {
    /// The keys' reader, with the block's `check:` if it has one.
    #[doc(hidden)]
    #[must_use]
    pub const fn __new(check: Option<Check<K>>) -> Self {
        Self { check }
    }
}

impl<K> fmt::Debug for Keys<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Keys<{}>", type_name::<K>())
    }
}

/// Reads a file's entry into the block's `keys:` type and judges it.
#[doc(hidden)]
pub trait ReadsKeys: Sync + fmt::Debug {
    /// Reads `entry` (the file's keys that are not cleantest's own) and runs the check.
    #[doc(hidden)]
    fn __read(&self, entry: serde_json::Value) -> Result<(Box<dyn Any + Send + Sync>, Accepted), Box<dyn Any + Send>>;
    /// The keys type's name.
    #[doc(hidden)]
    fn __type_name(&self) -> &'static str;
}

impl<K: DeserializeOwned + Send + Sync + 'static> ReadsKeys for Keys<K> {
    fn __read(&self, entry: serde_json::Value) -> Result<(Box<dyn Any + Send + Sync>, Accepted), Box<dyn Any + Send>> {
        use std::string::ToString as _;
        let keys: K = serde_json::from_value(entry).map_err(|e| -> Box<dyn Any + Send> { Box::new(KeysRefusal::Unread(e.to_string())) })?;
        let accepted = match self.check {
            Some(check) => check(&keys).map_err(|e| -> Box<dyn Any + Send> { Box::new(KeysRefusal::Refused(e)) })?,
            None => Accepted::as_declared(),
        };
        Ok((Box::new(keys), accepted))
    }
    fn __type_name(&self) -> &'static str {
        type_name::<K>()
    }
}

/// The `keys:` and `check:` of a library file.
#[derive(Debug)]
pub struct KeysRow {
    reader: Option<&'static dyn ReadsKeys>,
}

impl KeysRow {
    /// A file with no `keys:`: its entry may hold cleantest's keys only.
    #[doc(hidden)]
    #[must_use]
    pub const fn __none() -> Self {
        Self { reader: None }
    }
    /// A file whose entry is read into `K`. `K` is `Sync`: every thread that calls a fake reads
    /// the one value.
    #[doc(hidden)]
    #[must_use]
    pub const fn __of<K: DeserializeOwned + Send + Sync + 'static>(keys: &'static Keys<K>) -> Self {
        Self { reader: Some(keys) }
    }
    pub(crate) fn type_name(&self) -> Option<&'static str> {
        self.reader.map(ReadsKeys::__type_name)
    }
    /// Reads `entry` into the keys type and judges it; `None` for a file with no `keys:`.
    pub(crate) fn read(&self, entry: serde_json::Value) -> Option<Result<ReadKeys, KeysRefusal>> {
        let reader = self.reader?;
        Some(reader.__read(entry).map_err(|e| match e.downcast::<KeysRefusal>() {
            Ok(refusal) => *refusal,
            Err(_) => KeysRefusal::Unread(String::from("the keys did not read")),
        }))
    }
}

/// The rows of one library file.
#[derive(Debug)]
pub struct LibraryRows {
    pub(crate) file: &'static str,
    pub(crate) keys: KeysRow,
    pub(crate) needs: &'static [&'static str],
    pub(crate) fakes: &'static [FakeRow],
    pub(crate) exports: &'static [DataRow],
    pub(crate) thread_locals: &'static [DataRow],
}

/// What a lookup found.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Found {
    /// A fake.
    Fake(&'static FakeRow),
    /// A data export: one instance for each world.
    Export(&'static DataRow),
    /// A thread-local: one instance for each thread of each world.
    ThreadLocal(&'static DataRow),
}

impl LibraryRows {
    /// The file's rows; `library_fakes!` writes it.
    #[doc(hidden)]
    #[must_use]
    pub const fn __new(file: &'static str, keys: KeysRow, needs: &'static [&'static str], fakes: &'static [FakeRow], exports: &'static [DataRow], thread_locals: &'static [DataRow]) -> Self {
        Self {
            file,
            keys,
            needs,
            fakes,
            exports,
            thread_locals,
        }
    }
    /// Whether the block gives the file a part. A file written `"name": {}` has none: it says
    /// only that the file is on the machine.
    pub(crate) fn has_part(&self) -> bool {
        self.keys.reader.is_some() || !self.needs.is_empty() || !self.fakes.is_empty() || !self.exports.is_empty() || !self.thread_locals.is_empty()
    }
    /// A lookup without a node: a fake's row if it has no node, else the row written
    /// `default: true`; a data symbol's one row.
    pub(crate) fn symbol(&'static self, name: &str) -> Option<Found> {
        let rows: Vec<&'static FakeRow> = self.fakes.iter().filter(|r| r.symbol == name).collect();
        match rows.as_slice() {
            [] => self.data(name, None, false),
            [one] if one.node.is_none() => Some(Found::Fake(one)),
            versioned => versioned.iter().find(|r| r.default).map(|r| Found::Fake(r)),
        }
    }
    /// A lookup by node: the row bound to exactly that node.
    pub(crate) fn versioned_symbol(&'static self, name: &str, node: &str) -> Option<Found> {
        self.fakes
            .iter()
            .find(|r| r.symbol == name && r.node == Some(node))
            .map(Found::Fake)
            .or_else(|| self.data(name, Some(node), true))
    }
    fn data(&'static self, name: &str, node: Option<&str>, exact: bool) -> Option<Found> {
        let fits = |r: &&'static DataRow| r.symbol == name && (!exact || r.node == node);
        self.exports
            .iter()
            .find(fits)
            .map(Found::Export)
            .or_else(|| self.thread_locals.iter().find(fits).map(Found::ThreadLocal))
    }
    /// Every symbol the file has a row for.
    pub(crate) fn has_symbol(&self, name: &str) -> bool {
        self.fakes.iter().any(|r| r.symbol == name) || self.exports.iter().chain(self.thread_locals).any(|r| r.symbol == name)
    }
}

/// One row of `probes:`: a name a scenario lists under `requires:`, and the function that looks
/// at the machine.
#[derive(Debug)]
pub struct ProbeRow {
    pub(crate) name: &'static str,
    pub(crate) probe: fn() -> bool,
}

impl ProbeRow {
    /// The row; `library_fakes!` writes it.
    #[doc(hidden)]
    #[must_use]
    pub const fn __new(name: &'static str, probe: fn() -> bool) -> Self {
        Self { name, probe }
    }
}
