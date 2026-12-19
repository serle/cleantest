//! The receive side: descriptors, a frame's way into their buffers, and the burst that takes it.
//!
//! ```text
//!  posted ──a frame arrives──► arrived ──its bytes land, piece by piece──► whole ──burst──► the program
//!    ▲                                                                                        │
//!    └────────────── new buffers from the pool, when the driver refills ◄──────────── used ───┘
//! ```

use core::{mem, time::Duration};
use std::collections::VecDeque;

use cleantest_sim::{
    device::{Outbox, Window},
    fabric::{Body, Parcel},
};

use super::{DpdkNic, Errno, Place, Rx, Step, Work};
use crate::{
    model::{ETHER_HEADER, Refilled, SHORTEST},
    pool::Packet,
};

/// Between two pieces of one frame.
const LANDING: Window = Window::new(Duration::ZERO, Duration::from_nanos(100));
/// The most pieces a frame lands in.
const PIECES: u64 = 4;

/// One buffer of a descriptor: which of the queue's pools it is from, where its data starts, and
/// how many bytes of a frame it takes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Part {
    pub(crate) pool: usize,
    pub(crate) headroom: u16,
    pub(crate) takes: u16,
}

/// How a queue lays frames out.
#[derive(Clone, Debug)]
pub(crate) struct Layout {
    /// The buffers of one descriptor, in the order a frame fills them.
    pub(crate) parts: Vec<Part>,
    pub(crate) descriptors: usize,
    /// A buffer is replaced as it is taken, and not with others later.
    pub(crate) exchanges: bool,
    /// A frame may take several descriptors.
    pub(crate) chains: bool,
    /// The driver can program it: where not, the port does not start.
    pub(crate) startable: bool,
}

impl Layout {
    /// The pool of each packet the queue holds when it is full, in order.
    pub(crate) fn needs(&self) -> impl Iterator<Item = usize> {
        (0..self.descriptors).flat_map(|_| self.parts.iter().map(|p| p.pool))
    }
    /// The bytes one descriptor takes.
    fn takes(&self) -> usize {
        self.parts.iter().map(|p| usize::from(p.takes)).sum()
    }
}

/// A packet a descriptor holds, and where the card writes its data; `None` where the card does
/// not reach it.
#[derive(Clone, Debug)]
pub(crate) struct Buffer {
    pub(crate) packet: Packet,
    pub(crate) place: Option<Place>,
}

/// One buffer's part of a frame, as the program is told it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Segment {
    pub(crate) packet: Packet,
    pub(crate) headroom: u16,
    pub(crate) len: u16,
}

/// A frame in its descriptors' buffers.
#[derive(Debug)]
struct Arrived {
    number: u64,
    /// Every buffer of its descriptors, in order, and how many of the frame's bytes each has.
    buffers: Vec<(Buffer, u16)>,
    len: usize,
    whole: bool,
}

/// A receive queue that was set up.
#[derive(Debug)]
pub(super) struct RxQueue {
    pub(super) layout: Layout,
    posted: VecDeque<Vec<Buffer>>,
    arrived: VecDeque<Arrived>,
    /// What a start that failed for want of more took.
    pub(super) stranded: Vec<Packet>,
    refilled: Refilled,
    /// Distinguishes the frames of one run from those of the one before a stop.
    run: u32,
    next: u64,
    pub(super) runs: bool,
}

impl RxQueue {
    pub(super) fn new(layout: Layout) -> Self {
        Self {
            layout,
            posted: VecDeque::new(),
            arrived: VecDeque::new(),
            stranded: Vec::new(),
            refilled: Refilled::default(),
            run: 0,
            next: 0,
            runs: false,
        }
    }
    /// Fills the queue and lets it run. `buffers` are what [`Layout::needs`] named, in order.
    pub(super) fn start(&mut self, buffers: &[Buffer]) {
        self.posted = buffers.chunks(self.layout.parts.len()).map(<[Buffer]>::to_vec).collect();
        self.refilled = Refilled::default();
        self.runs = true;
    }
    /// Stops the queue, and answers every packet it held.
    pub(super) fn stop(&mut self) -> Vec<Packet> {
        self.runs = false;
        self.run += 1;
        let posted = mem::take(&mut self.posted).into_iter().flatten();
        let arrived = mem::take(&mut self.arrived).into_iter().flat_map(|a| a.buffers).map(|(b, _)| b);
        posted.chain(arrived).map(|b| b.packet).collect()
    }
}

/// A run of a frame's bytes that lands together.
#[derive(Debug)]
pub(crate) struct Landing {
    queue: u16,
    run: u32,
    number: u64,
    from: usize,
    bytes: Vec<u8>,
    last: bool,
}

impl DpdkNic {
    /// A frame comes off the wire: one for nobody here, it leaves to the others at its end.
    pub(super) fn offered(&mut self, parcel: Parcel, out: &mut Outbox<'_, Self>) -> Option<Parcel> {
        let Body::Frame(frame) = &parcel.body else { return Some(parcel) };
        if !self.started || !self.wants(frame) {
            return Some(parcel);
        }
        let now = Window::new(Duration::ZERO, Duration::ZERO);
        out.in_order(("arrive", 0), now, Work(Step::Arrive(frame.to_vec())));
        None
    }

    /// The port looks at a frame, and gives it buffers if it has them.
    pub(super) fn take_in(&mut self, frame: Vec<u8>, out: &mut Outbox<'_, Self>) {
        if !self.started || !self.has_link() || self.deaf_until.is_some_and(|until| out.now() < until) {
            return;
        }
        match out.reach::<Rx>() {
            None => {}
            Some(Rx::Drop) => return,
            Some(Rx::Delay(by)) => return out.again(by, Work(Step::Arrive(frame))),
            Some(Rx::Damage) => {
                self.stats.ierrors += 1;
                return;
            }
        }
        if frame.len() > usize::from(self.mtu) + ETHER_HEADER {
            return;
        }
        let Some(number) = self.queue_for(&frame) else { return };
        let Some(Some(queue)) = self.rx.get_mut(usize::from(number)) else { return };
        let len = frame.len();
        let descriptors = len.div_ceil(queue.layout.takes());
        if descriptors > 1 && !queue.layout.chains {
            // The MTU was raised past what the buffers take.
            self.stats.ierrors += 1;
            return;
        }
        let has = queue.posted.len().saturating_sub(self.model.idle_descriptors);
        let lacks = !queue.runs || has < descriptors;
        if self.model.counts_missed {
            self.stats.ibytes += len as u64;
            let count = if lacks { &mut self.stats.imissed } else { &mut self.stats.ipackets };
            *count += 1;
        }
        if lacks {
            return;
        }
        let parts = queue.layout.parts.iter().cycle();
        let mut left = len;
        let buffers = queue.posted.drain(..descriptors).flatten().zip(parts).map(|(buffer, part)| {
            let here = part.takes.min(u16::try_from(left).unwrap_or(u16::MAX));
            left -= usize::from(here);
            (buffer, here)
        });
        let arrived = Arrived {
            number: queue.next,
            buffers: buffers.collect(),
            len,
            whole: false,
        };
        let (run, at) = (queue.run, queue.next);
        queue.next += 1;
        queue.arrived.push_back(arrived);
        let mut from = 0;
        let pieces = out.draw(1..PIECES + 1);
        for piece in 1..=pieces {
            let last = piece == pieces;
            let some = usize::try_from(out.draw(0..(len - from + 1) as u64)).unwrap_or(0);
            let to = if last { len } else { from + some };
            let landing = Landing {
                queue: number,
                run,
                number: at,
                from,
                bytes: frame[from..to].to_vec(),
                last,
            };
            out.in_order(("land", number.into()), LANDING, Work(Step::Land(landing)));
            from = to;
        }
    }

    /// A piece of a frame reaches its buffers; the last makes the frame the program's to take.
    pub(super) fn land(&mut self, landing: &Landing) {
        let Some(Some(queue)) = self.rx.get_mut(usize::from(landing.queue)) else { return };
        if queue.run != landing.run {
            return;
        }
        let parts = queue.layout.parts.iter().cycle();
        let Some(arrived) = queue.arrived.iter_mut().find(|a| a.number == landing.number) else { return };
        let mut start = 0;
        for ((buffer, has), part) in arrived.buffers.iter().zip(parts) {
            let end = start + usize::from(*has);
            let (from, to) = (landing.from.max(start), (landing.from + landing.bytes.len()).min(end));
            if from < to
                && let Some(place) = &buffer.place
            {
                place.write(usize::from(part.headroom) + from - start, &landing.bytes[from - landing.from..to - landing.from]);
            }
            start = end;
        }
        arrived.whole = landing.last;
    }

    fn rx_queue(&mut self, queue: u16) -> Option<&mut RxQueue> {
        self.rx.get_mut(usize::from(queue))?.as_mut().filter(|q| q.runs)
    }

    /// How many new buffers the driver asks its pool for as it looks at the queue.
    pub(crate) fn refill(&mut self, queue: u16) -> usize {
        let refill = self.model.refill;
        match self.rx_queue(queue) {
            Some(q) if !q.layout.exchanges => refill.wants(q.refilled, q.layout.descriptors),
            _ => 0,
        }
    }
    /// Takes the buffers [`refill`](Self::refill) asked for.
    pub(crate) fn refilled(&mut self, queue: u16, buffers: Vec<Buffer>) {
        if let Some(q) = self.rx_queue(queue) {
            q.refilled.add(buffers.len(), q.layout.descriptors);
            q.posted.extend(buffers.into_iter().map(|b| vec![b]));
        }
    }
    /// The pool had fewer than `wanted`.
    pub(crate) const fn refill_failed(&mut self, wanted: usize) {
        self.stats.rx_nombuf += wanted as u64;
    }

    /// The pools of the buffers the next whole frame is in, where they are replaced as it is
    /// taken; empty where they are not. `None`, no frame is whole.
    pub(crate) fn next_frame(&mut self, queue: u16) -> Option<Vec<usize>> {
        let q = self.rx_queue(queue)?;
        let next = q.arrived.front().filter(|a| a.whole)?;
        if !q.layout.exchanges {
            return Some(Vec::new());
        }
        let filled = next.buffers.iter().zip(q.layout.parts.iter().cycle()).filter(|((_, has), _)| *has > 0);
        Some(filled.map(|(_, part)| part.pool).collect())
    }

    /// Takes the next whole frame, `instead` in place of its buffers.
    pub(crate) fn take_frame(&mut self, queue: u16, instead: Vec<Buffer>) -> Vec<Segment> {
        let Some(q) = self.rx_queue(queue) else { return Vec::new() };
        let Some(arrived) = q.arrived.pop_front() else { return Vec::new() };
        let each = q.layout.parts.len();
        let mut instead = instead.into_iter();
        let (mut segments, mut back) = (Vec::new(), Vec::new());
        for ((buffer, has), part) in arrived.buffers.into_iter().zip(q.layout.parts.iter().cycle()) {
            if has == 0 {
                back.push(buffer);
                continue;
            }
            segments.push(Segment {
                packet: buffer.packet,
                headroom: part.headroom,
                len: has,
            });
            back.extend(instead.next());
        }
        if q.layout.exchanges {
            q.posted.extend(back.chunks(each).map(<[Buffer]>::to_vec));
        } else {
            q.refilled.used += segments.len();
        }
        if !self.model.counts_missed {
            self.stats.ipackets += 1;
            self.stats.ibytes += arrived.len as u64;
        }
        segments
    }

    /// Throws the next whole frame away, as a driver whose pool has no buffer to replace it
    /// with: its own buffers are posted again.
    pub(crate) fn drop_frame(&mut self, queue: u16) {
        self.stats.rx_nombuf += 1;
        let Some(q) = self.rx_queue(queue) else { return };
        if let Some(arrived) = q.arrived.pop_front() {
            let buffers: Vec<Buffer> = arrived.buffers.into_iter().map(|(b, _)| b).collect();
            q.posted.extend(buffers.chunks(q.layout.parts.len()).map(<[Buffer]>::to_vec));
        }
    }

    /// Stops one queue of a started port, and answers the packets it held.
    pub(crate) fn stop_rx_queue(&mut self, queue: u16) -> Result<Vec<Packet>, Errno> {
        let stops = self.model.stops_queue;
        let q = self.known_rx(queue)?;
        match (q.runs, stops) {
            (false, _) => Ok(Vec::new()),
            (true, false) => Err(libc::EINVAL),
            (true, true) => Ok(q.stop()),
        }
    }
    /// What a stopped queue needs to run again; `None` for one that runs.
    pub(crate) fn layout_at_start(&mut self, queue: u16) -> Result<Option<Layout>, Errno> {
        let q = self.known_rx(queue)?;
        Ok((!q.runs).then(|| q.layout.clone()))
    }
    /// Starts a stopped queue.
    pub(crate) fn start_rx_queue(&mut self, queue: u16, buffers: &[Buffer]) -> Result<(), Errno> {
        self.known_rx(queue)?.start(buffers);
        Ok(())
    }
    /// A queue of a started port.
    fn known_rx(&mut self, queue: u16) -> Result<&mut RxQueue, Errno> {
        if !self.started {
            return Err(libc::EINVAL);
        }
        self.rx.get_mut(usize::from(queue)).and_then(Option::as_mut).ok_or(libc::EINVAL)
    }
}

/// A frame as a cable carries it: padded to the shortest there is.
pub(super) fn padded(mut frame: Vec<u8>) -> Vec<u8> {
    if frame.len() < SHORTEST {
        frame.resize(SHORTEST, 0);
    }
    frame
}
