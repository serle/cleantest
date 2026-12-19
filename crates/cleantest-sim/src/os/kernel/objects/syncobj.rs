//! DRM syncobjs: a GPU's render node opened as a file of its own, each file a table of handles,
//! each handle a timeline of fences.
//!
//! A timeline is the kernel's chain of points, kept in the order they were added: its last
//! signalled point is the newest point that has signalled with every older one, so a point added
//! below an older one (a signaller that ran the value backwards) is what a later
//! query reads. The binary fence (point 0) is apart from the chain.

use core::{
    mem,
    sync::atomic::{AtomicU32, Ordering},
};
use std::{
    collections::BTreeMap,
    io,
    string::String,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    vec::Vec,
};

use super::fence::{Fence, Then};

/// A syncobj's fences: the binary one and the timeline's chain.
#[derive(Default)]
pub(crate) struct Timeline {
    state: Mutex<Chain>,
}

/// A timeline under its lock.
#[derive(Default)]
struct Chain {
    binary: Option<Arc<Fence>>,
    /// The points in the order they were added, with their fences.
    points: Vec<(u64, Arc<Fence>)>,
    /// What runs once a point not added yet has signalled.
    later: Vec<(u64, Then)>,
}

impl Chain {
    /// The newest point that has signalled with every older one, else 0.
    fn last(&self) -> u64 {
        let mut last = 0;
        for (p, f) in &self.points {
            if !f.is_signalled() {
                break;
            }
            last = *p;
        }
        last
    }

    /// [`Timeline::fence_at`]; `None` when no such point was added yet.
    fn fence_at(&self, point: u64) -> Option<Arc<Fence>> {
        if point == 0 {
            return self.binary.clone();
        }
        if self.last() >= point {
            return Some(Fence::signalled());
        }
        let upto = self.points.iter().position(|(p, _)| *p >= point)?;
        let fences: Vec<Arc<Fence>> = self.points.iter().take(upto + 1).map(|(_, f)| Arc::clone(f)).collect();
        Some(Fence::all(&fences))
    }
}

impl Timeline {
    fn chain(&self) -> MutexGuard<'_, Chain> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new syncobj: with `signalled`, its binary fence signalled.
    pub(crate) fn new(signalled: bool) -> Arc<Self> {
        let t = Arc::new(Self::default());
        if signalled {
            t.chain().binary = Some(Fence::signalled());
        }
        t
    }

    /// `point`'s fence set to `fence`: the binary fence for point 0, else a point added to the
    /// chain, in whatever order the caller adds it.
    pub(crate) fn set(&self, point: u64, fence: Arc<Fence>) {
        let mut c = self.chain();
        if point == 0 {
            c.binary = Some(fence);
        } else {
            c.points.push((point, fence));
        }
        let later = mem::take(&mut c.later);
        drop(c);
        for (at, then) in later {
            self.then(at, then);
        }
    }

    /// Runs `then` once `point` has signalled, now if it has: a point not added yet is waited
    /// for too.
    pub(crate) fn then(&self, point: u64, then: Then) {
        // Looked up and kept under one lock, so a point added meanwhile is not missed.
        let mut c = self.chain();
        match c.fence_at(point) {
            Some(fence) => {
                drop(c);
                fence.then(then);
            }
            None => c.later.push((point, then)),
        }
    }

    /// The last signalled point (`DRM_IOCTL_SYNCOBJ_QUERY`).
    pub(crate) fn last(&self) -> u64 {
        self.chain().last()
    }

    /// Whether `point` has signalled: the binary fence for 0, else a last signalled point at or
    /// past it.
    pub(crate) fn done(&self, point: u64) -> bool {
        let c = self.chain();
        if point == 0 {
            return c.binary.as_ref().is_some_and(|f| f.is_signalled());
        }
        c.last() >= point
    }

    /// The fence a wait for `point` waits on: signalled when the point has, else every fence up
    /// to the first point added at or past it; `EINVAL` when no such point was added yet (the
    /// kernel's answer for a point not submitted).
    pub(crate) fn fence_at(&self, point: u64) -> io::Result<Arc<Fence>> {
        self.chain().fence_at(point).ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))
    }
}

/// A render node's file: its handles, numbered from 1.
pub(crate) struct DrmFile {
    /// The node's name under `/dev/dri`, as the inventory declares it.
    pub(crate) name: String,
    /// The node's minor number.
    pub(crate) minor: u32,
    handles: Mutex<BTreeMap<u32, Arc<Timeline>>>,
    next: AtomicU32,
}

impl DrmFile {
    pub(crate) fn new(name: &str, minor: u32) -> Self {
        Self {
            name: String::from(name),
            minor,
            handles: Mutex::new(BTreeMap::new()),
            next: AtomicU32::new(1),
        }
    }

    fn handles(&self) -> MutexGuard<'_, BTreeMap<u32, Arc<Timeline>>> {
        self.handles.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new handle in this file for `timeline`.
    pub(crate) fn add(&self, timeline: Arc<Timeline>) -> u32 {
        let h = self.next.fetch_add(1, Ordering::Relaxed);
        self.handles().insert(h, timeline);
        h
    }

    /// The timeline `handle` names; `ENOENT` for a handle this file does not hold, as the
    /// kernel answers.
    pub(crate) fn timeline(&self, handle: u32) -> io::Result<Arc<Timeline>> {
        self.handles().get(&handle).cloned().ok_or_else(|| io::Error::from_raw_os_error(libc::ENOENT))
    }

    /// `handle` given up; `EINVAL` for one this file does not hold.
    pub(crate) fn remove(&self, handle: u32) -> io::Result<()> {
        self.handles().remove(&handle).map(drop).ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))
    }
}
