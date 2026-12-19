//! SPDK's own threads: queues of messages that run as an OS thread polls them, and with them the
//! block devices' work.

use core::{
    ffi::{c_char, c_int, c_void},
    mem, ptr,
    time::Duration,
};
use std::collections::{BTreeMap, VecDeque};

use cleantest_sim::provider::{Provider, fake};
use devlib_spdk as spdk;
use devlib_spdk::abi::{spdk_cpuset, spdk_msg_fn, spdk_new_thread_fn, spdk_subsystem_fini_fn, spdk_thread};
use worldports::{Clock as _, Timestamp};

use super::{
    BARE, Refused,
    blocks::{self, After},
    drives::{Context, handle},
    held,
};

/// How many messages one poll runs at the most.
const BATCH: u32 = 8;
/// How long a thread that was told to exit waits for what it still has.
const PATIENCE: Duration = Duration::from_secs(5);

/// What a later poll of a thread does.
#[derive(Clone, Copy, Debug)]
pub(super) enum Message {
    Program(spdk_msg_fn, Context),
    /// Releases a channel that was put.
    Release(usize),
    /// Goes on with the configuration that is being loaded.
    Configure,
    /// Goes on with the removal of a bdev.
    Remove(usize),
    /// Tells a descriptor that its bdev goes.
    Tell(usize),
    /// A bdev is gone, and whoever asked goes on.
    Gone(After),
    /// The subsystems have stopped.
    Stopped(spdk_subsystem_fini_fn, Context),
}

#[derive(Clone, Copy, Debug)]
enum Life {
    Running,
    /// Told to exit, and forced to at this time.
    Exiting(Timestamp),
    Exited,
}

#[derive(Clone, Debug)]
struct Thread {
    messages: VecDeque<Message>,
    life: Life,
}

/// The process's threads.
#[derive(Clone, Debug, Default)]
pub(super) struct Threads {
    started: bool,
    asks: Option<spdk_new_thread_fn>,
    /// The first one made: the application's.
    app: Option<usize>,
    all: BTreeMap<usize, Thread>,
}

impl Threads {
    pub(super) fn count(&self) -> usize {
        self.all.len()
    }
    pub(super) const fn app(&self) -> Option<usize> {
        self.app
    }
    /// Queues a message; one to a thread that is gone is dropped.
    pub(super) fn send(&mut self, to: usize, message: Message) {
        if let Some(thread) = self.all.get_mut(&to) {
            thread.messages.push_back(message);
        }
    }
}

/// Where the calling OS thread keeps which of SPDK's threads is its current one.
fn word(e: &Provider<'_>) -> *mut usize {
    let file = e.library("libspdk_thread.so.12.0").expect("invariant: the files that ask name this one under `needs:`");
    file.thread_local::<usize>("tls_thread")
}

/// The calling OS thread's current thread.
pub(super) fn current(e: &Provider<'_>) -> Option<usize> {
    // SAFETY: the calling thread's own instance, which lives for as long as the thread.
    Some(unsafe { word(e).read() }).filter(|number| *number != 0)
}

fn set_current(e: &Provider<'_>, to: usize) {
    // SAFETY: as above.
    unsafe { word(e).write(to) };
}

/// Runs `f` on a thread: `None` for one that is not there, which fails the test.
fn thread<R>(e: &Provider<'_>, at: usize, f: impl FnOnce(&mut Thread) -> R) -> Option<R> {
    let found = held(e, |l| l.threads.all.get_mut(&at).map(f));
    if found.is_none() {
        e.fail(format!("{at:#x} is no thread of SPDK's that the program has"));
    }
    found
}

#[fake(entry = spdk::spdk_thread_lib_init)]
pub(super) extern "C" fn spdk_thread_lib_init(e: &Provider<'_>, new_thread_fn: Option<spdk_new_thread_fn>, ctx_sz: usize) -> Result<c_int, Refused> {
    let _ = ctx_sz;
    if !held(e, |l| l.layer.is_up()) {
        e.fail("the thread library starts after the env layer");
        return Err(super::code(libc::ENOMEM));
    }
    if held(e, |l| mem::replace(&mut l.threads.started, true)) {
        e.fail("the thread library is started already");
    }
    held(e, |l| l.threads.asks = new_thread_fn);
    Ok(0)
}

#[fake(entry = spdk::spdk_thread_lib_fini)]
pub(super) extern "C" fn spdk_thread_lib_fini(e: &Provider<'_>) {
    held(e, |l| l.threads = Threads::default());
}

#[fake(entry = spdk::spdk_thread_create)]
pub(super) unsafe extern "C" fn spdk_thread_create(e: &Provider<'_>, name: *const c_char, cpumask: *const spdk_cpuset) -> Result<*mut spdk_thread, Refused> {
    // Which cores it wants is for whoever schedules it, and nobody here does.
    let _ = (name, cpumask);
    if !held(e, |l| l.threads.started) {
        e.fail("a thread is made once the thread library is started");
        return Err(BARE);
    }
    let (number, asks) = held(e, |l| {
        let number = l.drives.number();
        let made = Thread {
            messages: VecDeque::new(),
            life: Life::Running,
        };
        l.threads.all.insert(number, made);
        (number, l.threads.asks)
    });
    // SAFETY: the program's function, given the thread that was made.
    let code = asks.map_or(0, |ask| e.call_program::<spdk::spdk_thread_lib_init, _>(|| unsafe { ask(handle(number)) }));
    held(e, |l| {
        if code == 0 {
            l.threads.app.get_or_insert(number);
            Ok(handle(number))
        } else {
            l.threads.all.remove(&number);
            Err(BARE)
        }
    })
}

#[fake(entry = spdk::spdk_set_thread, on = thread)]
pub(super) extern "C" fn spdk_set_thread(e: &Provider<'_>, thread: *mut spdk_thread) {
    set_current(e, thread.addr());
}

#[fake(entry = spdk::spdk_get_thread)]
pub(super) extern "C" fn spdk_get_thread(e: &Provider<'_>) -> *mut spdk_thread {
    current(e).map_or(ptr::null_mut(), handle)
}

#[fake(entry = spdk::spdk_thread_send_msg, on = thread)]
pub(super) extern "C" fn spdk_thread_send_msg(e: &Provider<'_>, thread: *const spdk_thread, fn_: spdk_msg_fn, ctx: *mut c_void) -> c_int {
    let gone = self::thread(e, thread.addr(), |t| {
        t.messages.push_back(Message::Program(fn_, Context(ctx)));
        matches!(t.life, Life::Exited)
    });
    if gone == Some(true) {
        e.fail("a message to a thread that has exited: SPDK ends the process here");
    }
    0
}

fn run(e: &Provider<'_>, message: Message) {
    match message {
        // SAFETY: the program's function, run once, on the OS thread that polls.
        Message::Program(function, context) => e.call_program::<spdk::spdk_thread_send_msg, _>(|| unsafe { function(context.0) }),
        Message::Release(channel) => blocks::release(e, channel),
        Message::Configure => blocks::configure(e),
        Message::Remove(bdev) => blocks::go_on_removing(e, bdev),
        Message::Tell(desc) => blocks::tell_of_removal(e, desc),
        Message::Gone(after) => blocks::gone(e, after),
        Message::Stopped(function, context) => blocks::stopped(e, function, context),
    }
}

/// Runs what is due on a thread, with it current: its messages, then the block devices' polls.
#[fake(entry = spdk::spdk_thread_poll, on = thread)]
pub(super) extern "C" fn spdk_thread_poll(e: &Provider<'_>, thread: *mut spdk_thread, max_msgs: u32, now: u64) -> c_int {
    let _ = now;
    let number = thread.addr();
    let most = if max_msgs == 0 { BATCH } else { max_msgs.min(BATCH) } as usize;
    let due = self::thread(e, number, |t| t.messages.drain(..most.min(t.messages.len())).collect::<Vec<_>>());
    let Some(due) = due else { return 0 };
    let before = current(e).unwrap_or_default();
    set_current(e, number);
    let ran = !due.is_empty();
    due.into_iter().for_each(|message| run(e, message));
    let polled = blocks::poll(e, number);
    let now = e.clock().now();
    held(e, |l| {
        let busy = l.blocks.keeps(number, l.threads.app == Some(number));
        let Some(t) = l.threads.all.get_mut(&number) else { return };
        if let Life::Exiting(until) = t.life
            && (now >= until || !busy && t.messages.is_empty())
        {
            t.life = Life::Exited;
        }
    });
    set_current(e, before);
    if !ran && !polled {
        e.nothing_yet();
    }
    c_int::from(ran || polled)
}

#[fake(entry = spdk::spdk_thread_exit, on = thread)]
pub(super) extern "C" fn spdk_thread_exit(e: &Provider<'_>, thread: *mut spdk_thread) -> c_int {
    if current(e) != Some(thread.addr()) {
        e.fail("a thread exits where it is the current one");
    }
    let until = e.clock().now() + PATIENCE;
    self::thread(e, thread.addr(), |t| {
        if matches!(t.life, Life::Running) {
            t.life = Life::Exiting(until);
        }
    });
    0
}

#[fake(entry = spdk::spdk_thread_is_exited, on = thread)]
pub(super) extern "C" fn spdk_thread_is_exited(e: &Provider<'_>, thread: *mut spdk_thread) -> bool {
    self::thread(e, thread.addr(), |t| matches!(t.life, Life::Exited)).unwrap_or(true)
}

/// Frees an exited thread; the application's stays until the library ends.
#[fake(entry = spdk::spdk_thread_destroy, on = thread)]
pub(super) extern "C" fn spdk_thread_destroy(e: &Provider<'_>, thread: *mut spdk_thread) {
    let number = thread.addr();
    if self::thread(e, number, |t| matches!(t.life, Life::Exited)) == Some(false) {
        e.fail("a thread is destroyed once it has exited");
    }
    if current(e) == Some(number) {
        set_current(e, 0);
    }
    held(e, |l| {
        if l.threads.app != Some(number) {
            l.threads.all.remove(&number);
        }
    });
}
