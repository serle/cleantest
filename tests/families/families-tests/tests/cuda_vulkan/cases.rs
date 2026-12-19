//! The cases: what is the same on the simulated card and on a real one.

use core::{ffi::c_int, ptr::null_mut, time::Duration};
use std::{
    fs,
    os::fd::{FromRawFd as _, IntoRawFd as _, OwnedFd},
};

use devlib_cuda::{
    CreateRefusal, ExternalMemory, ExternalSemaphore, ExternalSpec, SemaphoreSpec,
    abi::{
        CUDA_EXTERNAL_MEMORY_HANDLE_DESC, CUDA_EXTERNAL_MEMORY_HANDLE_DESC_handle, CUDA_EXTERNAL_SEMAPHORE_HANDLE_DESC, CUDA_EXTERNAL_SEMAPHORE_HANDLE_DESC_handle, CUexternalMemoryHandleType,
        CUexternalSemaphoreHandleType, CUmemAllocationHandleType, CUmemAllocationProp, CUmemAllocationType, CUmemLocation, CUmemLocationType, CUmemRangeHandleType, CUresult,
    },
};
use devlib_vulkan::{
    Binary, BinaryHandle, BinarySpec, DmaBufImport, Exports, Image, ImageSpec, Memory, MemorySpec, OpaqueImport, Properties, Semaphore,
    abi::{VkExternalMemoryHandleTypeFlags as Handles, VkExternalSemaphoreHandleTypeFlags, VkFormat, VkImageUsageFlags, VkResult, VkSemaphoreGetFdInfoKHR},
};
use worldports::{Clock as _, DmaBuf, FdOf, LendFd as _, MemfdFlags, OpaqueFd, Os as _, ShareFds};

use super::bench::{Both, PATIENCE, Program, comes, cuda};

const SIZE: u64 = 1 << 18;
const LEN: usize = 1 << 18;

type Case<W> = fn(&W);

/// Every case, by its name.
pub fn all<W: ShareFds>() -> [(&'static str, Case<W>); 10] {
    [
        ("vulkan_memory_in_cuda", vulkan_memory_in_cuda),
        ("cuda_memory_in_vulkan", cuda_memory_in_vulkan),
        ("buffers_of_one_import", buffers_of_one_import),
        ("memory_outlives_its_maker", memory_outlives_its_maker),
        ("timeline_both_ways", timeline_both_ways),
        ("binary_both_ways", binary_both_ways),
        ("handed_back_and_forth", handed_back_and_forth),
        ("begun_too_early", begun_too_early),
        ("picture", picture),
        ("refusals", refusals),
    ]
}

#[track_caller]
fn all_are(bytes: &[u8], byte: u8, what: &str) {
    let wrong = bytes.iter().position(|b| *b != byte);
    assert!(!bytes.is_empty() && wrong.is_none(), "{what}: byte {wrong:?} of {} is not {byte:#x}", bytes.len());
}

/// What either library writes to memory Vulkan made, the other reads: the card's, and the host's.
fn vulkan_memory_in_cuda<W: ShareFds>(w: &W) {
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    for (of, wanted) in [("the card's", Properties::DEVICE_LOCAL), ("the host's", Properties::HOST_VISIBLE | Properties::HOST_CACHED)] {
        let area = vk.area(SIZE, wanted);
        let buffer = both.mapped(&area.memory);
        let stream = both.stream();
        stream.fill(buffer.ptr(), 0x5a, LEN);
        stream.ended();
        all_are(&vk.contents(&area), 0x5a, of);
        vk.submit(vk.filling(&area, 0xa7a7_a7a7), &[], &[]);
        vk.idle();
        all_are(&both.read(buffer.ptr(), LEN), 0xa7, of);
    }
}

/// An allocation CUDA made opens in Vulkan, and in CUDA once more.
fn cuda_memory_in_vulkan<W: ShareFds>(w: &W) {
    const WHOLE: usize = 2 << 20;
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let prop = CUmemAllocationProp {
        r#type: CUmemAllocationType::PINNED,
        requestedHandleTypes: CUmemAllocationHandleType::POSIX_FILE_DESCRIPTOR,
        location: CUmemLocation {
            r#type: CUmemLocationType::DEVICE,
            id: 0,
        },
        ..CUmemAllocationProp::default()
    };
    let mut allocation = 0;
    cuda!(both.gpu; cuMemCreate(&raw mut allocation, WHOLE, &raw const prop, 0););
    let export = || {
        let mut fd: c_int = -1;
        cuda!(both.gpu; cuMemExportToShareableHandle((&raw mut fd).cast(), allocation, CUmemAllocationHandleType::POSIX_FILE_DESCRIPTOR, 0););
        // SAFETY: the library made the descriptor for this program, which closes it.
        adopted(w, unsafe { OwnedFd::from_raw_fd(fd) })
    };
    let spec = ExternalSpec {
        fd: export(),
        size: WHOLE as u64,
        dedicated: false,
    };
    let ours = both.import(spec).mapped_buffer(&both.gpu, 0, WHOLE as u64).expect("a buffer");
    let import = OpaqueImport {
        fd: export(),
        size: WHOLE as u64,
        memory_type: vk.area(SIZE, Properties::DEVICE_LOCAL).memory.memory_type(),
    };
    // SAFETY: an export of memory of the same card, with its own length.
    let memory = unsafe { Memory::import_opaque_fd(&vk.device, import) }.expect("CUDA's memory in Vulkan");
    let theirs = vk.over(memory, Handles::OPAQUE_FD_BIT);
    // What is open stays, without the handle it was exported from.
    cuda!(both.gpu; cuMemRelease(allocation););

    let stream = both.stream();
    stream.fill(ours.ptr(), 0x3c, WHOLE);
    stream.ended();
    all_are(&vk.contents(&theirs), 0x3c, "CUDA's fill");
    vk.submit(vk.filling(&theirs, 0xc3c3_c3c3), &[], &[]);
    vk.idle();
    all_are(&both.read(ours.ptr(), WHOLE), 0xc3, "Vulkan's fill");
}

fn adopted<W: ShareFds>(w: &W, fd: OwnedFd) -> OpaqueFd<FdOf<W>> {
    OpaqueFd::new(w.os().adopt_fd(fd).map_err(|e| e.error).expect("the descriptor is taken in"))
}

/// Two buffers of one import have addresses of their own and the same bytes, and neither leaves
/// CUDA again.
fn buffers_of_one_import<W: ShareFds>(w: &W) {
    const PART: usize = 4096;
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let area = vk.area(SIZE, Properties::DEVICE_LOCAL);
    let whole = both.mapped(&area.memory);
    let again = whole.memory().mapped_buffer(&both.gpu, 0, SIZE).expect("the same once more");
    let part = whole.memory().mapped_buffer(&both.gpu, PART as u64, PART as u64).expect("a part");
    assert!(whole.ptr() != again.ptr() && again.ptr() != part.ptr());

    let stream = both.stream();
    stream.fill(whole.ptr(), 1, LEN);
    stream.fill(part.ptr(), 2, PART);
    stream.ended();
    let seen = both.read(again.ptr(), LEN);
    all_are(&seen[..PART], 1, "before the part");
    all_are(&seen[PART..2 * PART], 2, "the part");
    all_are(&seen[2 * PART..], 1, "after the part");

    let mut fd: c_int = -1;
    // SAFETY: the place for the descriptor is live, and the range is the buffer, whole.
    let code = unsafe { both.gpu.cuMemGetHandleForAddressRange((&raw mut fd).cast(), whole.ptr(), LEN, CUmemRangeHandleType::DMA_BUF_FD, 0) };
    assert_eq!(code, CUresult::INVALID_VALUE, "an import as a dma-buf");
}

/// The bytes stay for whoever has them open, the device they were made on gone or not.
fn memory_outlives_its_maker<W: ShareFds>(w: &W) {
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let buffer = {
        let vk = Program::new(&both.card);
        let area = vk.area(SIZE, Properties::DEVICE_LOCAL);
        vk.submit(vk.filling(&area, 0x1919_1919), &[], &[]);
        vk.idle();
        both.mapped(&area.memory)
    };
    all_are(&both.read(buffer.ptr(), LEN), 0x19, "Vulkan's device is gone");

    let vk = Program::new(&both.card);
    let area = vk.area(SIZE, Properties::DEVICE_LOCAL);
    {
        let buffer = both.mapped(&area.memory);
        let stream = both.stream();
        stream.fill(buffer.ptr(), 0x91, LEN);
        stream.ended();
    }
    all_are(&vk.contents(&area), 0x91, "CUDA's import is gone");
}

/// CUDA's stream raises Vulkan's timeline, and what it wrote before is there for the host that
/// waited; and it waits for what the host raises the timeline to.
fn timeline_both_ways<W: ShareFds>(w: &W) {
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let timeline = vk.timeline();
    let theirs = both.semaphore(&timeline);
    let stream = both.stream();
    let seen = vk.host(SIZE);
    let buffer = both.mapped(&seen.memory);
    stream.fill(buffer.ptr(), 0x55, LEN);
    stream.signal(&theirs, 5);
    comes(w, &timeline, 5);
    all_are(&seen.read(), 0x55, "before the signal");

    stream.wait(&theirs, 9);
    stream.signal(&theirs, 10);
    w.clock().sleep_by(w.clock().now() + Duration::from_millis(5));
    assert_eq!(timeline.value(), Ok(5), "the stream is held at its wait");
    // SAFETY: above the counter, and below the signal that waits for it.
    unsafe { timeline.signal(9) }.expect("the host's signal");
    comes(w, &timeline, 10);
    stream.ended();
}

/// A binary semaphore that each library signals for the other: a wait takes the signal.
fn binary_both_ways<W: ShareFds>(w: &W) {
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let spec = BinarySpec {
        exportable: true,
        only: Some(BinaryHandle::OpaqueFd),
    };
    let semaphore = Semaphore::<_, Binary>::new(&vk.device, spec).expect("a binary semaphore");
    let info = VkSemaphoreGetFdInfoKHR {
        semaphore: semaphore.as_ptr(),
        handleType: VkExternalSemaphoreHandleTypeFlags::OPAQUE_FD_BIT,
        ..VkSemaphoreGetFdInfoKHR::new()
    };
    let mut fd = -1;
    // SAFETY: the semaphore was made for this, and the structure and the place live for the call.
    assert_eq!(unsafe { vk.rows.vkGetSemaphoreFdKHR(vk.device.as_ptr(), &raw const info, &raw mut fd) }, VkResult::SUCCESS);
    // SAFETY: the driver made the descriptor for this program, which closes it.
    let fd = adopted(w, unsafe { OwnedFd::from_raw_fd(fd) });
    // SAFETY: an export of a binary semaphore of the same card.
    let theirs = unsafe { ExternalSemaphore::import_opaque_fd(&both.gpu, &both.context, SemaphoreSpec { fd, timeline: false }) }.expect("an import");

    let area = vk.area(SIZE, Properties::DEVICE_LOCAL);
    let buffer = both.mapped(&area.memory);
    let done = vk.timeline();
    let (seen, stream) = (vk.host(SIZE), both.stream());
    for round in 1..=3_u8 {
        let word = u32::from_ne_bytes([round; 4]);
        vk.submit(vk.filling(&area, word), &[], &[(semaphore.as_ptr(), 0)]);
        stream.wait(&theirs, 0);
        // Only what Vulkan's fill left: were the wait not held, this would come first and be lost.
        stream.fill(buffer.ptr(), 0x80 | round, LEN / 2);
        stream.signal(&theirs, 0);
        stream.ended();
        vk.submit(vk.copying(&area, &seen), &[(semaphore.as_ptr(), 0)], &[(done.as_ptr(), round.into())]);
        comes(w, &done, round.into());
        let seen = seen.read();
        all_are(&seen[..LEN / 2], 0x80 | round, "CUDA's half");
        all_are(&seen[LEN / 2..], round, "Vulkan's half");
    }
}

/// Work of the two queued all at once takes turns by one timeline, and none is lost.
fn handed_back_and_forth<W: ShareFds>(w: &W) {
    const ROUNDS: u8 = 4;
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let (there, back) = (vk.area(SIZE, Properties::DEVICE_LOCAL), vk.area(SIZE, Properties::DEVICE_LOCAL));
    let (from, to) = (both.mapped(&there.memory), both.mapped(&back.memory));
    let turn = vk.timeline();
    let (theirs, stream) = (both.semaphore(&turn), both.stream());
    let at = |value: u64| [(turn.as_ptr(), value)];
    let mut came = Vec::new();
    for round in 0..ROUNDS {
        let turn = u64::from(round) * 3;
        vk.submit(vk.filling(&there, u32::from_ne_bytes([round + 1; 4])), &at(turn)[usize::from(turn == 0)..], &at(turn + 1));
        stream.wait(&theirs, turn + 1);
        stream.copy(to.ptr(), from.ptr(), LEN);
        stream.signal(&theirs, turn + 2);
        let seen = vk.host(SIZE);
        vk.submit(vk.copying(&back, &seen), &at(turn + 2), &at(turn + 3));
        came.push(seen);
    }
    comes(w, &turn, u64::from(ROUNDS) * 3);
    for (round, seen) in (1..).zip(&came) {
        all_are(&seen.read(), round, "what went round");
    }
    stream.ended();
}

/// A copy that does not wait for CUDA sees the half that is written; one that waits sees it all.
fn begun_too_early<W: ShareFds>(w: &W) {
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let (area, early, late) = (vk.area(SIZE, Properties::DEVICE_LOCAL), vk.host(SIZE), vk.host(SIZE));
    vk.submit(vk.filling(&area, 0), &[], &[]);
    vk.idle();
    let buffer = both.mapped(&area.memory);
    let (turn, seen) = (vk.timeline(), vk.timeline());
    let (theirs, stream) = (both.semaphore(&turn), both.stream());
    stream.fill(buffer.ptr(), 0xff, LEN / 2);
    stream.signal(&theirs, 1);
    stream.wait(&theirs, 2);
    stream.fill(buffer.ptr() + SIZE / 2, 0xff, LEN / 2);
    stream.signal(&theirs, 3);

    comes(w, &turn, 1);
    vk.submit(vk.copying(&area, &early), &[], &[(seen.as_ptr(), 1)]);
    comes(w, &seen, 1);
    // SAFETY: above the counter, and below the signal that waits for it.
    unsafe { turn.signal(2) }.expect("the host's signal");
    vk.submit(vk.copying(&area, &late), &[(turn.as_ptr(), 3)], &[(seen.as_ptr(), 2)]);
    comes(w, &seen, 2);
    let early = early.read();
    all_are(&early[..LEN / 2], 0xff, "the half that was written");
    all_are(&early[LEN / 2..], 0, "the half that was not");
    all_are(&late.read(), 0xff, "after the wait");
    stream.ended();
}

/// The way of a picture to a compositor: CUDA writes the texels to a buffer Vulkan made, Vulkan
/// copies them into an image once CUDA says so, and the image's dma-buf goes out with a sync file.
fn picture<W: ShareFds>(w: &W) {
    const WIDTH: u32 = 250;
    const HEIGHT: u32 = 130;
    const ROW: usize = WIDTH as usize * 4;
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let texels: Vec<u8> = (0..WIDTH * HEIGHT).flat_map(|i| i.wrapping_mul(0x9e37_79b9).to_ne_bytes()).collect();
    let area = vk.area(texels.len() as u64, Properties::DEVICE_LOCAL);
    let buffer = both.mapped(&area.memory);
    let spec = ImageSpec {
        format: VkFormat::B8G8R8A8_UNORM,
        width: WIDTH,
        height: HEIGHT,
        usage: VkImageUsageFlags::TRANSFER_DST_BIT,
        // Rows one after the other, which the reader finds by the pitch alone.
        modifiers: &[0],
        exports: Exports::DMA_BUF,
        wanted: Properties::DEVICE_LOCAL,
    };
    let image = Image::new(&vk.device, spec).expect("an image");

    // The compositor: another device, with the image's memory open.
    let compositor = Program::new(&both.card);
    let buf = image.memory().export_dma_buf().expect("a dma-buf");
    // The driver rounds the memory up to whole pages of the card's, and so is the dma-buf.
    let whole = usize::try_from(image.memory().len()).expect("a length").next_multiple_of(1 << 16);
    let import = DmaBufImport {
        buf: DmaBuf::from_exported(buf.into_descriptor(), whole),
        wanted: Properties::DEVICE_LOCAL,
    };
    // SAFETY: the image's memory lives while the image does, and the copy waits for the picture.
    let shown = unsafe { Memory::import_dma_buf(&compositor.device, import) }.expect("the picture's memory");
    let shown = compositor.over(shown, Handles::DMA_BUF_BIT_EXT);

    let turn = vk.timeline();
    let (theirs, stream) = (both.semaphore(&turn), both.stream());
    stream.wait(&theirs, 1);
    cuda!(both.gpu; cuMemcpyHtoDAsync_v2(buffer.ptr(), texels.as_ptr().cast(), texels.len(), stream.stream););
    stream.signal(&theirs, 2);
    let spec = BinarySpec {
        exportable: true,
        only: Some(BinaryHandle::SyncFile),
    };
    let drawn = Semaphore::<_, Binary>::new(&vk.device, spec).expect("a binary semaphore");
    vk.submit(vk.drawing(&area, &image), &[(turn.as_ptr(), 2)], &[(drawn.as_ptr(), 0)]);
    // SAFETY: its signal was submitted just now.
    let ready = unsafe { drawn.export_sync_file() }.expect("an export").expect("a pending signal");
    let early = ready.signalled(w.os()).expect("a poll");
    // SAFETY: above the counter, and below the signal that waits for it.
    unsafe { turn.signal(1) }.expect("the host's signal");
    assert!(!early, "the sync file of a picture CUDA has not written");
    let came = ready.wait_by(w.os(), w.clock().now() + PATIENCE).expect("a poll");
    assert!(came.is_some(), "the picture is never ready");

    let seen = compositor.contents(&shown);
    let plane = image.planes()[0];
    let (offset, pitch) = (usize::try_from(plane.offset).expect("an offset"), usize::try_from(plane.pitch).expect("a pitch"));
    for (y, row) in texels.chunks(ROW).enumerate() {
        let at = offset + y * pitch;
        assert!(seen[at..at + ROW] == *row, "row {y} of the picture");
    }
    stream.ended();
}

/// CUDA refuses a file and a dma-buf for memory and for a semaphore. The descriptor comes back
/// open, and what is asked for next is not harmed.
fn refusals<W: ShareFds>(w: &W) {
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let local = vk.area(SIZE, Properties::DEVICE_LOCAL).memory.memory_type();
    let spec = MemorySpec {
        size: SIZE,
        memory_type: local,
        exports: Exports::DMA_BUF,
        mapped: false,
    };
    let memory = Memory::new(&vk.device, spec).expect("memory");
    let file = || OpaqueFd::new(w.os().memfd_create(c"no-export", MemfdFlags::CLOEXEC).expect("a memfd"));
    let buf = || OpaqueFd::new(memory.export_dma_buf().expect("a dma-buf").into_descriptor());
    let is_unknown = |why: &CreateRefusal| matches!(why, CreateRefusal::Refused(e) if e.code() == CUresult::UNKNOWN);
    for (what, fd) in [("a file", file()), ("a dma-buf", buf())] {
        let spec = ExternalSpec { fd, size: SIZE, dedicated: false };
        // SAFETY: not what the function asks for, and what the case is about: the driver looks at
        // the descriptor and refuses it, as it was measured to.
        let refused = unsafe { ExternalMemory::import_opaque_fd(&both.gpu, &both.context, spec) }.expect_err("no memory");
        assert!(is_unknown(refused.error()), "{what} as memory: {refused}");
        assert!(refused.into_spec().fd.lend_fd().is_ok(), "{what} came back");
        Memory::new(&vk.device, spec_after(local)).expect("memory after a refusal");
    }
    for (what, fd) in [("a file", file()), ("a dma-buf", buf())] {
        // SAFETY: as above.
        let refused = unsafe { ExternalSemaphore::import_opaque_fd(&both.gpu, &both.context, SemaphoreSpec { fd, timeline: true }) }.expect_err("no semaphore");
        assert!(is_unknown(refused.error()), "{what} as a semaphore: {refused}");
        assert!(refused.into_spec().fd.lend_fd().is_ok(), "{what} came back");
    }
    // By itself the driver closes a descriptor it refuses for memory, and leaves one it refuses for
    // a semaphore.
    let given = || fs::File::open("/proc/self/exe").expect("a file").into_raw_fd();
    let is_open = |fd: c_int| fs::symlink_metadata(format!("/proc/self/fd/{fd}")).is_ok();
    let fd = given();
    let of = CUDA_EXTERNAL_MEMORY_HANDLE_DESC {
        r#type: CUexternalMemoryHandleType::OPAQUE_FD,
        handle: CUDA_EXTERNAL_MEMORY_HANDLE_DESC_handle { fd },
        size: SIZE,
        ..CUDA_EXTERNAL_MEMORY_HANDLE_DESC::default()
    };
    let mut memory = null_mut();
    // SAFETY: the structure and the place live for the call; the descriptor is refused.
    let code = unsafe { both.gpu.cuImportExternalMemory(&raw mut memory, &raw const of) };
    assert_eq!((code, is_open(fd)), (CUresult::UNKNOWN, false), "a file as memory");
    let fd = given();
    let of = CUDA_EXTERNAL_SEMAPHORE_HANDLE_DESC {
        r#type: CUexternalSemaphoreHandleType::TIMELINE_SEMAPHORE_FD,
        handle: CUDA_EXTERNAL_SEMAPHORE_HANDLE_DESC_handle { fd },
        ..CUDA_EXTERNAL_SEMAPHORE_HANDLE_DESC::default()
    };
    let mut semaphore = null_mut();
    // SAFETY: as above.
    let code = unsafe { both.gpu.cuImportExternalSemaphore(&raw mut semaphore, &raw const of) };
    assert_eq!((code, is_open(fd)), (CUresult::UNKNOWN, true), "a file as a semaphore");
    // SAFETY: seen open just now, and the program's own again.
    drop(unsafe { OwnedFd::from_raw_fd(fd) });
    // SAFETY: a null description is refused before it is read.
    let code = unsafe { both.gpu.cuImportExternalSemaphore(&raw mut semaphore, core::ptr::null()) };
    assert_eq!(code, CUresult::INVALID_VALUE);
}

const fn spec_after(memory_type: u32) -> MemorySpec {
    MemorySpec {
        size: SIZE,
        memory_type,
        exports: Exports::empty(),
        mapped: false,
    }
}
