//! When a connection sends again, and when it gives up.

use core::time::Duration;
use std::collections::VecDeque;

use worldports::Timestamp;

/// How long each `Syn` waits for its answer: 131 s together (`tcp_syn_linear_timeouts`,
/// `tcp_syn_retries`).
const DIAL: [Duration; 11] = seconds([1, 1, 1, 1, 1, 2, 4, 8, 16, 32, 64]);
/// How long each `SynAck` does: 63 s together (`tcp_synack_retries`).
const ANSWER: [Duration; 6] = seconds([1, 2, 4, 8, 16, 32]);
/// How soon a `Syn` goes again whose address the peer knew from an older life.
const AT_ONCE: Duration = Duration::from_millis(2);
/// What is added to the round trip before data is sent again (`TCP_RTO_MIN`).
const SLACK: Duration = Duration::from_millis(200);
/// The longest wait (`TCP_RTO_MAX`).
const LONGEST: Duration = Duration::from_secs(120);
/// How long data may stay unanswered (`tcp_retries2`).
const SILENCE: Duration = Duration::from_millis(924_600);
/// The same once the program is gone (`tcp_orphan_retries`).
const ORPHAN: Duration = Duration::from_millis(102_200);
/// How long a peer may refuse the rest of a program that is gone, however alive it is.
const ORPHAN_HELD: Duration = Duration::from_millis(204_600);

const fn seconds<const N: usize>(waits: [u64; N]) -> [Duration; N] {
    let mut all = [Duration::ZERO; N];
    let mut i = 0;
    while i < N {
        all[i] = Duration::from_secs(waits[i]);
        i += 1;
    }
    all
}

/// `SO_KEEPALIVE`, with its three times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KeepAlive {
    pub(crate) idle: Duration,
    pub(crate) interval: Duration,
    pub(crate) count: u32,
}

impl KeepAlive {
    /// Linux's own times.
    pub(crate) const USUAL: Self = Self {
        idle: Duration::from_secs(7200),
        interval: Duration::from_secs(75),
        count: 9,
    };
}

/// What a program set on its socket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Options {
    /// `SO_REUSEADDR`.
    pub(crate) reuse: bool,
    pub(crate) keep_alive: Option<KeepAlive>,
    /// `TCP_USER_TIMEOUT`, when it is not 0.
    pub(crate) user_timeout: Option<Duration>,
}

/// What a due timer asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ring {
    Again,
    /// Ask an idle peer whether it is there.
    Probe,
    GiveUp,
    /// The same, after a peer that was asked and said nothing.
    GiveUpIdle,
}

/// What the connection waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Wait {
    SynAck,
    /// The first segment that names this end's number.
    Naming,
    /// An acknowledgement; `held`, of nothing but an empty segment, as the peer has no room.
    Answer {
        held: bool,
    },
    /// Nothing.
    Idle,
}

#[derive(Debug)]
pub(super) struct Timer {
    due: Option<Timestamp>,
    /// How often it was sent again without an answer.
    tries: u32,
    /// Since when something waits for progress.
    since: Option<Timestamp>,
    /// When the peer last said anything.
    heard: Timestamp,
    /// The keepalive questions not answered, and when the last was put.
    probes: u32,
    probed: Timestamp,
    /// When the last byte sent leaves the machine.
    leaves: Timestamp,
    /// The stamp last given, and when each whose answer may still come left.
    stamps: u64,
    out: VecDeque<(u64, Timestamp)>,
    round_trip: Duration,
}

impl Timer {
    pub(super) const fn new(now: Timestamp) -> Self {
        Self {
            due: None,
            tries: 0,
            since: None,
            heard: now,
            probes: 0,
            probed: now,
            leaves: now,
            stamps: 0,
            out: VecDeque::new(),
            round_trip: Duration::ZERO,
        }
    }

    pub(super) const fn due(&self) -> Option<Timestamp> {
        self.due
    }

    /// The stamp of the next segment.
    pub(super) const fn stamp(&mut self) -> u64 {
        self.stamps += 1;
        self.stamps
    }

    /// The last byte of the segment stamped `stamp` leaves at `at`.
    pub(super) fn left(&mut self, stamp: Option<u64>, at: Timestamp) {
        self.leaves = self.leaves.max(at);
        self.out.extend(stamp.map(|stamp| (stamp, at)));
    }

    /// The peer said something, perhaps in answer to the segment stamped `echo`.
    pub(super) fn heard(&mut self, now: Timestamp, echo: Option<u64>) {
        (self.heard, self.probes) = (now, 0);
        let mut sent = None;
        while let Some((_, left)) = self.out.pop_front_if(|(stamp, _)| echo.is_some_and(|echo| *stamp <= echo)) {
            sent = Some(left);
        }
        if let Some(sent) = sent {
            // A longer trip counts at once and a shorter one slowly: to wait too long costs little,
            // and to send a slow link everything twice only makes it slower.
            let trip = now.saturating_since(sent);
            self.round_trip = trip.max((self.round_trip * 7 + trip) / 8);
        }
    }

    /// What waited has gone on: the waits start afresh.
    pub(super) const fn progress(&mut self) {
        (self.due, self.since, self.tries) = (None, None, 0);
    }

    /// The program is gone: from here its connection has less patience.
    pub(super) const fn orphan(&mut self) {
        (self.due, self.since) = (None, None);
    }

    /// The options changed, so the wait is reckoned anew.
    pub(super) const fn reckon(&mut self) {
        self.due = None;
    }

    /// The peer knew the address from an older life and is told: the first `Syn` goes again soon.
    pub(super) fn hurry(&mut self, now: Timestamp) {
        if self.tries == 0 {
            self.due = Some(now + AT_ONCE);
        }
    }

    /// What the timer asks for now, if it is due.
    pub(super) fn ring(&mut self, now: Timestamp, wait: Wait, options: &Options, orphan: bool) -> Option<Ring> {
        self.due.take_if(|due| *due <= now)?;
        let over = self.limit(wait, options, orphan).is_some_and(|limit| limit <= now);
        let spent = match wait {
            Wait::SynAck => self.tries as usize + 1 >= DIAL.len(),
            Wait::Naming => self.tries as usize + 1 >= ANSWER.len(),
            Wait::Answer { .. } => false,
            Wait::Idle => {
                let keep = options.keep_alive?;
                let silent = options
                    .user_timeout
                    .map_or(self.probes >= keep.count, |most| self.probes > 0 && now.saturating_since(self.heard) >= most);
                if silent {
                    return Some(Ring::GiveUpIdle);
                }
                (self.probes, self.probed) = (self.probes + 1, now);
                return Some(Ring::Probe);
            }
        };
        if over || spent {
            return Some(Ring::GiveUp);
        }
        self.tries += 1;
        Some(Ring::Again)
    }

    /// Sets the timer for `wait`, unless it runs.
    pub(super) fn set(&mut self, now: Timestamp, wait: Wait, options: &Options, orphan: bool) {
        if wait == Wait::Idle {
            (self.since, self.tries) = (None, 0);
            self.due = options.keep_alive.filter(|_| !orphan).map(|keep| match self.probes {
                0 => self.heard + keep.idle,
                _ => self.probed + keep.interval,
            });
            return;
        }
        if self.since.is_some() && self.due.is_some() {
            return;
        }
        // Bytes that still wait in the machine's own port meet no silence: not at first, and not
        // when they are sent again behind those of other connections.
        let since = self.since.unwrap_or(now) + self.leaves.saturating_since(now);
        self.since = Some(since);
        let tries = self.tries as usize;
        let next = match wait {
            Wait::SynAck => now + DIAL[tries.min(DIAL.len() - 1)],
            Wait::Naming => now + ANSWER[tries.min(ANSWER.len() - 1)],
            // It runs from when the last byte leaves: what still waits in the machine's own port
            // has not been lost yet.
            _ => now.max(self.leaves) + (self.round_trip + SLACK).saturating_mul(1 << tries.min(16)).min(LONGEST),
        };
        let limit = self.limit(wait, options, orphan).unwrap_or(Timestamp::MAX);
        self.due = Some(next.min(limit).max(since));
    }

    /// When to give up.
    fn limit(&self, wait: Wait, options: &Options, orphan: bool) -> Option<Timestamp> {
        let since = self.since?;
        match (wait, options.user_timeout) {
            (Wait::Naming | Wait::Idle, _) | (Wait::SynAck, None) => None,
            (_, Some(most)) => Some(since + most),
            (Wait::Answer { held: true }, None) if orphan => Some(since + ORPHAN_HELD),
            (Wait::Answer { held: false }, None) if orphan => Some(since + ORPHAN),
            // A peer without room that answers is alive, and is waited for.
            (Wait::Answer { held: true }, None) => Some(since.max(self.heard) + SILENCE),
            (Wait::Answer { held: false }, None) => Some(since + SILENCE),
        }
    }
}
