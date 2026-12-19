//! A kernel's twin: a Rust function that does on the CPU what the kernel does on the GPU.

use core::{fmt, mem::size_of};
use std::sync::Arc;

use cleantest_sim::{SimWorld, device::Want};
use devlib_cuda::abi::{CUdeviceptr, CUresult};

use crate::gpu::{Gpu, Memory};

/// What a twin does after one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Step {
    /// The kernel has ended.
    Done,
    /// It goes on: the next step comes after a time of its own, and other streams, the host and
    /// a network card may read what is there meanwhile.
    Again,
    /// It spins on the 64-bit word at this address until it holds this, and then goes on.
    Until(CUdeviceptr, Want),
}

type Body = dyn Fn(&mut Kernel<'_>) -> Step + Send + Sync;

/// A kernel's twin, known by the kernel's name.
///
/// The module a program loads is not run: its kernels are found by name, and a launch runs the
/// twin registered under that name. One that has none fails the test.
///
/// ```
/// use cleantest_sim_cuda::{Step, Twin};
///
/// /// `store(out, value)`: one store.
/// let store = Twin::of("store", [8, 8], |k| k.store(k.u64(0), k.u64(1)));
///
/// /// `fill(out, blocks)`: 4 KiB at a time, so a copy taken meanwhile sees some of it.
/// let fill = Twin::in_steps("fill", [8, 4], |k| {
///     k.write(k.u64(0) + u64::from(k.step()) * 4096, &[0x5a; 4096]);
///     if k.step() + 1 < k.u32(1) { Step::Again } else { Step::Done }
/// });
/// # let _ = (store, fill);
/// ```
#[derive(Clone)]
pub struct Twin {
    pub(crate) name: String,
    /// The size of each parameter, in order.
    pub(crate) parameters: Vec<usize>,
    body: Arc<Body>,
}

impl fmt::Debug for Twin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Twin").field("name", &self.name).field("parameters", &self.parameters).finish_non_exhaustive()
    }
}

impl Twin {
    /// The twin of the kernel `name`, whose parameters are of the sizes `parameters`, and whose
    /// writes all land at once, when it ends.
    #[must_use]
    pub fn of(name: &str, parameters: impl Into<Vec<usize>>, body: impl Fn(&mut Kernel<'_>) + Send + Sync + 'static) -> Self {
        Self::in_steps(name, parameters, move |k| {
            body(k);
            Step::Done
        })
    }

    /// The twin of a kernel that runs for a while: `body` is called for one step after another,
    /// each at an instant of its own, until it answers [`Step::Done`]. What a step wrote is
    /// there before the next one.
    #[must_use]
    pub fn in_steps(name: &str, parameters: impl Into<Vec<usize>>, body: impl Fn(&mut Kernel<'_>) -> Step + Send + Sync + 'static) -> Self {
        Self {
            name: name.to_owned(),
            parameters: parameters.into(),
            body: Arc::new(body),
        }
    }

    /// Gives the twin to every GPU of the world; it replaces one of the same name.
    pub fn register(self, world: &SimWorld) {
        for (_, card) in world.cards::<Gpu>() {
            world.on_card(card, |gpu, _| gpu.learn(self.clone()));
        }
    }

    /// Runs one step: what comes next, or the error the kernel ended with.
    pub(crate) fn run(&self, kernel: &mut Kernel<'_>) -> Result<Step, CUresult> {
        let next = (self.body)(kernel);
        match kernel.crashed {
            Some(code) => Err(code),
            None => Ok(next),
        }
    }
}

/// A kernel as its twin runs it: its arguments, its grid, and the memory it reaches.
///
/// An address the GPU cannot reach crashes the kernel, as it crashes the real one: the step goes
/// on reading zeros and writing nothing, and the kernel ends with `ILLEGAL_ADDRESS`.
pub struct Kernel<'a> {
    pub(crate) memory: &'a Memory,
    pub(crate) arguments: &'a [Vec<u8>],
    pub(crate) grid: [u32; 3],
    pub(crate) block: [u32; 3],
    pub(crate) step: u32,
    pub(crate) crashed: Option<CUresult>,
}

impl fmt::Debug for Kernel<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Kernel").field("grid", &self.grid).field("step", &self.step).finish_non_exhaustive()
    }
}

impl Kernel<'_> {
    /// The launch's blocks, in x, y and z.
    #[must_use]
    pub const fn grid(&self) -> [u32; 3] {
        self.grid
    }
    /// A block's threads, in x, y and z.
    #[must_use]
    pub const fn block(&self) -> [u32; 3] {
        self.block
    }
    /// Which step this is, from 0.
    #[must_use]
    pub const fn step(&self) -> u32 {
        self.step
    }
    /// The bytes of parameter `index`.
    ///
    /// # Panics
    ///
    /// When the kernel has no such parameter.
    #[must_use]
    pub fn argument(&self, index: usize) -> &[u8] {
        &self.arguments[index]
    }
    /// Parameter `index` as a 64-bit number, which an address is.
    ///
    /// # Panics
    ///
    /// When the kernel has no such parameter, or it is of another size.
    #[must_use]
    pub fn u64(&self, index: usize) -> u64 {
        u64::from_ne_bytes(self.argument(index).try_into().expect("a parameter of 8 bytes"))
    }
    /// Parameter `index` as a 32-bit number.
    ///
    /// # Panics
    ///
    /// As [`Kernel::u64`].
    #[must_use]
    pub fn u32(&self, index: usize) -> u32 {
        u32::from_ne_bytes(self.argument(index).try_into().expect("a parameter of 4 bytes"))
    }

    /// Reads the bytes at `at`.
    pub fn read(&mut self, at: CUdeviceptr, into: &mut [u8]) {
        into.fill(0);
        if !self.memory.read(at, into) {
            self.crash(CUresult::ILLEGAL_ADDRESS);
        }
    }
    /// Writes the bytes at `at`.
    pub fn write(&mut self, at: CUdeviceptr, from: &[u8]) {
        if !self.memory.write(at, from) {
            self.crash(CUresult::ILLEGAL_ADDRESS);
        }
    }
    /// Reads one 64-bit word.
    pub fn load(&mut self, at: CUdeviceptr) -> u64 {
        if let Some(value) = self.word(at, size_of::<u64>()).then(|| self.memory.load(at)).flatten() {
            return value;
        }
        self.crash(CUresult::ILLEGAL_ADDRESS);
        0
    }
    /// Writes one 64-bit word.
    pub fn store(&mut self, at: CUdeviceptr, value: u64) {
        if !self.word(at, size_of::<u64>()) || !self.memory.store(at, value) {
            self.crash(CUresult::ILLEGAL_ADDRESS);
        }
    }
    /// Orders what the kernel wrote for the host, as `membar.sys` does: what it stored before is
    /// seen before what it stores after.
    pub fn fence(&mut self) {
        self.memory.publish();
    }
    /// Crashes the kernel: it ends with `code`, and CUDA with it for the process.
    pub fn crash(&mut self, code: CUresult) {
        self.crashed.get_or_insert(code);
    }

    fn word(&mut self, at: CUdeviceptr, size: usize) -> bool {
        let aligned = at.is_multiple_of(size as u64);
        if !aligned {
            self.crash(CUresult::MISALIGNED_ADDRESS);
        }
        aligned
    }
}
