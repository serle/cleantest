//! Semaphores and fences, and what is shared of them.

use std::collections::BTreeMap;

use cleantest_sim::device::{Fence as SyncFile, Outbox, SharedKind, SharedSemaphore, Watch};

use super::{Gpu, Held, misuse};

/// Which kind a semaphore is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Counts {
    /// A timeline, whose value only grows.
    Timeline,
    /// A binary one.
    Binary,
}

impl Counts {
    pub(crate) const fn shared(self) -> SharedKind {
        match self {
            Self::Timeline => SharedKind::Timeline,
            Self::Binary => SharedKind::Binary,
        }
    }
}

/// What the host knows of a binary semaphore.
#[derive(Debug, Default)]
pub(crate) struct Binary {
    /// A signal was submitted, and no wait for it yet.
    pub(crate) promised: bool,
    /// A sync file was imported for the next wait: `Some(None)` is one that has signalled.
    pub(crate) imported: Option<Option<SyncFile>>,
    /// Its payload is another device's too, so what was submitted here does not tell its state.
    pub(crate) shared: bool,
}

/// A semaphore.
#[derive(Debug)]
pub(crate) struct Semaphore {
    pub(crate) device: u64,
    pub(crate) counts: Counts,
    /// The handle types it may be exported as.
    pub(crate) exports: u32,
    pub(crate) word: SharedSemaphore,
    pub(crate) binary: Binary,
}

impl Held for Semaphore {
    const WHAT: &'static str = "VkSemaphore";
    fn device(&self) -> u64 {
        self.device
    }
    fn of(gpu: &mut Gpu) -> &mut BTreeMap<u64, Self> {
        &mut gpu.semaphores
    }
}

/// A fence.
#[derive(Debug)]
pub(crate) struct Fence {
    pub(crate) device: u64,
    /// The handle types it may be exported as.
    pub(crate) exports: u32,
    pub(crate) signalled: bool,
}

impl Held for Fence {
    const WHAT: &'static str = "VkFence";
    fn device(&self) -> u64 {
        self.device
    }
    fn of(gpu: &mut Gpu) -> &mut BTreeMap<u64, Self> {
        &mut gpu.fences
    }
}

/// What a wait in a queue waits for, settled when it is submitted.
#[derive(Clone, Debug)]
pub(crate) enum Payload {
    /// A semaphore of its own, or one shared by a descriptor, at this value.
    Word(SharedSemaphore, u64),
    /// A sync file.
    File(SyncFile),
}

impl Payload {
    /// Passes the wait, if it may pass now.
    pub(crate) fn take(&self) -> bool {
        match self {
            Self::Word(word, value) => word.take(*value),
            Self::File(file) => file.is_signalled(),
        }
    }
    pub(crate) fn watch(&self) -> Watch {
        match self {
            Self::Word(word, value) => word.watch(*value),
            Self::File(file) => file.watch(),
        }
    }
}

impl Gpu {
    /// Destroys a semaphore.
    pub(crate) fn destroy_semaphore(&mut self, device: u64, id: u64, out: &mut Outbox<'_, Self>) {
        if self.get::<Semaphore>(device, id, "vkDestroySemaphore", out).is_none() {
            return;
        }
        if self.is_busy(id) {
            misuse(
                out,
                "vkDestroySemaphore-semaphore-05149",
                format!("vkDestroySemaphore: a batch that names semaphore {id:#x} has not ended"),
            );
        }
        self.semaphores.remove(&id);
    }

    /// Destroys a fence.
    pub(crate) fn destroy_fence(&mut self, device: u64, id: u64, out: &mut Outbox<'_, Self>) {
        if self.get::<Fence>(device, id, "vkDestroyFence", out).is_none() {
            return;
        }
        if self.is_busy(id) {
            misuse(out, "vkDestroyFence-fence-01120", format!("vkDestroyFence: a submission that names fence {id:#x} has not ended"));
        }
        self.fences.remove(&id);
    }

    /// Raises a timeline from the host.
    pub(crate) fn signal_from_host(&mut self, device: u64, id: u64, value: u64, out: &mut Outbox<'_, Self>) {
        let call = "vkSignalSemaphore";
        let Some(s) = self.get::<Semaphore>(device, id, call, out) else { return };
        let (counts, word) = (s.counts, s.word.clone());
        if counts == Counts::Binary {
            return misuse(out, "VkSemaphoreSignalInfo-semaphore-03257", format!("{call}: semaphore {id:#x} is a binary one"));
        }
        if self.least_signal(id).is_some_and(|pending| pending <= value) {
            misuse(
                out,
                "VkSemaphoreSignalInfo-value-03259",
                format!("{call}: a signal of {id:#x} that is still pending is for {value} or less"),
            );
        }
        if !word.signal(value) {
            misuse(
                out,
                "VkSemaphoreSignalInfo-value-03258",
                format!("{call}: semaphore {id:#x} is at {} already, and was signalled to {value}", word.value()),
            );
        }
    }

    /// Puts a sync file in a binary semaphore's place for its next wait: `None` is one that has
    /// signalled.
    pub(crate) fn import_file(&mut self, id: u64, file: Option<SyncFile>) {
        if let Some(s) = self.semaphores.get_mut(&id) {
            s.binary.imported = Some(file);
        }
    }
    /// Gives a semaphore the payload another device made.
    pub(crate) fn import_word(&mut self, id: u64, word: SharedSemaphore) {
        if let Some(s) = self.semaphores.get_mut(&id) {
            s.word = word;
            s.binary.shared = true;
        }
    }

    /// Moves a binary semaphore's payload into `file`, which then signals when the semaphore would
    /// have. The semaphore is unsignalled, as by a wait.
    pub(crate) fn semaphore_to_file(&mut self, device: u64, id: u64, file: &SyncFile, out: &mut Outbox<'_, Self>) {
        let call = "vkGetSemaphoreFdKHR";
        let Some(s) = self.get::<Semaphore>(device, id, call, out) else { return };
        if s.counts == Counts::Timeline {
            return misuse(
                out,
                "VkSemaphoreGetFdInfoKHR-handleType-03253",
                format!("{call}: semaphore {id:#x} is a timeline, which is no sync file"),
            );
        }
        if let Some(imported) = s.binary.imported.take() {
            // The file holds what was imported: one that has signalled, or the same fence, which
            // the copy waits for.
            match imported {
                None => file.signal(),
                Some(of) => self.follow(&of, file.clone(), out),
            }
            return;
        }
        s.binary.promised = false;
        let word = s.word.clone();
        if self.redirect_signal(id, file) {
            return;
        }
        if word.take(0) {
            return file.signal();
        }
        misuse(
            out,
            "VkSemaphoreGetFdInfoKHR-handleType-01135",
            format!("{call}: semaphore {id:#x} is not signalled, and nothing submitted will signal it"),
        );
    }

    /// Moves a fence's payload into `file`, and leaves the fence unsignalled.
    pub(crate) fn fence_to_file(&mut self, device: u64, id: u64, file: &SyncFile, out: &mut Outbox<'_, Self>) {
        let call = "vkGetFenceFdKHR";
        let Some(f) = self.get::<Fence>(device, id, call, out) else { return };
        if core::mem::take(&mut f.signalled) {
            return file.signal();
        }
        if !self.redirect_fence(id, file) {
            misuse(
                out,
                "VkFenceGetFdInfoKHR-handleType-01454",
                format!("{call}: fence {id:#x} is not signalled, and no submission will signal it"),
            );
        }
    }
}
