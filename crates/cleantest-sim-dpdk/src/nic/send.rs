//! The transmit side: the ring of packets handed over, their way onto the cable, and when the
//! driver gives them back.

use core::mem;
use std::collections::VecDeque;

use cleantest_sim::{device::Outbox, fabric::Parcel};

use super::{DpdkNic, Link, Place, Step, Tx, Work, receive::padded};
use crate::{
    model::{ETHER_HEADER, Reclaim},
    pool::Packet,
};

/// A packet handed to the port.
#[derive(Debug)]
pub(crate) struct Outgoing {
    pub(crate) packet: Packet,
    /// Where its bytes are; `None` where some are in memory the card does not reach.
    pub(crate) places: Option<Vec<Place>>,
    pub(crate) len: usize,
    /// How many descriptors it takes: one for each of its buffers.
    pub(crate) descriptors: usize,
}

#[derive(Debug)]
struct Sent {
    number: u64,
    outgoing: Outgoing,
    /// The card is done with its bytes.
    gone: bool,
    /// The driver asked the card to tell it when this one is gone.
    told: bool,
}

/// A transmit queue that was set up.
#[derive(Debug)]
pub(super) struct TxQueue {
    size: usize,
    ring: VecDeque<Sent>,
    in_ring: usize,
    untold: usize,
    run: u32,
    next: u64,
    pub(super) runs: bool,
}

impl TxQueue {
    pub(super) const fn new(size: usize) -> Self {
        Self {
            size,
            ring: VecDeque::new(),
            in_ring: 0,
            untold: 0,
            run: 0,
            next: 0,
            runs: false,
        }
    }
    /// Stops the queue, and answers every packet it held.
    pub(super) fn stop(&mut self) -> Vec<Packet> {
        self.runs = false;
        self.run += 1;
        (self.in_ring, self.untold) = (0, 0);
        mem::take(&mut self.ring).into_iter().map(|s| s.outgoing.packet).collect()
    }
    /// Takes the first `n` packets off the ring.
    fn free(&mut self, n: usize, freed: &mut Vec<Packet>) {
        for sent in self.ring.drain(..n) {
            self.in_ring -= sent.outgoing.descriptors;
            freed.push(sent.outgoing.packet);
        }
    }
    fn push(&mut self, outgoing: Outgoing) -> u64 {
        let number = self.next;
        self.next += 1;
        self.in_ring += outgoing.descriptors;
        self.ring.push_back(Sent {
            number,
            outgoing,
            gone: false,
            told: false,
        });
        number
    }
    /// Takes what fits of `packets`, as the driver does, and answers their numbers.
    fn take(&mut self, how: Reclaim, packets: Vec<Outgoing>, freed: &mut Vec<Packet>) -> Vec<u64> {
        let mut taken = Vec::new();
        match how {
            Reclaim::ByCompletion(every) => {
                let told = self.ring.iter().take_while(|s| s.gone).enumerate().filter(|(_, s)| s.told).last();
                if let Some(last) = told.map(|(i, _)| i) {
                    self.free(last + 1, freed);
                }
                for packet in packets {
                    if self.in_ring + packet.descriptors > self.size {
                        break;
                    }
                    taken.push(self.push(packet));
                    self.untold += 1;
                }
                if self.untold >= every
                    && let Some(last) = self.ring.back_mut()
                {
                    last.told = true;
                    self.untold = 0;
                }
            }
            Reclaim::WhenShort(chunk) => {
                // One descriptor is never used: a full ring would look empty.
                let size = self.size - 1;
                for (i, packet) in packets.into_iter().enumerate() {
                    let short = i % chunk == 0 && size - self.in_ring < chunk;
                    if short && self.ring.iter().take_while(|s| s.gone).take(chunk).count() == chunk {
                        self.free(chunk, freed);
                    }
                    if self.in_ring + packet.descriptors > size {
                        break;
                    }
                    taken.push(self.push(packet));
                }
            }
        }
        taken
    }
}

impl DpdkNic {
    /// Hands packets to a queue. It answers how many the port took, from the front, and the
    /// packets sent before that the driver gives back meanwhile.
    pub(crate) fn transmit(&mut self, queue: u16, packets: Vec<Outgoing>, out: &mut Outbox<'_, Self>) -> (usize, Vec<Packet>) {
        let mut freed = Vec::new();
        let Some(q) = self.tx.get_mut(usize::from(queue)).and_then(Option::as_mut).filter(|q| q.runs) else {
            return (0, freed);
        };
        let lengths: Vec<u64> = packets.iter().map(|p| p.len as u64).collect();
        let taken = q.take(self.model.reclaim, packets, &mut freed);
        let run = q.run;
        if !self.model.checks_length {
            self.stats.opackets += taken.len() as u64;
            self.stats.obytes += lengths[..taken.len()].iter().sum::<u64>();
        }
        for &number in &taken {
            out.in_order(("leave", queue.into()), self.latency, Work(Step::Leave { queue, run, number }));
        }
        (taken.len(), freed)
    }

    /// The card reads a packet and puts it on the wire.
    pub(super) fn leave(&mut self, queue: u16, run: u32, number: u64, out: &mut Outbox<'_, Self>) {
        let Some(q) = self.tx.get_mut(usize::from(queue)).and_then(Option::as_mut).filter(|q| q.run == run) else {
            return;
        };
        let Some(sent) = q.ring.iter_mut().find(|s| s.number == number) else { return };
        let mut lost = false;
        match out.reach::<Tx>() {
            None => {}
            Some(Tx::Drop) => lost = true,
            Some(Tx::Delay(by)) => return out.again(by, Work(Step::Leave { queue, run, number })),
        }
        let len = sent.outgoing.len;
        let mut frame = Vec::with_capacity(len);
        let reached = sent.outgoing.places.as_ref().map(|places| places.iter().for_each(|p| p.read(&mut frame)));
        sent.gone = true;
        let too_long = self.model.checks_length && len > usize::from(self.mtu) + ETHER_HEADER;
        if reached.is_none() || too_long {
            self.stats.oerrors += 1;
            return;
        }
        let frame = padded(frame);
        if self.model.checks_length {
            self.stats.opackets += 1;
            self.stats.obytes += frame.len() as u64;
        }
        if out.reach::<Link>().is_some() {
            self.set_link(false);
        }
        if lost || !self.has_link() {
            return;
        }
        if let Ok(mut parcel) = Parcel::frame(frame) {
            // What the program puts on one queue stays in order, whatever is in it.
            parcel.flow = queue.into();
            out.send(self.end, parcel);
        }
    }
}
