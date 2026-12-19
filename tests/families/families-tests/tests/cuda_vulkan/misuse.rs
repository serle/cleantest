//! Programs that only the simulated card runs: what a real one would do with them is undefined, or
//! depends on the moment.

use devlib_cuda::{ExternalMemory, ExternalSemaphore, ExternalSpec, SemaphoreSpec};
use devlib_vulkan::Properties;
use worldports::ShareFds;

use super::bench::{Both, Program};

const SIZE: u64 = 1 << 18;
const LEN: usize = 1 << 18;

/// Lets Vulkan copy while CUDA fills, with nothing to order the two. Answers how many of the bytes
/// copied were there before, and how many are the fill's.
pub fn unordered<W: ShareFds>(w: &W) -> (usize, usize) {
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let (area, seen) = (vk.area(SIZE, Properties::DEVICE_LOCAL), vk.host(SIZE));
    vk.submit(vk.filling(&area, 0), &[], &[]);
    vk.idle();
    let buffer = both.mapped(&area.memory);
    let (stream, copy) = (both.stream(), vk.copying(&area, &seen));
    stream.fill(buffer.ptr(), 0xff, LEN);
    vk.submit(copy, &[], &[]);
    vk.idle();
    stream.ended();
    let new = seen.read().iter().filter(|b| **b == 0xff).count();
    (LEN - new, new)
}

type Misuse<W> = fn(&W);

/// What a program does wrong, and what it is told.
pub fn all<W: ShareFds>() -> [(&'static str, Misuse<W>); 6] {
    [
        ("was said to have 524288 bytes, and has 262144", too_long),
        ("the descriptor is of a semaphore", semaphore_as_memory),
        ("is of a Timeline, and was said to be of a Binary", of_the_other_kind),
        ("is at 5, and was signalled to 4", signalled_back),
        ("a stream still has work that names semaphore", destroyed_in_use),
        ("a buffer is still mapped from", destroyed_while_mapped),
    ]
}

fn too_long<W: ShareFds>(w: &W) {
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let fd = vk.area(SIZE, Properties::DEVICE_LOCAL).memory.export_opaque_fd().expect("an export");
    let spec = ExternalSpec { fd, size: 2 * SIZE, dedicated: false };
    // SAFETY: the length is wrong, which is what the case is about; nothing uses the import.
    drop(unsafe { ExternalMemory::import_opaque_fd(&both.gpu, &both.context, spec) });
}

fn semaphore_as_memory<W: ShareFds>(w: &W) {
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let fd = vk.timeline().export_opaque_fd().expect("an export").forget_label();
    let spec = ExternalSpec { fd, size: SIZE, dedicated: false };
    // SAFETY: it is no memory, which is what the case is about; nothing uses the import.
    drop(unsafe { ExternalMemory::import_opaque_fd(&both.gpu, &both.context, spec) });
}

fn of_the_other_kind<W: ShareFds>(w: &W) {
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let fd = vk.timeline().export_opaque_fd().expect("an export").forget_label();
    // SAFETY: it is a timeline, which is what the case is about; nothing uses the import.
    drop(unsafe { ExternalSemaphore::import_opaque_fd(&both.gpu, &both.context, SemaphoreSpec { fd, timeline: false }) });
}

fn signalled_back<W: ShareFds>(w: &W) {
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let (theirs, stream) = (both.semaphore(&vk.timeline()), both.stream());
    stream.signal(&theirs, 5);
    stream.signal(&theirs, 4);
    stream.ended();
}

fn destroyed_in_use<W: ShareFds>(w: &W) {
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let timeline = vk.timeline();
    let (theirs, stream) = (both.semaphore(&timeline), both.stream());
    stream.wait(&theirs, 1);
    theirs.destroy().expect("the last count");
    // SAFETY: above the counter, and nothing else signals it.
    unsafe { timeline.signal(1) }.expect("the host's signal");
    stream.ended();
}

fn destroyed_while_mapped<W: ShareFds>(w: &W) {
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let buffer = both.mapped(&vk.area(SIZE, Properties::DEVICE_LOCAL).memory);
    // SAFETY: the import is live; that a buffer is mapped from it is what the case is about.
    let _ = unsafe { both.gpu.cuDestroyExternalMemory(buffer.memory().as_raw()) };
}
