//! What a queue was given, and how it gets done.
//!
//! ```text
//!  ops      wait · fill · copy · barrier · copy · signal · end
//!            │ a wait, or a barrier that orders, holds back all behind it
//!            ▼
//!  running  the copies taken off so far, side by side: one piece of one of them lands a step
//!            │ empty
//!            ▼
//!           a signal, a fence, the end of a batch
//! ```

use core::{ops::Range, time::Duration};
use std::{collections::VecDeque, sync::Arc};

use cleantest_sim::device::{Agent, Fence as SyncFile, Outbox, SharedSemaphore};
use devlib_vulkan::abi::{VkImageLayout, VkPipelineStageFlags2, VkResult};

use super::{Barrier, Buffer, Bytes, Counts, Fence, Gpu, ImageRegion, Payload, Recording, Semaphore, Step, Submission, Whose, Work, misuse};
use crate::{layout::Layout, model::HANG};

/// What a queue does.
#[derive(Debug)]
pub(super) enum Task {
    /// The next step of this queue.
    Step(u64),
    /// What this queue waits for may have come.
    Woken(u64),
    /// This device is taken from the program.
    Lose(u64),
    /// This sync file signals.
    Signal(SyncFile),
}

/// One thing a queue was given.
#[derive(Debug)]
enum Op {
    /// The batch starts later, by a scenario's fault.
    Delay(Duration),
    Lose,
    Hang,
    Wait(Payload),
    Do(Arc<Step>),
    Signal {
        semaphore: u64,
        word: SharedSemaphore,
        value: u64,
    },
    /// A signal whose payload was moved into a sync file.
    SignalFile(SyncFile),
    Fence(u64),
    /// The batch has ended: its command buffers, and the semaphores it named.
    End {
        commands: Vec<u64>,
        semaphores: Vec<u64>,
    },
}

/// A copy that is being done.
#[derive(Debug)]
struct Running {
    step: Arc<Step>,
    /// The parts that have not landed: bytes from its start, or rows of its region.
    left: Vec<Range<u64>>,
}

/// One queue.
#[derive(Debug)]
pub(super) struct Line {
    pub(super) device: u64,
    family: u32,
    ops: VecDeque<Op>,
    running: Vec<Running>,
    /// A step is due.
    stepping: bool,
    /// A watch is out for the wait at the head.
    watching: bool,
    hung: bool,
}

impl Line {
    pub(super) const fn new(device: u64, family: u32) -> Self {
        Self {
            device,
            family,
            ops: VecDeque::new(),
            running: Vec::new(),
            stepping: false,
            watching: false,
            hung: false,
        }
    }
    /// Forgets all it had to do. The sync files it owed signal, as the kernel signals them when a
    /// channel dies.
    pub(super) fn drop_all(&mut self) {
        for op in self.ops.drain(..) {
            if let Op::SignalFile(file) = op {
                file.signal();
            }
        }
        self.running.clear();
    }
    fn is_idle(&self) -> bool {
        self.ops.is_empty() && self.running.is_empty()
    }
    /// Whether a step would do something: the head is no wait that is being watched for.
    fn can_go_on(&self) -> bool {
        !self.hung && (!self.running.is_empty() || !self.ops.is_empty() && !self.watching)
    }
}

/// A semaphore a batch waits for or signals, at a value, and the stages that do.
#[derive(Clone, Copy, Debug)]
pub(crate) struct At {
    pub(crate) semaphore: u64,
    pub(crate) value: u64,
    pub(crate) stages: VkPipelineStageFlags2,
}

/// One `VkSubmitInfo2`.
#[derive(Debug, Default)]
pub(crate) struct Batch {
    pub(crate) waits: Vec<At>,
    pub(crate) commands: Vec<u64>,
    pub(crate) signals: Vec<At>,
}

/// Whether `stages` has one that a copy or a fill runs in.
pub(crate) const fn transfers(stages: VkPipelineStageFlags2) -> bool {
    const THEIRS: u64 = VkPipelineStageFlags2::ALL_TRANSFER_BIT.0 | VkPipelineStageFlags2::ALL_COMMANDS_BIT.0 | VkPipelineStageFlags2::COPY_BIT.0 | VkPipelineStageFlags2::CLEAR_BIT.0;
    stages.0 & THEIRS != 0
}

impl Gpu {
    /// Whether work that names this buffer, image, semaphore, fence or command buffer has not
    /// ended.
    pub(crate) fn is_busy(&self, id: u64) -> bool {
        self.lines.values().any(|line| {
            let named = |op: &Op| match op {
                Op::Do(step) => step.names(id),
                Op::Fence(f) => *f == id,
                // What a batch recorded stays in use until the batch ends.
                Op::End { commands, semaphores } => semaphores.contains(&id) || commands.iter().any(|c| *c == id || self.commands.get(c).is_some_and(|c| c.steps.iter().any(|s| s.names(id)))),
                _ => false,
            };
            line.running.iter().any(|r| r.step.names(id)) || line.ops.iter().any(named)
        })
    }

    /// The least value a pending signal brings timeline `id` to.
    pub(super) fn least_signal(&self, id: u64) -> Option<u64> {
        let ops = self.lines.values().flat_map(|l| &l.ops);
        ops.filter_map(|op| match op {
            Op::Signal { semaphore, value, .. } if *semaphore == id => Some(*value),
            _ => None,
        })
        .min()
    }

    /// Lets the pending signal of binary semaphore `id` go to `file` instead.
    pub(super) fn redirect_signal(&mut self, id: u64, file: &SyncFile) -> bool {
        self.redirect(file, |op| matches!(op, Op::Signal { semaphore, .. } if *semaphore == id))
    }
    /// Lets the pending signal of fence `id` go to `file` instead.
    pub(super) fn redirect_fence(&mut self, id: u64, file: &SyncFile) -> bool {
        self.redirect(file, |op| matches!(op, Op::Fence(f) if *f == id))
    }
    fn redirect(&mut self, file: &SyncFile, is: impl Fn(&Op) -> bool) -> bool {
        let op = self.lines.values_mut().flat_map(|l| &mut l.ops).find(|op| is(op));
        op.map(|op| *op = Op::SignalFile(file.clone())).is_some()
    }

    /// Signals `file` once `of` has signalled.
    pub(super) fn follow(&self, of: &SyncFile, file: SyncFile, out: &mut Outbox<'_, Self>) {
        out.when(of.watch(), Work(Task::Signal(file)));
    }

    /// Whether `queue` has done all it was given.
    pub(crate) fn is_idle(&self, queue: u64) -> bool {
        self.lines.get(&queue).is_none_or(Line::is_idle)
    }
    /// Whether every queue of `device` has.
    pub(crate) fn is_device_idle(&self, device: u64) -> bool {
        self.lines.values().filter(|l| l.device == device).all(Line::is_idle)
    }

    /// Takes what a program submits to `queue`.
    pub(crate) fn submit(&mut self, queue: u64, batches: Vec<Batch>, fence: Option<u64>, out: &mut Outbox<'_, Self>) -> Result<(), VkResult> {
        let call = "vkQueueSubmit2";
        let Some((device, family)) = self.lines.get(&queue).map(|l| (l.device, l.family)) else {
            return Err(VkResult::ERROR_UNKNOWN);
        };
        let Some(d) = self.device(device) else { return Err(VkResult::ERROR_UNKNOWN) };
        if d.lost {
            return Err(VkResult::ERROR_DEVICE_LOST);
        }
        if !d.synchronization2 {
            misuse(out, "vkQueueSubmit2-synchronization2-03866", format!("{call}: the device was made without synchronization2"));
        }
        let mut ops = Vec::new();
        for batch in batches {
            self.take_batch(device, family, &batch, &mut ops, out);
        }
        if let Some(id) = fence {
            let Some(f) = self.get::<Fence>(device, id, call, out) else { return Err(VkResult::ERROR_UNKNOWN) };
            if f.signalled {
                misuse(out, "vkQueueSubmit2-fence-04894", format!("{call}: fence {id:#x} is signalled already"));
            }
            if self.is_busy(id) {
                misuse(out, "vkQueueSubmit2-fence-04895", format!("{call}: fence {id:#x} is another submission's that has not ended"));
            }
            ops.push(Op::Fence(id));
        }
        let Some(line) = self.lines.get_mut(&queue) else { return Err(VkResult::ERROR_UNKNOWN) };
        line.ops.extend(ops);
        if line.can_go_on() && !line.stepping {
            line.stepping = true;
            out.in_order(("vulkan queue", queue), self.queue, Work(Task::Step(queue)));
        }
        Ok(())
    }

    fn take_batch(&mut self, device: u64, family: u32, batch: &Batch, ops: &mut Vec<Op>, out: &mut Outbox<'_, Self>) {
        match out.reach::<Submission>() {
            Some(Submission::Lost) => ops.push(Op::Lose),
            Some(Submission::Hang) => ops.push(Op::Hang),
            Some(Submission::Delay(by)) => ops.push(Op::Delay(by)),
            None => {}
        }
        let waits: Vec<(bool, Op)> = batch.waits.iter().filter_map(|at| Some((transfers(at.stages), self.wait(device, *at, out)?))).collect();
        let signals: Vec<(bool, Op)> = batch.signals.iter().filter_map(|at| Some((transfers(at.stages), self.promise(device, *at, out)?))).collect();
        let commands: Vec<u64> = batch.commands.iter().copied().filter(|c| self.start_command(device, family, *c, out)).collect();
        // A wait holds back the stages it names, and a signal waits for those it names: what it
        // does not name may run on either side of it.
        let (hold, late): (Vec<_>, Vec<_>) = waits.into_iter().partition(|(holds, _)| *holds);
        let (after, early): (Vec<_>, Vec<_>) = signals.into_iter().partition(|(waits, _)| *waits);
        ops.extend(hold.into_iter().chain(early).map(|(_, op)| op));
        ops.extend(commands.iter().filter_map(|c| self.commands.get(c)).flat_map(|c| &c.steps).map(|s| Op::Do(Arc::clone(s))));
        ops.extend(late.into_iter().chain(after).map(|(_, op)| op));
        let semaphores = batch.waits.iter().chain(&batch.signals).map(|at| at.semaphore).collect();
        ops.push(Op::End { commands, semaphores });
    }

    fn wait(&mut self, device: u64, at: At, out: &mut Outbox<'_, Self>) -> Option<Op> {
        let s = self.get::<Semaphore>(device, at.semaphore, "vkQueueSubmit2", out)?;
        if s.counts == Counts::Timeline {
            return Some(Op::Wait(Payload::Word(s.word.clone(), at.value)));
        }
        if let Some(imported) = s.binary.imported.take() {
            return imported.map(|file| Op::Wait(Payload::File(file)));
        }
        let promised = core::mem::take(&mut s.binary.promised) || s.binary.shared;
        let word = s.word.clone();
        if !promised {
            misuse(
                out,
                "vkQueueSubmit2-semaphore-03873",
                format!("vkQueueSubmit2: nothing that was submitted signals binary semaphore {:#x}, which a batch waits for", at.semaphore),
            );
            return None;
        }
        Some(Op::Wait(Payload::Word(word, 0)))
    }

    fn promise(&mut self, device: u64, at: At, out: &mut Outbox<'_, Self>) -> Option<Op> {
        let s = self.get::<Semaphore>(device, at.semaphore, "vkQueueSubmit2", out)?;
        let word = s.word.clone();
        if s.counts == Counts::Binary && core::mem::replace(&mut s.binary.promised, true) && !s.binary.shared {
            misuse(
                out,
                "vkQueueSubmit2-semaphore-03868",
                format!("vkQueueSubmit2: binary semaphore {:#x} is signalled again, with no wait between", at.semaphore),
            );
        }
        Some(Op::Signal {
            semaphore: at.semaphore,
            word,
            value: at.value,
        })
    }

    /// Whether a command buffer may be submitted; it is pending from now on.
    fn start_command(&mut self, device: u64, family: u32, id: u64, out: &mut Outbox<'_, Self>) -> bool {
        let call = "vkQueueSubmit2";
        let Some(c) = self.commands.get_mut(&id).filter(|c| c.device == device) else {
            out.fail(format!("{call} was given {id:#x}, which is no live VkCommandBuffer of its device"));
            return false;
        };
        let mut fit = true;
        if c.is != Recording::Ended {
            fit = false;
            misuse(out, "vkQueueSubmit2-commandBuffer-03874", format!("{call}: command buffer {id:#x} is not ready to run: {:?}", c.is));
        }
        if c.pending > 0 && !c.many {
            fit = false;
            misuse(
                out,
                "vkQueueSubmit2-commandBuffer-03875",
                format!("{call}: command buffer {id:#x} is still pending, and may not run twice at once"),
            );
        }
        if self.pools.get(&c.pool).is_some_and(|p| p.family != family) {
            fit = false;
            misuse(
                out,
                "vkQueueSubmit2-commandBuffer-03878",
                format!("{call}: command buffer {id:#x} is of a pool for another queue family"),
            );
        }
        if fit {
            c.pending += 1;
        }
        fit
    }

    pub(super) fn woken(&mut self, queue: u64, out: &mut Outbox<'_, Self>) {
        let Some(line) = self.lines.get_mut(&queue) else { return };
        line.watching = false;
        self.go_on(queue, out);
    }

    fn go_on(&mut self, queue: u64, out: &mut Outbox<'_, Self>) {
        if let Some(line) = self.lines.get_mut(&queue).filter(|l| !l.stepping && l.can_go_on()) {
            line.stepping = true;
            out.in_order(("vulkan queue", queue), self.copy, Work(Task::Step(queue)));
        }
    }

    /// Does one thing a reader could see: lands a piece of a copy, or signals.
    pub(super) fn step(&mut self, queue: u64, out: &mut Outbox<'_, Self>) {
        let Some(line) = self.lines.get_mut(&queue) else { return };
        line.stepping = false;
        if line.hung {
            return;
        }
        self.take_heads(queue, out);
        let Some(line) = self.lines.get_mut(&queue) else { return };
        if line.running.is_empty() {
            // A wait at the head is being watched for, and an ordering barrier would have passed.
            if !line.watching
                && let Some(op) = line.ops.pop_front()
            {
                self.finish(queue, op, out);
            }
        } else {
            let which = draw(line.running.len(), out);
            let running = &mut line.running[which];
            let piece = running.left.swap_remove(draw(running.left.len(), out));
            let step = Arc::clone(&running.step);
            if running.left.is_empty() {
                line.running.swap_remove(which);
            }
            self.land(&step, piece);
        }
        self.go_on(queue, out);
    }

    /// Takes off the head of the queue all that a reader cannot see: the copies that may start,
    /// the barriers that hold nothing back, the waits that have passed.
    fn take_heads(&mut self, queue: u64, out: &mut Outbox<'_, Self>) {
        while let Some(line) = self.lines.get_mut(&queue) {
            match line.ops.front() {
                Some(Op::Do(step)) => {
                    if matches!(&**step, Step::Barrier(b) if b.orders) && !line.running.is_empty() {
                        return;
                    }
                    let step = Arc::clone(step);
                    line.ops.pop_front();
                    self.start(queue, step, out);
                }
                Some(Op::Wait(payload)) => {
                    if payload.take() {
                        line.ops.pop_front();
                        continue;
                    }
                    if !line.watching {
                        line.watching = true;
                        out.when(payload.watch(), Work(Task::Woken(queue)));
                    }
                    return;
                }
                _ => return,
            }
        }
    }

    /// Does what comes once every copy before it has landed.
    fn finish(&mut self, queue: u64, op: Op, out: &mut Outbox<'_, Self>) {
        let Some(line) = self.lines.get_mut(&queue) else { return };
        let device = line.device;
        match op {
            Op::Delay(by) => {
                line.stepping = true;
                out.at(out.now() + by, Work(Task::Step(queue)));
            }
            Op::Lose => self.lose(device),
            Op::Hang => {
                line.hung = true;
                out.at(out.now() + HANG, Work(Task::Lose(device)));
            }
            Op::Signal { semaphore, word, value } => {
                self.publish();
                if !word.signal(value) {
                    let (rule, why) = if word.kind() == Counts::Timeline.shared() {
                        ("VkSubmitInfo2-semaphore-03882", format!("is at {} already, and was signalled to {value}", word.value()))
                    } else {
                        ("vkQueueSubmit2-semaphore-03868", String::from("is signalled already"))
                    };
                    misuse(out, rule, format!("vkQueueSubmit2: semaphore {semaphore:#x} {why}"));
                }
            }
            Op::SignalFile(file) => {
                self.publish();
                file.signal();
            }
            Op::Fence(id) => {
                self.publish();
                if let Some(fence) = self.fences.get_mut(&id) {
                    fence.signalled = true;
                }
            }
            Op::End { commands, .. } => {
                for id in commands {
                    if let Some(c) = self.commands.get_mut(&id) {
                        c.pending = c.pending.saturating_sub(1);
                        if c.once && c.is == Recording::Ended {
                            c.is = Recording::Spent;
                        }
                    }
                }
            }
            Op::Wait(_) | Op::Do(_) => {}
        }
    }

    /// Makes every write of the GPU so far visible to the host.
    fn publish(&self) {
        // One memory's publication is its whole world's.
        if let Some(memory) = self.memories.values().find_map(|m| if let Bytes::Device(d) = &m.bytes { Some(d) } else { None }) {
            memory.publish(Agent::Gpu, Agent::Host);
        }
    }

    /// Starts a command: a barrier takes effect, and a copy joins those that run.
    fn start(&mut self, queue: u64, step: Arc<Step>, out: &mut Outbox<'_, Self>) {
        let left = match &*step {
            Step::Barrier(barrier) => return self.pass(barrier, out),
            Step::Fill { buffer, range, .. } => {
                self.check_owned(*buffer, range, out);
                pieces(range.end - range.start, 1)
            }
            Step::Copy { from, to, len } => {
                self.check_owned(from.0, &(from.1..from.1 + len), out);
                self.check_owned(to.0, &(to.1..to.1 + len), out);
                pieces(*len, 1)
            }
            Step::ToImage { buffer, image, layout, region } | Step::FromImage { buffer, image, layout, region } => {
                let into = matches!(&*step, Step::ToImage { .. });
                let end = region.offset + region.pitch * u64::from(region.height);
                self.check_owned(*buffer, &(region.offset..end), out);
                let Some(texel) = self.check_image(*image, *layout, into, out) else { return };
                pieces(u64::from(region.height), u64::from(region.width) * texel)
            }
        };
        if let Some(line) = self.lines.get_mut(&queue) {
            line.running.push(Running { step, left });
        }
    }

    fn check_owned(&self, id: u64, range: &Range<u64>, out: &mut Outbox<'_, Self>) {
        let released = |b: &Buffer| b.outside.iter().any(|o| o.start < range.end && range.start < o.end);
        if self.buffers.get(&id).is_some_and(released) {
            out.fail(format!(
                "a command uses a part of buffer {id:#x} that was released to a queue outside the instance and not acquired back: its contents are undefined"
            ));
        }
    }

    /// The bytes of a texel of `image`, checked to be in the layout a copy says it is.
    fn check_image(&self, id: u64, layout: VkImageLayout, into: bool, out: &mut Outbox<'_, Self>) -> Option<u64> {
        let image = self.images.get(&id)?;
        if image.outside {
            out.fail(format!(
                "a command uses image {id:#x}, which was released to a queue outside the instance and not acquired back: its contents are undefined"
            ));
        }
        if image.layout != layout {
            let rule = if into {
                "vkCmdCopyBufferToImage-dstImageLayout-00180"
            } else {
                "vkCmdCopyImageToBuffer-srcImageLayout-00189"
            };
            misuse(
                out,
                rule,
                format!("a copy says image {id:#x} is in layout {}, and it is in {} when the copy runs", layout.0, image.layout.0),
            );
        }
        Some(image.places.texel)
    }

    /// A barrier takes effect: layouts change, and parts go to others or come back.
    fn pass(&mut self, barrier: &Barrier, out: &mut Outbox<'_, Self>) {
        for transfer in &barrier.buffers {
            let Some(buffer) = self.buffers.get_mut(&transfer.buffer) else { continue };
            match transfer.whose {
                Whose::Same => {}
                Whose::Outside => buffer.outside.push(transfer.range.clone()),
                Whose::Back => buffer.outside = without(&buffer.outside, &transfer.range),
            }
        }
        for change in &barrier.images {
            let Some(image) = self.images.get_mut(&change.image) else { continue };
            let is = image.layout;
            // What was done outside is not known here, so an acquire is believed.
            if change.whose != Whose::Back && change.from != VkImageLayout::UNDEFINED && is != change.from {
                misuse(
                    out,
                    "VkImageMemoryBarrier2-oldLayout-01197",
                    format!("a barrier says image {:#x} is in layout {}, and it is in {} when the barrier runs", change.image, change.from.0, is.0),
                );
            }
            image.layout = change.to;
            match change.whose {
                // Who gives up what an image holds needs nobody to hand it back.
                Whose::Same if change.from == VkImageLayout::UNDEFINED => image.outside = false,
                Whose::Same => {}
                Whose::Outside => image.outside = true,
                Whose::Back => image.outside = false,
            }
            if change.from == VkImageLayout::UNDEFINED && change.to != VkImageLayout::UNDEFINED {
                self.discard(change.image);
            }
        }
    }

    /// Lands one piece of a copy.
    fn land(&self, step: &Step, piece: Range<u64>) {
        match step {
            Step::Barrier(_) => {}
            Step::Fill { buffer, range, word } => {
                // A range begins at a multiple of four, and so does every piece.
                let bytes = word.to_ne_bytes().repeat(size(piece.end - piece.start) / 4);
                self.write(*buffer, range.start + piece.start, &bytes);
            }
            Step::Copy { from, to, .. } => {
                let mut bytes = vec![0; size(piece.end - piece.start)];
                self.read(from.0, from.1 + piece.start, &mut bytes);
                self.write(to.0, to.1 + piece.start, &bytes);
            }
            Step::ToImage { buffer, image, region, .. } => self.rows(*buffer, *image, region, piece, true),
            Step::FromImage { buffer, image, region, .. } => self.rows(*buffer, *image, region, piece, false),
        }
    }

    fn read(&self, buffer: u64, at: u64, into: &mut [u8]) {
        if let Some((bytes, from)) = self.buffer_bytes(buffer, at) {
            bytes.read(from, into);
        }
    }
    fn write(&self, buffer: u64, at: u64, from: &[u8]) {
        if let Some((bytes, to)) = self.buffer_bytes(buffer, at) {
            bytes.write(to, from);
        }
    }

    /// Copies some rows of a region between an image and a buffer.
    fn rows(&self, buffer: u64, image: u64, region: &ImageRegion, rows: Range<u64>, into: bool) {
        let Some((bytes, start, layout)) = self.image_bytes(image) else { return };
        let first = u64::from(region.x) * layout.texel;
        let mut row = vec![0; size(u64::from(region.width) * layout.texel)];
        for y in rows {
            let packed = region.offset + y * region.pitch;
            if into {
                self.read(buffer, packed, &mut row);
            }
            for (at, part) in runs(&layout, first, u64::from(region.y) + y, &mut row) {
                if into {
                    bytes.write(start + at, part);
                } else {
                    bytes.read(start + at, part);
                }
            }
            if !into {
                self.write(buffer, packed, &row);
            }
        }
    }
}

/// The parts of a row that lie together in the image, and where: the row begins at byte `x`.
fn runs<'r>(layout: &Layout, x: u64, y: u64, row: &'r mut [u8]) -> Vec<(usize, &'r mut [u8])> {
    let (mut x, mut rest, mut runs) = (x, row, Vec::new());
    while !rest.is_empty() {
        let (at, together) = layout.place(x, y);
        let (part, after) = rest.split_at_mut(rest.len().min(size(together)));
        x += part.len() as u64;
        runs.push((size(at), part));
        rest = after;
    }
    runs
}

/// Cuts `len` units of `bytes` bytes each into the pieces that land one at a time: at most 16,
/// of 256 bytes or more.
fn pieces(len: u64, bytes: u64) -> Vec<Range<u64>> {
    const MOST: u64 = 16;
    const LEAST: u64 = 256;
    let units = len.div_ceil(MOST).max(LEAST.div_ceil(bytes.max(1)));
    // Whole words, so that a word is never seen half written.
    let units = if bytes == 1 { units.next_multiple_of(8) } else { units };
    (0..len.div_ceil(units)).map(|i| i * units..((i + 1) * units).min(len)).collect()
}

/// The parts of `ranges` outside `gone`.
fn without(ranges: &[Range<u64>], gone: &Range<u64>) -> Vec<Range<u64>> {
    let parts = ranges.iter().flat_map(|r| [r.start..r.end.min(gone.start), r.start.max(gone.end)..r.end]);
    parts.filter(|r| !r.is_empty()).collect()
}

fn draw(below: usize, out: &mut Outbox<'_, Gpu>) -> usize {
    size(out.draw(0..below as u64))
}

/// A length inside memory that is mapped here.
fn size(n: u64) -> usize {
    usize::try_from(n).expect("a 64-bit target")
}

#[cfg(test)]
mod tests {
    use core::slice::from_ref;

    use super::{pieces, without};

    #[test]
    fn pieces_cover_the_whole_and_no_more() {
        for (len, bytes) in [(1, 1), (64, 1), (257, 1), (4096, 1), (1 << 20, 1), (5, 160), (1350, 9600)] {
            let cut = pieces(len, bytes);
            assert!(cut.len() <= 16, "{len}");
            assert_eq!((cut[0].start, cut[cut.len() - 1].end), (0, len));
            assert!(cut.windows(2).all(|w| w[0].end == w[1].start), "{len}");
        }
    }

    #[test]
    fn a_part_that_comes_back_leaves_the_rest_away() {
        assert_eq!(without(from_ref(&(0..100)), &(20..30)), [0..20, 30..100]);
        assert_eq!(without(&[0..100, 200..300], &(0..250)), vec![250..300]);
        assert_eq!(without(from_ref(&(10..20)), &(0..100)), []);
    }
}
