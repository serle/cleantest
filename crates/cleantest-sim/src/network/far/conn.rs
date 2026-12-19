//! One connection: its life, and the one function that does all work on it.

use core::time::Duration;
use std::sync::Arc;

use worldports::Timestamp;

pub(crate) use super::timer::{KeepAlive, Options};
use super::{
    error::CallError,
    half::{Half, Line},
    segment::{Pair, Segment, What},
    store::ListenerId,
    timer::{Ring, Timer, Wait},
    wards::{Heard, Inward, Moved, Outward},
};

/// How long an end that answers for a finished connection stays (`TCP_TIMEWAIT_LEN`), and how
/// long one whose program is gone waits for the peer's end (`tcp_fin_timeout`).
const LINGER: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    /// A `Syn` is sent.
    Dialling,
    /// A `SynAck` is sent, and nothing yet names this end's number: no program sees it.
    HalfOpen,
    Up,
    /// Both directions are done, and this end ended first: it answers a peer that asks again.
    Lingering,
    /// It has no name any more. The program may still have bytes to read, and an error.
    Over,
}

/// Where the program of a connection is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Program {
    /// In the accept queue of this listener, or on its way there.
    Awaited(ListenerId),
    Holds,
    /// The last descriptor is closed.
    Gone,
}

pub(super) struct Conn<H> {
    pub(super) pair: Pair,
    /// This end's number, and the peer's, 0 until it is known.
    pub(super) mine: u64,
    pub(super) theirs: u64,
    pub(super) stage: Stage,
    pub(super) program: Program,
    pub(super) options: Options,
    pub(super) half: Option<H>,
    /// What the program is told once, at its next call.
    pub(super) error: Option<CallError>,
    /// The program shut its writing side, or closed.
    pub(super) finished: bool,
    /// The program gave the attempt up before there was an answer.
    pub(super) abandoned: bool,
    /// A `connect` has answered that the connection is up.
    pub(super) greeted: bool,
    pub(super) inward: Inward,
    pub(super) outward: Outward,
    /// This end sent its end before it took the peer's.
    first: bool,
    /// The stamp of a segment that is to be acknowledged.
    answer: Option<u64>,
    /// Whether it was told that the connection is over.
    pub(super) announced: bool,
    /// When it is forgotten, at the first question after that.
    until: Option<Timestamp>,
    timer: Timer,
}

impl<H: Half> Conn<H> {
    pub(super) fn new(pair: Pair, mine: u64, stage: Stage, program: Program, options: Options, now: Timestamp) -> Self {
        Self {
            pair,
            mine,
            theirs: 0,
            stage,
            program,
            options,
            half: None,
            error: None,
            finished: false,
            abandoned: false,
            greeted: false,
            inward: Inward::default(),
            outward: Outward::default(),
            first: false,
            answer: None,
            announced: false,
            until: None,
            timer: Timer::new(now),
        }
    }

    pub(super) const fn due(&self) -> Option<Timestamp> {
        self.timer.due()
    }

    /// Whether the time it stays for the peer's sake has passed.
    pub(super) fn expired(&self, now: Timestamp) -> bool {
        self.until.is_some_and(|until| until <= now)
    }

    pub(super) fn gone(&self) -> bool {
        self.program == Program::Gone
    }

    fn send(&mut self, what: What, line: &mut impl Line) {
        let stamp = match what {
            What::Syn { stamp, .. } | What::SynAck { stamp, .. } | What::Data { stamp, .. } => Some(stamp),
            What::Ack { .. } | What::Reset => None,
        };
        let left = line.send(Segment {
            from: self.pair.own,
            to: self.pair.far,
            sender: self.mine,
            receiver: self.theirs,
            what,
        });
        self.timer.left(stamp, left);
    }

    /// Sends the first segment of this end: the question, or the answer to it.
    pub(super) fn greet(&mut self, echo: Option<u64>, now: Timestamp, line: &mut impl Line) {
        let room = self.inward.room();
        let stamp = self.timer.stamp();
        let what = match self.stage {
            Stage::Dialling => What::Syn { room, stamp },
            _ => What::SynAck { room, stamp, echo },
        };
        self.send(what, line);
        self.set_timer(now);
    }

    /// Says what is here, and how much more may come.
    pub(super) fn acknowledge(&mut self, echo: Option<u64>, line: &mut impl Line) {
        let what = What::Ack {
            upto: self.inward.wanted,
            room: self.inward.room(),
            echo,
        };
        self.send(what, line);
    }

    /// Asks the peer for an answer, without a byte.
    fn ask(&mut self, line: &mut impl Line) {
        let what = What::Data {
            at: self.outward.acked,
            bytes: Arc::default(),
            end: false,
            stamp: self.timer.stamp(),
        };
        self.send(what, line);
    }

    /// The peer is of number `theirs`, and gives `room`.
    pub(super) fn meet(&mut self, theirs: u64, room: u64) {
        self.theirs = theirs;
        self.outward.heard(0, room);
    }

    /// Each end now knows the other's number.
    pub(super) const fn up(&mut self) {
        self.stage = Stage::Up;
        self.timer.progress();
    }

    /// What was sent at `stamp` is to be acknowledged at the next look.
    pub(super) const fn answer(&mut self, stamp: u64) {
        self.answer = Some(stamp);
    }

    pub(super) fn heard(&mut self, now: Timestamp, echo: Option<u64>) {
        self.timer.heard(now, echo);
    }

    pub(super) fn hurry(&mut self, now: Timestamp) {
        self.timer.hurry(now);
    }

    pub(super) fn set_options(&mut self, options: Options, now: Timestamp) {
        self.options = options;
        self.timer.reckon();
        self.set_timer(now);
    }

    /// The program closed its last descriptor.
    pub(super) const fn orphan(&mut self) {
        (self.program, self.finished, self.inward.shut) = (Program::Gone, true, true);
        self.timer.orphan();
    }

    /// The peer has everything before `upto` and gives `room`.
    pub(super) fn acknowledged(&mut self, upto: u64, room: u64) {
        if self.outward.heard(upto, room) == Heard::Progress {
            self.timer.progress();
        }
    }

    /// Bytes from `at` arrived, and with `end` the last of them.
    pub(super) fn arrived(&mut self, at: u64, bytes: &[u8], end: bool, now: Timestamp, line: &mut impl Line) {
        if self.stage == Stage::Lingering {
            self.until = Some(now + LINGER);
        }
        // Both directions are shut, so these bytes have no reader and their sender is to know.
        if self.inward.shut && self.finished && !self.inward.ended && self.inward.is_news(at, bytes.len()) {
            self.reset(line);
            return;
        }
        self.inward.take(at, bytes, end);
    }

    /// Breaks the connection off, and tells the peer.
    pub(super) fn reset(&mut self, line: &mut impl Line) {
        self.send(What::Reset, line);
        self.die(CallError::Reset);
    }

    /// The peer knows no such connection.
    pub(super) fn refused(&mut self) {
        match self.stage {
            Stage::Dialling => self.die(CallError::Refused),
            // Both ends had finished: the program has nothing to be told.
            Stage::Lingering => self.stage = Stage::Over,
            _ if self.inward.ended && !self.finished => self.die(CallError::Broken),
            _ => self.die(CallError::Reset),
        }
    }

    /// The connection is dead: the program still reads what had arrived, and then hears `error`.
    pub(super) fn die(&mut self, error: CallError) {
        (self.stage, self.error) = (Stage::Over, Some(error));
        self.outward.give_up();
        self.timer = Timer::new(Timestamp::ZERO);
    }

    fn wait(&self) -> Wait {
        match self.stage {
            Stage::Dialling => Wait::SynAck,
            Stage::HalfOpen => Wait::Naming,
            Stage::Up if self.outward.owes() => Wait::Answer { held: self.outward.waits_for_room() },
            _ => Wait::Idle,
        }
    }

    fn set_timer(&mut self, now: Timestamp) {
        if self.stage == Stage::Over || self.stage == Stage::Lingering {
            self.timer = Timer::new(now);
            return;
        }
        self.timer.set(now, self.wait(), &self.options, self.gone());
    }

    /// Does all there is to do: the timer, the bytes to the program and from it, and what may be
    /// sent. Called whenever any of these could have changed. Answers whether the program's end
    /// of the pair may show something new.
    pub(super) fn look(&mut self, now: Timestamp, line: &mut impl Line) -> bool {
        self.mind_timer(now, line);
        let Some(mut half) = self.half.take() else {
            self.settle(now);
            return false;
        };
        let mut moved = self.inward.deliver(&mut half);
        if self.stage == Stage::Up && moved != Moved::Broken {
            match self.outward.pull(&mut half) {
                Moved::Nothing => {}
                other => moved = other,
            }
        }
        if self.stage == Stage::Over && self.inward.is_empty() {
            half.shut();
        }
        self.half = Some(half);
        if moved == Moved::Broken {
            if self.stage == Stage::Up {
                self.reset(line);
            }
            return true;
        }
        let answer = self.answer.take();
        if self.stage != Stage::Over && (answer.is_some() || self.inward.grew()) {
            self.acknowledge(answer, line);
        }
        if self.stage == Stage::Up {
            self.push(line);
        }
        self.settle(now);
        moved != Moved::Nothing
    }

    /// Sends what the peer has room for.
    fn push(&mut self, line: &mut impl Line) {
        loop {
            let Some((at, bytes, end)) = self.outward.cut(|| line.train(*self.pair.own.ip(), *self.pair.far.ip())) else {
                return;
            };
            self.first |= end && !self.inward.ended;
            let stamp = self.timer.stamp();
            self.send(What::Data { at, bytes, end, stamp }, line);
        }
    }

    fn mind_timer(&mut self, now: Timestamp, line: &mut impl Line) {
        match self.timer.ring(now, self.wait(), &self.options, self.gone()) {
            None => {}
            Some(Ring::GiveUp) => self.die(CallError::TimedOut),
            Some(Ring::GiveUpIdle) => {
                self.send(What::Reset, line);
                self.die(CallError::TimedOut);
            }
            Some(Ring::Probe) => self.ask(line),
            Some(Ring::Again) if self.stage != Stage::Up => self.greet(None, now, line),
            Some(Ring::Again) => {
                self.outward.go_back();
                if self.outward.waits_for_room() {
                    self.ask(line);
                }
            }
        }
    }

    /// Moves the stage on when both directions are done, and sets the timer.
    fn settle(&mut self, now: Timestamp) {
        if self.stage == Stage::Up && self.outward.ended {
            if self.inward.ended {
                self.stage = if self.first { Stage::Lingering } else { Stage::Over };
                self.until = self.first.then(|| now + LINGER);
            } else if self.gone() && self.until.is_none() {
                self.until = Some(now + LINGER);
            }
        }
        self.set_timer(now);
    }

    /// `TCP_INFO`'s state.
    pub(super) fn state(&self) -> u8 {
        match self.stage {
            Stage::Dialling => 2,
            Stage::HalfOpen => 3,
            Stage::Lingering | Stage::Over => 7,
            Stage::Up => match (self.finished, self.outward.ended, self.inward.ended) {
                (false, _, false) => 1,
                (false, _, true) => 8,
                (true, false, false) => 4,
                (true, true, _) => 5,
                (true, false, true) if self.first => 11,
                (true, false, true) => 9,
            },
        }
    }
}
