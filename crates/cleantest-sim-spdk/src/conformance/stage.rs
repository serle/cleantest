//! What the cases of block devices stand on: [`Stage`], one of SPDK's threads that the suite
//! polls, with the subsystems started on it.

use core::{
    cell::Cell,
    ffi::{CStr, c_int, c_void},
    ptr,
    time::Duration,
};

use cleantest_conformance::{Armed, Stop};
use devlib_spdk::abi;

use super::{
    bench::{Bench, require, same},
    tables::Library,
};

/// How many requests the layer has, and how many of them a thread keeps: few, to use them up.
pub(crate) const REQUESTS: usize = 16;
const KEPT: usize = 4;
/// No wait is longer.
const LIMIT: Duration = Duration::from_secs(20);

/// What a start, a load or a stop answered.
#[derive(Debug, Default)]
pub(crate) struct Told(Cell<Option<c_int>>);

impl Told {
    pub(crate) fn get(&self) -> Option<c_int> {
        self.0.get()
    }
    pub(crate) fn context(&self) -> *mut c_void {
        ptr::from_ref(self).cast_mut().cast()
    }
}

/// The callback of a start and of a load.
pub(crate) unsafe extern "C" fn told(code: c_int, context: *mut c_void) {
    // SAFETY: every caller passes a `Told` that outlives the wait for it.
    unsafe { &*context.cast::<Told>() }.0.set(Some(code));
}

/// The callback of a stop.
pub(crate) unsafe extern "C" fn stopped(context: *mut c_void) {
    // SAFETY: as `told`.
    unsafe { &*context.cast::<Told>() }.0.set(Some(0));
}

/// What a request's callback saw. The case frees the request.
#[derive(Debug, Default)]
pub(crate) struct Ended {
    pub(crate) ran: Cell<u32>,
    ok: Cell<bool>,
    at: Cell<*mut abi::spdk_bdev_io>,
}

impl Ended {
    pub(crate) fn context(&self) -> *mut c_void {
        ptr::from_ref(self).cast_mut().cast()
    }
}

/// The callback of a request.
pub(crate) unsafe extern "C" fn ended(request: *mut abi::spdk_bdev_io, ok: bool, context: *mut c_void) {
    // SAFETY: every caller passes an `Ended` that outlives the request.
    let ended = unsafe { &*context.cast::<Ended>() };
    ended.ran.set(ended.ran.get() + 1);
    ended.ok.set(ok);
    ended.at.set(request);
}

/// What a bdev's event callback saw.
#[derive(Debug, Default)]
pub(crate) struct Events {
    pub(crate) removals: Cell<u32>,
    pub(crate) others: Cell<u32>,
}

unsafe extern "C" fn noted(kind: abi::spdk_bdev_event_type, _: *mut abi::spdk_bdev, context: *mut c_void) {
    // SAFETY: every open passes an `Events` that outlives the descriptor.
    let events = unsafe { &*context.cast::<Events>() };
    let count = if kind == abi::spdk_bdev_event_type::REMOVE { &events.removals } else { &events.others };
    count.set(count.get() + 1);
}

pub(crate) struct Stage<'b, 'r, A: Armed> {
    pub(crate) bench: &'b Bench<'r, A>,
    pub(crate) thread: *mut abi::spdk_thread,
}

impl<'b, 'r, A: Armed> Stage<'b, 'r, A> {
    /// Starts the thread library, a thread, and on it the subsystems.
    pub(crate) fn up(bench: &'b Bench<'r, A>) -> Result<Self, Stop> {
        let spdk = &bench.spdk;
        // SAFETY: the env layer is started, and the thread library is not.
        same("the thread library's start", unsafe { spdk.spdk_thread_lib_init(None, 0) }, 0)?;
        // SAFETY: a C string, and null for any core.
        let thread = unsafe { spdk.spdk_thread_create(c"suite".as_ptr(), ptr::null()) };
        require(!thread.is_null(), || "no thread".into())?;
        // SAFETY: nothing is asked of a thread.
        same("the current thread, before one is set", unsafe { spdk.spdk_get_thread() }, ptr::null_mut())?;
        // SAFETY: the thread is live, and no other OS thread has it.
        unsafe { spdk.spdk_set_thread(thread) };
        let stage = Self { bench, thread };
        // Pools small enough for the memory a start without huge pages has.
        let start = format!(
            r#"{{"subsystems":[{{"subsystem":"iobuf","config":[{{"method":"iobuf_set_options","params":{{"small_pool_count":1024,"large_pool_count":128,"small_bufsize":8192,"large_bufsize":135168}}}}]}},
            {{"subsystem":"bdev","config":[{{"method":"bdev_set_options","params":{{"bdev_io_pool_size":{REQUESTS},"bdev_io_cache_size":{KEPT}}}}},
            {{"method":"bdev_malloc_create","params":{{"name":"Early","num_blocks":64,"block_size":512}}}}]}}]}}"#
        );
        same("the options, and a bdev that is skipped before the start", stage.load(&start, true)?, 0)?;
        let answer = Told::default();
        // SAFETY: the first thread is current, and `answer` outlives the wait for it.
        unsafe { spdk.spdk_subsystem_init(told, answer.context()) };
        stage.until("the subsystems' start", || answer.get().is_some())?;
        same("the subsystems' start", answer.get(), Some(0))?;
        // SAFETY: no configuration is being loaded.
        unsafe { spdk.spdk_rpc_set_state(abi::SPDK_RPC_RUNTIME) };
        Ok(stage)
    }

    pub(crate) fn spdk(&self) -> &'b Library<A::World> {
        &self.bench.spdk
    }

    /// One poll of at most `most` messages: what it answers.
    pub(crate) fn poll(&self, most: u32) -> c_int {
        // SAFETY: the thread is live, and this OS thread alone polls it.
        unsafe { self.spdk().spdk_thread_poll(self.thread, most, 0) }
    }
    /// Polls until `done`.
    pub(crate) fn until(&self, what: &str, done: impl Fn() -> bool) -> Result<(), Stop> {
        let found = self.bench.poll(LIMIT, || {
            let is_done = done();
            if !is_done {
                self.poll(0);
            }
            is_done.then_some(())
        });
        found.ok_or_else(|| Stop::Failed(format!("{what}: not within {LIMIT:?}")))
    }
    /// Polls until a few polls in a row find nothing to do.
    pub(crate) fn settle(&self) -> Result<(), Stop> {
        let idle = Cell::new(0);
        let found = self.bench.poll(LIMIT, || {
            idle.set(if self.poll(0) == 0 { idle.get() + 1 } else { 0 });
            (idle.get() == 8).then_some(())
        });
        found.ok_or_else(|| Stop::Failed("the thread never rests".into()))
    }

    /// Hands a configuration over. `answer` is told of its end.
    pub(crate) fn begin_load(&self, text: &str, stops_on_error: bool, answer: &Told) {
        let mut bytes = text.as_bytes().to_vec();
        let size = isize::try_from(bytes.len()).expect("a short text");
        // SAFETY: the bytes are copied by the call; the first thread is current; every caller keeps
        // `answer` until it is told.
        unsafe { self.spdk().spdk_subsystem_load_config(bytes.as_mut_ptr().cast(), size, told, answer.context(), stops_on_error) };
    }
    /// Loads a configuration: what its callback was told.
    pub(crate) fn load(&self, text: &str, stops_on_error: bool) -> Result<c_int, Stop> {
        let answer = Told::default();
        self.begin_load(text, stops_on_error, &answer);
        same("the answer to a text that parses, before a poll", answer.get(), None)?;
        self.until("a configuration", || answer.get().is_some())?;
        Ok(answer.get().unwrap_or_default())
    }

    /// Opens a bdev: the descriptor, or what the open answered.
    pub(crate) fn try_open(&self, name: &CStr, write: bool, events: &Events) -> Result<*mut abi::spdk_bdev_desc, c_int> {
        let mut desc = ptr::null_mut();
        let context = ptr::from_ref(events).cast_mut().cast();
        // SAFETY: a C string and a place for the descriptor; every caller keeps `events` until it
        // is closed.
        let code = unsafe { self.spdk().spdk_bdev_open_ext(name.as_ptr(), write, noted, context, &raw mut desc) };
        if code == 0 { Ok(desc) } else { Err(code) }
    }
    pub(crate) fn close(&self, desc: *mut abi::spdk_bdev_desc) {
        // SAFETY: open, with its channels put, on the thread that opened it.
        unsafe { self.spdk().spdk_bdev_close(desc) };
    }
    pub(crate) fn channel(&self, desc: *mut abi::spdk_bdev_desc) -> *mut abi::spdk_io_channel {
        // SAFETY: the descriptor is open and the thread is current.
        unsafe { self.spdk().spdk_bdev_get_io_channel(desc) }
    }
    pub(crate) fn put(&self, channel: *mut abi::spdk_io_channel) {
        // SAFETY: got by the case, with no request out on it.
        unsafe { self.spdk().spdk_put_io_channel(channel) };
    }
    /// Opens a bdev for a whole case, with a channel to it.
    pub(crate) fn open<'s>(&'s self, name: &CStr, write: bool, events: &'s Events) -> Result<Open<'s, 'b, 'r, A>, Stop> {
        let desc = self.try_open(name, write, events).map_err(|code| Stop::Failed(format!("{name:?} opens with {code}")))?;
        let channel = self.channel(desc);
        let open = Open { stage: self, desc, channel };
        require(!channel.is_null(), || "no channel".into())?;
        Ok(open)
    }
    /// Waits for a request's end, and frees it: whether it went well, and its NVMe status.
    pub(crate) fn finish(&self, request: &Ended) -> Result<(bool, c_int, c_int), Stop> {
        self.until("a request", || request.ran.get() > 0)?;
        let (mut cdw0, mut sct, mut sc) = (0, -1, -1);
        // SAFETY: the request has ended and is not yet freed; three places to write to.
        unsafe { self.spdk().spdk_bdev_io_get_nvme_status(request.at.get(), &raw mut cdw0, &raw mut sct, &raw mut sc) };
        // SAFETY: as above; the case has its channel still.
        unsafe { self.spdk().spdk_bdev_free_io(request.at.get()) };
        same("how often its callback ran", request.ran.get(), 1)?;
        Ok((request.ok.get(), sct, sc))
    }
}

/// An open bdev with this thread's channel to it; both go with it.
pub(crate) struct Open<'s, 'b, 'r, A: Armed> {
    stage: &'s Stage<'b, 'r, A>,
    pub(crate) desc: *mut abi::spdk_bdev_desc,
    pub(crate) channel: *mut abi::spdk_io_channel,
}

impl<A: Armed> Open<'_, '_, '_, A> {
    pub(crate) fn bdev(&self) -> *mut abi::spdk_bdev {
        // SAFETY: the descriptor is open.
        unsafe { self.stage.spdk().spdk_bdev_desc_get_bdev(self.desc) }
    }
    pub(crate) fn read(&self, (lba, count): (u64, u64), to: *mut c_void, request: &Ended) -> c_int {
        // SAFETY: the case keeps the memory and `request` until the request has ended.
        unsafe { self.stage.spdk().spdk_bdev_read_blocks(self.desc, self.channel, to, lba, count, ended, request.context()) }
    }
    /// Writes; the caller says for which bdevs it may.
    pub(crate) fn write(&self, (lba, count): (u64, u64), from: *mut c_void, request: &Ended) -> c_int {
        // SAFETY: as `read`.
        unsafe { self.stage.spdk().spdk_bdev_write_blocks(self.desc, self.channel, from, lba, count, ended, request.context()) }
    }
    pub(crate) fn flush(&self, (lba, count): (u64, u64), request: &Ended) -> c_int {
        // SAFETY: as `read`, with no memory.
        unsafe { self.stage.spdk().spdk_bdev_flush_blocks(self.desc, self.channel, lba, count, ended, request.context()) }
    }
}

impl<A: Armed> Drop for Open<'_, '_, '_, A> {
    fn drop(&mut self) {
        if !self.channel.is_null() {
            self.stage.put(self.channel);
        }
        self.stage.close(self.desc);
    }
}
