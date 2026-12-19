//! Memory of each kind: what is copied is there, what is mapped twice is one, and what is
//! registered is the host's own.

use core::{
    ffi::{c_int, c_void},
    ptr,
    sync::atomic::Ordering,
};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

use cleantest_conformance::{Armed, Stop};
use devlib_cuda::abi::{
    CUdeviceptr, CUflushGPUDirectRDMAWritesScope, CUflushGPUDirectRDMAWritesTarget, CUmemAccess_flags, CUmemAccessDesc, CUmemAllocationGranularity_flags, CUmemAllocationHandleType,
    CUmemAllocationProp, CUmemAllocationType, CUmemGenericAllocationHandle, CUmemLocation, CUmemLocationType, CUmemRangeHandleType, CUpointer_attribute,
};
use worldports::World;

use super::refusals::Page;
use crate::conformance::{
    bench::{APART, Bench, by_number, calls, require},
    tables::Library,
};

/// What a piece of memory made by `cuMemCreate` is a multiple of.
pub(super) const GRANULARITY: usize = 2 << 20;

/// Memory of the card's that may be shared as `handles` says.
pub(super) fn kind<A: Armed>(bench: &Bench<'_, A>, handles: CUmemAllocationHandleType) -> CUmemAllocationProp {
    CUmemAllocationProp {
        r#type: CUmemAllocationType::PINNED,
        requestedHandleTypes: handles,
        location: here(bench),
        ..CUmemAllocationProp::default()
    }
}

const fn here<A: Armed>(bench: &Bench<'_, A>) -> CUmemLocation {
    CUmemLocation {
        r#type: CUmemLocationType::DEVICE,
        id: bench.device.0,
    }
}

/// One piece of memory, mapped whole at an address range of its own.
pub(super) struct Piece<'b, W: World> {
    gpu: &'b Library<W>,
    pub(super) handle: CUmemGenericAllocationHandle,
    pub(super) at: CUdeviceptr,
}

impl<'b, W: World> Piece<'b, W> {
    pub(super) fn made<A: Armed<World = W>>(bench: &'b Bench<'_, A>, kind: &CUmemAllocationProp) -> Result<Self, Stop> {
        let mut handle = 0;
        calls!(bench.gpu; cuMemCreate(&raw mut handle, GRANULARITY, ptr::from_ref(kind), 0) => SUCCESS;);
        Self::mapped(bench, handle)
    }

    /// Opens the allocation behind `fd`.
    pub(super) fn opened<A: Armed<World = W>>(bench: &'b Bench<'_, A>, fd: c_int) -> Result<Self, Stop> {
        let mut handle = 0;
        calls!(bench.gpu; cuMemImportFromShareableHandle(&raw mut handle, by_number(fd), CUmemAllocationHandleType::POSIX_FILE_DESCRIPTOR) => SUCCESS;);
        Self::mapped(bench, handle)
    }

    fn mapped<A: Armed<World = W>>(bench: &'b Bench<'_, A>, handle: CUmemGenericAllocationHandle) -> Result<Self, Stop> {
        let mut at = 0;
        let all = CUmemAccessDesc {
            location: here(bench),
            flags: CUmemAccess_flags::READWRITE,
        };
        calls!(bench.gpu;
            cuMemAddressReserve(&raw mut at, GRANULARITY, 0, 0, 0) => SUCCESS;
            cuMemMap(at, GRANULARITY, 0, handle, 0) => SUCCESS;
            cuMemSetAccess(at, GRANULARITY, &raw const all, 1) => SUCCESS;
        );
        Ok(Self { gpu: &bench.gpu, handle, at })
    }

    /// A descriptor that another process can open it by.
    pub(super) fn descriptor(&self) -> Result<OwnedFd, Stop> {
        let mut fd: c_int = -1;
        calls!(self.gpu; cuMemExportToShareableHandle((&raw mut fd).cast(), self.handle, CUmemAllocationHandleType::POSIX_FILE_DESCRIPTOR, 0) => SUCCESS;);
        require(fd >= 0, || format!("an export made descriptor {fd}"))?;
        // SAFETY: the library just made it for the caller, who closes it.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }
}

impl<W: World> Drop for Piece<'_, W> {
    fn drop(&mut self) {
        // SAFETY: the case's mapping, and no work that uses it is left.
        let _ = unsafe { self.gpu.cuMemUnmap(self.at, GRANULARITY) };
        // SAFETY: the range the mapping was in, whole.
        let _ = unsafe { self.gpu.cuMemAddressFree(self.at, GRANULARITY) };
        // SAFETY: the case's handle, let go once.
        let _ = unsafe { self.gpu.cuMemRelease(self.handle) };
    }
}

/// The word at `at`, read by a copy that has ended when this returns.
pub(super) fn read_word<A: Armed>(bench: &Bench<'_, A>, at: CUdeviceptr) -> Result<u64, Stop> {
    let mut word = 0_u64;
    calls!(bench.gpu; cuMemcpyDtoH_v2((&raw mut word).cast(), at, 8) => SUCCESS;);
    Ok(word)
}

/// Every way of copying carries every byte, and no byte beside them.
pub(super) fn copies<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const WORDS: usize = 512;
    const BYTES: usize = WORDS * 8;
    let (a, b) = (bench.vram(BYTES)?, bench.vram(BYTES)?);
    let (from, to) = (bench.pinned(WORDS)?, bench.pinned(WORDS)?);
    let plain: Vec<u64> = (0..WORDS as u64).map(|n| n * 3 + 1).collect();
    let mut back = vec![0_u64; WORDS];
    let stream = bench.stream(APART)?;
    let s = stream.stream;
    from.fill(0x5eed);
    calls!(bench.gpu;
        // Ordinary memory, to the card, across it, and back.
        cuMemcpyHtoD_v2(a.at, plain.as_ptr().cast(), BYTES) => SUCCESS;
        cuMemcpyDtoD_v2(b.at, a.at, BYTES) => SUCCESS;
        cuMemcpyDtoH_v2(back.as_mut_ptr().cast(), b.at, BYTES) => SUCCESS;
    );
    require(back == plain, || "a copy there and back changed it".into())?;
    back.fill(0);
    calls!(bench.gpu;
        // The middle half from pinned memory, on a stream, and the rest as it was.
        cuMemcpyHtoDAsync_v2(b.at + BYTES as u64 / 4, from.data(), BYTES / 2, s) => SUCCESS;
        cuMemcpyDtoHAsync_v2(to.data(), b.at, BYTES, s) => SUCCESS;
        cuMemcpyDtoHAsync_v2(back.as_mut_ptr().cast(), b.at, BYTES, s) => SUCCESS;
        cuStreamSynchronize(s) => SUCCESS;
    );
    let (quarter, rest) = (WORDS / 4, WORDS * 3 / 4);
    let same = |n: usize| to.words()[n].load(Ordering::SeqCst) == plain[n];
    require(to.holds(quarter..rest, 0x5eed) && (0..quarter).chain(rest..WORDS).all(same), || "a copy of the middle half".into())?;
    require(back[0] == plain[0] && back[quarter] == 0x5eed, || "a queued copy to ordinary memory".into())?;
    calls!(bench.gpu;
        cuMemcpyAsync(to.address(), a.at, BYTES, s) => SUCCESS;
        cuMemsetD8Async(a.at + 8, 0xff, 8, s) => SUCCESS;
        cuStreamSynchronize(s) => SUCCESS;
    );
    require((0..WORDS).all(same), || "a copy by addresses alone".into())?;
    let words = [read_word(bench, a.at)?, read_word(bench, a.at + 8)?, read_word(bench, a.at + 16)?];
    require(words == [plain[0], u64::MAX, plain[2]], || format!("eight bytes filled: {words:x?}"))
}

/// Memory the host registered is at the same address on the card, once, until it is let go.
pub(super) fn host_register<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let page = Page::boxed();
    let its = page.address();
    let (mut at, mut flags) = (0, 9);
    let stream = bench.stream(APART)?;
    calls!(bench.gpu;
        cuMemHostRegister_v2(its, 8192, 3) => SUCCESS;
        cuMemHostRegister_v2(its, 8192, 3) => HOST_MEMORY_ALREADY_REGISTERED;
        cuMemHostRegister_v2(its, 4096, 3) => HOST_MEMORY_ALREADY_REGISTERED;
        cuMemHostGetDevicePointer_v2(&raw mut at, its, 0) => SUCCESS;
    );
    let stored = bench.store(stream.stream, at + 16, 0x5eed);
    let pinned = bench.pinned(1)?;
    // Whatever was found, the page is not freed while the card has it.
    calls!(bench.gpu;
        cuMemHostGetFlags(&raw mut flags, pinned.data()) => SUCCESS;
        cuStreamSynchronize(stream.stream) => SUCCESS;
        cuMemHostUnregister(its) => SUCCESS;
        cuMemHostUnregister(its) => HOST_MEMORY_NOT_REGISTERED;
    );
    stored?;
    require(at == its.addr() as u64, || format!("{its:p} is {at:#x} on the card"))?;
    require(flags == 3, || format!("memory allocated with flags 3 has {flags}"))?;
    let word = page.word(2).load(Ordering::SeqCst);
    require(word == 0x5eed, || format!("a kernel's store to it left {word:#x}"))
}

/// What the library says of an address inside an allocation.
pub(super) fn pointer_facts<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (vram, pinned) = (bench.vram(64)?, bench.pinned(8)?);
    let (mut card, mut host, mut start, mut size) = (0_u32, 0_u32, 0_u64, 0_usize);
    calls!(bench.gpu;
        cuPointerGetAttribute((&raw mut card).cast(), CUpointer_attribute::MEMORY_TYPE, vram.at + 8) => SUCCESS;
        cuPointerGetAttribute((&raw mut host).cast(), CUpointer_attribute::MEMORY_TYPE, pinned.address()) => SUCCESS;
        cuPointerGetAttribute((&raw mut start).cast(), CUpointer_attribute::RANGE_START_ADDR, vram.at + 8) => SUCCESS;
        cuPointerGetAttribute((&raw mut size).cast(), CUpointer_attribute::RANGE_SIZE, vram.at + 8) => SUCCESS;
    );
    require((card, host) == (2, 1), || format!("the card's memory is of type {card}, the host's {host}"))?;
    require((start, size) == (vram.at, 64), || format!("64 bytes at {:#x} are {size} at {start:#x}", vram.at))
}

/// Two pieces side by side in one range are one run of memory, and each comes out by itself.
pub(super) fn by_the_piece<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let shared = kind(bench, CUmemAllocationHandleType::POSIX_FILE_DESCRIPTOR);
    let (mut least, mut range, mut pieces) = (0, 0, [0; 2]);
    let all = CUmemAccessDesc {
        location: here(bench),
        flags: CUmemAccess_flags::READWRITE,
    };
    let len = GRANULARITY as u64;
    calls!(bench.gpu;
        cuMemGetAllocationGranularity(&raw mut least, &raw const shared, CUmemAllocationGranularity_flags::MINIMUM) => SUCCESS;
        cuMemAddressReserve(&raw mut range, 2 * GRANULARITY, 0, 0, 0) => SUCCESS;
        cuMemCreate(&raw mut pieces[0], GRANULARITY, &raw const shared, 0) => SUCCESS;
        cuMemCreate(&raw mut pieces[1], GRANULARITY, &raw const shared, 0) => SUCCESS;
        cuMemMap(range, GRANULARITY, 0, pieces[0], 0) => SUCCESS;
        cuMemMap(range + len, GRANULARITY, 0, pieces[1], 0) => SUCCESS;
        cuMemSetAccess(range, 2 * GRANULARITY, &raw const all, 1) => SUCCESS;
    );
    require(least == GRANULARITY, || format!("a piece is a multiple of {least}"))?;
    let stream = bench.stream(APART)?;
    let (mut handle, mut props) = (0, CUmemAllocationProp::default());
    let across = [7_u64, 9];
    bench.store(stream.stream, range + 2 * len - 8, 5)?;
    calls!(bench.gpu;
        cuStreamSynchronize(stream.stream) => SUCCESS;
        cuMemcpyHtoD_v2(range + len - 8, across.as_ptr().cast(), 16) => SUCCESS;
        cuMemRetainAllocationHandle(&raw mut handle, ptr::without_provenance_mut::<c_void>(usize::try_from(range + len).unwrap_or(0))) => SUCCESS;
        cuMemGetAllocationPropertiesFromHandle(&raw mut props, handle) => SUCCESS;
        cuMemRelease(handle) => SUCCESS;
    );
    let seen = [read_word(bench, range + len - 8)?, read_word(bench, range + len)?, read_word(bench, range + 2 * len - 8)?];
    require(seen == [7, 9, 5], || format!("across two pieces: {seen:?}"))?;
    require(props.r#type == CUmemAllocationType::PINNED && props.location.id == bench.device.0, || {
        format!("a piece is {:?} memory of {:?}", props.r#type, props.location.id)
    })?;
    calls!(bench.gpu;
        cuMemUnmap(range, GRANULARITY) => SUCCESS;
        cuMemUnmap(range, GRANULARITY) => SUCCESS;
        cuMemAddressFree(range, 2 * GRANULARITY) => INVALID_VALUE;
        cuMemUnmap(range + len, GRANULARITY) => SUCCESS;
        cuMemAddressFree(range, 2 * GRANULARITY) => SUCCESS;
        cuMemRelease(pieces[0]) => SUCCESS;
        cuMemRelease(pieces[1]) => SUCCESS;
    );
    Ok(())
}

/// What a descriptor opens is the same memory at another address, and outlives the first.
pub(super) fn opened_twice<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let shared = kind(bench, CUmemAllocationHandleType::POSIX_FILE_DESCRIPTOR);
    let first = Piece::made(bench, &shared)?;
    let fd = first.descriptor()?;
    let second = Piece::opened(bench, fd.as_raw_fd())?;
    require(second.at != first.at, || "one address for two mappings".into())?;
    let stream = bench.stream(APART)?;
    bench.store(stream.stream, first.at + 64, 0x5eed)?;
    calls!(bench.gpu; cuStreamSynchronize(stream.stream) => SUCCESS;);
    let seen = read_word(bench, second.at + 64)?;
    require(seen == 0x5eed, || format!("the second mapping holds {seen:#x}"))?;
    drop((first, fd));
    let seen = read_word(bench, second.at + 64)?;
    require(seen == 0x5eed, || format!("with the first let go, the second holds {seen:#x}"))
}

/// The card's memory as a dma-buf, which a network card registers.
pub(super) fn dma_buf<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let vram = bench.vram(GRANULARITY)?;
    let mut fd: c_int = -1;
    calls!(bench.gpu;
        cuMemGetHandleForAddressRange((&raw mut fd).cast(), vram.at, GRANULARITY, CUmemRangeHandleType::DMA_BUF_FD, 0) => SUCCESS;
        cuFlushGPUDirectRDMAWrites(CUflushGPUDirectRDMAWritesTarget::CURRENT_CTX, CUflushGPUDirectRDMAWritesScope::OWNER) => SUCCESS;
    );
    require(fd >= 0, || format!("the export made descriptor {fd}"))?;
    // SAFETY: the library just made it for the caller, who closes it.
    drop(unsafe { OwnedFd::from_raw_fd(fd) });
    Ok(())
}
