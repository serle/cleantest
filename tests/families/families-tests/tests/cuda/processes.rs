//! Two processes on one GPU: what each has is its own, and memory passed between them lives until
//! neither holds it. The bodies run on seeds, and with real processes under `test_hw`.

#[cfg(feature = "test_hw")]
mod real;

use core::{
    ffi::c_void,
    sync::atomic::{AtomicU32, Ordering},
};
use std::path::Path;

use cleantest_contract::{ChildOutcome, SimWorld, verb};
use devlib::Version;
use devlib_cuda::{
    Bound, Context, Location, Shareable, VmmAllocation, VmmSpec,
    abi::{CUdeviceptr, CUresult},
};
use worldports::{OpaqueFd, ShareFds, Signal, UnixSeqpacketListenerOf, World, prelude::*};

use super::{WORLD, world_from};
use crate::{
    cuda_vulkan::bench::cuda,
    support::{LONG, Words, among_processes, has_ended, live_on},
};

#[devlib::table(library = devlib_cuda::Cuda, requires("gpu:processes" = Version::number(11070)))]
struct Gpu {
    cuInit: _,
    cuDeviceGet: _,
    cuDeviceGetUuid_v2: _,
    cuDevicePrimaryCtxRetain: _,
    cuDevicePrimaryCtxRelease_v2: _,
    cuCtxPushCurrent_v2: _,
    cuCtxPopCurrent_v2: _,
    cuMemGetAllocationGranularity: _,
    cuMemAddressReserve: _,
    cuMemAddressFree: _,
    cuMemCreate: _,
    cuMemRelease: _,
    cuMemMap: _,
    cuMemUnmap: _,
    cuMemSetAccess: _,
    cuMemExportToShareableHandle: _,
    cuMemImportFromShareableHandle: _,
    cuMemHostRegister_v2: _,
    cuMemHostUnregister: _,
    cuMemAlloc_v2: _,
    cuMemFree_v2: _,
    cuMemGetInfo_v2: _,
    cuMemcpyHtoD_v2: _,
    cuMemcpyDtoH_v2: _,
}

const PIECE: usize = 2 << 20;
const FIRST: [u64; 4] = [4800, 4801, 4802, 4803];
const SECOND: [u64; 4] = [4810, 4811, 4812, 4813];
const BYTES: usize = size_of_val(&FIRST);

struct Card<W: World> {
    gpu: Bound<W, &'static Gpu>,
    context: Context<W>,
}

impl<W: World> Card<W> {
    fn open(w: &W) -> Self {
        let gpu = Gpu::resolve(w).expect("libcuda");
        let context = Context::primary(&gpu, 0).expect("a CUDA device");
        Self { gpu, context }
    }
    /// The context is current for this and what follows.
    fn write(&self, at: CUdeviceptr, words: [u64; 4]) {
        cuda!(self.gpu; cuMemcpyHtoD_v2(at, words.as_ptr().cast(), BYTES););
    }
    fn read(&self, at: CUdeviceptr) -> [u64; 4] {
        let mut words = [0; 4];
        cuda!(self.gpu; cuMemcpyDtoH_v2(words.as_mut_ptr().cast(), at, BYTES););
        words
    }
    fn free(&self) -> usize {
        let (mut free, mut total) = (0, 0);
        cuda!(self.gpu; cuMemGetInfo_v2(&raw mut free, &raw mut total););
        free
    }
    fn alloc(&self, len: usize) -> (CUresult, CUdeviceptr) {
        let mut at = 0;
        // SAFETY: the context is current, and the place for the address is a local.
        (unsafe { self.gpu.cuMemAlloc_v2(&raw mut at, len) }, at)
    }
}

/// Writes a piece of the card's memory, sends it to whoever listens at `path`, and frees it after
/// `then`.
fn lend<W: ShareFds>(w: &W, path: &Path, then: impl FnOnce()) {
    let card = Card::open(w);
    let _current = card.context.current().expect("current");
    let spec = VmmSpec {
        size: PIECE,
        location: Location::Device,
        exportable: true,
        rdma: false,
    };
    let memory = VmmAllocation::new(&card.gpu, &card.context, spec).expect("an allocation");
    card.write(memory.ptr(), FIRST);
    let fd = memory.export_opaque_fd(&card.gpu).expect("exported");
    let peer = w.net().unix_seqpacket_connect(path, &[]).expect("dialled").expect("the listener has room");
    let sent = w.net().send_fds_by(&peer, &[fd.descriptor()], &memory.ptr().to_ne_bytes(), w.clock().now() + LONG);
    assert!(sent.expect("sent").is_some());
    then();
}

/// Opens what another process lends, and uses it on when that one has ended, which `ends` sees to.
/// The addresses the two have it at, the lender's first; `None` when the lender died before it lent.
fn borrow<W: ShareFds>(w: &W, listener: &UnixSeqpacketListenerOf<W>, ends: impl FnOnce()) -> Option<[CUdeviceptr; 2]> {
    let by = || w.clock().now() + LONG;
    let (peer, _) = w.net().unix_seqpacket_accept_by(listener, by()).expect("listening")?;
    let mut told = [0; 8];
    // An end, or a reset, is a lender that died.
    let (_, mut fds) = w.net().recv_fds_by(&peer, &mut told, 1, by()).ok()??;
    let fd = w.os().dup_cloexec_from(&fds.pop()?, 0).expect("a descriptor");
    let fd = w.os().adopt_fd(fd).expect("one of its own");
    // SAFETY: the lender's export of one piece.
    let fd = unsafe { OpaqueFd::new(fd).label::<Shareable>() };
    let card = Card::open(w);
    let _current = card.context.current().expect("current");
    // SAFETY: as above.
    let memory = unsafe { VmmAllocation::import_opaque_fd(&card.gpu, &card.context, &fd, PIECE) }.expect("imported");
    drop(fd);
    assert_eq!(card.read(memory.ptr()), FIRST);
    ends();
    assert_eq!(card.read(memory.ptr()), FIRST, "the memory went with its maker");
    card.write(memory.ptr(), SECOND);
    assert_eq!(card.read(memory.ptr()), SECOND);
    let held = card.free();
    let at = memory.ptr();
    drop(memory);
    let back = card.free() - held;
    assert!(back >= PIECE, "{back} bytes came back with the last handle");
    Some([CUdeviceptr::from_ne_bytes(told), at])
}

const PATH: &str = "/lent.sock";

/// Lends, and stays.
#[verb]
fn lends(w: SimWorld) {
    lend(&w, Path::new(PATH), || live_on(&w));
}

/// Lends, frees what it lent and ends.
#[verb]
fn lets_go(w: SimWorld) {
    lend(&w, Path::new(PATH), || ());
}

static BORROWED: AtomicU32 = AtomicU32::new(0);

fn a_lender_is_killed(w: SimWorld) {
    let listener = w.net().unix_seqpacket_listen(Path::new(PATH), 1, &[]).expect("listening");
    let child = w.child("lends").kill_anywhere().spawn(lends);
    let kill = || {
        child.kill();
        assert_eq!(child.wait(), ChildOutcome::Signalled(Signal::KILL));
    };
    let at = borrow(&w, &listener, kill);
    assert!(at.is_none_or(|[theirs, ours]| theirs != ours), "one handle for both: {at:?}");
    BORROWED.fetch_add(u32::from(at.is_some()), Ordering::Relaxed);
    kill();
}

#[test]
fn lent_memory_lives_until_the_last_handle_goes() {
    let seeds = among_processes(500, || world_from(WORLD, "cuda-lent"), a_lender_is_killed);
    assert!(u64::from(BORROWED.load(Ordering::Relaxed)) > seeds / 10, "few seeds lend anything");
}

fn a_lender_lets_go(w: SimWorld) {
    let listener = w.net().unix_seqpacket_listen(Path::new(PATH), 1, &[]).expect("listening");
    let child = w.child("lets go").spawn(lets_go);
    let at = borrow(&w, &listener, || assert!(matches!(child.wait(), ChildOutcome::Exited(_))));
    assert!(at.is_some(), "nothing was lent");
}

#[test]
fn memory_its_maker_freed_is_the_borrower_s_still() {
    among_processes(500, || world_from(WORLD, "cuda-let-go"), a_lender_lets_go);
}

/// Puts quotes in the shared words.
fn quote<W: World>(words: &Words<W>) {
    for (n, quote) in (1..).zip(FIRST) {
        words.store(n, quote);
    }
    words.store(0, 1);
}

#[verb]
fn quotes(w: SimWorld) {
    quote(&Words::open(&w));
}

/// Registers words with the GPU, which then reads what another process wrote there.
fn registered<W: World>(w: &W, words: &Words<W>, writes: impl FnOnce()) {
    let card = Card::open(w);
    let _current = card.context.current().expect("current");
    let start = words.start().as_ptr().cast::<c_void>();
    cuda!(card.gpu; cuMemHostRegister_v2(start, Words::<W>::BYTES, 0););
    writes();
    words.filled(0, || false).expect("the other writes");
    let (code, at) = card.alloc(BYTES);
    assert_eq!(code, CUresult::SUCCESS);
    cuda!(card.gpu; cuMemcpyHtoD_v2(at, start.wrapping_byte_add(8), BYTES););
    assert_eq!(card.read(at), FIRST);
    cuda!(card.gpu;
        cuMemFree_v2(at);
        cuMemHostUnregister(start);
    );
}

#[test]
fn the_gpu_reads_registered_memory_that_another_process_wrote() {
    among_processes(
        500,
        || world_from(WORLD, "cuda-registered"),
        |w| {
            let mut child = None;
            registered(&w, &Words::create(&w), || child = Some(w.child("quotes").spawn(quotes)));
            assert!(matches!(child.map(|c| c.wait()), Some(ChildOutcome::Exited(_))));
        },
    );
}

/// Takes half of what is free and stays.
#[verb]
fn takes_half(w: SimWorld) {
    let card = Card::open(&w);
    let _current = card.context.current().expect("current");
    let half = card.free() / 2;
    assert_eq!(card.alloc(half).0, CUresult::SUCCESS);
    Words::open(&w).store(0, half as u64);
    live_on(&w)
}

fn the_other_gives_its_half_back(w: SimWorld) {
    let words = Words::create(&w);
    let card = Card::open(&w);
    let _current = card.context.current().expect("current");
    let before = card.free();
    let child = w.child("takes half").kill_anywhere().spawn(takes_half);
    if let Some(half) = words.filled(0, || has_ended(&child))
        && !has_ended(&child)
    {
        let left = card.free();
        let (code, at) = card.alloc(before);
        // It may die between any two of these.
        assert!(has_ended(&child) || left == before - usize::try_from(half).expect("a length") && code == CUresult::OUT_OF_MEMORY);
        if code == CUresult::SUCCESS {
            cuda!(card.gpu; cuMemFree_v2(at););
        }
    }
    child.kill();
    assert_eq!(child.wait(), ChildOutcome::Signalled(Signal::KILL));
    assert_eq!(card.free(), before);
}

#[test]
fn a_killed_process_gives_the_gpu_its_memory_back() {
    among_processes(500, || world_from(WORLD, "cuda-killed"), the_other_gives_its_half_back);
}
