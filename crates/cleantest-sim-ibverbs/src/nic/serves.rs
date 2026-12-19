//! The half of a pair that serves: it takes the peer's trains in their order, and does what they
//! ask, one request after the other.
//!
//! ```text
//!  a train ─► the next of the stream?  ─► a job ─► its bytes land ─► its word to the peer
//!               │ one seen before: its word is said again, and nothing is done twice
//!               │ one too far on: the peer is told once which was expected
//! ```
//!
//! The bytes of one write land in pieces of whole lines, in any order, and a job is begun once the
//! one before it is over. So a program that reads a flag at the end of a write before the write has
//! completed may find the flag and not the data. A read and a write behind it are done in that
//! order too, which is more than a card promises without a fence.

use core::{mem, time::Duration};
use std::collections::VecDeque;

use cleantest_sim::{
    device::{Outbox, Window},
    fabric::LinkAddress,
};
use devlib_ibverbs::abi::{ibv_access_flags as Access, ibv_qp_state as State, ibv_wc, ibv_wc_flags, ibv_wc_opcode, ibv_wc_status as Status};

use super::{
    RdmaNic, Step, Work,
    asks::{AT_ONCE, scatter, total},
    memory::{Reach, into_registration},
    pairs::{Receive, Verb, Word},
    queues::Done,
    wire::{Between, Chunk, Place, Roce, Told, Train, What, any_of, cut, part},
};

/// How many answers to atomics a pair keeps, to say them again: as many as may be out at once.
const KEPT: usize = 16;
/// How long an atomic has its word between the read and the write.
const HOLDS: Window = Window::new(Duration::ZERO, Duration::from_nanos(200));

/// A receive a request took, and whether it was the pair's own, not a shared queue's.
type Taken = (Receive, bool);

/// Where a pair is with the peer's requests.
#[derive(Debug, Default)]
pub(super) struct Serving {
    /// The next byte of the stream.
    expects: Place,
    jobs: VecDeque<Job>,
    /// The latest atomics, by their requests, and what they found.
    kept: VecDeque<(u64, u64)>,
    /// The peer was told that it has to send again.
    asked_again: bool,
    /// A request was refused: nothing after it is taken.
    refused: bool,
    /// The address the peer knows the pair by.
    here: Option<LinkAddress>,
    /// A step of the first job is on its way.
    busy: bool,
}

/// What a request of the peer's comes to.
#[derive(Debug)]
struct Job {
    seq: u64,
    does: Does,
    solicited: bool,
    /// Bytes that came and have not landed.
    chunks: Vec<Chunk>,
    /// All of the request came.
    whole: bool,
    /// How far into the registration it writes its first byte goes.
    base: u64,
    /// What the peer is told, once the bytes so far have landed, beside what the job itself says.
    says: Vec<(Place, What)>,
}

#[derive(Debug)]
enum Does {
    Nothing,
    Write {
        addr: u64,
        key: u32,
        len: u64,
        word: Option<u32>,
        receive: Option<Taken>,
    },
    Message {
        receive: Taken,
        len: u64,
        word: Word,
    },
    /// A message longer than its receive.
    TooLong {
        receive: Taken,
    },
    Read {
        addr: u64,
        key: u32,
        from: u64,
        whole: u64,
    },
    Atomic {
        addr: u64,
        key: u32,
        does: Change,
    },
    Refuse(Status),
}

/// What an atomic makes of the word it finds.
#[derive(Clone, Copy, Debug)]
enum Change {
    Swap { compare: u64, swap: u64 },
    Add(u64),
}

impl Change {
    /// The word to store; `None` where it stays.
    const fn of(self, was: u64) -> Option<u64> {
        match self {
            Self::Swap { compare, swap } => {
                if was == compare {
                    Some(swap)
                } else {
                    None
                }
            }
            Self::Add(add) => Some(was.wrapping_add(add)),
        }
    }
}

impl Job {
    const fn new(seq: u64, does: Does) -> Self {
        Self {
            seq,
            does,
            solicited: false,
            chunks: Vec::new(),
            whole: true,
            base: 0,
            says: Vec::new(),
        }
    }
}

impl Serving {
    /// Where a job goes that comes now: behind every other whose request came whole.
    fn behind(&self) -> usize {
        self.jobs.len() - usize::from(self.jobs.back().is_some_and(|j| !j.whole))
    }
    /// Tells the peer `what` once everything that came so far is done.
    fn say(&mut self, at: Place, what: What) {
        if let Some(job) = self.jobs.back_mut().filter(|j| !j.whole) {
            return job.says.push((at, what));
        }
        let mut job = Job::new(at.seq, Does::Nothing);
        job.says.push((at, what));
        self.jobs.push_back(job);
    }
    /// The byte that is expected did not come: the peer is told once.
    fn missed(&mut self) {
        if !mem::replace(&mut self.asked_again, true) {
            self.say(self.expects, What::Expected);
        }
    }
    /// Gives up what is not done, and answers the receives it had taken.
    pub(super) fn take_receives(&mut self) -> Vec<Taken> {
        let jobs = mem::take(&mut self.jobs).into_iter();
        jobs.filter_map(|j| match j.does {
            Does::Write { receive, .. } => receive,
            Does::Message { receive, .. } | Does::TooLong { receive } => Some(receive),
            _ => None,
        })
        .collect()
    }
}

impl RdmaNic {
    /// A train of the peer's is here, at the address `here` of this card.
    pub(super) fn came(&mut self, (from, here): (LinkAddress, LinkAddress), train: &Train, out: &mut Outbox<'_, Self>) {
        let Train { between, at, whole, verb, .. } = *train;
        let number = between.to;
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        let ready = matches!(pair.state(), State::RTR | State::RTS) && !pair.serve.refused;
        let known = pair.peer.is_some_and(|p| (p.address, p.pair) == (from, between.from)) && pair.attr.rq_psn == between.psn;
        if !ready || !known {
            return;
        }
        let timer = pair.attr.min_rnr_timer;
        let serve = &mut pair.serve;
        serve.here = Some(here);
        let expects = serve.expects;
        let len = train.bytes.len() as u64;
        let last = verb.brings_back() || at.offset + len == whole;
        if at.seq < expects.seq {
            if last {
                serve.repeat(train);
            }
            return self.work(number, out);
        }
        if at > expects {
            serve.missed();
            return self.work(number, out);
        }
        let seen = expects.offset - at.offset;
        if seen > 0 && seen >= len {
            return;
        }
        if expects.offset == 0
            && let Err(why) = self.admit(number, &verb, whole)
        {
            if let Some(pair) = self.pairs.get_mut(&number) {
                pair.serve.refused = true;
                pair.serve.jobs.push_back(Job::new(at.seq, Does::Refuse(why)));
            }
            return self.work(number, out);
        }
        // A message takes its receive as it begins, a write with a word as it ends.
        let takes = match verb {
            Verb::Send { .. } => expects.offset == 0,
            Verb::Write { word, .. } => word.is_some() && last,
            _ => false,
        };
        let receive = if takes { self.next_receive(number, out) } else { None };
        let starts = match (&verb, &receive) {
            (Verb::Write { addr, key, .. }, _) => Some((*key, *addr)),
            (Verb::Send { .. }, Some(r)) => r.0.pieces.first().map(|p| (p.key, p.addr)),
            _ => None,
        };
        let base = starts.map_or(0, |(key, addr)| into_registration(&self.regions, &self.windows, key, addr));
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        if takes && receive.is_none() {
            // What follows is out of its order until this comes again, and the peer knows.
            pair.serve.asked_again = true;
            pair.serve.say(expects, What::NoReceive(timer));
            return self.work(number, out);
        }
        pair.serve.take(train, seen, (last, base), receive, out);
        self.work(number, out);
    }

    /// Whether the peer may ask for this, as its first packet says it.
    fn admit(&self, number: u32, verb: &Verb, whole: u64) -> Result<(), Status> {
        let Some(pair) = self.pairs.get(&number) else { return Ok(()) };
        let (need, (key, addr, len)) = match *verb {
            Verb::Write { addr, key, .. } => (Access::REMOTE_WRITE, (key, addr, whole)),
            Verb::Read { addr, key } => (Access::REMOTE_READ, (key, addr, whole)),
            Verb::Swap { addr, key, .. } | Verb::Add { addr, key, .. } => (Access::REMOTE_ATOMIC, (key, addr, 8)),
            _ => return Ok(()),
        };
        if self.model.facts.checks_pair_access && pair.access() & need.bits() != need.bits() {
            return Err(Status::REM_INV_REQ_ERR);
        }
        if need == Access::REMOTE_ATOMIC && addr % 8 != 0 {
            return Err(Status::REM_INV_REQ_ERR);
        }
        // No bytes under any key are nobody's.
        if len > 0 && self.reach(number, pair.domain, key, (addr, len), need).is_none() {
            return Err(Status::REM_ACCESS_ERR);
        }
        Ok(())
    }

    /// Goes on with the pair's first job, as far as it goes now.
    fn work(&mut self, number: u32, out: &mut Outbox<'_, Self>) {
        loop {
            let Some(pair) = self.pairs.get_mut(&number).filter(|p| !p.serve.busy) else { return };
            let life = pair.life;
            let Some(job) = pair.serve.jobs.front_mut() else { return };
            if let Some(chunk) = job.chunks.first() {
                out.in_order(("land", number.into()), chunk.takes, Work(Step::Land { pair: number, life }));
                pair.serve.busy = true;
                return;
            }
            let (says, whole) = (mem::take(&mut job.says), job.whole);
            let (reads, changes) = (matches!(job.does, Does::Read { .. }), matches!(job.does, Does::Atomic { .. }));
            pair.serve.busy = whole && (reads || changes);
            for (at, what) in says {
                self.reply(number, at, what, out);
            }
            if !whole {
                return;
            }
            if reads {
                out.in_order(("answer", number.into()), AT_ONCE, Work(Step::Read { pair: number, life }));
                return;
            }
            if changes {
                self.atomics.push_back((number, life));
                if self.atomics.len() == 1 {
                    self.load(out);
                }
                return;
            }
            let Some(job) = self.first_job(number) else { return };
            self.finish(number, job, out);
        }
    }

    fn first_job(&mut self, number: u32) -> Option<Job> {
        self.pairs.get_mut(&number)?.serve.jobs.pop_front()
    }

    /// The step of the pair's first job that was on its way is here.
    fn arrived(&mut self, number: u32, life: u32) -> Option<(usize, &mut Job)> {
        let pair = self.pairs.get_mut(&number).filter(|p| p.life == life)?;
        pair.serve.busy = false;
        Some((pair.domain, pair.serve.jobs.front_mut()?))
    }

    /// Some bytes of the pair's first job reach memory.
    pub(super) fn land(&mut self, number: u32, life: u32, out: &mut Outbox<'_, Self>) {
        let Some((domain, job)) = self.arrived(number, life) else { return };
        let landed = any_of(&mut job.chunks, out).map(|chunk| {
            let len = chunk.bytes.len() as u64;
            let to = match &job.does {
                Does::Write { addr, key, .. } => Err((*key, addr + chunk.at)),
                Does::Message { receive, .. } => Ok(part(&receive.0.pieces, chunk.at, len)),
                _ => Ok(Vec::new()),
            };
            (chunk, to)
        });
        if let Some((chunk, to)) = landed {
            let len = chunk.bytes.len() as u64;
            let (memory, why) = match to {
                // The key may have gone since the request began.
                Err((key, at)) => (self.reach(number, domain, key, (at, len), Access::REMOTE_WRITE).map(|r| vec![r]), Status::REM_ACCESS_ERR),
                Ok(pieces) => (self.pieces(number, domain, &pieces, Access::LOCAL_WRITE), Status::REM_OP_ERR),
            };
            match memory {
                Some(to) => scatter(&to, &chunk.bytes),
                None => return self.give_up(number, Status::LOC_PROT_ERR, why, out),
            }
        }
        self.work(number, out);
    }

    /// The pair's first job cannot go on: its receive, if it has one, ends `here`, and the peer is
    /// told `there`.
    fn give_up(&mut self, number: u32, here: Status, there: Status, out: &mut Outbox<'_, Self>) {
        let Some(job) = self.first_job(number) else { return };
        if let Does::Message { receive, .. } | Does::TooLong { receive } = &job.does {
            let mut wc = received(&receive.0, ibv_wc_opcode::RECV, 0);
            wc.status = here;
            self.receive_done(number, &job, wc, receive.1, out);
        }
        self.refuse(number, job.seq, there, out);
    }

    /// Everything of a job is in memory.
    fn finish(&mut self, number: u32, job: Job, out: &mut Outbox<'_, Self>) {
        let at = Place { seq: job.seq, offset: 0 };
        match &job.does {
            Does::Nothing | Does::Read { .. } | Does::Atomic { .. } => return,
            Does::Refuse(why) => return self.refuse(number, job.seq, *why, out),
            Does::TooLong { receive } => {
                let mut wc = received(&receive.0, ibv_wc_opcode::RECV, 0);
                wc.status = Status::LOC_LEN_ERR;
                self.receive_done(number, &job, wc, receive.1, out);
                return self.refuse(number, job.seq, Status::REM_INV_REQ_ERR, out);
            }
            Does::Write { len, word, receive, .. } => {
                if let (Some(word), Some((receive, own))) = (word, receive) {
                    let mut wc = received(receive, ibv_wc_opcode::RECV_RDMA_WITH_IMM, *len);
                    (wc.imm_data, wc.wc_flags) = (*word, ibv_wc_flags::WITH_IMM.bits());
                    self.receive_done(number, &job, wc, *own, out);
                }
            }
            Does::Message { receive: (receive, own), len, word } => {
                let mut wc = received(receive, ibv_wc_opcode::RECV, *len);
                match *word {
                    Word::None => {}
                    Word::Immediate(word) => (wc.imm_data, wc.wc_flags) = (word, ibv_wc_flags::WITH_IMM.bits()),
                    Word::Invalidates(key) => {
                        let Some(domain) = self.pairs.get(&number).map(|p| p.domain) else { return };
                        if !self.invalidate(domain, key) {
                            (wc.status, wc.byte_len) = (Status::LOC_QP_OP_ERR, 0);
                            self.receive_done(number, &job, wc, *own, out);
                            return self.refuse(number, job.seq, Status::REM_OP_ERR, out);
                        }
                        (wc.imm_data, wc.wc_flags) = (key, ibv_wc_flags::WITH_INV.bits());
                    }
                }
                self.receive_done(number, &job, wc, *own, out);
            }
        }
        self.reply(number, at, What::Done, out);
    }

    /// The next bytes of a read leave, as they are in memory now.
    pub(super) fn read_on(&mut self, number: u32, life: u32, out: &mut Outbox<'_, Self>) {
        let Some((
            domain,
            &mut Job {
                seq,
                does: Does::Read { addr, key, from, whole },
                ..
            },
        )) = self.arrived(number, life)
        else {
            return self.work(number, out);
        };
        let Some(mtu) = self.pairs.get(&number).map(|p| p.attr.path_mtu) else { return };
        let len = self.train(mtu, whole - from, out);
        let bytes = match self.reach(number, domain, key, (addr + from, len), Access::REMOTE_READ) {
            _ if len == 0 => Vec::new(),
            Some(reach) => reach.read(),
            None => return self.give_up(number, Status::LOC_PROT_ERR, Status::REM_ACCESS_ERR, out),
        };
        if let Some(told) = self.word(number, Place { seq, offset: from }, What::Bytes(bytes)) {
            self.answer(told, out);
        }
        if from + len == whole {
            self.first_job(number);
            return self.work(number, out);
        }
        let end = self.end;
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        if let Some(Job { does: Does::Read { from, .. }, .. }) = pair.serve.jobs.front_mut() {
            *from += len;
        }
        pair.serve.busy = true;
        out.at(out.line_free(end), Work(Step::Read { pair: number, life }));
    }

    /// The first atomic of the card's reads its word. Its turn ends as it stores: no other atomic
    /// of this card comes between, and a store of the program's may.
    fn load(&mut self, out: &mut Outbox<'_, Self>) {
        while let Some((number, life)) = self.atomics.front().copied() {
            if let Some(was) = self.word_of(number, life).map(|(reach, _)| reach.map(|r| r.word())) {
                out.in_order(("atomic", 0), HOLDS, Work(Step::Store { pair: number, life, was }));
                return;
            }
            self.atomics.pop_front();
        }
    }

    /// The word the pair's first job changes, where its key still reaches it, and how; `None` where
    /// the pair has no such job any more.
    fn word_of(&self, number: u32, life: u32) -> Option<(Option<Reach>, Change)> {
        let pair = self.pairs.get(&number).filter(|p| p.life == life)?;
        let Does::Atomic { addr, key, does } = pair.serve.jobs.front()?.does else { return None };
        Some((self.reach(number, pair.domain, key, (addr, 8), Access::REMOTE_ATOMIC), does))
    }

    /// The first atomic of the card's stores what it makes of the word it read.
    pub(super) fn store(&mut self, number: u32, life: u32, was: Option<u64>, out: &mut Outbox<'_, Self>) {
        self.atomics.pop_front();
        if let Some((reach, does)) = self.word_of(number, life) {
            let (Some(reach), Some(was)) = (reach, was) else {
                self.give_up(number, Status::LOC_PROT_ERR, Status::REM_ACCESS_ERR, out);
                return self.load(out);
            };
            if let Some(new) = does.of(was) {
                reach.set_word(new);
            }
            if let Some((_, &mut Job { seq, .. })) = self.arrived(number, life) {
                self.first_job(number);
                if let Some(pair) = self.pairs.get_mut(&number) {
                    pair.serve.kept.truncate(KEPT - 1);
                    pair.serve.kept.push_front((seq, was));
                }
                self.reply(number, Place { seq, offset: 0 }, What::Bytes(was.to_ne_bytes().to_vec()), out);
            }
            self.work(number, out);
        }
        self.load(out);
    }

    /// What the pair says to its peer.
    fn word(&self, number: u32, at: Place, what: What) -> Option<Told> {
        let pair = self.pairs.get(&number)?;
        let between = Between {
            from: number,
            to: pair.peer?.pair,
            psn: pair.attr.rq_psn,
        };
        Some(Told { between, at, what })
    }

    /// Tells the peer, after the time the card takes to.
    fn reply(&self, number: u32, at: Place, what: What, out: &mut Outbox<'_, Self>) {
        let pair = self.pairs.get(&number).and_then(|p| Some((p.serve.here?, p.peer?.address, p.attr.path_mtu)));
        if let (Some(told), Some((from, to, mtu))) = (self.word(number, at, what), pair) {
            // Over a link, the link's own latency is the larger.
            let takes = if self.has_address(&to) { self.latency } else { AT_ONCE };
            let step = Step::Tell { route: (from, to), mtu, told };
            out.in_order(("answer", number.into()), takes, Work(step));
        }
    }

    fn answer(&self, told: Told, out: &mut Outbox<'_, Self>) {
        let Some(pair) = self.pairs.get(&told.between.from) else { return };
        if let (Some(from), Some(peer), true) = (pair.serve.here, pair.peer, self.is_live()) {
            self.say((from, peer.address), pair.attr.path_mtu, Roce::Told(told), out);
        }
    }

    /// Takes the pair's next receive, its own or its shared queue's; whether it was its own.
    fn next_receive(&mut self, number: u32, out: &mut Outbox<'_, Self>) -> Option<Taken> {
        let pair = self.pairs.get_mut(&number)?;
        let Some(at) = pair.shared else { return Some((pair.receives.pop_front()?, true)) };
        let receive = self.shared.get_mut(&at)?.receives.pop_front()?;
        self.check_limit(at, out);
        Some((receive, false))
    }

    fn receive_done(&mut self, number: u32, job: &Job, mut wc: ibv_wc, own: bool, out: &mut Outbox<'_, Self>) {
        let Some(pair) = self.pairs.get(&number) else { return };
        (wc.qp_num, wc.src_qp) = (number, pair.peer.map_or(0, |p| p.pair));
        let done = Done {
            wc,
            sends: 0,
            receive: own,
            solicited: job.solicited,
            block: 0,
            carried: None,
        };
        self.complete(pair.recv_cq, done, out);
    }

    /// Refuses a request, which ends the pair that refuses it.
    fn refuse(&mut self, number: u32, seq: u64, why: Status, out: &mut Outbox<'_, Self>) {
        let aware = self.model.facts.flushes_after_error;
        self.reply(number, Place { seq, offset: 0 }, What::Refused(why), out);
        if let Some(pair) = self.pairs.get_mut(&number) {
            pair.attr.qp_state = State::ERR;
        }
        self.flush(number, out);
        if let Some(pair) = self.pairs.get_mut(&number) {
            pair.unaware = !aware;
        }
    }
}

impl Serving {
    /// Takes the next bytes of the stream: those of `train` but the first `seen`, which came before.
    /// The request begins `base` bytes into the registration it writes.
    fn take(&mut self, train: &Train, seen: u64, (last, base): (bool, u64), receive: Option<Taken>, out: &mut Outbox<'_, RdmaNic>) {
        let Train { at, whole, verb, solicited, .. } = *train;
        if self.expects.offset == 0 {
            let does = match verb {
                Verb::Write { addr, key, word } => Does::Write {
                    addr,
                    key,
                    len: whole,
                    word,
                    receive: None,
                },
                Verb::Read { addr, key } => Does::Read { addr, key, from: at.offset, whole },
                Verb::Swap { addr, key, compare, swap } => Does::Atomic {
                    addr,
                    key,
                    does: Change::Swap { compare, swap },
                },
                Verb::Add { addr, key, add } => Does::Atomic { addr, key, does: Change::Add(add) },
                Verb::Send { word } => match &receive {
                    Some(r) if whole <= total(&r.0.pieces) => Does::Message { receive: r.clone(), len: whole, word },
                    Some(r) => Does::TooLong { receive: r.clone() },
                    None => Does::Nothing,
                },
                Verb::Bind { .. } | Verb::Invalidate { .. } => Does::Nothing,
            };
            let mut job = Job::new(at.seq, does);
            (job.solicited, job.whole, job.base) = (solicited, false, base);
            self.jobs.push_back(job);
        }
        let from = usize::try_from(seen).unwrap_or(usize::MAX).min(train.bytes.len());
        let bytes = train.bytes[from..].to_vec();
        let offset = at.offset + seen;
        self.expects = if last {
            Place { seq: at.seq + 1, offset: 0 }
        } else {
            Place {
                seq: at.seq,
                offset: offset + bytes.len() as u64,
            }
        };
        self.asked_again = false;
        let Some(job) = self.jobs.back_mut() else { return };
        job.whole = last;
        match &mut job.does {
            Does::Write { receive: taken, .. } => *taken = receive,
            Does::Message { .. } => {}
            _ => return,
        }
        job.chunks.extend(cut(job.base, offset, bytes, out));
    }

    /// Says again what was said of a request that came before. A read is done again, from the byte
    /// the peer misses; nothing else is.
    fn repeat(&mut self, train: &Train) {
        let Train { at, whole, verb, .. } = *train;
        match verb {
            Verb::Read { addr, key } => {
                let job = Job::new(at.seq, Does::Read { addr, key, from: at.offset, whole });
                self.jobs.insert(self.behind(), job);
            }
            Verb::Swap { .. } | Verb::Add { .. } => {
                // One not kept is not done yet, and answers then.
                if let Some((_, was)) = self.kept.iter().find(|k| k.0 == at.seq) {
                    self.say(Place { seq: at.seq, offset: 0 }, What::Bytes(was.to_ne_bytes().to_vec()));
                }
            }
            _ => {
                let seq = self.expects.seq - 1;
                self.say(Place { seq, offset: 0 }, What::Done);
            }
        }
    }
}

fn received(receive: &Receive, opcode: ibv_wc_opcode, len: u64) -> ibv_wc {
    ibv_wc {
        wr_id: receive.wr_id,
        opcode,
        byte_len: u32::try_from(len).unwrap_or(u32::MAX),
        ..Default::default()
    }
}
