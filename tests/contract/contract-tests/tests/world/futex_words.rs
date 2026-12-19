//! Which word a futex names: in shared memory the word of the object that is mapped, through
//! whichever mapping; in a process's own memory the address. Each case runs on the host's kernel
//! and, on many seeds, in the simulated world.

use std::{
    num::NonZeroU32,
    sync::{Arc, atomic::AtomicU32},
    time::Duration,
};

use cleantest_contract::scheduled::{RunEnded, RunSettings};
use worldports::{Completion as _, MapFlags, MappingOf, MemfdFlags, Prot, RingConfig, RingOp, Token, WaitEnd, prelude::*};
use worldports_host::Host;

use crate::support::world_from;

/// What the sleeper waits by, and what the waker wakes by.
#[derive(Clone, Copy, Debug)]
enum By {
    Plain,
    Masked,
    Ring,
}

const BY: [By; 3] = [By::Plain, By::Masked, By::Ring];
const MASK: NonZeroU32 = NonZeroU32::new(0b100).expect("not zero");
/// Where the word is in the memory: in its second page.
const AT: usize = 4096 + 24;
/// How long a sleeper that nobody wakes is given to show it.
const LATE: Duration = Duration::from_millis(20);
const LONG: Duration = Duration::from_secs(5);

/// A word of a mapping, which starts `from` bytes into its file.
struct Word<W: World> {
    map: MappingOf<W>,
    from: usize,
}

impl<W: World> Word<W> {
    /// Maps a new file of two pages twice: whole, and its second page alone.
    fn twice(w: &W, how: MapFlags) -> [Self; 2] {
        let os = w.os();
        let file = os.memfd_create(c"words", MemfdFlags::CLOEXEC).expect("a memfd");
        w.fs().set_len(&file, 8192).expect("its size");
        [0, 4096].map(|from| Self {
            map: os.mmap_file(&file, from as u64, 8192 - from, Prot::READ | Prot::WRITE, how).expect("mapped"),
            from,
        })
    }

    fn word(&self) -> &AtomicU32 {
        let at = self.map.as_ptr().wrapping_add(AT - self.from);
        // SAFETY: four bytes of the mapping, aligned, which the cases touch as this atomic alone.
        unsafe { AtomicU32::from_ptr(at.cast()) }
    }
}

fn small() -> RingConfig {
    RingConfig {
        entries: 8,
        recv_slots: 0,
        send_slots: 0,
        slot_len: 0,
        files: 1,
        ..RingConfig::default()
    }
}

/// Waits on `word` while it is zero; whether a wake, or a change, ended it before `within`.
fn sleeps<W: World>(w: &W, word: &AtomicU32, by: By, within: Duration) -> bool {
    let (os, until) = (w.os(), w.clock().now() + within);
    let is_up = |end: Option<WaitEnd>| end.is_some_and(|end| matches!(end, WaitEnd::Woken | WaitEnd::Changed));
    match by {
        By::Plain => is_up(os.futex_wait_by(word, 0, until)),
        By::Masked => is_up(os.futex_wait_bitset_by(word, 0, MASK, until).expect("masks")),
        By::Ring => {
            let mut ring = os.ring_setup(small()).expect("a ring");
            os.ring_push(&mut ring, RingOp::futex_wait(word, 0, Token(1))).map_err(|e| e.error).expect("pushed");
            let ended = os.ring_enter_by(&mut ring, 1, until).expect("entered").is_some();
            ended && os.ring_next(&mut ring).expect("a look").is_some()
        }
    }
}

/// Wakes one sleeper of `word`: how many there were.
fn wakes<W: World>(w: &W, word: &AtomicU32, by: By) -> u32 {
    let os = w.os();
    match by {
        By::Plain => os.futex_wake(word, 1),
        By::Masked => os.futex_wake_bitset(word, 1, MASK).expect("masks"),
        By::Ring => {
            let mut ring = os.ring_setup(small()).expect("a ring");
            os.ring_push(&mut ring, RingOp::futex_wake(word, 1, Token(1))).map_err(|e| e.error).expect("pushed");
            os.ring_enter_by(&mut ring, 1, w.clock().now() + LONG).expect("entered").expect("in time");
            let woken = os.ring_next(&mut ring).expect("a look").expect("a completion").result().expect("woken");
            u32::try_from(woken).expect("a count")
        }
    }
}

/// One thread sleeps on the first word, another wakes the second a while later, and again until a
/// wake finds a sleeper or `within` has passed: on the machine's clock nothing says when the
/// sleeper sleeps, and a wake before then finds nobody. Whether the sleeper was woken, and how
/// many the waker was told of.
fn meet<W>(w: &W, words: [Word<W>; 2], (sleeper, waker): (By, By), within: Duration) -> (bool, u32)
where
    W: World + Clone + Send + Sync + 'static,
    MappingOf<W>: Send + Sync,
{
    let words = Arc::new(words);
    let (theirs, other) = (Arc::clone(&words), w.clone());
    let sleep = move || sleeps(&other, theirs[0].word(), sleeper, within);
    let mut thread = w.threads().spawn("sleeper", sleep).expect("a thread");
    w.clock().sleep_by(w.clock().now() + LATE / 2);
    let until = w.clock().now() + within;
    let told = loop {
        let told = wakes(w, words[1].word(), waker);
        if told > 0 || w.clock().now() >= until {
            break told;
        }
        w.clock().sleep_by(w.clock().now() + LATE / 10);
    };
    let up = w.threads().join_by(&mut thread, w.clock().now() + 2 * LONG).expect("joined").expect("ended").expect("no panic");
    (up, told)
}

fn through_two_mappings<W>(w: &W)
where
    W: World + Clone + Send + Sync + 'static,
    MappingOf<W>: Send + Sync,
{
    for sleeper in BY {
        for waker in BY {
            let met = meet(w, Word::twice(w, MapFlags::SHARED), (sleeper, waker), LONG);
            assert_eq!(met, (true, 1), "{sleeper:?} woken by {waker:?}");
        }
    }
}

/// Copies of one file's page are two words, and so are the same places of two files.
fn of_two_memories<W>(w: &W)
where
    W: World + Clone + Send + Sync + 'static,
    MappingOf<W>: Send + Sync,
{
    for by in BY {
        let met = meet(w, Word::twice(w, MapFlags::PRIVATE), (by, by), LATE);
        assert_eq!(met, (false, 0), "{by:?}, in private memory");
        let ([one, _], [other, _]) = (Word::twice(w, MapFlags::SHARED), Word::twice(w, MapFlags::SHARED));
        assert_eq!(meet(w, [one, other], (by, by), LATE), (false, 0), "{by:?}, in two files");
    }
}

/// Doors: `os.futex_wait_by`, `os.futex_wake`, `os.futex_wait_bitset_by`, `os.futex_wake_bitset`.
#[test]
#[cfg_attr(miri, ignore = "shared mappings")]
fn a_shared_word_is_one_through_every_mapping() {
    through_two_mappings(&Host);
    for seed in 1..=50 {
        let ran = world_from("{}", &format!("words-shared-{seed}"))
            .expect("world")
            .run_scheduled(&RunSettings::seeded(seed), |w| through_two_mappings(&w));
        assert!(matches!(ran.end, RunEnded::Finished), "seed {seed}: {:?}", ran.end);
    }
}

#[test]
#[cfg_attr(miri, ignore = "shared mappings")]
fn words_of_two_memories_are_two() {
    of_two_memories(&Host);
    for seed in 1..=50 {
        let ran = world_from("{}", &format!("words-apart-{seed}"))
            .expect("world")
            .run_scheduled(&RunSettings::seeded(seed), |w| of_two_memories(&w));
        assert!(matches!(ran.end, RunEnded::Finished), "seed {seed}: {:?}", ran.end);
    }
}
