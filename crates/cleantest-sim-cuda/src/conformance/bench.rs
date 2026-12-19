//! What a case is given ([`Bench`]), and what it makes: streams, words, memory. Each is given
//! back when its value goes, whatever ended the case.

use core::{
    cell::Cell,
    ffi::{CStr, c_int, c_void},
    ptr::{self, NonNull},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};
use std::sync::Arc;

use cleantest_conformance::{Armed, Stop};
use devlib_cuda::abi::{CUcontext, CUdevice, CUdeviceptr, CUfunction, CUmodule, CUresult, CUstream};
use worldports::{Clock as _, Threads as _, World};

use super::{
    kernels::MODULE,
    rig::Rig,
    tables::{Entries, Library},
};

/// How long work that should end is waited for.
pub(crate) const PATIENCE: Duration = Duration::from_secs(5);
/// How long work that is held is watched not ending.
pub(crate) const QUIET: Duration = Duration::from_millis(2);
/// `CU_STREAM_NON_BLOCKING`: a stream that has nothing to do with the context's own.
pub(crate) const APART: u32 = 1;
/// `CU_STREAM_WAIT_VALUE_EQ`.
pub(crate) const EQUAL: u32 = 1;
/// `CU_MEMHOSTALLOC_PORTABLE | CU_MEMHOSTALLOC_DEVICEMAP`.
const EVERYWHERE: u32 = 3;
/// The words a suite's cases may take between them.
const WORDS: usize = 1024;

/// Fails the case unless `held`.
pub(crate) fn require(held: bool, why: impl FnOnce() -> String) -> Result<(), Stop> {
    if held { Ok(()) } else { Err(Stop::Failed(why())) }
}

/// Fails the case unless `call` answered `want`.
pub(crate) fn told(call: &str, got: CUresult, want: CUresult) -> Result<(), Stop> {
    require(got == want, || format!("{call} answered {got}, not {want}"))
}

/// Makes each call and checks its answer: `calls!(gpu; cuStreamQuery(s) => NOT_READY;)`.
macro_rules! calls {
    ($gpu:expr; $($entry:ident($($arg:expr),* $(,)?) => $want:ident;)+) => {$(
        // SAFETY: the library is bound, and each argument is one its C function takes: a live
        // handle of the case's, a place of its own for the answer, or a value the driver
        // documents a refusal for. What queued work reads and writes lives until the case has
        // seen it end, or is the bench's.
        let got = unsafe { $gpu.$entry($($arg),*) };
        $crate::conformance::bench::told(
            stringify!($entry($($arg),*)),
            got,
            devlib_cuda::abi::CUresult::$want,
        )?;
    )+};
}
pub(crate) use calls;

/// What every case is given: the card, its primary context current on this thread, and the
/// kernels.
pub(crate) struct Bench<'r, A: Armed> {
    pub(crate) armed: &'r A,
    pub(crate) gpu: Library<A::World>,
    pub(crate) device: CUdevice,
    pub(crate) context: CUcontext,
    pub(crate) name: String,
    module: CUmodule,
    store: CUfunction,
    halves: CUfunction,
    words: NonNull<AtomicU64>,
    taken: Cell<usize>,
}

impl<'r, A: Armed> Bench<'r, A> {
    pub(crate) fn bind(armed: &A) -> Result<Library<A::World>, Stop> {
        Entries::resolve(armed.world()).map_err(|e| Stop::Environment(format!("libcuda does not bind: {e}")))
    }

    /// Starts the library, checks that the card is the one declared, and loads the kernels.
    pub(crate) fn open(armed: &'r A, rig: &Rig) -> Result<Self, Stop> {
        let gpu = Self::bind(armed)?;
        let mut device = CUdevice(-1);
        let mut name = [0; 96];
        calls!(gpu;
            cuInit(0) => SUCCESS;
            cuDeviceGet(&raw mut device, rig.device) => SUCCESS;
            cuDeviceGetName(name.as_mut_ptr(), 96, device) => SUCCESS;
        );
        let name: String = name.iter().map(|c| char::from(c.cast_unsigned())).take_while(|c| *c != '\0').collect();
        if name != rig.name {
            return Err(Stop::Environment(format!("device {} is `{name}`, not `{}`", rig.device, rig.name)));
        }
        let mut context: CUcontext = ptr::null_mut();
        let mut module: CUmodule = ptr::null_mut();
        let mut words: *mut c_void = ptr::null_mut();
        calls!(gpu;
            cuDevicePrimaryCtxRetain(&raw mut context, device) => SUCCESS;
            cuCtxSetCurrent(context) => SUCCESS;
            cuModuleLoadData(&raw mut module, MODULE.as_ptr().cast()) => SUCCESS;
            cuMemHostAlloc(&raw mut words, WORDS * 8, EVERYWHERE) => SUCCESS;
        );
        let function = |name: &CStr| -> Result<CUfunction, Stop> {
            let mut function: CUfunction = ptr::null_mut();
            calls!(gpu; cuModuleGetFunction(&raw mut function, module, name.as_ptr()) => SUCCESS;);
            Ok(function)
        };
        Ok(Self {
            armed,
            device,
            context,
            name,
            module,
            store: function(c"store")?,
            halves: function(c"halves")?,
            words: NonNull::new(words.cast()).ok_or_else(|| Stop::Failed("host memory at no address".into()))?,
            taken: Cell::new(0),
            gpu,
        })
    }

    /// Gives all of it back, once its streams have ended.
    pub(crate) fn close(self) -> Result<(), Stop> {
        calls!(self.gpu;
            cuCtxSynchronize() => SUCCESS;
            cuMemFreeHost(self.words.as_ptr().cast()) => SUCCESS;
            cuModuleUnload(self.module) => SUCCESS;
            cuDevicePrimaryCtxRelease_v2(self.device) => SUCCESS;
        );
        Ok(())
    }

    pub(crate) fn world(&self) -> &A::World {
        self.armed.world()
    }

    /// A word of host memory the card reaches, zero, and the case's alone.
    pub(crate) fn word(&self) -> Word<'_> {
        let n = self.taken.replace(self.taken.get() + 1);
        assert!(n < WORDS, "the suite's cases take at most {WORDS} words");
        // SAFETY: inside the allocation, as just checked.
        let at = unsafe { self.words.add(n) };
        // SAFETY: the word lives as long as the bench, and the card and the host both reach it by
        // whole words only.
        let word = unsafe { at.as_ref() };
        word.store(0, Ordering::SeqCst);
        Word {
            word,
            address: at.as_ptr().addr() as u64,
        }
    }

    pub(crate) fn stream(&self, flags: u32) -> Result<Stream<'_, A::World>, Stop> {
        let mut stream: CUstream = ptr::null_mut();
        calls!(self.gpu; cuStreamCreate(&raw mut stream, flags) => SUCCESS;);
        Ok(Stream { gpu: &self.gpu, stream })
    }

    pub(crate) fn vram(&self, bytes: usize) -> Result<Vram<'_, A::World>, Stop> {
        let mut at: CUdeviceptr = 0;
        calls!(self.gpu; cuMemAlloc_v2(&raw mut at, bytes) => SUCCESS;);
        Ok(Vram { gpu: &self.gpu, at })
    }

    pub(crate) fn pinned(&self, words: usize) -> Result<Pinned<'_, A::World>, Stop> {
        let mut at: *mut c_void = ptr::null_mut();
        calls!(self.gpu; cuMemHostAlloc(&raw mut at, words * 8, EVERYWHERE) => SUCCESS;);
        let at = NonNull::new(at.cast()).ok_or_else(|| Stop::Failed("host memory at no address".into()))?;
        Ok(Pinned { gpu: &self.gpu, at, words })
    }

    /// Queues one store on `stream`, by a kernel.
    pub(crate) fn store(&self, stream: CUstream, at: CUdeviceptr, value: u64) -> Result<(), Stop> {
        self.launch(self.store, stream, &mut [at, value])
    }
    /// Queues the kernel that writes a half, says so, and waits at the gate.
    pub(crate) fn halves(&self, stream: CUstream, at: CUdeviceptr, words: u64, value: u64, [said, gate]: [u64; 2]) -> Result<(), Stop> {
        self.launch(self.halves, stream, &mut [at, words, value, said, gate])
    }
    pub(crate) const fn module(&self) -> CUmodule {
        self.module
    }
    pub(crate) const fn store_kernel(&self) -> CUfunction {
        self.store
    }
    fn launch(&self, function: CUfunction, stream: CUstream, arguments: &mut [u64]) -> Result<(), Stop> {
        let mut at: Vec<*mut c_void> = arguments.iter_mut().map(|a| ptr::from_mut(a).cast()).collect();
        calls!(self.gpu; cuLaunchKernel(function, 1, 1, 1, 1, 1, 1, 0, stream, at.as_mut_ptr(), ptr::null_mut()) => SUCCESS;);
        Ok(())
    }

    /// Holds `stream` at a word until the answer is let go.
    pub(crate) fn hold(&self, stream: CUstream) -> Result<Hold<'_>, Stop> {
        let gate = self.word();
        calls!(self.gpu; cuStreamWaitValue64_v2(stream, gate.address, 1, EQUAL) => SUCCESS;);
        Ok(Hold { gate })
    }

    /// Waits for `word` to hold `value`.
    pub(crate) fn comes(&self, word: &Word<'_>, value: u64, what: &str) -> Result<(), Stop> {
        let until = self.world().clock().now() + PATIENCE;
        let seen = self.world().spin_poll_by(until, || (word.read() == value).then_some(()));
        require(seen.is_some(), || format!("{what}: the word holds {}, not {value}, after {PATIENCE:?}", word.read()))
    }

    /// Watches `word` stay as it is for a while.
    pub(crate) fn stays(&self, word: &Word<'_>, value: u64, what: &str) -> Result<(), Stop> {
        let clock = self.world().clock();
        clock.sleep_by(clock.now() + QUIET);
        require(word.read() == value, || format!("{what}: the word holds {}, not {value}", word.read()))
    }

    /// Runs `calls` while another thread lets `hold` go after `after`; whether it had when they
    /// returned. `calls` is handed the same question.
    pub(crate) fn let_go_after(&self, hold: Hold<'_>, after: Duration, calls: impl FnOnce(&dyn Fn() -> bool) -> Result<(), Stop>) -> Result<bool, Stop> {
        let w = self.world();
        let opened = Arc::new(AtomicBool::new(false));
        let (theirs, tell) = (w.clone(), Arc::clone(&opened));
        let gate = Gate(NonNull::from(hold.gate.word));
        let due = w.clock().now() + after;
        let opener = move || {
            theirs.clock().sleep_by(due);
            tell.store(true, Ordering::SeqCst);
            gate.open();
        };
        let mut opener = w.threads().spawn("gate-opener", opener).map_err(|e| Stop::Environment(format!("no thread: {e}")))?;
        let answer = calls(&|| opened.load(Ordering::SeqCst));
        let before = opened.load(Ordering::SeqCst);
        // The word is the bench's, so the thread ends before the bench can go.
        while w
            .threads()
            .join_by(&mut opener, w.clock().now() + PATIENCE)
            .map_err(|e| Stop::Environment(format!("no join: {e}")))?
            .is_none()
        {}
        answer.map(|()| before)
    }
}

/// The gate a thread opens.
struct Gate(NonNull<AtomicU64>);

// SAFETY: the word is atomic, and whoever sends it joins the thread while the word lives.
unsafe impl Send for Gate {}

impl Gate {
    fn open(&self) {
        // SAFETY: as the `Send` above.
        unsafe { self.0.as_ref() }.store(1, Ordering::SeqCst);
    }
}

/// A word the host and the card share.
pub(crate) struct Word<'b> {
    word: &'b AtomicU64,
    pub(crate) address: CUdeviceptr,
}

impl Word<'_> {
    pub(crate) fn read(&self) -> u64 {
        self.word.load(Ordering::Acquire)
    }
    pub(crate) fn write(&self, value: u64) {
        self.word.store(value, Ordering::Release);
    }
}

/// A stream held at a word: it goes on when this goes.
pub(crate) struct Hold<'b> {
    gate: Word<'b>,
}

impl<'b> Hold<'b> {
    /// What holds a kernel at `gate`.
    pub(crate) const fn at(gate: Word<'b>) -> Self {
        Self { gate }
    }
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.gate.write(1);
    }
}

// Each of these gives its object back and drops the answer: a case that failed has said why, and
// after a crashed kernel every one is refused.

pub(crate) struct Stream<'b, W: World> {
    gpu: &'b Library<W>,
    pub(crate) stream: CUstream,
}

impl<W: World> Drop for Stream<'_, W> {
    fn drop(&mut self) {
        // SAFETY: the case's stream, destroyed once. What it still has queued goes on.
        let _ = unsafe { self.gpu.cuStreamDestroy_v2(self.stream) };
    }
}

/// Memory of the card's.
pub(crate) struct Vram<'b, W: World> {
    gpu: &'b Library<W>,
    pub(crate) at: CUdeviceptr,
}

impl<W: World> Drop for Vram<'_, W> {
    fn drop(&mut self) {
        // SAFETY: the case's allocation, freed once; the free waits for work that uses it.
        let _ = unsafe { self.gpu.cuMemFree_v2(self.at) };
    }
}

/// Host memory the card reaches, in words.
pub(crate) struct Pinned<'b, W: World> {
    gpu: &'b Library<W>,
    at: NonNull<AtomicU64>,
    words: usize,
}

impl<W: World> Pinned<'_, W> {
    pub(crate) fn address(&self) -> CUdeviceptr {
        self.at.as_ptr().addr() as u64
    }
    pub(crate) const fn data(&self) -> *mut c_void {
        self.at.as_ptr().cast()
    }
    pub(crate) fn words(&self) -> &[AtomicU64] {
        // SAFETY: that many words, live as long as this, and reached by whole words only.
        unsafe { core::slice::from_raw_parts(self.at.as_ptr(), self.words) }
    }
    pub(crate) fn fill(&self, value: u64) {
        self.words().iter().for_each(|w| w.store(value, Ordering::SeqCst));
    }
    /// Whether each of these words holds `value`.
    pub(crate) fn holds(&self, words: core::ops::Range<usize>, value: u64) -> bool {
        self.words()[words].iter().all(|w| w.load(Ordering::SeqCst) == value)
    }
}

impl<W: World> Drop for Pinned<'_, W> {
    fn drop(&mut self) {
        // SAFETY: the case's allocation, freed once; the free waits for work that uses it.
        let _ = unsafe { self.gpu.cuMemFreeHost(self.at.as_ptr().cast()) };
    }
}

/// The descriptor's number as the C functions that take one through a pointer want it.
pub(crate) fn by_number(fd: c_int) -> *mut c_void {
    ptr::without_provenance_mut(usize::try_from(fd).unwrap_or(usize::MAX))
}
