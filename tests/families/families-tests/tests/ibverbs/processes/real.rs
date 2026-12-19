//! Two real processes and real ports: the test starts the peer, and kills it.

use core::time::Duration;
use std::{
    env,
    os::unix::process::ExitStatusExt as _,
    process::{Child, Command, id},
    thread,
};

use cleantest_sim_ibverbs::conformance::{Port, Rig};
use devlib::test_util::absent;
use devlib_ibverbs::{Bound, abi::ibv_wc_status};
use worldports::prelude::*;
use worldports_host::Host;

use super::{OK, OURS, QUOTE, READY, SENT, THEIRS, quick, tell, told};
use crate::{
    ibverbs::program::{Side, Verbs},
    support::{LONG, Words},
};

const RIG: &str = "CLEANTEST_IBVERBS_RIG";
const NAME: &str = "CLEANTEST_IBVERBS_NAME";
const SOON: Duration = Duration::from_secs(1);
/// A word no card writes while the peer lives.
const THEIR_QUOTE: usize = 16;

fn rig() -> Rig {
    Rig::from_yaml(&env::var(RIG).expect("a rig")).expect("the rig reads")
}

fn side(verbs: &Bound<Host, &'static Verbs>, port: &Port, words: &Words<Host>) -> Side<Host> {
    // SAFETY: the words outlive the side, and are shared as atomics.
    unsafe { Side::over(verbs, (&port.device, port.gid), words.start()) }
}

/// The peer: it connects its pair, writes a quote that the test registered too, and stays.
#[test]
#[ignore = "run by the other, in a process of its own"]
fn peer() {
    let words = Words::open_as(&Host, &env::var(NAME).expect("a name"));
    let verbs = Verbs::resolve(&Host).expect("the library binds");
    let side = side(&verbs, &rig().b, &words);
    tell(&words, THEIRS, &side);
    words.filled(OURS, || false).expect("the test's pair");
    side.connect_to(&verbs, told(&words, OURS).0, &quick()).expect("the pair connects");
    words.store(QUOTE, 4800);
    words.store(READY, 1);
    thread::sleep(LONG);
}

fn start(name: &str) -> Child {
    let mut own = Command::new(env::current_exe().expect("this test's program"));
    own.args(["--exact", "ibverbs::processes::real::peer", "--ignored", "--nocapture"]).env(NAME, name);
    own.spawn().expect("a process")
}

fn with_a_peer(name: &str) {
    let words = Words::create_as(&Host, name);
    let verbs = Verbs::resolve(&Host).expect("the library binds");
    let ours = side(&verbs, &rig().a, &words);
    let mut child = start(name);
    words.filled(THEIRS, || false).expect("the peer's pair");
    tell(&words, OURS, &ours);
    let (pair, (there, rkey)) = told(&words, THEIRS);
    assert_ne!(u64::from(ours.qp.qp_num()), words.load(THEIRS), "one number for two pairs");
    ours.connect_to(&verbs, pair, &quick()).expect("the pair connects");
    words.filled(READY, || false).expect("the peer connects");

    // The card reads what the peer wrote, and brings it to the peer's own registration.
    assert_eq!(ours.write(1, (there + 8 * SENT as u64, rkey), true), 0);
    assert_eq!(ours.completion(SOON), Some((1, OK)));
    assert_eq!(words.load(SENT), 4800);

    child.kill().expect("killed");
    assert_eq!(child.wait().expect("ended").signal(), Some(9), "it ended before it was killed");
    words.store(QUOTE, 4810);
    assert_eq!(ours.write(2, (there + 8 * THEIR_QUOTE as u64, rkey), true), 0);
    assert_eq!(ours.completion(LONG), Some((2, ibv_wc_status::RETRY_EXC_ERR)));
    assert_eq!((words.load(SENT), words.load(THEIR_QUOTE)), (4800, 0));
    assert_eq!(ours.write(3, (there, rkey), true), 0);
    assert_eq!(ours.completion(SOON), Some((3, ibv_wc_status::WR_FLUSH_ERR)));
}

#[test]
fn a_real_card_drops_a_killed_process_s_pairs() {
    if env::var_os(RIG).is_none() {
        return absent("no rig is named in CLEANTEST_IBVERBS_RIG");
    }
    let name = format!("/cleantest-peer-{}", id());
    with_a_peer(&name);
    let _ = Host.shm().unlink(&name);
}
