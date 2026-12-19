//! The half of a pair that asks: its requests leave in trains, wait for the peer's word, and
//! complete in the order they were posted.
//!
//! ```text
//!  post ─► read ─► leaves, train by train ─► the peer's word ─► completes, behind those before it
//!                     ▲      │ nobody answers: a timer, one for each pair
//!                     │      │ the peer has no receive: a wait of its choice
//!                     └──────┘ the peer misses some: at once
//!                   from the first request not done, until the tries run out: `RETRY_EXC_ERR`
//! ```
//!
//! The card reads a request's memory as each train leaves: what the program stores meanwhile is
//! sent. A pair whose tries run out does not know whether its request was done.

use core::{mem, time::Duration};

use cleantest_sim::{
    device::{Outbox, Window, WorkId},
    fabric::LinkAddress,
};
use devlib_ibverbs::abi::{ibv_access_flags as Access, ibv_qp_state as State, ibv_wc_status as Status};
use worldports::Timestamp;

use super::{
    Device, Port, RdmaNic, Step, Wc, Work,
    driven::Piece,
    memory::{Reach, into_registration},
    pairs::{Pair, Request, Sent, Verb, ended, flushed_receive},
    queues::Done,
    wire::{Between, Place, Roce, Told, Train, What, any_of, cut, part},
};

/// How a request ended.
#[derive(Clone, Debug)]
pub(super) enum End {
    /// Done: how many bytes it brought back, and those not in the program's memory yet.
    Done { brought: u64, held: Vec<u8> },
    /// Not done: the status, and the vendor's code.
    Failed(Status, u32),
}

impl End {
    const DONE: Self = Self::Done { brought: 0, held: Vec::new() };
}

/// How a pair whose requests get no answer goes on.
#[derive(Clone, Copy, Debug)]
struct Tries {
    /// How long each waits; `None` for good.
    step: Option<Duration>,
    left: u8,
}

/// Where a pair is with its requests.
#[derive(Debug, Default)]
pub(super) struct Asking {
    /// What leaves next.
    next: Place,
    /// The work that has it leave.
    leaving: Option<WorkId>,
    /// It sends nothing: it waits for the peer to have a receive, or for good.
    rests: bool,
    /// The end of that wait, or of the one for an answer.
    timer: Option<WorkId>,
    tries: Option<Tries>,
    no_receive_left: Option<u8>,
    /// An answer is missing, and was asked for again.
    misses: bool,
    /// Bytes that came back are on their way into memory.
    landing: bool,
}

/// The longest answer the card puts into the completion itself, on a pair whose every request
/// completes, where the program reads the queue: the library copies it out otherwise.
const CARRIED: u64 = 32;
pub(super) const AT_ONCE: Window = Window::new(Duration::ZERO, Duration::ZERO);

pub(super) const fn total(pieces: &[Piece]) -> u64 {
    let (mut sum, mut i) = (0, 0);
    while i < pieces.len() {
        sum += pieces[i].len as u64;
        i += 1;
    }
    sum
}

impl Pair {
    /// The request that leaves next, and from which byte: `None` while none may.
    fn next_out(&self) -> Option<(usize, u64)> {
        let next = self.ask.next;
        let (i, sent) = self.sends.iter().enumerate().skip(self.index(next.seq)).find(|(_, s)| !matches!(s.end, Some(End::Done { .. })))?;
        // Nothing is sent behind a request that failed.
        if sent.end.is_some() {
            return None;
        }
        if sent.request.verb.brings_back() {
            let out = self.sends.iter().take(i).filter(|s| s.request.verb.brings_back() && s.end.is_none()).count();
            if out >= usize::from(self.attr.max_rd_atomic.max(1)) {
                return None;
            }
        }
        Some((i, if sent.seq == next.seq { next.offset } else { 0 }))
    }
    /// The first request the peer has not answered, of those that left.
    fn oldest_out(&self) -> Option<&Sent> {
        self.sends.iter().find(|s| s.left && s.end.is_none() && !s.answered)
    }
    /// Where request `seq` is in the queue, whose requests are numbered one after the other; the
    /// first for one that is gone.
    fn index(&self, seq: u64) -> usize {
        let first = self.sends.front().map_or(0, |s| s.seq);
        usize::try_from(seq.saturating_sub(first)).unwrap_or(usize::MAX)
    }
    fn sent(&mut self, seq: u64) -> Option<&mut Sent> {
        let i = self.index(seq);
        self.sends.get_mut(i).filter(|s| s.seq == seq)
    }
}

impl RdmaNic {
    /// The memory of a request's own pieces, where its keys allow `need`.
    pub(super) fn pieces(&self, pair: u32, domain: usize, pieces: &[Piece], need: Access) -> Option<Vec<Reach>> {
        let used = pieces.iter().filter(|p| p.len > 0);
        used.map(|p| self.reach(pair, domain, p.key, (p.addr, p.len.into()), need)).collect()
    }

    /// Has the pair's next train leave once the card has read its request and the line is free.
    pub(super) fn send_next(&mut self, number: u32, out: &mut Outbox<'_, Self>) {
        let end = self.end;
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        if pair.state() != State::RTS || pair.ask.rests || pair.ask.leaving.is_some() {
            return;
        }
        if let Some((i, _)) = pair.next_out() {
            let at = out.line_free(end).max(pair.sends[i].ready);
            pair.ask.leaving = Some(out.at(at, Work(Step::Leave { pair: number })));
        }
    }

    /// The pair's next train leaves.
    pub(super) fn leave(&mut self, number: u32, out: &mut Outbox<'_, Self>) {
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        pair.ask.leaving = None;
        let Some((i, offset)) = pair.next_out() else { return };
        let (domain, psn, peer, mtu) = (pair.domain, pair.attr.sq_psn, pair.peer, pair.attr.path_mtu);
        let sent = &mut pair.sends[i];
        let (seq, first) = (sent.seq, !mem::replace(&mut sent.left, true));
        let request = sent.request.clone();
        if first {
            if out.reach::<Device>().is_some() {
                return self.die(out);
            }
            if out.reach::<Port>().is_some() {
                self.set_port(false, out);
            }
        }
        match request.verb {
            Verb::Bind { window, region, key, range, access } => {
                let bound = self.bind(number, domain, window, region, key, range, access);
                return self.ends(number, seq, if bound { End::DONE } else { End::Failed(Status::MW_BIND_ERR, 0) }, out);
            }
            Verb::Invalidate { key } => {
                let gone = self.invalidate(domain, key);
                return self.ends(number, seq, if gone { End::DONE } else { End::Failed(Status::LOC_QP_OP_ERR, 0) }, out);
            }
            _ => {}
        }
        let Some(peer) = peer else { return };
        let live = self.is_live();
        if !live && self.model.measured.own_port_waits && self.has_address(&peer.address) {
            return self.rest_for_good(number, out);
        }
        let whole = request.inline.as_ref().map_or_else(|| total(&request.pieces), |b| b.len() as u64);
        let asks = request.verb.brings_back();
        let len = if asks { 0 } else { self.train(mtu, whole - offset, out) };
        let Some(bytes) = self.bytes_of(number, domain, &request, offset, len) else {
            return self.ends(number, seq, End::Failed(Status::LOC_PROT_ERR, 0), out);
        };
        let train = Train {
            between: Between { from: number, to: peer.pair, psn },
            at: Place { seq, offset },
            whole,
            verb: request.verb,
            solicited: request.solicited,
            bytes,
        };
        let left = if live { self.say((peer.from, peer.address), mtu, Roce::Train(train), out) } else { out.now() };
        if let Some(pair) = self.pairs.get_mut(&number) {
            let offset = offset + len;
            pair.ask.next = if asks || offset == whole { Place { seq: seq + 1, offset: 0 } } else { Place { seq, offset } };
        }
        self.wait_for(number, seq, left, out);
        self.send_next(number, out);
    }

    /// The `len` bytes of a request from `offset` on, as they are now.
    fn bytes_of(&self, number: u32, domain: usize, request: &Request, offset: u64, len: u64) -> Option<Vec<u8>> {
        if let Some(inline) = &request.inline {
            let from = usize::try_from(offset).ok()?;
            return inline.get(from..from + usize::try_from(len).ok()?).map(<[u8]>::to_vec);
        }
        let from = self.pieces(number, domain, &part(&request.pieces, offset, len), Access::default())?;
        Some(from.iter().flat_map(Reach::read).collect())
    }

    /// The pair's requests wait for good.
    fn rest_for_good(&mut self, number: u32, out: &mut Outbox<'_, Self>) {
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        pair.ask.rests = true;
        if let Some(timer) = pair.ask.timer.take() {
            out.cancel(timer);
        }
    }

    /// Waits from `since` on for an answer to `seq`, which just left: one timer for each pair, of
    /// its oldest request with no answer.
    fn wait_for(&mut self, number: u32, seq: u64, since: Timestamp, out: &mut Outbox<'_, Self>) {
        let tries = self.tries(number, out);
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        if pair.ask.timer.is_some() && pair.oldest_out().is_none_or(|s| s.seq != seq) {
            return;
        }
        if let Some(timer) = pair.ask.timer.take() {
            out.cancel(timer);
        }
        if let Some(step) = tries.and_then(|t| t.step) {
            pair.ask.timer = Some(out.at(since + step, Work(Step::Silence { pair: number })));
        }
    }

    /// The tries the pair has left for its oldest request.
    fn tries(&mut self, number: u32, out: &mut Outbox<'_, Self>) -> Option<Tries> {
        let model = self.model;
        let pair = self.pairs.get_mut(&number)?;
        let (timeout, left) = (pair.attr.timeout, pair.attr.retry_cnt);
        Some(*pair.ask.tries.get_or_insert_with(|| Tries {
            step: model.dead_peer(timeout, left).map(|w| out.draw_from(w) / (u32::from(left) + 1)),
            left,
        }))
    }

    /// The peer said something new: its tries start again, and so does the wait for the rest.
    fn heard(&mut self, number: u32, out: &mut Outbox<'_, Self>) {
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        (pair.ask.tries, pair.ask.no_receive_left, pair.ask.misses) = (None, None, false);
        if pair.ask.rests {
            return;
        }
        if let Some(timer) = pair.ask.timer.take() {
            out.cancel(timer);
        }
        if let Some(seq) = pair.oldest_out().map(|s| s.seq) {
            self.wait_for(number, seq, out.now(), out);
        }
    }

    /// No answer came in time.
    pub(super) fn silence(&mut self, number: u32, out: &mut Outbox<'_, Self>) {
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        pair.ask.timer = None;
        pair.ask.misses = false;
        if let Some(from) = pair.oldest_out().map(Sent::missing) {
            self.again(number, from, out);
        }
    }

    /// Sends again from `from` on, until the pair's tries run out.
    fn again(&mut self, number: u32, from: Place, out: &mut Outbox<'_, Self>) {
        let model = self.model;
        let Some(tries) = self.tries(number, out) else { return };
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        if tries.left == 0 {
            if pair.attr.retry_cnt == 0 && model.measured.unretried.is_none() {
                return self.rest_for_good(number, out);
            }
            let oldest = pair.oldest_out().map_or(from.seq, |s| s.seq);
            return self.ends(number, oldest, End::Failed(Status::RETRY_EXC_ERR, model.no_answer), out);
        }
        pair.ask.tries = Some(Tries { left: tries.left - 1, ..tries });
        pair.ask.next = from;
        self.send_next(number, out);
    }

    /// The peer has no receive for what is at `from`: it is sent again after the wait it asks for.
    fn no_receive(&mut self, number: u32, from: Place, timer: u8, out: &mut Outbox<'_, Self>) {
        /// `rnr_retry`'s value for "without end".
        const FOR_GOOD: u8 = 7;
        let model = self.model;
        let Some(pair) = self.pairs.get_mut(&number).filter(|p| !p.ask.rests) else { return };
        let tries = pair.attr.rnr_retry;
        let left = pair.ask.no_receive_left.unwrap_or(tries);
        if left == 0 {
            let (why, vendor) = model.facts.no_receive;
            return self.ends(number, from.seq, End::Failed(why, vendor), out);
        }
        pair.ask.no_receive_left = Some(if tries == FOR_GOOD { left } else { left - 1 });
        (pair.ask.next, pair.ask.rests, pair.ask.tries) = (from, true, None);
        for waits in [pair.ask.timer.take(), pair.ask.leaving.take()].into_iter().flatten() {
            out.cancel(waits);
        }
        let wait = out.draw_from(model.no_receive_wait(timer));
        pair.ask.timer = Some(out.at(out.now() + wait, Work(Step::Resume { pair: number })));
    }

    /// The wait for a receive is over.
    pub(super) fn resume(&mut self, number: u32, out: &mut Outbox<'_, Self>) {
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        (pair.ask.rests, pair.ask.timer) = (false, None);
        self.send_next(number, out);
    }

    /// The peer's word is here.
    pub(super) fn told(&mut self, from: LinkAddress, told: &Told, out: &mut Outbox<'_, Self>) {
        let Told { between, at, ref what } = *told;
        let number = between.to;
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        let known = pair.peer.is_some_and(|p| (p.address, p.pair) == (from, between.from)) && pair.attr.sq_psn == between.psn;
        if !known || pair.state() != State::RTS {
            return;
        }
        let through = if matches!(what, What::Done) { at.seq + 1 } else { at.seq };
        let (mut news, mut missing) = (false, None);
        for sent in pair.sends.iter_mut().take_while(|s| s.seq < through).filter(|s| s.end.is_none() && !s.answered) {
            if sent.request.verb.brings_back() {
                // Its answer went first, and is lost.
                missing = Some(sent.missing());
                break;
            }
            sent.end = Some(End::DONE);
            news = true;
        }
        if news {
            self.heard(number, out);
        }
        match (missing, what) {
            (Some(from), _) => self.misses(number, from, out),
            (None, What::Done) => {}
            (None, What::Bytes(bytes)) => self.came_back(number, at, bytes.clone(), out),
            (None, What::NoReceive(timer)) => self.no_receive(number, at, *timer, out),
            (None, What::Refused(why)) => self.ends(number, at.seq, End::Failed(*why, 0), out),
            (None, What::Expected) => self.again(number, at, out),
        }
        self.settle(number, out);
        self.send_next(number, out);
    }

    /// An answer is missing from `from` on: it is asked for again, once.
    fn misses(&mut self, number: u32, from: Place, out: &mut Outbox<'_, Self>) {
        if self.pairs.get_mut(&number).is_some_and(|p| !mem::replace(&mut p.ask.misses, true)) {
            self.again(number, from, out);
        }
    }

    /// Bytes a request asked for are here.
    fn came_back(&mut self, number: u32, at: Place, mut bytes: Vec<u8>, out: &mut Outbox<'_, Self>) {
        let Some(sent) = self.pairs.get_mut(&number).and_then(|p| p.sent(at.seq)) else { return };
        if sent.answered || sent.end.is_some() || !sent.request.verb.brings_back() {
            return;
        }
        if at.offset > sent.got {
            let from = sent.missing();
            return self.misses(number, from, out);
        }
        let seen = usize::try_from(sent.got - at.offset).unwrap_or(usize::MAX);
        if seen > 0 && seen >= bytes.len() {
            return;
        }
        bytes.drain(..seen);
        let (offset, whole) = (sent.got, total(&sent.request.pieces));
        sent.got += bytes.len() as u64;
        sent.answered = sent.got >= whole;
        if whole <= CARRIED {
            sent.held.extend(bytes);
        } else {
            let base = sent.request.pieces.first().map_or(0, |p| into_registration(&self.regions, &self.windows, p.key, p.addr));
            sent.chunks.extend(cut(base, offset, bytes, out));
        }
        sent.close();
        self.heard(number, out);
        self.land_back(number, out);
    }

    /// Has the next bytes that came back land.
    fn land_back(&mut self, number: u32, out: &mut Outbox<'_, Self>) {
        let Some(pair) = self.pairs.get_mut(&number).filter(|p| !p.ask.landing) else { return };
        if let Some(takes) = pair.sends.iter().take_while(|s| s.left).find_map(|s| s.chunks.first()).map(|c| c.takes) {
            pair.ask.landing = true;
            let life = pair.life;
            out.in_order(("back", number.into()), takes, Work(Step::LandBack { pair: number, life }));
        }
    }

    /// Some bytes that came back reach the program's memory, in any order within one request.
    pub(super) fn landed_back(&mut self, number: u32, life: u32, out: &mut Outbox<'_, Self>) {
        let Some(pair) = self.pairs.get_mut(&number).filter(|p| p.life == life) else { return };
        pair.ask.landing = false;
        let domain = pair.domain;
        let Some(sent) = pair.sends.iter_mut().find(|s| !s.chunks.is_empty()) else { return };
        let Some(chunk) = any_of(&mut sent.chunks, out) else { return };
        let (seq, to) = (sent.seq, part(&sent.request.pieces, chunk.at, chunk.bytes.len() as u64));
        match self.pieces(number, domain, &to, Access::LOCAL_WRITE) {
            Some(to) => scatter(&to, &chunk.bytes),
            None => self.ends(number, seq, End::Failed(Status::LOC_PROT_ERR, 0), out),
        }
        if let Some(sent) = self.pairs.get_mut(&number).and_then(|p| p.sent(seq)) {
            sent.close();
        }
        self.settle(number, out);
        self.send_next(number, out);
        self.land_back(number, out);
    }

    /// Request `seq` ended, unless it had already.
    fn ends(&mut self, number: u32, seq: u64, end: End, out: &mut Outbox<'_, Self>) {
        if let Some(sent) = self.pairs.get_mut(&number).and_then(|p| p.sent(seq)) {
            sent.chunks.clear();
            sent.end.get_or_insert(end);
        }
        self.settle(number, out);
        self.send_next(number, out);
    }

    /// Completes the requests that ended, up to the first that did not: one that failed on its own
    /// card waits for those before it, which are still out.
    fn settle(&mut self, number: u32, out: &mut Outbox<'_, Self>) {
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        let life = pair.life;
        for sent in pair.sends.iter_mut().take_while(|s| s.end.is_some()) {
            if !mem::replace(&mut sent.settled, true) {
                let step = Step::Complete { pair: number, life, seq: sent.seq };
                out.in_order(("complete", number.into()), AT_ONCE, Work(step));
            }
        }
    }

    /// The first request of the pair completes, or ends the pair.
    pub(super) fn complete_first(&mut self, number: u32, life: u32, seq: u64, out: &mut Outbox<'_, Self>) {
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        if pair.state() != State::RTS || pair.life != life || pair.sends.front().is_none_or(|s| s.seq != seq) {
            return;
        }
        let mut told = true;
        let mut end = None;
        match out.reach::<Wc>() {
            None => {}
            Some(Wc::Delay(by)) => return out.again(by, Work(Step::Complete { pair: number, life, seq })),
            Some(Wc::Drop) => told = false,
            Some(Wc::Ends(why)) => end = Some(End::Failed(why, 0)),
        }
        let (domain, queue) = (pair.domain, pair.send_cq);
        let carries = pair.signal_all && self.completions.get(&queue).is_some_and(|q| q.driven.is_some());
        let Some(sent) = pair.sends.pop_front() else { return };
        let request = sent.request;
        let Some(mut end) = end.or(sent.end) else { return };
        let mut carried = None;
        if let End::Done { held, .. } = &mut end
            && !held.is_empty()
        {
            if carries {
                let mut bytes = mem::take(held);
                if !matches!(request.verb, Verb::Read { .. }) {
                    // An atomic's word is big-endian there, and in the machine's order in memory.
                    bytes.reverse();
                }
                carried = Some(bytes);
            } else {
                match self.pieces(number, domain, &request.pieces, Access::LOCAL_WRITE) {
                    Some(to) => scatter(&to, held),
                    None => end = End::Failed(Status::LOC_PROT_ERR, 0),
                }
            }
        }
        match end {
            End::Failed(why, vendor) => self.fail(number, &request, why, vendor, out),
            End::Done { brought, .. } => {
                let Some(pair) = self.pairs.get_mut(&number) else { return };
                pair.untold += 1;
                if request.signalled && told {
                    let places = mem::take(&mut pair.untold);
                    let mut done = ended(number, &request, Status::SUCCESS, 0, places);
                    done.wc.byte_len = u32::try_from(brought).unwrap_or(u32::MAX);
                    done.carried = carried;
                    self.complete(queue, done, out);
                }
            }
        }
    }

    /// A request failed: it completes whether or not it asked to, and the pair is in error.
    fn fail(&mut self, number: u32, request: &Request, why: Status, vendor: u32, out: &mut Outbox<'_, Self>) {
        let facts = self.model.facts;
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        let places = mem::take(&mut pair.untold) + 1;
        let (queue, context, at) = (pair.send_cq, pair.context, pair.at());
        pair.attr.qp_state = State::ERR;
        self.complete(queue, ended(number, request, why, vendor, places), out);
        if why == Status::RETRY_EXC_ERR
            && let Some(kind) = facts.dead_peer_event
        {
            self.raise(context, kind, at, out);
        }
        self.flush(number, out);
        if let Some(pair) = self.pairs.get_mut(&number) {
            pair.unaware = !facts.flushes_after_error;
        }
    }

    /// Ends everything posted to a pair in error with `WR_FLUSH_ERR`, each queue in its order.
    pub(super) fn flush(&mut self, number: u32, out: &mut Outbox<'_, Self>) {
        let receives_first = !self.model.facts.flushes_after_error;
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        pair.stop(out);
        let mut places = mem::take(&mut pair.untold);
        let (send_cq, recv_cq) = (pair.send_cq, pair.recv_cq);
        let sends: Vec<Done> = pair.sends.drain(..).map(|s| ended(number, &s.request, Status::WR_FLUSH_ERR, 0, mem::take(&mut places) + 1)).collect();
        // The receives of messages that were coming in are the first.
        let taken = pair.serve.take_receives();
        let posted = pair.receives.drain(..).map(|r| (r, true));
        let receives: Vec<Done> = taken.into_iter().chain(posted).map(|(r, own)| flushed_receive(number, r.wr_id, own)).collect();
        let both = if receives_first {
            [(recv_cq, receives), (send_cq, sends)]
        } else {
            [(send_cq, sends), (recv_cq, receives)]
        };
        for (queue, all) in both {
            for done in all {
                self.complete(queue, done, out);
            }
        }
    }
}

impl Pair {
    /// Takes back what the asking half has waiting.
    pub(super) fn stop(&mut self, out: &mut Outbox<'_, RdmaNic>) {
        let ask = mem::take(&mut self.ask);
        for work in [ask.leaving, ask.timer].into_iter().flatten() {
            out.cancel(work);
        }
    }
}

/// Writes `bytes` into the pieces, in order.
pub(super) fn scatter(to: &[Reach], mut bytes: &[u8]) {
    for piece in to {
        let (here, rest) = bytes.split_at(piece.len().min(bytes.len()));
        piece.write(here);
        bytes = rest;
    }
}
