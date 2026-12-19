//! What the families' tests share.

use core::{ptr::NonNull, time::Duration};
use std::{
    env,
    sync::atomic::{AtomicU64, Ordering},
    thread,
};

use cleantest_contract::{
    __private::{RunnerWorld as _, WorldDecl, test_id},
    Child, ChildState, SimClock, SimWorld,
    scheduled::{REPLAY_VAR, RunEnded, RunSettings, SEED_VAR, Sweep},
};
use worldports::{PageSize, RegionOf, prelude::*};

/// Builds the world a `world:` block declares, for the test named `name`.
pub fn world_from(yaml: &str, name: &str) -> SimWorld {
    world_on(SimClock::at_zero(), yaml, name)
}

/// As [`world_from`], on `clock`.
pub fn world_on(clock: SimClock, yaml: &str, name: &str) -> SimWorld {
    let decl: WorldDecl = serde_yaml_ng::from_str(yaml).expect("a world block");
    decl.check().expect("a world that may be declared");
    SimWorld::build(decl, clock, test_id(name, None)).expect("a world")
}

/// Calls `run` with each seed from 1 to `seeds`, eight at a time, on threads that carry the test's
/// name: a sweep's failure says it.
fn eight_at_a_time(seeds: u64, run: impl Fn(u64) + Sync) {
    let next = AtomicU64::new(1);
    let test = thread::current().name().unwrap_or_default().to_owned();
    thread::scope(|all| {
        let each = || {
            while let Some(seed) = Some(next.fetch_add(1, Ordering::Relaxed)).filter(|s| *s <= seeds) {
                run(seed);
            }
        };
        for _ in 0..8 {
            thread::Builder::new().name(test.clone()).spawn_scoped(all, each).expect("a thread");
        }
    });
}

/// Runs `run` in a scheduled run of each seed from 1 to `seeds`, eight at a time, each in a world
/// that `make` makes: every one finishes.
pub fn each_seed(seeds: u64, make: impl Fn() -> SimWorld + Sync, run: impl Fn(&SimWorld, u64) + Clone + Send + Sync + 'static) {
    eight_at_a_time(seeds, |seed| {
        let run = run.clone();
        let ran = make().run_scheduled(&RunSettings::seeded(seed), move |w| run(&w, seed));
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    });
}

/// Longer than any process here waits for another.
pub const LONG: Duration = Duration::from_secs(10);

/// Runs `body` on `seeds` seeds, eight at a time, each in a world of its own that `make` makes. On a hosted runner
/// (`CI` set), whose few slow processors a test's time limit was not set for, a fifth of them.
/// Returns how many it ran.
pub fn among_processes(seeds: u64, make: impl Fn() -> SimWorld + Sync, body: fn(SimWorld)) -> u64 {
    let seeds = if env::var_os("CI").is_some() { seeds / 5 } else { seeds };
    let mut sweep = Sweep::seeds(seeds);
    // Beside a whole suite's other tests.
    sweep.wall_limit = Duration::from_secs(110);
    if [SEED_VAR, REPLAY_VAR].iter().any(|asked| env::var_os(asked).is_some()) {
        // One run is asked for, which the sweep finds.
        SimWorld::sweep(&sweep, make, body);
        return seeds;
    }
    eight_at_a_time(seeds, |seed| {
        let mut one = sweep.clone();
        one.seed = Some(seed);
        SimWorld::sweep(&one, &make, body);
    });
    seeds
}

/// A page of words that processes share by its name.
pub struct Words<W: World = SimWorld> {
    w: W,
    page: RegionOf<W>,
}

impl<W: World> Words<W> {
    pub const BYTES: usize = 4096;

    pub fn create(w: &W) -> Self {
        Self::create_as(w, "/words")
    }
    pub fn open(w: &W) -> Self {
        Self::open_as(w, "/words")
    }
    pub fn create_as(w: &W, name: &str) -> Self {
        let page = w.shm().create(name, Self::BYTES, PageSize::Base).expect("a page");
        Self { w: w.clone(), page }
    }
    pub fn open_as(w: &W, name: &str) -> Self {
        let page = w.shm().open(name).expect("the page");
        Self { w: w.clone(), page }
    }
    pub fn start(&self) -> NonNull<u64> {
        NonNull::new(self.page.as_ptr()).expect("mapped").cast()
    }
    pub fn word(&self, n: usize) -> &AtomicU64 {
        assert!(n < Self::BYTES / 8, "word {n}");
        // SAFETY: eight bytes of the page, aligned; processes touch them as atomics alone, and a
        // card between their steps.
        unsafe { AtomicU64::from_ptr(self.start().as_ptr().wrapping_add(n)) }
    }
    pub fn load(&self, n: usize) -> u64 {
        self.word(n).load(Ordering::Acquire)
    }
    pub fn store(&self, n: usize, value: u64) {
        self.word(n).store(value, Ordering::Release);
    }
    /// Word `n` once it is not zero, which another process makes it; `None` when `gave_up` says
    /// that none will, or nothing came for long.
    pub fn filled(&self, n: usize, gave_up: impl Fn() -> bool) -> Option<u64> {
        let until = self.w.clock().now() + LONG;
        let seen = self.w.spin_poll_by(until, || Some(self.load(n)).filter(|v| *v != 0 || gave_up()));
        seen.filter(|v| *v != 0)
    }
}

/// Does nothing until the process is killed.
pub fn live_on(w: &impl World) -> ! {
    loop {
        w.clock().sleep_by(w.clock().now() + Duration::from_millis(1));
    }
}

/// Whether `child` has ended.
pub fn has_ended(child: &Child) -> bool {
    matches!(child.state(), ChildState::Exited | ChildState::Panicked | ChildState::Signalled)
}

#[cfg(feature = "test_hw")]
pub use counted::{Counted, Host};

#[cfg(feature = "test_hw")]
mod counted {
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex, MutexGuard, PoisonError},
    };

    use cleantest_conformance::{Armed, Told};
    use worldports::{Verdict, World};
    use worldports_host::{Ended, Observer, TypedCall};

    /// An observer of the host's world that counts the calls of each entry and refuses the next
    /// one it is told to. It keeps nothing of a call but its count: a suite polls for seconds,
    /// millions of calls.
    #[derive(Default)]
    pub struct Counted {
        told: Mutex<BTreeMap<&'static str, Told>>,
        refuse: Mutex<Option<(&'static str, &'static str)>>,
    }

    fn locked<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
        of.lock().unwrap_or_else(PoisonError::into_inner)
    }

    impl Counted {
        pub fn new() -> Arc<Self> {
            Arc::default()
        }
        pub fn refuse_next(&self, entry: &'static str, reason: &'static str) {
            *locked(&self.refuse) = Some((entry, reason));
        }
        pub fn told(&self, entry: &str) -> Told {
            locked(&self.told).get(entry).copied().unwrap_or_default()
        }
        fn note(&self, entry: &'static str, how: impl FnOnce(&mut Told)) {
            how(locked(&self.told).entry(entry).or_default());
        }
    }

    impl Observer for Counted {
        fn enter(&self, call: &TypedCall<'_>) -> Verdict {
            let entry = call.entry();
            self.note(entry, |t| t.entered += 1);
            let refused = locked(&self.refuse).take_if(|(e, _)| *e == entry && !call.must_run());
            let Some((_, reason)) = refused else { return Verdict::Run };
            self.note(entry, |t| t.refused += 1);
            call.refusal(reason)
        }
        fn leave(&self, call: &TypedCall<'_>, end: Ended) {
            self.note(call.entry(), |t| match end {
                Ended::Ok => t.succeeded += 1,
                _ => t.failed += 1,
            });
        }
    }

    /// The host's world and the observer it tells.
    pub struct Host<W> {
        pub world: W,
        pub watch: Arc<Counted>,
    }

    impl<W: World> Armed for Host<W> {
        type World = W;

        fn world(&self) -> &W {
            &self.world
        }
        fn refuse_next(&self, entry: &'static str, reason: &'static str) {
            self.watch.refuse_next(entry, reason);
        }
        fn told(&self, entry: &'static str) -> Told {
            self.watch.told(entry)
        }
    }
}
