//! A run's schedule: what a replay needs, every choice the run made, and how it ended.
//!
//! ```text
//!   header: magic · its own length · seed · strategy · the time rule's record · the
//!           program's place · the input's length and digest · the call's place · the test's
//!           name · the document's text · the machines' names
//!   entries: one per choice, the number (from 1) of the thread chosen, as a varint
//!   trailer: 0x00 · the end (kind, points, texts, threads) · its length · its digest
//! ```
//!
//! An entry never starts with a zero byte, so the trailer's marker ends the entries. A schedule
//! is read as bytes nobody vouches for: every length is checked against what is there.

use std::{string::String, vec::Vec};

use thiserror::Error;

use super::rule::{RECORD_BYTES, TimeRule};

const MAGIC: &[u8; 8] = b"ctSCHED2";

/// The seeded generator every choice of a run is drawn from.
#[derive(Clone, Debug)]
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) const fn new(seed: u64) -> Self {
        Self(seed)
    }
    /// The next draw (`SplitMix64`).
    pub(crate) fn draw(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    /// A draw below `n`, which is not zero.
    pub(crate) fn below(&mut self, n: usize) -> usize {
        let n = n as u64;
        usize::try_from(self.draw() % n).unwrap_or(0)
    }
}

/// FNV-1a over `bytes`.
pub(crate) fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// What a schedule says of its run before the first choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Header {
    pub(crate) seed: u64,
    pub(crate) rule: TimeRule,
    /// Where the program is in the binary.
    pub(crate) program: u64,
    pub(crate) input_len: u64,
    pub(crate) input_digest: u64,
    /// The call's place in the source.
    pub(crate) place: String,
    /// The test's full name; empty when it was not known.
    pub(crate) test: String,
    /// The scenario's document as it stood at the call.
    pub(crate) document: String,
    /// The names of the run's machines, in their order; none when a world is alone in it.
    pub(crate) machines: Vec<String>,
}

/// How a run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndKind {
    Finished,
    Failed,
    Panicked,
    Stopped,
    Crashed,
}

/// A run's end, as the trailer holds it and as it crosses from the run to the test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct End {
    pub(crate) kind: EndKind,
    /// The choices made before the end.
    pub(crate) points: u64,
    /// The output, the breach, the panic's payload or the report.
    pub(crate) text: String,
    /// Each thread and the call it was in, for a stopped or crashed run.
    pub(crate) threads: Vec<(String, String)>,
    /// The signal, for a crashed run.
    pub(crate) signal: i32,
}

/// Why bytes are not a schedule.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub(crate) enum ScheduleError {
    #[error("not a schedule: it does not start with the schedule's mark")]
    Magic,
    #[error("the schedule ends inside its {0}")]
    Short(&'static str),
    #[error("the schedule's {0} names no value")]
    Field(&'static str),
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&u32::try_from(s.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

/// A reader over bytes that checks every length.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize, field: &'static str) -> Result<&'a [u8], ScheduleError> {
        let end = self.at.checked_add(n).filter(|end| *end <= self.bytes.len()).ok_or(ScheduleError::Short(field))?;
        let part = &self.bytes[self.at..end];
        self.at = end;
        Ok(part)
    }
    fn u32(&mut self, field: &'static str) -> Result<u32, ScheduleError> {
        self.take(4, field)?.try_into().map(u32::from_le_bytes).map_err(|_| ScheduleError::Short(field))
    }
    fn u64(&mut self, field: &'static str) -> Result<u64, ScheduleError> {
        self.take(8, field)?.try_into().map(u64::from_le_bytes).map_err(|_| ScheduleError::Short(field))
    }
    fn str(&mut self, field: &'static str) -> Result<String, ScheduleError> {
        let len = usize::try_from(self.u32(field)?).map_err(|_| ScheduleError::Short(field))?;
        String::from_utf8(self.take(len, field)?.to_vec()).map_err(|_| ScheduleError::Field(field))
    }
}

impl Header {
    /// The header's bytes.
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&self.seed.to_le_bytes());
        body.push(0); // the strategy: the random walk
        body.extend_from_slice(&self.rule.to_bytes());
        body.extend_from_slice(&self.program.to_le_bytes());
        body.extend_from_slice(&self.input_len.to_le_bytes());
        body.extend_from_slice(&self.input_digest.to_le_bytes());
        put_str(&mut body, &self.place);
        put_str(&mut body, &self.test);
        put_str(&mut body, &self.document);
        body.extend_from_slice(&u32::try_from(self.machines.len()).unwrap_or(u32::MAX).to_le_bytes());
        for machine in &self.machines {
            put_str(&mut body, machine);
        }
        let mut out = Vec::with_capacity(body.len() + 12);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&u32::try_from(body.len() + 12).unwrap_or(u32::MAX).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }
    /// Reads a schedule's header, and returns it with its length.
    pub(crate) fn read(bytes: &[u8]) -> Result<(Self, usize), ScheduleError> {
        let mut r = Reader { bytes, at: 0 };
        if r.take(8, "mark").map_err(|_| ScheduleError::Magic)? != MAGIC {
            return Err(ScheduleError::Magic);
        }
        let len = usize::try_from(r.u32("header")?).map_err(|_| ScheduleError::Short("header"))?;
        if len > bytes.len() || len < 12 {
            return Err(ScheduleError::Short("header"));
        }
        let mut r = Reader { bytes: &bytes[..len], at: 12 };
        let seed = r.u64("seed")?;
        if r.take(1, "strategy")? != [0] {
            return Err(ScheduleError::Field("strategy"));
        }
        let record: &[u8; RECORD_BYTES] = r.take(RECORD_BYTES, "time rule")?.try_into().map_err(|_| ScheduleError::Short("time rule"))?;
        let rule = TimeRule::from_bytes(record).ok_or(ScheduleError::Field("time rule"))?;
        let header = Self {
            seed,
            rule,
            program: r.u64("program")?,
            input_len: r.u64("input")?,
            input_digest: r.u64("input")?,
            place: r.str("place")?,
            test: r.str("test name")?,
            document: r.str("document")?,
            machines: (0..r.u32("machines")?).map(|_| r.str("machines")).collect::<Result<_, _>>()?,
        };
        Ok((header, len))
    }
}

impl End {
    /// The trailer's bytes: the marker, the end, its length and its digest.
    pub(crate) fn to_trailer(&self) -> Vec<u8> {
        let mut fields = Vec::new();
        fields.push(match self.kind {
            EndKind::Finished => 1,
            EndKind::Failed => 2,
            EndKind::Panicked => 3,
            EndKind::Stopped => 4,
            EndKind::Crashed => 5,
        });
        fields.extend_from_slice(&self.points.to_le_bytes());
        fields.extend_from_slice(&self.signal.to_le_bytes());
        put_str(&mut fields, &self.text);
        fields.extend_from_slice(&u32::try_from(self.threads.len()).unwrap_or(u32::MAX).to_le_bytes());
        for (name, call) in &self.threads {
            put_str(&mut fields, name);
            put_str(&mut fields, call);
        }
        let mut out = Vec::with_capacity(fields.len() + 13);
        out.push(0);
        out.extend_from_slice(&fields);
        out.extend_from_slice(&u32::try_from(fields.len()).unwrap_or(u32::MAX).to_le_bytes());
        out.extend_from_slice(&digest(&fields).to_le_bytes());
        out
    }
    /// Reads the trailer at the end of `bytes` (a schedule from its header's end on), and
    /// returns the end with the length of the entries before it; `None` when the bytes do not
    /// end in a whole trailer: the recording was cut off.
    pub(crate) fn from_trailer(bytes: &[u8]) -> Option<(Self, usize)> {
        let tail = bytes.len().checked_sub(12)?;
        let len = usize::try_from(u32::from_le_bytes(bytes[tail..tail + 4].try_into().ok()?)).ok()?;
        let said = u64::from_le_bytes(bytes[tail + 4..].try_into().ok()?);
        let start = tail.checked_sub(len)?;
        let marker = start.checked_sub(1)?;
        let fields = &bytes[start..tail];
        if bytes[marker] != 0 || digest(fields) != said {
            return None;
        }
        let mut r = Reader { bytes: fields, at: 0 };
        let kind = match r.take(1, "end").ok()?[0] {
            1 => EndKind::Finished,
            2 => EndKind::Failed,
            3 => EndKind::Panicked,
            4 => EndKind::Stopped,
            5 => EndKind::Crashed,
            _ => return None,
        };
        let points = r.u64("end").ok()?;
        let signal = i32::from_le_bytes(r.take(4, "end").ok()?.try_into().ok()?);
        let text = r.str("end").ok()?;
        let count = r.u32("end").ok()?;
        let mut threads = Vec::new();
        for _ in 0..count {
            threads.push((r.str("end").ok()?, r.str("end").ok()?));
        }
        let end = Self { kind, points, text, threads, signal };
        Some((end, marker))
    }
}

/// Appends a choice: the chosen thread's number, from 1.
pub(crate) fn put_choice(out: &mut Vec<u8>, mut number: u64) {
    loop {
        let low = (number & 0x7f) as u8;
        number >>= 7;
        if number == 0 {
            out.push(low);
            return;
        }
        out.push(low | 0x80);
    }
}

/// Reads the choice at `at`, and returns it with the place after it; `None` at the entries'
/// end or inside a cut entry.
pub(crate) fn take_choice(entries: &[u8], mut at: usize) -> Option<(u64, usize)> {
    let mut number = 0_u64;
    let mut shift = 0_u32;
    loop {
        let byte = *entries.get(at)?;
        at += 1;
        number |= u64::from(byte & 0x7f).checked_shl(shift)?;
        if byte & 0x80 == 0 {
            return (number != 0).then_some((number, at));
        }
        shift += 7;
    }
}

#[cfg(test)]
mod tests {
    use std::{string::String, vec, vec::Vec};

    use super::{End, EndKind, Header, Rng, ScheduleError, put_choice, take_choice};
    use crate::sched::rule::TimeRule;

    fn header() -> Header {
        Header {
            seed: 0x5eed_0042,
            rule: TimeRule::default(),
            program: 0x1234,
            input_len: 5,
            input_digest: 9,
            place: String::from("tests/drain.rs:14:5"),
            test: String::from("mailbox::two_peers"),
            document: String::from("world: {}\n"),
            machines: vec![String::from("a"), String::from("b")],
        }
    }

    #[test]
    fn a_schedule_reads_back_header_entries_and_trailer() {
        let mut bytes = header().to_bytes();
        let entries_from = bytes.len();
        for choice in [1, 2, 300, 1] {
            put_choice(&mut bytes, choice);
        }
        let end = End {
            kind: EndKind::Stopped,
            points: 4,
            text: String::from("deadlock"),
            threads: vec![(String::from("main"), String::from("threads.join_by"))],
            signal: 0,
        };
        bytes.extend_from_slice(&end.to_trailer());

        let (read, len) = Header::read(&bytes).expect("a header");
        assert_eq!((read, len), (header(), entries_from));
        let (read_end, entries_len) = End::from_trailer(&bytes[len..]).expect("a trailer");
        assert_eq!(read_end, end);
        let entries = &bytes[len..len + entries_len];
        let mut at = 0;
        let mut choices = Vec::new();
        while let Some((choice, next)) = take_choice(entries, at) {
            choices.push(choice);
            at = next;
        }
        assert_eq!(choices, [1, 2, 300, 1]);
    }

    #[test]
    fn bytes_that_are_no_schedule_are_refused_by_the_field_that_fails() {
        assert_eq!(Header::read(b"nothing"), Err(ScheduleError::Magic));
        let whole = header().to_bytes();
        assert_eq!(Header::read(&[b"ctSCHED1", &whole[8..]].concat()), Err(ScheduleError::Magic), "another form's mark");
        assert_eq!(Header::read(&whole[..20]), Err(ScheduleError::Short("header")));
        let mut lying = whole.clone();
        lying[8..12].copy_from_slice(&40_u32.to_le_bytes());
        assert!(matches!(Header::read(&lying), Err(ScheduleError::Short(_))), "a length shorter than the fields");
        let mut cut = whole;
        put_choice(&mut cut, 2);
        let len = Header::read(&cut).expect("a header").1;
        assert_eq!(End::from_trailer(&cut[len..]), None, "no trailer: the recording was cut off");
    }

    #[test]
    fn one_seed_gives_one_sequence_of_draws() {
        let draws = |seed| {
            let mut rng = Rng::new(seed);
            [rng.below(7), rng.below(7), rng.below(7), rng.below(7)]
        };
        assert_eq!(draws(42), draws(42));
        assert_ne!(draws(42), draws(43));
    }
}
