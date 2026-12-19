//! The ring's time: each operation's execution and completion instants, drawn from the ring's
//! own stream within the ranges `host.kernel.io_uring` declares (or the world's rules' defaults).

use core::time::Duration;

use crate::sched::run;

/// What kind of work an operation is, for its latency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// A no-op, a timeout's arming, a cancel.
    Nop,
    /// A file read or write.
    File,
    /// A durability point.
    Sync,
    /// A socket's operation.
    Socket,
    /// An NVMe command.
    Nvme,
}

impl Class {
    /// Every class, in the order `RingTiming::latency` holds them.
    pub(crate) const ALL: [Self; 5] = [Self::Nop, Self::File, Self::Sync, Self::Socket, Self::Nvme];

    /// The class's key under `host.kernel.io_uring.latency`.
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Nop => "nop",
            Self::File => "file",
            Self::Sync => "sync",
            Self::Socket => "socket",
            Self::Nvme => "nvme",
        }
    }
}

/// A least and a most duration, both included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) least: Duration,
    pub(crate) most: Duration,
}

impl Span {
    /// Exactly `d`.
    pub(crate) const fn exactly(d: Duration) -> Self {
        Self { least: d, most: d }
    }

    /// From `least` to `most`.
    const fn between(least: Duration, most: Duration) -> Self {
        Self { least, most }
    }

    /// A draw inside the span.
    pub(crate) fn draw(self, stream: &mut Stream) -> Duration {
        let (lo, hi) = (self.least.as_nanos(), self.most.as_nanos());
        let width = u64::try_from(hi.saturating_sub(lo)).unwrap_or(u64::MAX);
        let off = if width == 0 { 0 } else { stream.below(width.saturating_add(1)) };
        self.least.saturating_add(Duration::from_nanos(off))
    }
}

/// When a ring's operations execute and complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RingTiming {
    /// The delay from submit to execution; `None` draws it in `[0, latency]` per operation.
    pub(crate) exec: Option<Span>,
    /// The delay from execution to completion, per class, in [`Class::ALL`]'s order.
    pub(crate) latency: [Span; 5],
}

const fn us(n: u64) -> Duration {
    Duration::from_micros(n)
}

impl RingTiming {
    /// The adversarial rules: execution drawn anywhere up to the latency, and wide latencies, so
    /// unlinked operations of one submit run in any order.
    pub(crate) const ADVERSARIAL: Self = Self {
        exec: None,
        latency: [
            Span::between(us(0), us(5)),
            Span::between(us(2), us(200)),
            Span::between(us(50), us(2000)),
            Span::between(us(1), us(50)),
            Span::between(us(5), us(500)),
        ],
    };

    /// The measured rules: execution at the submit, and each class's median latency, so one
    /// class completes in submission order.
    pub(crate) const MEASURED: Self = Self {
        exec: Some(Span::exactly(Duration::ZERO)),
        latency: [Span::exactly(us(1)), Span::exactly(us(8)), Span::exactly(us(850)), Span::exactly(us(10)), Span::exactly(us(12))],
    };

    /// One operation's `(exec, latency)`: drawn in a scheduled run, both 0 outside one, where
    /// nothing but the test moves the clock.
    pub(crate) fn draw(&self, class: Class, stream: &mut Stream) -> (Duration, Duration) {
        if !run::scheduled() {
            return (Duration::ZERO, Duration::ZERO);
        }
        let i = Class::ALL.iter().position(|c| *c == class).unwrap_or(0);
        let latency = self.latency[i].draw(stream);
        let exec = match self.exec {
            Some(span) => span.draw(stream),
            None => Span::between(Duration::ZERO, latency).draw(stream),
        };
        (exec, latency)
    }
}

/// A stream of draws (`SplitMix64`): a ring's own, or the network's.
#[derive(Clone, Debug)]
pub(crate) struct Stream(u64);

impl Stream {
    /// The stream of ring `ordinal` of a world of seed `world`, in a run of scheduler seed `run`
    /// (0 outside a scheduled run).
    pub(crate) fn new(world: u64, run: u64, ordinal: u32) -> Self {
        let mut s = Self(world ^ run.rotate_left(21) ^ u64::from(ordinal).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let _ = s.next();
        s
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A draw from nothing to `most`.
    pub(crate) fn up_to(&mut self, most: Duration) -> Duration {
        Span::between(Duration::ZERO, most).draw(self)
    }

    /// A draw in `0..n`, `n` at least 1.
    pub(crate) fn below(&mut self, n: u64) -> u64 {
        let wide = u128::from(self.next()) * u128::from(n);
        u64::try_from(wide >> 64).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::{Span, Stream};
    use core::time::Duration;

    #[test]
    fn a_draw_stays_inside_its_span() {
        let mut s = Stream::new(1, 2, 3);
        let span = Span {
            least: Duration::from_micros(2),
            most: Duration::from_micros(200),
        };
        for _ in 0..1000 {
            let d = span.draw(&mut s);
            assert!(d >= span.least && d <= span.most, "{d:?}");
        }
    }

    #[test]
    fn one_seed_replays_and_another_differs() {
        let span = Span {
            least: Duration::ZERO,
            most: Duration::from_millis(2),
        };
        let draws = |run| {
            let mut s = Stream::new(7, run, 1);
            (0..8).map(|_| span.draw(&mut s)).collect::<std::vec::Vec<_>>()
        };
        assert_eq!(draws(1), draws(1));
        assert_ne!(draws(1), draws(2));
    }
}
