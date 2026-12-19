//! A test world's signals: what a program does with one sent to it, with no signal reaching the
//! test process itself.

use std::{
    ffi::c_void,
    io,
    sync::atomic::{AtomicI32, Ordering},
    thread,
    time::Duration,
};

use cleantest_contract::{
    SimWorld, isolated_test,
    scheduled::{RunEnded, RunSettings},
};
use worldports::{Disposition, MaskHow, Pgid, SigAction, SigHandler, Signal, SignalSet, Tid, prelude::*};

use crate::support::{expect, world_from};

/// A service that stops when it is told to: the signal is sent by another thread, and the wait
/// for it is on the world's clock.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_stop_request_wakes_the_wait_for_it() {
    let ran = world_from("{}", "signals-stop").expect("world").run_scheduled(&RunSettings::seeded(3), |w| {
        let stop = w.signals().subscribe(Signal::TERM).expect("subscribed");
        let start = w.clock().now();
        let operator = w.clone();
        let mut sent = w
            .threads()
            .spawn("operator", move || {
                operator.clock().sleep_by(start + Duration::from_millis(250));
                operator.signals().kill(operator.os().getpid(), Signal::TERM)
            })
            .expect("a thread");
        assert_eq!(w.signals().recv_by(&stop, start + Duration::from_millis(100)).expect("recv"), None);
        let got = w.signals().recv_by(&stop, start + Duration::from_secs(5)).expect("recv");
        assert_eq!(got.map(|n| n.get()), Some(1));
        assert_eq!(w.clock().now() - start, Duration::from_millis(250));
        w.threads()
            .join_by(&mut sent, start + Duration::from_secs(5))
            .expect("join")
            .expect("ended")
            .expect("no panic")
            .expect("sent");
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

static HANDLED: AtomicI32 = AtomicI32::new(0);

extern "C" fn counts(signal: i32, info: *mut c_void, _context: *mut c_void) {
    // SAFETY: an `SA_SIGINFO` handler is given a live `siginfo_t`.
    let told = unsafe { *info.cast::<libc::siginfo_t>() };
    assert_eq!(told.si_signo, signal);
    HANDLED.fetch_add(1, Ordering::Relaxed);
}

/// The program's own handler runs on the thread that raises the signal, at once, or when the
/// mask that holds it back is lifted: once, however often it was raised.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_handler_runs_when_its_signal_is_raised_or_unblocked() {
    let w = SimWorld::new();
    let s = w.signals();
    // SAFETY: the handler makes one atomic operation and one check.
    let before = unsafe { s.sigaction(Signal::USR1, SigAction::new(SigHandler::Action(counts))) }.expect("installed");
    assert!(matches!(before.handler, SigHandler::Default));
    expect(&s.disposition(Signal::USR1).ok()).eq(Some(Disposition::Handled));
    s.raise(Signal::USR1).expect("raised");
    expect(&HANDLED.load(Ordering::Relaxed)).eq(1);

    let usr1 = SignalSet::EMPTY.with(Signal::USR1);
    s.pthread_sigmask(MaskHow::Block, usr1).expect("blocked");
    s.raise(Signal::USR1).expect("raised");
    s.kill(w.os().getpid(), Signal::USR1).expect("sent");
    expect(&HANDLED.load(Ordering::Relaxed)).eq(1);
    s.pthread_sigmask(MaskHow::Unblock, usr1).expect("unblocked");
    expect(&HANDLED.load(Ordering::Relaxed)).eq(2);

    let refused = s.subscribe(Signal::USR1).map(drop).map_err(|e| e.kind());
    expect(&refused).eq(Err(io::ErrorKind::AlreadyExists));
}

/// A signal the program has arranged nothing for would end it: the world says so, and the test
/// process lives.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_signal_at_its_default_action_fails_the_test_by_name() {
    let w = SimWorld::new();
    w.signals().ignore(Signal::HUP).expect("ignored");
    w.signals().kill(w.os().getpid(), Signal::HUP).expect("ignored");
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.signals().raise(Signal::TERM)));
    let said = caught.expect_err("a refusal").downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(said.contains("at its default action"), "{said}");
    assert_eq!(w.take_declined().len(), 1);
}

/// Two worlds of one process: a signal in one is none of the other's.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_signal_stays_in_its_world() {
    let (one, other) = (SimWorld::new(), SimWorld::new());
    let here = one.signals().subscribe(Signal::USR2).expect("subscribed");
    let there = other.signals().subscribe(Signal::USR2).expect("subscribed");
    one.signals().raise(Signal::USR2).expect("raised");
    expect(&one.signals().recv(&here).expect("recv").map(|n| n.get())).eq(Some(1));
    expect(&other.signals().recv(&there).expect("recv")).eq(None);
}

/// A process group with nobody in it, and a thread that does not exist.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_signal_to_nobody_is_esrch() {
    let w = SimWorld::new();
    let errno = |r: io::Result<()>| r.err().and_then(|e| e.raw_os_error());
    let gone = worldports::Pid::from_raw(99_999).expect("a PID");
    expect(&errno(w.signals().killpg(Pgid::led_by(gone), Signal::TERM))).eq(Some(libc::ESRCH));
    expect(&errno(w.signals().tgkill(Tid::from_raw(99_999).expect("a TID"), Signal::TERM))).eq(Some(libc::ESRCH));
    let sub = w.signals().subscribe(Signal::USR1).expect("subscribed");
    let tid = thread::scope(|s| s.spawn(|| w.os().gettid()).join()).expect("a thread");
    w.signals().tgkill(tid, Signal::USR1).expect("caught on any thread");
    expect(&w.signals().recv(&sub).expect("recv").map(|n| n.get())).eq(Some(1));
}

/// A forked child has the parent's dispositions and none of its subscriptions, as `fork(2)`
/// and the part's contract say.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_forked_child_keeps_the_dispositions_and_not_the_subscriptions() {
    let w = SimWorld::new();
    w.signals().ignore(Signal::HUP).expect("ignored");
    let sub = w.signals().subscribe(Signal::USR1).expect("subscribed");
    let child = w.fork_with(move |w| {
        let s = w.signals();
        assert!(s.recv(&sub).is_err_and(|e| e.to_string().contains("fork")), "the parent's subscription");
        assert_eq!(s.disposition(Signal::HUP).expect("read"), Disposition::Ignore);
        let own = s.subscribe(Signal::USR1).expect("subscribed");
        s.raise(Signal::USR1).expect("raised");
        s.recv(&own).expect("recv").map_or(0, |n| i32::try_from(n.get()).unwrap_or(0))
    });
    expect(&child.value().as_i64()).eq(Some(1));
}
