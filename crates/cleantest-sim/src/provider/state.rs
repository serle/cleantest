//! What a simulated library keeps in one world: its fakes' state, its data exports, its
//! thread-locals and its random streams.
//!
//! ```text
//!  world ── LibraryState ─┬─ states   (file, type)          one value, made by `Default`
//!                         ├─ exports  (file, symbol)        one instance for the world
//!                         ├─ locals   (thread, file, symbol) one instance for each thread
//!                         └─ randoms  (file, key)           one stream for each key
//! ```
//!
//! A fork's child starts with a copy of all four, as a forked process starts with a copy of a
//! real library's memory: each state cloned, each instance's bytes copied.

use core::{
    any::{Any, TypeId, type_name},
    cell::Cell,
    fmt, mem,
    sync::atomic::{AtomicBool, Ordering},
};
use std::{
    alloc,
    borrow::ToOwned,
    boxed::Box,
    collections::HashMap,
    string::String,
    sync::{Mutex, PoisonError},
    thread::{self, ThreadId},
    thread_local,
    vec::Vec,
};

use worldports::RandomStream;

use super::{rows::DataRow, thread::LibraryThread};

thread_local! {
    /// The closure of `e.state` or `e.random` this thread is inside, if any.
    static INSIDE: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// Runs one closure of `e.state` or `e.random`: it makes no other such call.
///
/// # Panics
///
/// When the thread is inside such a closure already, naming both calls.
fn inside<R>(call: &'static str, f: impl FnOnce() -> R) -> R {
    struct Out;
    impl Drop for Out {
        fn drop(&mut self) {
            INSIDE.set(None);
        }
    }
    if let Some(outer) = INSIDE.get() {
        panic!("`{call}` inside a closure given to `{outer}`: such a closure makes no call of `e.state`, `e.card` or `e.random`");
    }
    INSIDE.set(Some(call));
    let _out = Out;
    f()
}

/// # Panics
///
/// When the thread is inside a closure of `e.state` or `e.random`: `call` may wait or run the
/// program's code, with the library's state held.
pub(crate) fn outside(call: &str) {
    if let Some(outer) = INSIDE.get() {
        panic!("`{call}` inside a closure given to `{outer}`: take what it needs out of the closure, and call it after");
    }
}

struct Slot {
    value: Box<dyn Any + Send>,
    clone: fn(&(dyn Any + Send)) -> Option<Box<dyn Any + Send>>,
}

fn clone_of<T: Clone + Send + 'static>(value: &(dyn Any + Send)) -> Option<Box<dyn Any + Send>> {
    value.downcast_ref::<T>().map(|v| -> Box<dyn Any + Send> { Box::new(v.clone()) })
}

/// One instance of a data row: memory of the row's layout.
struct Instance {
    at: usize,
    row: &'static DataRow,
}

impl Instance {
    fn new(row: &'static DataRow) -> Self {
        Self { at: row.instance().addr(), row }
    }
    /// A new instance holding this one's bytes.
    fn copied(&self) -> Self {
        let new = Self::new(self.row);
        let size = self.row.layout().size();
        if size > 0 {
            // SAFETY: both are live allocations of the row's layout, `size` bytes each, made by
            // `DataRow::instance` and freed only by `Drop`; they are distinct allocations.
            unsafe { core::ptr::copy_nonoverlapping(self.at as *const u8, new.at as *mut u8, size) };
        }
        new
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let layout = self.row.layout();
        if layout.size() > 0 {
            // SAFETY: `at` came from `DataRow::instance`, which allocated it with this layout,
            // and this is its one owner.
            unsafe { alloc::dealloc(self.at as *mut u8, layout) };
        }
    }
}

/// One world's state of its simulated libraries.
pub(crate) struct LibraryState {
    seed: u64,
    states: Mutex<HashMap<(&'static str, TypeId), Slot>>,
    exports: Mutex<HashMap<(&'static str, &'static str), Instance>>,
    locals: Mutex<HashMap<(ThreadId, &'static str, &'static str), Instance>>,
    randoms: Mutex<HashMap<(&'static str, String), RandomStream>>,
    forked_child: AtomicBool,
    /// The libraries' own threads.
    threads: Mutex<Vec<LibraryThread>>,
}

impl fmt::Debug for LibraryState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LibraryState").finish_non_exhaustive()
    }
}

fn held<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl LibraryState {
    /// The state of a new world whose random streams grow from `seed`.
    pub(crate) fn new(seed: u64) -> Self {
        Self {
            seed,
            states: Mutex::default(),
            exports: Mutex::default(),
            locals: Mutex::default(),
            randoms: Mutex::default(),
            forked_child: AtomicBool::new(false),
            threads: Mutex::default(),
        }
    }
    /// The state a fork's child starts with: a copy of `parent`'s, taken on the forking thread,
    /// whose thread-locals alone go along.
    pub(crate) fn forked_from(parent: &Self) -> Self {
        let me = thread::current().id();
        let states = held(&parent.states)
            .iter()
            .filter_map(|(k, s)| {
                Some((
                    *k,
                    Slot {
                        value: (s.clone)(&*s.value)?,
                        clone: s.clone,
                    },
                ))
            })
            .collect();
        let exports = held(&parent.exports).iter().map(|(k, i)| (*k, i.copied())).collect();
        let locals = held(&parent.locals).iter().filter(|((t, ..), _)| *t == me).map(|(k, i)| (*k, i.copied())).collect();
        Self {
            seed: parent.seed,
            states: Mutex::new(states),
            exports: Mutex::new(exports),
            locals: Mutex::new(locals),
            // A stream is no `Clone`: the child's streams start from the seed again.
            randoms: Mutex::default(),
            forked_child: AtomicBool::new(true),
            // A forked process has the forking thread alone.
            threads: Mutex::default(),
        }
    }
    /// The states and the instances, held for a fork of the process by the calling thread.
    pub(crate) fn hold_for_fork(&self) -> impl Sized + '_ {
        (held(&self.states), held(&self.exports), held(&self.locals), held(&self.randoms), held(&self.threads))
    }
    /// Makes this state a forked child's: the process's copy of everything, and no thread.
    pub(crate) fn fork_here(&self) {
        self.forked_child.store(true, Ordering::Release);
        // Handles on threads this process does not have: nothing of them may be waited for.
        mem::forget(mem::take(&mut *held(&self.threads)));
    }
    /// Keeps `thread` to be ended with the world.
    pub(super) fn keep_thread(&self, thread: LibraryThread) {
        held(&self.threads).push(thread);
    }
    /// The world ends: its libraries' threads start no step from here, and each is waited for.
    pub(crate) fn end_threads(&self) {
        let threads = mem::take(&mut *held(&self.threads));
        threads.iter().for_each(LibraryThread::end);
        threads.iter().for_each(LibraryThread::wait);
    }
    /// The process has ended: its libraries' states go. Its exports and thread-locals stay where
    /// they are until the world goes: a program keeps their addresses in statics of its own.
    pub(crate) fn forget(&self) {
        let states = mem::take(&mut *held(&self.states));
        held(&self.threads).clear();
        // With no lock: what a state drops may be the world's to take back.
        drop(states);
    }
    pub(crate) fn is_forked_child(&self) -> bool {
        self.forked_child.load(Ordering::Acquire)
    }
    /// Runs `f` on the one `T` of `file` in this world, made by `Default` the first time.
    pub(crate) fn state<T: Default + Clone + Send + 'static, R>(&self, file: &'static str, f: impl FnOnce(&mut T) -> R) -> R {
        inside("e.state", || {
            let mut states = held(&self.states);
            let slot = states.entry((file, TypeId::of::<T>())).or_insert_with(|| Slot {
                value: Box::new(T::default()),
                clone: clone_of::<T>,
            });
            match slot.value.downcast_mut::<T>() {
                Some(value) => f(value),
                None => unreachable!("a slot is keyed by its type"),
            }
        })
    }
    /// Runs `f` on the stream of `key` of `file`: the same numbers in every run of the test.
    pub(crate) fn random<R>(&self, file: &'static str, key: &str, f: impl FnOnce(&mut RandomStream) -> R) -> R {
        inside("e.random", || {
            let mut randoms = held(&self.randoms);
            let stream = randoms.entry((file, key.to_owned())).or_insert_with(|| RandomStream::from_seed(seed_of(self.seed, file, key)));
            f(stream)
        })
    }
    /// The address of this world's instance of the export `row` of `file`.
    pub(crate) fn export<T: 'static>(&self, file: &'static str, row: &'static DataRow) -> *mut T {
        typed::<T>(row, file);
        held(&self.exports).entry((file, row.symbol)).or_insert_with(|| Instance::new(row)).at as *mut T
    }
    /// The address of the calling thread's instance of the thread-local `row` of `file`.
    pub(crate) fn thread_local<T: 'static>(&self, file: &'static str, row: &'static DataRow) -> *mut T {
        typed::<T>(row, file);
        held(&self.locals).entry((thread::current().id(), file, row.symbol)).or_insert_with(|| Instance::new(row)).at as *mut T
    }
    /// The address of an instance whatever its type: what the loader's lookup answers.
    pub(crate) fn address(&self, file: &'static str, row: &'static DataRow, thread_local: bool) -> usize {
        if thread_local {
            held(&self.locals).entry((thread::current().id(), file, row.symbol)).or_insert_with(|| Instance::new(row)).at
        } else {
            held(&self.exports).entry((file, row.symbol)).or_insert_with(|| Instance::new(row)).at
        }
    }
    /// The export or thread-local an address is the start of, if any: its file and symbol.
    pub(crate) fn holder(&self, addr: usize) -> Option<(&'static str, &'static str)> {
        let found = held(&self.exports).iter().find(|(_, i)| i.at == addr && i.row.layout().size() > 0).map(|((f, s), _)| (*f, *s));
        found.or_else(|| held(&self.locals).iter().find(|(_, i)| i.at == addr && i.row.layout().size() > 0).map(|((_, f, s), _)| (*f, *s)))
    }
}

/// # Panics
///
/// When the row's type is not `T`, naming both.
fn typed<T: 'static>(row: &DataRow, file: &str) {
    assert!(row.is::<T>(), "`{}` of `{file}` is a `{}`, not a `{}`", row.symbol, row.type_name(), type_name::<T>());
}

/// The seed of one stream: the world's seed, the file and the key, mixed.
fn seed_of(seed: u64, file: &str, key: &str) -> [u8; 32] {
    let mut h = seed ^ 0x9e37_79b9_7f4a_7c15;
    for b in file.bytes().chain([0]).chain(key.bytes()) {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    let mut out = [0_u8; 32];
    for chunk in out.as_chunks_mut::<8>().0 {
        // splitmix64: each word of the seed from the one before.
        h = h.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = h;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        *chunk = (z ^ (z >> 31)).to_le_bytes();
    }
    out
}
