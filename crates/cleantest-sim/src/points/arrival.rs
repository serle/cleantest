//! An arrival at a point: each world call (its part entry, and its site when labelled) is one,
//! counted per participant under the process lock `L`. In a child, the arrival reads its arm word
//! and its declared armings inside that count step, and parks or dies there; in the test process
//! a park or kill armed for every participant fails the test, naming `of:`.
//!
//! The crash sweep's victim also records each arrival of its main thread by identity (the point
//! and the call's path), so a later run kills at the same call or reports that it diverged.
//!
//! The arm word is read inside the count step because a model checker showed that only then does a
//! park fire at exactly the nth arrival of its arming, with no arrival made before it counted.

use core::sync::atomic::Ordering;
use std::{
    collections::BTreeMap,
    format,
    path::Path,
    string::{String, ToString},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak},
    thread::{self, ThreadId},
    vec::Vec,
};

use super::point_index;
use crate::os::children::{ChildSide, ParkAt, Record, Resident, kill_self, waits::Arming};

/// A park or kill a scenario declared under `world.faults`, for one child or every one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Declared {
    /// Its place under `world.faults`, for messages.
    pub(crate) at: String,
    /// The point: an entry (`fs.write`) or a site (`desk.in_lock`).
    pub(crate) point: String,
    /// Park (`true`) or kill (`false`).
    pub(crate) park: bool,
    /// The participant it acts in; every child when `None`.
    pub(crate) of: Option<String>,
    /// The first arrival it acts on (from 1).
    pub(crate) nth: u64,
    /// How many arrivals it acts on.
    pub(crate) times: u64,
    /// May never act.
    pub(crate) optional: bool,
}

/// A kill at the `nth` arrival at `point`. The crash sweep's, which has a recording, is the main
/// thread's arrival, and only if its arrivals so far are the recorded ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KillAt {
    /// The point.
    pub(crate) point: String,
    /// Which arrival at it (from 1).
    pub(crate) nth: u64,
    /// The recording's identities up to and including the armed call.
    pub(crate) expect: Option<Vec<String>>,
}

/// What `L` guards: the participant's counts.
#[derive(Debug, Default)]
struct Counts {
    /// Arrivals per point, from the participant's start.
    per_point: BTreeMap<String, u64>,
    /// The arm word's epoch last seen, its point, its arrivals since, and whether it is live.
    epoch: u16,
    armed: Option<(u32, u16)>,
    armed_seen: u64,
    /// Each declared arming's matching arrivals and acts.
    declared: Vec<(u64, u64)>,
    /// The main thread's arrivals, by identity.
    sequence: Vec<String>,
    /// The sweep's kill fired, or found the run diverged.
    kill_done: bool,
}

/// This process as a participant of its world.
pub(crate) struct Participant {
    side: Option<Arc<ChildSide>>,
    /// The process inside the run this participant is, when it is one.
    resident: Option<Weak<Resident>>,
    /// Its name, when it is a child of either kind.
    name: Option<String>,
    declared: Vec<Declared>,
    kill_at: Option<KillAt>,
    /// The thread the verb runs on: the sweep's thread `0`.
    main: OnceLock<ThreadId>,
    l: Mutex<Counts>,
}

/// What an arrival does once `L` is released.
enum Act {
    Park(ParkAt),
    Kill(String),
}

impl Participant {
    /// The test process: it parks and kills nowhere; `declared` are the world's armings, any
    /// for every participant failing an arrival here.
    pub(crate) fn test(declared: Vec<Declared>) -> Self {
        Self::new(None, None, None, declared, None).on_this_thread()
    }
    /// A child joined to its parent's world, the verb about to run on this thread.
    pub(crate) fn child(side: Arc<ChildSide>, declared: Vec<Declared>, kill_at: Option<KillAt>) -> Self {
        let name = side.name().to_string();
        Self::new(Some(side), None, Some(name), declared, kill_at).on_this_thread()
    }
    /// A process inside a seeded run: `resident`, named `name`, whose main thread
    /// [`begins`](Self::begins) later.
    pub(crate) fn resident(resident: Weak<Resident>, name: &str, declared: Vec<Declared>, kill_at: Option<KillAt>) -> Self {
        Self::new(None, Some(resident), Some(name.to_string()), declared, kill_at)
    }
    fn new(side: Option<Arc<ChildSide>>, resident: Option<Weak<Resident>>, name: Option<String>, declared: Vec<Declared>, kill_at: Option<KillAt>) -> Self {
        let n = declared.len();
        Self {
            side,
            resident,
            name,
            declared,
            kill_at,
            main: OnceLock::new(),
            l: Mutex::new(Counts {
                declared: vec_of(n),
                ..Counts::default()
            }),
        }
    }
    /// The calling thread is the participant's main one.
    pub(crate) fn begins(&self) {
        let _ = self.main.set(thread::current().id());
    }
    fn on_this_thread(self) -> Self {
        self.begins();
        self
    }
    /// The process inside the run this participant is.
    pub(crate) fn as_resident(&self) -> Option<Arc<Resident>> {
        self.resident.as_ref().and_then(Weak::upgrade)
    }
    /// Whether it is a process inside the run whose end the test has seen.
    pub(crate) fn was_reaped(&self) -> bool {
        self.resident.as_ref().is_some_and(|r| r.upgrade().is_none_or(|r| r.is_reaped()))
    }
    /// Arms a process inside the run to park at the `nth` arrival from here at the point numbered
    /// `point`.
    pub(crate) fn arm(&self, point: u32, nth: u16) {
        let mut l = self.lock();
        l.armed = Some((point, nth));
        l.armed_seen = 0;
    }
    /// The main thread's arrivals so far, by identity.
    pub(crate) fn sequence(&self) -> Vec<String> {
        self.lock().sequence.clone()
    }
    /// The child's side of the world, when this process is a child.
    pub(crate) fn child_side(&self) -> Option<&ChildSide> {
        self.side.as_deref()
    }
    /// The child's side, shared: what a forked child's panic hook keeps for the process's life.
    pub(crate) fn child_side_shared(&self) -> Option<Arc<ChildSide>> {
        self.side.clone()
    }
    /// The world's declared armings.
    pub(crate) fn declared(&self) -> &[Declared] {
        &self.declared
    }
    fn lock(&self) -> MutexGuard<'_, Counts> {
        self.l.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// One arrival at `entry` (labelled `site`, if any) on `path`: counted, then the park or kill
    /// it is armed with, if any.
    ///
    /// # Panics
    ///
    /// In the test process, at a park or kill armed for every participant: the conductor never
    /// parks and never kills itself.
    #[track_caller]
    pub(crate) fn arrive(&self, entry: &str, site: Option<&str>, path: Option<&Path>) {
        let both = [site.unwrap_or(entry), entry];
        let points = if site.is_some() { &both[..] } else { &both[1..] };
        let act = {
            let mut l = self.lock();
            for p in points {
                match l.per_point.get_mut(*p) {
                    Some(seen) => *seen += 1,
                    None => drop(l.per_point.insert((*p).to_string(), 1)),
                }
            }
            let mut act = self.sweep(&mut l, entry, site, path);
            if let Some(side) = &self.side {
                read_arm_word(&mut l, side);
            }
            act = act.or_else(|| armed(&mut l, points));
            act.or_else(|| self.declared_act(&mut l, points))
        };
        match act {
            None => {}
            Some(Act::Kill(point)) => {
                if let Some(resident) = self.as_resident() {
                    resident.killed(point);
                    return;
                }
                if let Some(side) = &self.side {
                    side.send(Record::Killed, &point);
                }
                kill_self();
            }
            Some(Act::Park(at)) => match (&self.side, self.as_resident()) {
                (Some(side), _) => side.park(&at),
                (None, Some(resident)) => resident.park(&at),
                (None, None) => panic!("{}", in_test(&at.point, "park")),
            },
        }
    }
    /// The sweep: the main thread's identity recorded, and the armed kill checked against it.
    fn sweep(&self, l: &mut Counts, entry: &str, site: Option<&str>, path: Option<&Path>) -> Option<Act> {
        let main = self.main.get() == Some(&thread::current().id());
        if main {
            let id = identity(entry, site, path);
            if let Some(side) = &self.side {
                side.send(Record::Call, &id);
            }
            l.sequence.push(id);
        }
        let k = self.kill_at.as_ref()?;
        if !main && k.expect.is_some() {
            return None;
        }
        if l.kill_done || !(entry == k.point || site == Some(k.point.as_str())) || l.per_point.get(&k.point).copied() != Some(k.nth) {
            return None;
        }
        l.kill_done = true;
        let Some(expect) = k.expect.as_ref().filter(|expect| **expect != l.sequence) else {
            return Some(Act::Kill(k.point.clone()));
        };
        let j = l.sequence.iter().zip(expect).position(|(a, b)| a != b).unwrap_or(l.sequence.len().min(expect.len()));
        if let Some(side) = &self.side {
            side.send(Record::Diverged, &format!("{}", j + 1));
        }
        None
    }
    /// The declared armings for this participant: each counts its matching arrivals.
    fn declared_act(&self, l: &mut Counts, points: &[&str]) -> Option<Act> {
        let me = self.name.as_deref();
        let mut act = None;
        for (i, d) in self.declared.iter().enumerate() {
            if !points.contains(&d.point.as_str()) || d.of.as_deref().is_some_and(|of| Some(of) != me) {
                continue;
            }
            let (seen, acted) = &mut l.declared[i];
            *seen += 1;
            if act.is_some() || *seen < d.nth || *acted >= d.times {
                continue;
            }
            *acted += 1;
            if me.is_none() {
                panic!("{}", in_test(&d.point, if d.park { "park" } else { "kill" }));
            }
            act = Some(if d.park {
                Act::Park(ParkAt {
                    point: d.point.clone(),
                    index: point_index(&d.point).unwrap_or(u32::MAX),
                    epoch: 0,
                })
            } else {
                Act::Kill(d.point.clone())
            });
        }
        act
    }
    /// The declared armings that never acted here, for the world's end (`optional:` excepted).
    pub(crate) fn unacted(&self) -> Vec<String> {
        let l = self.lock();
        self.declared
            .iter()
            .zip(&l.declared)
            .filter(|(d, (_, acted))| !d.optional && *acted == 0 && self.name.is_some() && d.of.as_deref().is_none_or(|of| Some(of) == self.name.as_deref()))
            .map(|(d, _)| format!("{}: the point was never reached in this participant; mark it `optional: true` if it may not", d.at))
            .collect()
    }
}

/// Takes the arm word in, inside the count step: a new epoch starts its count at this arrival.
fn read_arm_word(l: &mut Counts, side: &ChildSide) {
    let word = side.waits().arm.load(Ordering::Acquire);
    if let Some(a) = Arming::from_word(word)
        && a.epoch != l.epoch
    {
        l.epoch = a.epoch;
        l.armed = Some((a.point, a.nth));
        l.armed_seen = 0;
    }
}

/// The arming in force: counted when this arrival is at its point, and a park at its last.
fn armed(l: &mut Counts, points: &[&str]) -> Option<Act> {
    let (point, nth) = l.armed?;
    let hit = points.iter().find(|p| point_index(p) == Some(point))?;
    l.armed_seen += 1;
    if l.armed_seen < u64::from(nth) {
        return None;
    }
    l.armed = None;
    Some(Act::Park(ParkAt {
        point: (*hit).to_string(),
        index: point,
        epoch: l.epoch,
    }))
}

fn vec_of(n: usize) -> Vec<(u64, u64)> {
    (0..n).map(|_| (0, 0)).collect()
}

/// A call's identity: its point (the site first, when labelled) and the path it names.
fn identity(entry: &str, site: Option<&str>, path: Option<&Path>) -> String {
    format!("{entry}|{}|{}", site.unwrap_or(""), path.map(Path::display).map_or_else(String::new, |p| p.to_string()))
}

/// The message of a park or kill reached in the test process.
fn in_test(point: &str, action: &str) -> String {
    format!("the test process reached {point}, armed with {action}: park and kill act in a child or a peer; name one with `of:`")
}
