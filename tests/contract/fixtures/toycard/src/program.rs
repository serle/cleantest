//! libtoycard as a program uses it: its C functions, looked up in whatever world it is given.

#![expect(clippy::missing_panics_doc, reason = "a test's client: each call panics when the library refuses it")]

use core::{
    ffi::{CStr, c_char, c_int},
    mem,
    ptr::NonNull,
    time::Duration,
};
use std::os::fd::{AsFd, AsRawFd};

use worldports::{LoadFlags, World, prelude::*};

type Open = unsafe extern "C" fn(*const c_char) -> c_int;
type CreateQueue = unsafe extern "C" fn(u64, u64, c_int) -> *mut u64;
type Connect = extern "C" fn(u64, u64, u64) -> c_int;
type Post = unsafe extern "C" fn(u64, u64, *const u64, usize) -> c_int;
type Poll = unsafe extern "C" fn(u64, u64, *mut [u64; 2]) -> c_int;
type Wait = unsafe extern "C" fn(u64, u64, u64, *mut [u64; 2]) -> c_int;
type Serve = extern "C" fn(u64) -> *mut u64;

/// `name` in `file`, as the C function `F`.
///
/// # Safety
///
/// `F` is a pointer to a function of the signature `name` has.
pub unsafe fn symbol<F: Copy>(w: &impl World, file: &CStr, name: &CStr) -> F {
    // SAFETY: the file is simulated: opening it runs no initialiser.
    let lib = unsafe { w.loader().open(file, LoadFlags::standard()) }.expect("a declared library");
    let at: NonNull<_> = w.loader().symbol(lib, name).expect("a simulated function");
    assert_eq!(size_of::<F>(), size_of_val(&at), "`F` is a function pointer");
    // SAFETY: `F` is the function's signature, as each alias above says, and of a pointer's size.
    unsafe { mem::transmute_copy(&at) }
}

/// libtoycard's functions, as a program holds them.
#[derive(Clone, Copy)]
pub struct Toy {
    open: Open,
    create_queue: CreateQueue,
    connect: Connect,
    post: Post,
    poll: Poll,
    wait: Wait,
    serve: Serve,
}

/// The library's file.
pub const TOY: &CStr = c"libtoycard.so.1";

impl Toy {
    /// Looks each function up in `w`'s loader.
    #[must_use]
    pub fn load(w: &impl World) -> Self {
        Self {
            // SAFETY: the alias above is the function's signature.
            open: unsafe { symbol(w, TOY, c"toy_open") },
            // SAFETY: the alias above is the function's signature.
            create_queue: unsafe { symbol(w, TOY, c"toy_create_queue") },
            // SAFETY: the alias above is the function's signature.
            connect: unsafe { symbol(w, TOY, c"toy_connect") },
            // SAFETY: the alias above is the function's signature.
            post: unsafe { symbol(w, TOY, c"toy_post") },
            // SAFETY: the alias above is the function's signature.
            poll: unsafe { symbol(w, TOY, c"toy_poll") },
            // SAFETY: the alias above is the function's signature.
            wait: unsafe { symbol(w, TOY, c"toy_wait") },
            // SAFETY: the alias above is the function's signature.
            serve: unsafe { symbol(w, TOY, c"toy_serve") },
        }
    }
    /// Opens the device `name`: its number, or the negated errno.
    ///
    /// # Errors
    ///
    /// What the library answered.
    pub fn open(&self, name: &CStr) -> Result<u64, c_int> {
        // SAFETY: a NUL-terminated name.
        let dev = unsafe { (self.open)(name.as_ptr()) };
        u64::try_from(dev).map_err(|_| dev)
    }
    /// Queue `n`, each of whose completions adds one to `events`.
    pub fn queue_with(&self, dev: u64, n: u64, events: &impl AsFd) {
        // SAFETY: `events` is open.
        let memory = unsafe { (self.create_queue)(dev, n, events.as_fd().as_raw_fd()) };
        assert!(!memory.is_null(), "a queue");
    }
    /// Queue `n`, whose memory lives as long as the world.
    pub fn queue(&self, dev: u64, n: u64) -> NonNull<u64> {
        // SAFETY: -1 asks for no events.
        NonNull::new(unsafe { (self.create_queue)(dev, n, -1) }).expect("a queue")
    }
    /// Makes what queue `n` sends land on device `peer`.
    pub fn connect(&self, dev: u64, n: u64, peer: u64) {
        assert_eq!((self.connect)(dev, n, peer), 0, "toy_connect");
    }
    /// Posts `values` on queue `n` and rings once.
    pub fn post(&self, dev: u64, n: u64, values: &[u64]) {
        // SAFETY: the slice's own extent.
        let r = unsafe { (self.post)(dev, n, values.as_ptr(), values.len()) };
        assert_eq!(r, 0, "toy_post");
    }
    /// Takes one completion, if there is one: its value and its status.
    #[must_use]
    pub fn poll(&self, dev: u64, n: u64) -> Option<(u64, u32)> {
        let mut out = [0; 2];
        // SAFETY: `out` takes one completion.
        let r = unsafe { (self.poll)(dev, n, &raw mut out) };
        (r == 1).then(|| (out[0], out[1].try_into().expect("a status")))
    }
    /// Takes one completion, waiting up to `timeout`.
    #[must_use]
    pub fn wait(&self, dev: u64, n: u64, timeout: Duration) -> Option<(u64, u32)> {
        let mut out = [0; 2];
        let ns = u64::try_from(timeout.as_nanos()).expect("short");
        // SAFETY: `out` takes one completion.
        let r = unsafe { (self.wait)(dev, n, ns, &raw mut out) };
        (r == 1).then(|| (out[0], out[1].try_into().expect("a status")))
    }
    /// Starts the program on device `dev` that answers one word in another: the request word, the
    /// reply after it.
    #[must_use]
    pub fn serve(&self, dev: u64) -> NonNull<u64> {
        NonNull::new((self.serve)(dev)).expect("two words")
    }
}
