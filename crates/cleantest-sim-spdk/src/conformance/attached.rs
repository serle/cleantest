//! What a case on a controller works with: [`Attached`], its [`Queue`]s, and a command's [`Io`].

use core::{
    cell::Cell,
    ffi::{c_int, c_void},
    mem::size_of,
    ptr::{self, NonNull},
    time::Duration,
};
use std::ffi::CString;

use cleantest_conformance::{Armed, Stop};
use devlib_spdk::abi::{self, spdk_nvme_transport_type as transport_type};
use worldports::{Clock as _, World as _};

use super::{
    bench::{Bench, require, same},
    rig::Controller,
};

/// The longest a case waits for what must come.
pub(crate) const PATIENCE: Duration = Duration::from_secs(10);

/// Reads a transport id.
pub(crate) fn transport_id<A: Armed>(bench: &Bench<'_, A>, words: &str) -> Result<abi::spdk_nvme_transport_id, Stop> {
    let text = CString::new(words).map_err(|_| Stop::Environment(format!("{words:?} is no transport id")))?;
    let mut trid = abi::spdk_nvme_transport_id::default();
    // SAFETY: a place for the id, zeroed, and a C string.
    let read = unsafe { bench.spdk.spdk_nvme_transport_id_parse(&raw mut trid, text.as_ptr()) };
    if read == 0 {
        Ok(trid)
    } else {
        Err(Stop::Environment(format!("{words} is no transport id: {read}")))
    }
}

/// Attaches what `trid` names: `None` for null.
pub(crate) fn connect<A: Armed>(bench: &Bench<'_, A>, trid: &abi::spdk_nvme_transport_id) -> Option<NonNull<abi::spdk_nvme_ctrlr>> {
    // SAFETY: a transport id; null takes the default options.
    NonNull::new(unsafe { bench.spdk.spdk_nvme_connect(trid, ptr::null(), 0) })
}

/// One command's end, as its callback writes it.
#[derive(Debug, Default)]
pub(crate) struct Io {
    ran: Cell<u32>,
    status: Cell<(u32, u8)>,
}

/// The callback of every command here: `io` is its [`Io`].
///
/// # Safety
///
/// `io` is an [`Io`] that lives, and `cpl` a completion, both on this thread.
pub(crate) unsafe extern "C" fn ended(io: *mut c_void, cpl: *const abi::spdk_nvme_cpl) {
    // SAFETY: by the contract.
    let io = unsafe { &*io.cast::<Io>() };
    // SAFETY: by the contract.
    let status = unsafe { &*cpl }.status();
    io.ran.set(io.ran.get() + 1);
    io.status.set((status.sct().0, status.sc()));
}

impl Io {
    pub(crate) const DONE: (u32, u8) = (0, 0);

    /// How many times the callback ran.
    pub(crate) fn ran(&self) -> u32 {
        self.ran.get()
    }
    /// The status type and code it was last given.
    pub(crate) fn status(&self) -> (u32, u8) {
        self.status.get()
    }
    pub(crate) fn context(&self) -> *mut c_void {
        ptr::from_ref(self).cast_mut().cast()
    }
}

/// The controller of the rig, attached.
pub(crate) struct Attached<'b, 'r, A: Armed> {
    pub(crate) bench: &'b Bench<'r, A>,
    pub(crate) rig: &'b Controller,
    pub(crate) trid: abi::spdk_nvme_transport_id,
    pub(crate) ctrlr: NonNull<abi::spdk_nvme_ctrlr>,
    pub(crate) ns: *mut abi::spdk_nvme_ns,
}

impl<'b, 'r, A: Armed> Attached<'b, 'r, A> {
    pub(crate) fn new(bench: &'b Bench<'r, A>, rig: &'b Controller) -> Result<Self, Stop> {
        let trid = transport_id(bench, &rig.at)?;
        let ctrlr = connect(bench, &trid).ok_or_else(|| Stop::Environment(format!("no controller attaches at `{}`", rig.at)))?;
        // SAFETY: an attached controller.
        let ns = unsafe { bench.spdk.spdk_nvme_ctrlr_get_ns(ctrlr.as_ptr(), 1) };
        Ok(Self { bench, rig, trid, ctrlr, ns })
    }
    /// Detaches, and so ends what the rig began.
    pub(crate) fn detach(self) -> Result<(), Stop> {
        // SAFETY: attached once here, and not used again.
        same("the detach", unsafe { self.bench.spdk.spdk_nvme_detach(self.ctrlr.as_ptr()) }, 0)
    }
    /// Whether the drive is on this machine's bus, and reaches memory by itself.
    pub(crate) fn is_on_the_bus(&self) -> bool {
        self.trid.trtype == transport_type::PCIE
    }
    pub(crate) fn block(&self) -> usize {
        self.rig.block_size as usize
    }

    /// A pair with `opts`; `None` for null.
    pub(crate) fn try_queue(&self, opts: &abi::spdk_nvme_io_qpair_opts) -> Option<Queue<'_, 'b, 'r, A>> {
        // SAFETY: an attached controller, and options of the size beside them.
        let pair = unsafe { self.bench.spdk.spdk_nvme_ctrlr_alloc_io_qpair(self.ctrlr.as_ptr(), opts, size_of::<abi::spdk_nvme_io_qpair_opts>()) };
        Some(Queue {
            on: self,
            pair: NonNull::new(pair)?,
            freed: Cell::new(false),
        })
    }
    /// The options a pair has by itself.
    pub(crate) fn pair_options(&self) -> abi::spdk_nvme_io_qpair_opts {
        let mut opts = abi::spdk_nvme_io_qpair_opts::default();
        // SAFETY: an attached controller, and a place of the size beside it.
        unsafe {
            self.bench
                .spdk
                .spdk_nvme_ctrlr_get_default_io_qpair_opts(self.ctrlr.as_ptr(), &raw mut opts, size_of::<abi::spdk_nvme_io_qpair_opts>())
        };
        opts
    }
    /// A pair of `entries` with room for `requests`.
    pub(crate) fn queue(&self, entries: u32, requests: u32) -> Result<Queue<'_, 'b, 'r, A>, Stop> {
        let mut opts = self.pair_options();
        (opts.io_queue_size, opts.io_queue_requests) = (entries, requests);
        self.try_queue(&opts).ok_or_else(|| Stop::Failed(format!("no queue pair of {entries} entries")))
    }
    /// Memory a drive may be given, zeroed.
    pub(crate) fn memory(&self, len: usize) -> Result<Memory<'b, 'r, A>, Stop> {
        let at = self
            .bench
            .allocate(len, 4096, abi::SPDK_MALLOC_DMA)
            .ok_or_else(|| Stop::Environment(format!("no {len} bytes for devices")))?;
        Ok(Memory { bench: self.bench, at, len })
    }
}

/// Memory of the env layer's, freed when it goes.
pub(crate) struct Memory<'b, 'r, A: Armed> {
    bench: &'b Bench<'r, A>,
    at: NonNull<c_void>,
    len: usize,
}

impl<A: Armed> Memory<'_, '_, A> {
    pub(crate) fn at(&self, offset: usize) -> *mut c_void {
        assert!(offset <= self.len, "a case stays inside its memory");
        self.at.as_ptr().wrapping_byte_add(offset)
    }
    /// The bytes, while no command has them.
    pub(crate) fn bytes(&self) -> Vec<u8> {
        // SAFETY: allocated zeroed with this length; the cases look at it with no command out.
        unsafe { core::slice::from_raw_parts(self.at.as_ptr().cast::<u8>(), self.len) }.to_vec()
    }
    pub(crate) fn fill(&self, with: impl Fn(usize) -> u8) {
        for at in 0..self.len {
            // SAFETY: inside the allocation, which no command has.
            unsafe { self.at(at).cast::<u8>().write(with(at)) };
        }
    }
}

impl<A: Armed> Drop for Memory<'_, '_, A> {
    fn drop(&mut self) {
        self.bench.free(self.at);
    }
}

/// A queue pair, freed when it goes.
pub(crate) struct Queue<'a, 'b, 'r, A: Armed> {
    pub(crate) on: &'a Attached<'b, 'r, A>,
    pub(crate) pair: NonNull<abi::spdk_nvme_qpair>,
    freed: Cell<bool>,
}

impl<A: Armed> Queue<'_, '_, '_, A> {
    pub(crate) fn id(&self) -> u16 {
        // SAFETY: a pair that is not freed.
        unsafe { self.on.bench.spdk.spdk_nvme_qpair_get_id(self.pair.as_ptr()) }
    }
    /// How many requests the pair holds.
    pub(crate) fn held(&self) -> u32 {
        // SAFETY: a pair that is not freed.
        unsafe { self.on.bench.spdk.spdk_nvme_qpair_get_num_outstanding_reqs(self.pair.as_ptr()) }
    }
    pub(crate) fn failure(&self) -> abi::spdk_nvme_qp_failure_reason {
        // SAFETY: a pair that is not freed.
        unsafe { self.on.bench.spdk.spdk_nvme_qpair_get_failure_reason(self.pair.as_ptr()) }
    }
    pub(crate) fn reconnect(&self) -> c_int {
        // SAFETY: a pair that is not freed, used by its one thread.
        unsafe { self.on.bench.spdk.spdk_nvme_ctrlr_reconnect_io_qpair(self.pair.as_ptr()) }
    }
    /// Reads `count` blocks from `lba` into `to`, which has room for them until `io` ended.
    pub(crate) fn read(&self, lba: u64, count: u32, to: *mut c_void, io: &Io) -> c_int {
        self.read_with(lba, count, to, io, 0)
    }
    pub(crate) fn read_with(&self, lba: u64, count: u32, to: *mut c_void, io: &Io, flags: u32) -> c_int {
        // SAFETY: the pair and its controller's namespace; the cases keep the buffer and `io`
        // until the command has ended.
        unsafe { self.on.bench.spdk.spdk_nvme_ns_cmd_read(self.on.ns, self.pair.as_ptr(), to, lba, count, ended, io.context(), flags) }
    }
    /// Writes; only a case of a rig that may be written to calls it.
    pub(crate) fn write(&self, lba: u64, count: u32, from: *mut c_void, io: &Io) -> c_int {
        assert!(self.on.rig.may_write, "a case writes only where the rig lets it");
        // SAFETY: as `read_with`.
        unsafe { self.on.bench.spdk.spdk_nvme_ns_cmd_write(self.on.ns, self.pair.as_ptr(), from, lba, count, ended, io.context(), 0) }
    }
    /// Reads block 0 with options, which stay until it has ended.
    pub(crate) fn read_ext(&self, at: *mut c_void, io: &Io, opts: &mut abi::spdk_nvme_ns_cmd_ext_io_opts) -> c_int {
        // SAFETY: the caller keeps the memory, `io` and the options until the command has ended.
        unsafe { self.on.bench.spdk.spdk_nvme_ns_cmd_read_ext(self.on.ns, self.pair.as_ptr(), at, 0, 1, ended, io.context(), opts) }
    }
    /// Writes block 0 with options, which stay until it has ended.
    pub(crate) fn write_ext(&self, at: *mut c_void, io: &Io, opts: &mut abi::spdk_nvme_ns_cmd_ext_io_opts) -> c_int {
        assert!(self.on.rig.may_write, "a case writes only where the rig lets it");
        // SAFETY: the caller keeps the memory, `io` and the options until the command has ended.
        unsafe { self.on.bench.spdk.spdk_nvme_ns_cmd_write_ext(self.on.ns, self.pair.as_ptr(), at, 0, 1, ended, io.context(), opts) }
    }
    pub(crate) fn flush(&self, io: &Io) -> c_int {
        assert!(self.on.rig.may_write, "a case flushes only where the rig lets it");
        // SAFETY: as `read_with`.
        unsafe { self.on.bench.spdk.spdk_nvme_ns_cmd_flush(self.on.ns, self.pair.as_ptr(), ended, io.context()) }
    }
    /// One poll, for at most `most` ends; 0 for as many as it takes.
    pub(crate) fn poll(&self, most: u32) -> i32 {
        // SAFETY: a pair that is not freed, polled by its one thread; what its commands were given
        // is kept.
        unsafe { self.on.bench.spdk.spdk_nvme_qpair_process_completions(self.pair.as_ptr(), most) }
    }
    /// Polls until `done`, with a rest between two looks: how many ends the polls counted.
    pub(crate) fn until(&self, what: &str, done: impl Fn() -> bool) -> Result<i32, Stop> {
        let clock = self.on.bench.world().clock();
        let (until, mut count) = (clock.now() + PATIENCE, 0);
        while !done() {
            let got = self.poll(0);
            require(got >= 0, || format!("{what}: the pair answers {got}"))?;
            count += got;
            let now = clock.now();
            require(now < until, || format!("{what}: nothing within {PATIENCE:?}"))?;
            if got == 0 {
                clock.sleep_by(now + Duration::from_micros(5));
            }
        }
        Ok(count)
    }
    /// Reads and waits: the status.
    pub(crate) fn read_now(&self, lba: u64, count: u32, to: *mut c_void) -> Result<(u32, u8), Stop> {
        let io = Io::default();
        same("a read is taken", self.read(lba, count, to, &io), 0)?;
        self.until("a read", || io.ran() > 0)?;
        Ok(io.status())
    }
    /// Frees the pair: what is out ends inside.
    pub(crate) fn free(&self) {
        if !self.freed.replace(true) {
            // SAFETY: freed this once, with what its commands were given still there.
            let code = unsafe { self.on.bench.spdk.spdk_nvme_ctrlr_free_io_qpair(self.pair.as_ptr()) };
            assert_eq!(code, 0, "a free always answers 0");
        }
    }
}

impl<A: Armed> Drop for Queue<'_, '_, '_, A> {
    fn drop(&mut self) {
        self.free();
    }
}
