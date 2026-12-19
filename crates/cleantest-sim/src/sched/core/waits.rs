//! What threads wait on: mutexes, joins, parks, futex words, condition variables, barriers and
//! cells, and the cycle of waits that can never end.

use core::mem;
use std::{format, string::String, sync::Arc, vec::Vec};

use super::{Core, State, StopKind, Tid, Wait, Woke};
use crate::sched::{place::MachineSet, signal::Signal, timing::Cause};
use cleantest_process::kernel::FutexKey;

impl Core {
    /// The threads blocked in `wait`, in the order they began to.
    fn waiters(&self, wait: Wait) -> Vec<Tid> {
        let mut found: Vec<(u64, Tid)> = self
            .threads
            .iter()
            .enumerate()
            .filter_map(|(t, thread)| match thread.state {
                State::Blocked { wait: its, seq, .. } if its == wait => Some((seq, t)),
                _ => None,
            })
            .collect();
        found.sort_unstable();
        found.into_iter().map(|(_, t)| t).collect()
    }
    /// The thread that ends `wait`, where the scheduler knows it.
    pub(super) fn holder(&self, wait: Wait) -> Option<Tid> {
        match wait {
            Wait::Lock(mutex) => self.locks.get(&mutex).copied(),
            Wait::Join(of) => Some(of),
            Wait::Futex(FutexKey::Private(word)) => self.cells.get(&word).map(|(maker, _)| *maker),
            Wait::Door => self.door.as_ref().map(|d| d.owner),
            Wait::Futex(FutexKey::Shared { .. }) | Wait::Machine | Wait::Park | Wait::Sleep | Wait::Condvar(_) | Wait::Barrier(_) | Wait::Recheck | Wait::Words | Wait::Advance | Wait::WorldEnd => {
                None
            }
        }
    }
    /// The number of the object at `at`.
    fn number(&self, at: usize) -> usize {
        self.numbered(FutexKey::Private(at))
    }
    fn numbered(&self, at: FutexKey) -> usize {
        self.objects.get(&at).copied().unwrap_or(0)
    }
    /// What a wait is on, for a report.
    pub(super) fn waits_on(&self, wait: Wait) -> String {
        match wait {
            Wait::Lock(mutex) => match self.locks.get(&mutex) {
                Some(holder) => format!("mutex #{}, held by `{}`", self.number(mutex), self.named(&self.threads[*holder])),
                None => format!("mutex #{}", self.number(mutex)),
            },
            Wait::Join(of) => format!("the end of `{}`", self.named(&self.threads[of])),
            Wait::Futex(FutexKey::Private(at)) if let Some((maker, value)) = self.cells.get(&at) => {
                format!("`{}`'s init of `{value}`", self.named(&self.threads[*maker]))
            }
            Wait::Futex(word) => format!("word #{}", self.numbered(word)),
            Wait::Door => match &self.door {
                Some(d) => format!("the door of the real libraries, which `{}` holds in `{}`", self.named(&self.threads[d.owner]), d.entry),
                None => String::from("the door of the real libraries"),
            },
            Wait::Machine => String::from("a descriptor of the machine"),
            Wait::Park => String::from("an unpark"),
            Wait::Sleep => String::from("its deadline"),
            Wait::Condvar(cv) => format!("condition variable #{}", self.number(cv)),
            Wait::Barrier(barrier) => format!("barrier #{}", self.number(barrier)),
            Wait::Recheck => String::from("a part's wait"),
            Wait::Words => String::from("a change of a word it watches"),
            Wait::Advance => String::from("its advance of the clock"),
            Wait::WorldEnd => String::from("the end of every other thread"),
        }
    }
    /// `me` has just blocked: if its wait closes a cycle of waits, the cycle is noted, for
    /// the report of the run's end.
    pub(super) fn cycle_through(&mut self, me: Tid) {
        let mut cycle = Vec::new();
        let mut at = me;
        loop {
            let State::Blocked { wait, deadline, .. } = self.threads[at].state else { return };
            let Some(holder) = self.holder(wait) else { return };
            cycle.push((at, wait, deadline));
            if holder == me {
                break;
            }
            if cycle.iter().any(|(t, ..)| *t == holder) {
                return;
            }
            at = holder;
        }
        let horizon = self.horizon();
        let never = cycle.iter().all(|(.., deadline)| *deadline > horizon);
        let links: Vec<String> = cycle
            .iter()
            .map(|(t, wait, deadline)| {
                let until = if *deadline > horizon { String::from("never") } else { format!("{deadline} ns") };
                format!("`{}` waits for {} (deadline {until})", self.named(&self.threads[*t]), self.waits_on(*wait))
            })
            .collect();
        let text = format!("cycle: {}", links.join("; "));
        if self.real && never {
            // Each wait of it names who must end it, and none has a deadline: no library's own
            // thread can end one either.
            let door = if cycle.iter().any(|(_, wait, _)| *wait == Wait::Door) {
                ". The door is part of it: on a real machine the library lets a second thread in, unless it holds a lock of its own during that callback"
            } else {
                ""
            };
            self.stop_with(StopKind::Deadlock, format!("deadlock: a cycle of waits none of which can end{door}. {text}"));
        } else if self.cycles_fail {
            self.stop_with(StopKind::Cycle, format!("a cycle of waits (`threads: {{ cycles: fail }}`). {text}"));
        } else if never {
            // No wait of it can end. The run goes on while any other thread can, and its end
            // (nothing runnable, or the budget) names the cycle.
            self.notes.push(format!("{text}: no wait of it can end"));
        } else {
            self.notes.push(text);
        }
    }
    /// `me` is a library's thread that sleeps until `signal` is up; `None`: it runs a step.
    pub(crate) fn idle(&mut self, me: Tid, signal: Option<Arc<Signal>>) {
        self.threads[me].idle = signal;
        self.wake_world_end();
    }
    /// `me` runs a callback of the program's, which it gave to `entry`; returns the one outside.
    pub(crate) fn within(&mut self, me: Tid, entry: Option<&'static str>) -> Option<&'static str> {
        mem::replace(&mut self.threads[me].within, entry)
    }
    /// Wakes the run's own thread at the world's end once every other thread has ended. When
    /// those left are libraries' threads between two steps, they are told to end first.
    pub(super) fn wake_world_end(&mut self) {
        let waiting = |s: &State| matches!(s, State::Blocked { wait: Wait::WorldEnd, .. });
        if !self.threads.iter().any(|t| waiting(&t.state)) {
            return;
        }
        if self
            .threads
            .iter()
            .all(|t| matches!(t.state, State::Ended) || waiting(&t.state) || t.idle.is_some() || t.guest.is_some())
        {
            for signal in self.threads.iter().filter_map(|t| t.idle.as_ref()) {
                signal.end();
            }
            self.recheck(MachineSet::ALL);
        }
        if self.threads.iter().all(|t| t.is_gone() || waiting(&t.state)) {
            for t in self.waiters(Wait::WorldEnd) {
                self.wake(t, Woke::Granted, Cause::Thread);
            }
        }
    }
    /// Whether every thread but `me` has ended.
    pub(crate) fn alone(&self, me: Tid) -> bool {
        self.threads.iter().enumerate().all(|(t, thread)| t == me || thread.is_gone())
    }
    /// Whether `t` has ended.
    pub(crate) fn has_ended(&self, t: Tid) -> bool {
        matches!(self.threads[t].state, State::Ended)
    }

    /// `me` took the mutex at `mutex`.
    pub(crate) fn locked(&mut self, me: Tid, mutex: usize) {
        self.met(FutexKey::Private(mutex));
        self.locks.insert(mutex, me);
    }
    /// The mutex at `mutex` is free: one of its waiters, drawn from the seed, is woken to take
    /// it. A thread that reaches the lock before the woken one does takes it first.
    pub(crate) fn unlock(&mut self, mutex: usize) {
        self.locks.remove(&mutex);
        let waiters = self.waiters(Wait::Lock(mutex));
        if waiters.is_empty() {
            return;
        }
        if let Some(to) = self.choose(&waiters) {
            self.wake(to, Woke::Granted, Cause::LockHandOver);
        }
    }
    /// Takes `me`'s unpark if one came while it was not parked.
    pub(crate) fn take_token(&mut self, me: Tid) -> bool {
        mem::take(&mut self.threads[me].token)
    }
    /// Unparks `t`: wakes it from a park, or leaves it the unpark for its next one.
    pub(crate) fn unpark(&mut self, t: Tid) {
        match self.threads[t].state {
            State::Blocked { wait: Wait::Park, .. } => self.wake(t, Woke::Granted, Cause::Thread),
            State::Ended => {}
            _ => self.threads[t].token = true,
        }
    }
    /// `me`'s next futex wait is for a wake whose mask shares a bit with `mask`.
    pub(crate) fn futex_mask(&mut self, me: Tid, mask: u32) {
        self.threads[me].futex_mask = mask;
    }
    /// Wakes up to `n` of the threads waiting on `word` whose wait's mask shares a
    /// bit with `mask`, drawn from the seed, and returns how many.
    pub(crate) fn futex_wake(&mut self, word: FutexKey, n: u32, mask: u32) -> u32 {
        let mut woken = 0;
        while woken < n {
            let waiters: Vec<Tid> = self.waiters(Wait::Futex(word)).into_iter().filter(|t| self.threads[*t].futex_mask & mask != 0).collect();
            if waiters.is_empty() {
                break;
            }
            let Some(t) = self.choose(&waiters) else { break };
            self.wake(t, Woke::Granted, Cause::Thread);
            woken += 1;
        }
        woken
    }
    /// Notifies one waiter of the condition variable at `cv`, drawn from the seed, or all.
    pub(crate) fn notify(&mut self, cv: usize, all: bool) {
        loop {
            let waiters = self.waiters(Wait::Condvar(cv));
            if waiters.is_empty() {
                return;
            }
            let Some(t) = self.choose(&waiters) else { return };
            self.wake(t, Woke::Granted, Cause::Thread);
            if !all {
                return;
            }
        }
    }
    /// `me` arrives at the barrier at `barrier`, which `n` threads pass together: `true` when
    /// it is the last, and the others are let go.
    pub(crate) fn arrive(&mut self, barrier: usize, n: usize) -> bool {
        let waiting = self.waiters(Wait::Barrier(barrier));
        if waiting.len() + 1 < n {
            return false;
        }
        for t in waiting {
            self.wake(t, Woke::Granted, Cause::Thread);
        }
        true
    }
    /// A thread begins a cell's `init`: a wait on the cell's word is a wait for that thread.
    pub(crate) fn init_began(&mut self, me: Tid, word: usize, value_type: &'static str) {
        self.cells.insert(word, (me, value_type));
    }
    /// That `init` ended.
    pub(crate) fn init_ended(&mut self, word: usize) {
        self.cells.remove(&word);
    }
}
