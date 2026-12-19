//! Bdevs opened, closed and removed, and a thread's channel to one.

use core::{
    ffi::{CStr, c_char, c_int, c_void},
    mem, ptr,
};

use cleantest_sim::provider::{Provider, fake};
use devlib_spdk as spdk;
use devlib_spdk::abi::{spdk_bdev, spdk_bdev_desc, spdk_bdev_event_cb_t, spdk_bdev_event_type, spdk_bdev_io_type as io_type, spdk_io_channel};

use super::{After, Ready, requests::Cache};
use crate::{
    drive::Media,
    library::{
        BARE, EINVAL, Library, Refused, attach, code,
        drives::{Context, handle},
        held, pairs,
        threads::{Message, current},
    },
};

const ENODEV: Refused = code(libc::ENODEV);

/// What a bdev is made of.
#[derive(Clone, Debug)]
pub(super) enum Kind {
    Memory(Media),
    /// Takes writes and keeps nothing; a read leaves its buffer as it is.
    Null,
    /// The namespace of a controller, by the controller's number.
    Drive {
        controller: usize,
        cache: bool,
    },
}

#[derive(Clone, Debug)]
pub(super) struct Bdev {
    pub(super) name: String,
    pub(super) kind: Kind,
    pub(super) block: u32,
    pub(super) blocks: u64,
    /// No request crosses a multiple of this many blocks: it is cut there.
    pub(super) boundary: Option<u64>,
    /// The longest request that is not cut, and the longest part.
    pub(super) longest: Option<(u64, u64)>,
    pub(super) removal: Option<Removal>,
}

/// A bdev on its way out: it opens no more.
#[derive(Clone, Copy, Debug)]
pub(super) struct Removal {
    pub(super) after: After,
    /// Its descriptors were told, and the last close lets it go.
    told: bool,
    /// Only its channels hold it.
    closed: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Desc {
    pub(super) bdev: usize,
    pub(super) write: bool,
    thread: usize,
    event: spdk_bdev_event_cb_t,
    context: Context,
}

/// A thread's channel to a bdev: one, however often it is got.
#[derive(Clone, Debug)]
pub(super) struct Channel {
    pub(super) bdev: usize,
    pub(super) thread: usize,
    /// How often it was got and not yet put, and how many releases are on their way.
    count: usize,
    releases: usize,
    /// For a drive: the queue pair.
    pub(super) pair: Option<usize>,
    pub(super) ready: Ready,
    /// Commands the drive failed, and those its pair had no place for: sent again in a poll.
    pub(super) again: Vec<usize>,
}

/// Runs `f` on an open bdev: `None` for one that is not there, which fails the test.
fn bdev<R>(e: &Provider<'_>, at: *const spdk_bdev, f: impl FnOnce(&Bdev) -> R) -> Option<R> {
    let found = held(e, |l| l.blocks.bdevs.get(&at.addr()).map(f));
    if found.is_none() {
        e.fail(format!("{at:p} is no bdev"));
    }
    found
}

/// Runs `f` on a descriptor: `None` for one that is not open, which fails the test.
pub(super) fn desc<R>(e: &Provider<'_>, at: *mut spdk_bdev_desc, f: impl FnOnce(&Desc) -> R) -> Option<R> {
    let found = held(e, |l| l.blocks.descs.get(&at.addr()).map(f));
    if found.is_none() {
        e.fail(format!("{at:p} is no open descriptor of a bdev"));
    }
    found
}

#[fake(entry = spdk::spdk_bdev_open_ext)]
pub(in crate::library) unsafe extern "C" fn spdk_bdev_open_ext(
    e: &Provider<'_>,
    bdev_name: *const c_char,
    write: bool,
    event_cb: spdk_bdev_event_cb_t,
    event_ctx: *mut c_void,
    desc: *mut *mut spdk_bdev_desc,
) -> Result<c_int, Refused> {
    let Some(thread) = current(e) else {
        e.fail("a bdev is opened with no current thread: SPDK ends the process here");
        return Err(EINVAL);
    };
    // SAFETY: a C string, by the caller's promise.
    let name = unsafe { CStr::from_ptr(bdev_name) };
    let found = held(e, |l| {
        l.blocks
            .bdevs
            .iter()
            .find(|(_, b)| b.name.as_bytes() == name.to_bytes())
            .map(|(number, b)| (*number, b.removal.is_some()))
    });
    let (bdev, leaves) = found.ok_or(ENODEV)?;
    if leaves {
        return Err(ENODEV);
    }
    let number = held(e, |l| {
        let number = l.drives.number();
        let made = Desc {
            bdev,
            write,
            thread,
            event: event_cb,
            context: Context(event_ctx),
        };
        l.blocks.descs.insert(number, made);
        number
    });
    // SAFETY: valid for a write, by the caller's promise.
    unsafe { desc.write(handle(number)) };
    Ok(0)
}

#[fake(entry = spdk::spdk_bdev_close, on = desc)]
pub(in crate::library) extern "C" fn spdk_bdev_close(e: &Provider<'_>, desc: *mut spdk_bdev_desc) {
    let Some(thread) = self::desc(e, desc, |d| d.thread) else { return };
    if current(e) != Some(thread) {
        e.fail("a descriptor is closed on the thread that opened it");
    }
    held(e, |l| {
        let Some(gone) = l.blocks.descs.remove(&desc.addr()) else { return };
        if l.blocks.descs.values().all(|d| d.bdev != gone.bdev) {
            closed(l, gone.bdev);
        }
    });
}

/// Nothing holds a bdev open any more: one that was told to go does, as its last channel does.
fn closed(l: &mut Library, bdev: usize) {
    if let Some(removal) = l.blocks.bdevs.get_mut(&bdev).and_then(|b| b.removal.as_mut())
        && removal.told
    {
        removal.closed = true;
        let_go(l, bdev);
    }
}

/// Takes a closed bdev away, if no channel to it is left.
fn let_go(l: &mut Library, bdev: usize) {
    let Some(removal) = l.blocks.bdevs.get(&bdev).and_then(|b| b.removal) else { return };
    if !removal.closed || l.blocks.channels.values().any(|c| c.bdev == bdev) {
        return;
    }
    if let Some(Bdev {
        kind: Kind::Drive { controller, .. }, ..
    }) = l.blocks.bdevs.remove(&bdev)
    {
        l.blocks.detaches.push(controller);
    }
    if let Some(app) = l.threads.app() {
        l.threads.send(app, Message::Gone(removal.after));
    }
}

/// Begins to remove a bdev: `false` for one that is going already.
pub(super) fn remove(e: &Provider<'_>, bdev: usize, after: After) -> bool {
    let thread = current(e).unwrap_or_default();
    held(e, |l| {
        let Some(b) = l.blocks.bdevs.get_mut(&bdev) else { return false };
        if b.removal.is_some() {
            return false;
        }
        b.removal = Some(Removal { after, told: false, closed: false });
        l.threads.send(thread, Message::Remove(bdev));
        true
    })
}

/// Tells every descriptor of a bdev that it goes, or lets it go where none is open.
pub(in crate::library) fn go_on_removing(e: &Provider<'_>, bdev: usize) {
    held(e, |l| {
        let Some(removal) = l.blocks.bdevs.get_mut(&bdev).and_then(|b| b.removal.as_mut()) else { return };
        removal.told = true;
        let open: Vec<_> = l.blocks.descs.iter().filter(|(_, d)| d.bdev == bdev).map(|(number, d)| (*number, d.thread)).collect();
        for (number, thread) in &open {
            l.threads.send(*thread, Message::Tell(*number));
        }
        if open.is_empty() {
            closed(l, bdev);
        }
    });
}

/// Runs a descriptor's event callback, if it is still open.
pub(in crate::library) fn tell_of_removal(e: &Provider<'_>, desc: usize) {
    let Some(Desc { bdev, event, context, .. }) = held(e, |l| l.blocks.descs.get(&desc).copied()) else {
        return;
    };
    // SAFETY: the program's callback, given what SPDK gives it, on the thread that opened.
    e.call_program::<spdk::spdk_bdev_open_ext, _>(|| unsafe { event(spdk_bdev_event_type::REMOVE, handle(bdev), context.0) });
}

/// Detaches the controllers whose bdevs are gone.
pub(super) fn detach(e: &Provider<'_>) {
    for controller in held(e, |l| mem::take(&mut l.blocks.detaches)) {
        // Attached by a configuration, and by nobody else.
        let _ = attach::let_go(e, handle(controller));
    }
}

/// This thread's channel to a descriptor's bdev, with a queue pair of its own for a drive.
#[fake(entry = spdk::spdk_bdev_get_io_channel, on = desc)]
pub(in crate::library) extern "C" fn spdk_bdev_get_io_channel(e: &Provider<'_>, desc: *mut spdk_bdev_desc) -> Result<*mut spdk_io_channel, Refused> {
    let bdev = self::desc(e, desc, |d| d.bdev).ok_or(BARE)?;
    let thread = current(e).ok_or(BARE)?;
    let again = held(e, |l| {
        let (number, channel) = l.blocks.channels.iter_mut().find(|(_, c)| (c.bdev, c.thread) == (bdev, thread))?;
        channel.count += 1;
        Some(*number)
    });
    if let Some(number) = again {
        return Ok(handle(number));
    }
    let controller = held(e, |l| match l.blocks.bdevs.get(&bdev)?.kind {
        Kind::Drive { controller, .. } => Some(controller),
        Kind::Memory(_) | Kind::Null => None,
    });
    let pair = controller.map(|controller| pairs::make(e, handle(controller), ptr::null(), 0)).transpose()?;
    let number = held(e, |l| {
        if !l.blocks.caches.contains_key(&thread) {
            // A thread that the pool cannot fill a cache for gets no channel.
            l.blocks.free = l.blocks.free.checked_sub(l.blocks.cache)?;
            l.blocks.caches.insert(thread, Cache::full(l.blocks.cache));
        }
        let number = l.drives.number();
        let made = Channel {
            bdev,
            thread,
            count: 1,
            releases: 0,
            pair: pair.map(|pair| pair.addr()),
            ready: Ready::new(),
            again: Vec::new(),
        };
        l.blocks.channels.insert(number, made);
        Some(number)
    });
    if number.is_none()
        && let Some(pair) = pair
    {
        pairs::free(e, pair.addr());
    }
    number.map(handle).ok_or(BARE)
}

/// Gives a channel back: a later poll releases it. On another thread than its own SPDK only
/// prints a line.
#[fake(entry = spdk::spdk_put_io_channel, on = ch)]
pub(in crate::library) extern "C" fn spdk_put_io_channel(e: &Provider<'_>, ch: *mut spdk_io_channel) {
    let thread = current(e);
    let known = held(e, |l| {
        let Some(channel) = l.blocks.channels.get_mut(&ch.addr()).filter(|c| c.count > 0) else {
            return false;
        };
        if thread == Some(channel.thread) {
            channel.count -= 1;
            if channel.count == 0 {
                channel.releases += 1;
                l.threads.send(channel.thread, Message::Release(ch.addr()));
            }
        }
        true
    });
    if !known {
        e.fail(format!("{ch:p} is no channel the program has"));
    }
}

/// Releases a channel that was put, unless it was got again meanwhile.
pub(in crate::library) fn release(e: &Provider<'_>, channel: usize) {
    let gone = held(e, |l| {
        let c = l.blocks.channels.get_mut(&channel)?;
        c.releases -= 1;
        if c.count > 0 || c.releases > 0 { None } else { l.blocks.channels.remove(&channel) }
    });
    let Some(gone) = gone else { return };
    if held(e, |l| l.blocks.work.values().any(|w| w.channel == channel && w.end.is_none())) {
        e.fail("a channel was put with a request out on it");
    }
    if let Some(pair) = gone.pair {
        pairs::free(e, pair);
    }
    held(e, |l| {
        if l.blocks.channels.values().all(|c| c.thread != gone.thread)
            && let Some(cache) = l.blocks.caches.remove(&gone.thread)
        {
            l.blocks.free += cache.free;
        }
        let_go(l, gone.bdev);
    });
}

#[fake(entry = spdk::spdk_bdev_desc_get_bdev, on = desc)]
pub(in crate::library) extern "C" fn spdk_bdev_desc_get_bdev(e: &Provider<'_>, desc: *mut spdk_bdev_desc) -> *mut spdk_bdev {
    self::desc(e, desc, |d| handle(d.bdev)).unwrap_or(ptr::null_mut())
}

#[fake(entry = spdk::spdk_bdev_get_block_size, on = bdev)]
pub(in crate::library) extern "C" fn spdk_bdev_get_block_size(e: &Provider<'_>, bdev: *const spdk_bdev) -> u32 {
    self::bdev(e, bdev, |b| b.block).unwrap_or_default()
}

#[fake(entry = spdk::spdk_bdev_get_num_blocks, on = bdev)]
pub(in crate::library) extern "C" fn spdk_bdev_get_num_blocks(e: &Provider<'_>, bdev: *const spdk_bdev) -> u64 {
    self::bdev(e, bdev, |b| b.blocks).unwrap_or_default()
}

/// No kind of bdev here asks for an alignment.
#[fake(entry = spdk::spdk_bdev_get_buf_align, on = bdev)]
pub(in crate::library) extern "C" fn spdk_bdev_get_buf_align(e: &Provider<'_>, bdev: *const spdk_bdev) -> usize {
    self::bdev(e, bdev, |_| ());
    1
}

#[fake(entry = spdk::spdk_bdev_has_write_cache, on = bdev)]
pub(in crate::library) extern "C" fn spdk_bdev_has_write_cache(e: &Provider<'_>, bdev: *const spdk_bdev) -> bool {
    self::bdev(e, bdev, |b| match b.kind {
        Kind::Memory(_) => true,
        Kind::Null => false,
        Kind::Drive { cache, .. } => cache,
    })
    .unwrap_or_default()
}

impl Kind {
    pub(super) fn takes(&self, kind: io_type) -> bool {
        let all = [io_type::READ, io_type::WRITE, io_type::RESET, io_type::WRITE_ZEROES, io_type::ABORT].contains(&kind);
        all || match self {
            Self::Null => false,
            Self::Memory(_) => [io_type::FLUSH, io_type::UNMAP, io_type::ZCOPY, io_type::COPY].contains(&kind),
            Self::Drive { .. } => [io_type::FLUSH, io_type::NVME_ADMIN, io_type::NVME_IO].contains(&kind),
        }
    }
}

#[fake(entry = spdk::spdk_bdev_io_type_supported, on = bdev)]
pub(in crate::library) extern "C" fn spdk_bdev_io_type_supported(e: &Provider<'_>, bdev: *mut spdk_bdev, kind: io_type) -> bool {
    self::bdev(e, bdev, |b| b.kind.takes(kind)).unwrap_or_default()
}
