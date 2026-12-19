//! What a program sees at each event of a connection's life, and when.

use core::time::Duration;
use std::{boxed::Box, net::Shutdown, vec, vec::Vec};

use super::{
    super::{CallError, KeepAlive, Options, Pair, What, conn::Stage},
    lab::{A, B, Lab, ms},
};

const fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn is_syn(w: &What) -> bool {
    matches!(w, What::Syn { .. })
}

fn is_syn_ack(w: &What) -> bool {
    matches!(w, What::SynAck { .. })
}

fn is_data(w: &What) -> bool {
    matches!(w, What::Data { .. })
}

fn is_reset(w: &What) -> bool {
    *w == What::Reset
}

fn patience(most: Duration) -> Options {
    Options {
        user_timeout: Some(most),
        ..Options::default()
    }
}

fn keeping(idle: u64, interval: u64, count: u32) -> Options {
    let keep_alive = Some(KeepAlive {
        idle: secs(idle),
        interval: secs(interval),
        count,
    });
    Options { keep_alive, ..Options::default() }
}

/// From now on nothing arrives.
fn cut(lab: &mut Lab) {
    lab.fate = Box::new(|_, _| None);
}

fn heal(lab: &mut Lab) {
    lab.fate = Box::new(|_, _| Some(ms(1)));
}

/// The times between those of `sent`.
fn gaps(sent: &[Duration]) -> Vec<Duration> {
    sent.windows(2).map(|w| w[1] - w[0]).collect()
}

#[test]
fn a_dial_shows_nothing_until_it_is_answered() {
    let mut lab = Lab::calm();
    lab.listen(B, 8, Options::default());
    let a = lab.dial(A, 40000, Options::default()).expect("a dial");
    assert_eq!((lab.state(&a), lab.revents(&a), lab.hosts[A].far.shows()), (Some(2), 0, true));
    assert_eq!((lab.send(&a, b"x"), lab.recv(&a, 9)), (Err(CallError::WouldWait), Err(CallError::WouldWait)));
    assert_eq!(lab.hosts[A].far.peer(a.id), Err(CallError::NotConnected));
    assert_eq!(lab.hosts[A].far.dial_again(a.id), Err(CallError::Dialling));
    lab.run(ms(2));
    assert_eq!((lab.state(&a), lab.revents(&a), lab.hosts[A].far.shows()), (Some(1), libc::POLLOUT, false));
    assert_eq!(lab.hosts[A].far.peer(a.id), Ok(Lab::addr(B, 4002)));
    assert_eq!(lab.hosts[A].far.dial_again(a.id), Ok(()));
    assert_eq!(lab.hosts[A].far.dial_again(a.id), Err(CallError::Connected));
    assert_eq!(lab.send(&a, b"x"), Ok(1));
}

#[test]
fn a_shutdown_before_the_answer_ends_the_attempt() {
    let mut lab = Lab::calm();
    lab.listen(B, 8, Options::default());
    let a = lab.dial(A, 40000, Options::default()).expect("a dial");
    assert_eq!(lab.shut(&a, Shutdown::Read), Ok(()));
    assert_eq!(lab.revents(&a), libc::POLLERR | libc::POLLHUP | libc::POLLOUT);
    assert_eq!(lab.error(&a), Some(CallError::Reset));
    assert_eq!((lab.send(&a, b"x"), lab.state(&a)), (Err(CallError::Broken), Some(7)));
    assert_eq!(lab.hosts[A].far.no_bytes(a.id), Err(CallError::NotConnected));
    lab.run(secs(100));
    assert!(lab.accept(B).is_none(), "nobody is there to be accepted");
}

#[test]
fn nobody_listens() {
    let mut lab = Lab::calm();
    let a = lab.dial(A, 40000, Options::default()).expect("a dial");
    lab.run(Duration::from_micros(1999));
    assert_eq!(lab.error(&a), None);
    lab.run(Duration::from_micros(1));
    assert_eq!(lab.error(&a), Some(CallError::Refused));
    assert_eq!((lab.drain(&a), lab.send(&a, b"x")), ((vec![], Ok(())), Err(CallError::Broken)));
    assert_eq!(lab.hosts[A].far.dial_again(a.id), Err(CallError::Failed));
}

#[test]
fn a_dial_into_silence_asks_eleven_times() {
    let mut lab = Lab::calm();
    cut(&mut lab);
    let a = lab.dial(A, 40000, Options::default()).expect("a dial");
    let hurried = lab.dial(A, 40001, patience(secs(5))).expect("a dial");
    lab.run(secs(5));
    assert_eq!(lab.error(&hurried), Some(CallError::TimedOut));
    lab.close(&hurried);
    lab.run(ms(125_999));
    assert_eq!((lab.error(&a), lab.state(&a)), (None, Some(2)));
    lab.run(ms(1));
    assert_eq!(lab.error(&a), Some(CallError::TimedOut));
    let mut times = lab.times(A, is_syn);
    times.dedup();
    assert_eq!(times, [0, 1, 2, 3, 4, 5, 7, 11, 19, 35, 67].map(secs));
}

#[test]
fn a_server_whose_answers_are_lost_accepts_nobody() {
    let mut lab = Lab::calm();
    lab.listen(B, 8, Options::default());
    // One Syn arrives and no more, so that the answers keep their own times.
    let mut first = true;
    lab.fate = Box::new(move |s, _| (is_syn(&s.what) && core::mem::take(&mut first)).then_some(ms(1)));
    let a = lab.dial(A, 40000, Options::default()).expect("a dial");
    lab.run(ms(63_000));
    assert_eq!(lab.hosts[B].far.conns().count(), 1);
    lab.run(ms(1));
    assert_eq!(lab.hosts[B].far.conns().count(), 0, "a caller who never spoke again is forgotten");
    assert_eq!(lab.times(B, is_syn_ack), [0, 1, 3, 7, 15, 31].map(|s| secs(s) + ms(1)));
    lab.run(secs(70));
    assert!(lab.accept(B).is_none());
    assert_eq!(lab.error(&a), Some(CallError::TimedOut));
}

#[test]
fn a_lost_answer_to_the_answer_is_given_again() {
    let mut lab = Lab::calm();
    lab.listen(B, 8, Options::default());
    let mut lost = false;
    lab.fate = Box::new(move |s, _| (!matches!(s.what, What::Ack { .. }) || core::mem::replace(&mut lost, true)).then_some(ms(1)));
    let a = lab.dial(A, 40000, Options::default()).expect("a dial");
    lab.run(ms(500));
    assert_eq!((lab.state(&a), lab.accept(B).is_some()), (Some(1), false));
    lab.run(secs(1));
    assert!(lab.accept(B).is_some());
}

#[test]
fn a_backlog_of_one_admits_two() {
    let mut lab = Lab::calm();
    lab.listen(B, 1, Options::default());
    let mut callers = vec![];
    for port in 40000..40003 {
        callers.push(lab.dial(A, port, Options::default()).expect("a dial"));
        lab.run(ms(10));
    }
    assert_eq!(callers.iter().map(|c| lab.state(c)).collect::<Vec<_>>(), [Some(1), Some(1), Some(2)]);
    lab.run(ms(2500));
    assert_eq!(lab.state(&callers[2]), Some(2), "a full queue says nothing");
    assert!(lab.accept(B).is_some());
    lab.run(ms(600));
    assert_eq!(lab.state(&callers[2]), Some(1), "the next Syn finds room");
}

#[test]
fn callers_from_inside_the_machine_share_the_queue() {
    let mut lab = Lab::calm();
    lab.listen(B, 0, Options::default());
    let listener = lab.hosts[B].listener.expect("it listens");
    lab.hosts[B].far.others(listener, 1);
    let a = lab.dial(A, 40000, Options::default()).expect("a dial");
    lab.run(ms(500));
    assert_eq!(lab.state(&a), Some(2));
    lab.hosts[B].far.others(listener, 0);
    lab.run(ms(600));
    assert_eq!(lab.state(&a), Some(1));
}

#[test]
fn a_connection_has_the_options_of_its_listener() {
    let mut lab = Lab::calm();
    lab.listen(B, 8, Options::default());
    let listener = lab.hosts[B].listener.expect("it listens");
    lab.hosts[B].far.set_listener(listener, patience(secs(1)));
    let (_a, b) = lab.met(Options::default());
    let pair = Pair {
        own: Lab::addr(B, 4002),
        far: Lab::addr(A, 40000),
    };
    assert_eq!(lab.hosts[B].far.pair(b.id), Some(pair));
    cut(&mut lab);
    lab.send(&b, b"hello").expect("sent");
    lab.run(secs(1));
    assert_eq!(lab.error(&b), Some(CallError::TimedOut));
}

#[test]
fn three_callers_at_once_and_room_for_two() {
    let mut lab = Lab::calm();
    lab.listen(B, 1, Options::default());
    let callers: Vec<_> = (40000..40003).map(|port| lab.dial(A, port, Options::default()).expect("a dial")).collect();
    lab.run(ms(10));
    assert_eq!(callers.iter().map(|c| lab.state(c)).collect::<Vec<_>>(), [Some(1); 3], "each has its answer");
    assert_eq!(lab.send(&callers[2], b"hello"), Ok(5));
    lab.run(ms(10));
    let half_open = lab.hosts[B].far.conns().filter(|c| c.stage == Stage::HalfOpen).count();
    assert_eq!(half_open, 1, "the third is not taken in while the queue is full");
    let one = lab.accept(B).expect("a caller");
    assert_eq!(lab.recv(&one, 9), Err(CallError::WouldWait));
    lab.run(secs(3));
    assert!(lab.accept(B).is_some());
    let third = lab.accept(B).expect("the third is taken in once there is room");
    assert_eq!(lab.recv(&third, 9), Ok(b"hello".to_vec()));
}

/// The peer answers, and breaks off with bytes unread.
fn answered_then_broken(lab: &mut Lab, end_first: bool) -> super::lab::Sock {
    let (a, b) = lab.met(Options::default());
    lab.send(&a, b"a question").expect("sent");
    lab.run(ms(5));
    let answer = vec![7; 20_000];
    let (first, rest) = answer.split_at(8192);
    assert_eq!((lab.send(&b, first), lab.send(&b, rest)), (Ok(8192), Ok(8192)));
    if end_first {
        lab.shut(&b, Shutdown::Write).expect("shut");
    }
    lab.run(ms(5));
    lab.close(&b);
    lab.run(ms(5));
    a
}

#[test]
fn a_reset_comes_after_the_bytes_before_it() {
    let mut lab = Lab::calm();
    let a = answered_then_broken(&mut lab, false);
    let all = libc::POLLIN | libc::POLLOUT | libc::POLLHUP | libc::POLLRDHUP;
    assert_eq!((lab.revents(&a), lab.hosts[A].far.peer(a.id)), (all | libc::POLLERR, Err(CallError::NotConnected)));
    let (bytes, stopped) = lab.drain(&a);
    assert_eq!((bytes.len(), stopped), (16_384, Err(CallError::Reset)), "more had come than the pair holds");
    assert_eq!((lab.recv(&a, 9), lab.revents(&a)), (Ok(vec![]), all));
    assert_eq!((lab.send(&a, b"x"), lab.shut(&a, Shutdown::Write)), (Err(CallError::Broken), Err(CallError::NotConnected)));
}

#[test]
fn a_reset_is_told_to_whoever_asks_first() {
    let mut lab = Lab::calm();
    let a = answered_then_broken(&mut lab, false);
    assert_eq!((lab.send(&a, b"x"), lab.send(&a, b"x")), (Err(CallError::Reset), Err(CallError::Broken)));
    let (bytes, stopped) = lab.drain(&a);
    assert_eq!((bytes.len(), stopped), (16_384, Ok(())));
}

#[test]
fn a_reset_behind_the_peers_end_is_hidden_from_a_reader() {
    let mut lab = Lab::calm();
    let a = answered_then_broken(&mut lab, true);
    let (bytes, stopped) = lab.drain(&a);
    assert_eq!((bytes.len(), stopped), (16_384, Ok(())));
    assert_eq!((lab.error(&a), lab.send(&a, b"x")), (Some(CallError::Broken), Err(CallError::Broken)));
}

#[test]
fn data_into_silence_is_sent_again_ever_more_slowly() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    lab.send(&b, b"before").expect("sent");
    lab.run(ms(5));
    cut(&mut lab);
    let start = lab.now;
    lab.send(&a, b"hello").expect("sent");
    let wait = |k: u32| ((ms(202)) * 2_u32.pow(k)).min(secs(120));
    lab.run(ms(924_599));
    assert_eq!(lab.error(&a), None);
    let times: Vec<_> = lab.times(A, is_data);
    assert_eq!(gaps(&times), (0..15).map(wait).collect::<Vec<_>>());
    lab.run(ms(1));
    assert_eq!(lab.now, start + ms(924_600));
    assert_eq!(lab.drain(&a), (b"before".to_vec(), Err(CallError::TimedOut)));
    assert_eq!(lab.times(A, is_reset), [], "whoever gives up says nothing");
}

#[test]
fn a_user_timeout_ends_the_silence() {
    let mut lab = Lab::calm();
    let (a, _b) = lab.met(patience(secs(3)));
    lab.send(&a, b"hello").expect("sent");
    lab.run(secs(10));
    assert_eq!(lab.error(&a), None, "what was answered does not count");
    cut(&mut lab);
    lab.send(&a, b"hello").expect("sent");
    lab.run(ms(2999));
    assert_eq!(lab.error(&a), None);
    lab.run(ms(1));
    assert_eq!(lab.error(&a), Some(CallError::TimedOut));
}

#[test]
fn an_answer_starts_the_waits_afresh() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    for _ in 0..3 {
        cut(&mut lab);
        lab.send(&a, b"hello").expect("sent");
        lab.run(secs(500));
        heal(&mut lab);
        lab.run(secs(121));
    }
    assert_eq!(lab.drain(&b).0.len(), 15);
    cut(&mut lab);
    lab.seen.clear();
    lab.send(&a, b"x").expect("sent");
    lab.run(ms(650));
    assert_eq!(gaps(&lab.times(A, is_data)), [ms(202), ms(404)]);
}

#[test]
fn an_idle_peer_is_asked_and_then_given_up() {
    let mut lab = Lab::calm();
    let (a, _b) = lab.met(keeping(100, 10, 3));
    lab.run(secs(950));
    let asked = lab.times(A, is_data);
    assert_eq!((asked.len(), gaps(&asked)[0], lab.error(&a)), (9, secs(100) + ms(2), None), "a peer that answers is there");
    cut(&mut lab);
    lab.seen.clear();
    lab.run(secs(131));
    assert_eq!(gaps(&lab.times(A, is_data)), [secs(10), secs(10)]);
    assert_eq!(lab.error(&a), Some(CallError::TimedOut));
    assert_eq!(lab.times(A, is_reset).len(), 1, "a peer that is there after all is to know");
}

#[test]
fn an_idle_peer_is_not_asked_unless_the_program_says_so() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    lab.run(ms(5));
    assert_eq!((lab.next(), lab.state(&a), lab.state(&b)), (None, Some(1), Some(1)));
}

#[test]
fn a_slow_reader_stops_the_sender_and_gets_everything() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    let piece = vec![3; 8192];
    let mut sent = 0;
    for _ in 0..100 {
        match lab.send(&a, &piece) {
            Ok(n) => sent += n,
            Err(e) => assert_eq!(e, CallError::WouldWait),
        }
        lab.run(ms(5));
    }
    assert_eq!(sent, 2 * 64 * 1024 + 2 * 8192, "two stores and two pairs are full");
    lab.run(secs(3000));
    assert_eq!(lab.error(&a), None, "a peer without room that answers is alive");
    // The word that there is room again is lost.
    cut(&mut lab);
    let mut got = lab.drain(&b).0.len();
    heal(&mut lab);
    lab.run(secs(121));
    while got < sent {
        let more = lab.drain(&b).0.len();
        assert!(more > 0, "stopped at {got}");
        got += more;
        lab.run(ms(10));
    }
    assert_eq!(got, sent);
}

#[test]
fn a_sender_is_told_of_new_room_at_once() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    while lab.send(&a, &[0; 8192]).is_ok() {
        lab.run(ms(5));
    }
    // By now it asks every two minutes.
    lab.run(secs(1000));
    assert!(!lab.drain(&b).0.is_empty());
    lab.run(ms(5));
    assert!(lab.drain(&b).0.len() >= 8192);
    assert_ne!(lab.revents(&a) & libc::POLLOUT, 0);
}

#[test]
fn a_user_timeout_ends_the_wait_for_room_too() {
    let mut lab = Lab::calm();
    let (a, _b) = lab.met(patience(secs(3)));
    while lab.send(&a, &[0; 8192]).is_ok() {
        lab.run(ms(5));
    }
    lab.run(ms(2900));
    assert_eq!(lab.error(&a), None);
    lab.run(ms(200));
    assert_eq!(lab.error(&a), Some(CallError::TimedOut));
}

#[test]
fn a_slow_line_carries_every_byte_once() {
    let mut lab = Lab::calm();
    lab.size = 100_000;
    let (a, b) = lab.met(Options::default());
    // 64 KiB take 8 s here, forty times the wait before the first answer is missed.
    lab.slow_line(A, Duration::from_micros(125));
    assert_eq!(lab.send(&a, &vec![1; 100_000]), Ok(100_000));
    lab.run(secs(60));
    assert_eq!(lab.drain(&b).0.len(), 100_000);
    let sent: usize = lab.seen.iter().map(|(_, s)| if let What::Data { bytes, .. } = &s.what { bytes.len() } else { 0 }).sum();
    assert_eq!(sent, 100_000);
}

#[test]
fn the_round_trip_is_not_the_wait_in_the_own_port() {
    let mut lab = Lab::calm();
    lab.size = 100_000;
    let (a, b) = lab.met(Options::default());
    lab.slow_line(A, Duration::from_micros(125));
    lab.send(&a, &vec![1; 60_000]).expect("sent");
    lab.run(secs(60));
    lab.seen.clear();
    cut(&mut lab);
    lab.send(&a, b"x").expect("sent");
    lab.run(ms(300));
    assert_eq!(lab.times(A, is_data).len(), 2, "a loss is mended as soon as on any line");
    assert_eq!(lab.drain(&b).0.len(), 60_000);
}

#[test]
fn bytes_that_wait_for_the_line_are_not_given_up() {
    let mut lab = Lab::calm();
    lab.size = 60_000;
    let (a, b) = lab.met(Options::default());
    // The line takes 200 s, and a program that is gone has patience for 102.
    lab.slow_line(A, Duration::from_micros(3300));
    assert_eq!(lab.send(&a, &vec![1; 60_000]), Ok(60_000));
    lab.close(&a);
    lab.run(secs(300));
    assert_eq!(lab.drain(&b).0.len(), 60_000);
}

#[test]
fn a_far_peer_is_not_sent_everything_twice() {
    let mut lab = Lab::calm();
    lab.fate = Box::new(|_, _| Some(ms(150)));
    lab.listen(B, 8, Options::default());
    let a = lab.dial(A, 40000, Options::default()).expect("a dial");
    lab.run(secs(1));
    for _ in 0..5 {
        lab.send(&a, b"hello").expect("sent");
        lab.run(secs(1));
    }
    assert_eq!(lab.times(A, is_data).len(), 5);
}

#[test]
fn after_a_loss_one_segment_feels_the_way() {
    let mut lab = Lab::calm();
    lab.size = 100_000;
    let (a, b) = lab.met(Options::default());
    cut(&mut lab);
    lab.send(&a, &vec![1; 60_000]).expect("sent");
    lab.seen.clear();
    lab.run(ms(250));
    assert_eq!(lab.times(A, is_data).len(), 1);
    heal(&mut lab);
    lab.run(secs(1));
    assert_eq!(lab.drain(&b).0.len(), 60_000);
}

#[test]
fn what_follows_a_gap_is_not_taken() {
    let mut lab = Lab::calm();
    lab.size = 100_000;
    let (a, b) = lab.met(Options::default());
    let bytes: Vec<u8> = (0..60_000_u32).map(|i| i.to_le_bytes()[1]).collect();
    let mut nth = 0;
    lab.fate = Box::new(move |s, _| {
        nth += usize::from(is_data(&s.what));
        (nth != 2).then_some(ms(1))
    });
    lab.send(&a, &bytes).expect("sent");
    lab.shut(&a, Shutdown::Write).expect("shut");
    lab.run(ms(100));
    assert_eq!(lab.drain(&b), (bytes[..16_384].to_vec(), Err(CallError::WouldWait)));
    lab.run(secs(1));
    assert_eq!(lab.drain(&b), (bytes[16_384..].to_vec(), Ok(())));
}

#[test]
fn each_direction_ends_by_itself() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    lab.send(&a, b"all I have").expect("sent");
    lab.shut(&a, Shutdown::Write).expect("shut");
    assert_eq!((lab.send(&a, b"more"), lab.state(&a)), (Err(CallError::Broken), Some(4)));
    lab.run(ms(5));
    assert_eq!((lab.state(&a), lab.state(&b)), (Some(5), Some(8)));
    assert_eq!(lab.drain(&b), (b"all I have".to_vec(), Ok(())));
    lab.run(secs(500));
    lab.send(&b, b"the answer").expect("sent");
    lab.run(ms(5));
    assert_eq!(lab.drain(&a), (b"the answer".to_vec(), Err(CallError::WouldWait)));
    lab.shut(&b, Shutdown::Write).expect("shut");
    assert_eq!(lab.state(&b), Some(9));
    lab.run(ms(5));
    assert_eq!((lab.state(&a), lab.state(&b), lab.drain(&a)), (Some(7), Some(7), (vec![], Ok(()))));
}

#[test]
fn a_close_with_bytes_unread_is_a_reset() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    lab.send(&a, b"unread").expect("sent");
    lab.run(ms(5));
    lab.send(&b, b"never sent on").expect("sent");
    lab.close(&b);
    lab.run(ms(5));
    assert_eq!(lab.error(&a), Some(CallError::Reset));
    assert_eq!(lab.hosts[B].far.conns().count(), 0);
}

#[test]
fn a_close_with_bytes_unread_is_told_although_the_peer_reads_nothing() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    lab.send(&b, b"unread").expect("sent");
    while lab.send(&a, &[0; 8192]).is_ok() {
        lab.run(ms(5));
    }
    lab.close(&a);
    lab.run(ms(5));
    assert_eq!(lab.error(&b), Some(CallError::Reset));
}

#[test]
fn bytes_for_a_program_that_is_gone_are_a_reset() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    lab.close(&b);
    lab.run(ms(5));
    assert_eq!(lab.recv(&a, 9), Ok(vec![]));
    assert_eq!(lab.send(&a, b"is anybody there"), Ok(16));
    lab.run(ms(5));
    assert_eq!(lab.error(&a), Some(CallError::Broken));
}

#[test]
fn a_closed_listener_resets_who_waits_and_forgets_who_comes() {
    let mut lab = Lab::calm();
    lab.listen(B, 8, Options::default());
    let waits = lab.dial(A, 40000, Options::default()).expect("a dial");
    lab.run(ms(5));
    let comes = lab.dial(A, 40001, Options::default()).expect("a dial");
    lab.run(ms(1));
    assert_eq!(lab.hosts[B].far.conns().count(), 2);
    lab.close_listener(B);
    assert_eq!((lab.hosts[B].far.conns().count(), lab.times(B, is_reset).len()), (0, 1));
    lab.run(ms(5));
    assert_eq!((lab.error(&waits), lab.error(&comes)), (Some(CallError::Reset), Some(CallError::Reset)));
}

#[test]
fn a_reading_side_shut_goes_unnoticed() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    lab.send(&a, b"before").expect("sent");
    lab.run(ms(5));
    lab.shut(&b, Shutdown::Read).expect("shut");
    for _ in 0..40 {
        assert_eq!(lab.send(&a, &[0; 8192]), Ok(8192));
        lab.run(ms(5));
    }
    assert_eq!(lab.error(&a), None);
    assert_eq!(lab.drain(&b), (b"before".to_vec(), Ok(())));
    assert_eq!(lab.send(&b, b"still here"), Ok(10));
    lab.run(ms(5));
    assert_eq!(lab.drain(&a), (b"still here".to_vec(), Err(CallError::WouldWait)));
    lab.close(&b);
    lab.run(ms(5));
    assert_eq!(lab.error(&a), Some(CallError::Reset), "bytes that nobody read were among those");
}

#[test]
fn bytes_for_an_end_shut_both_ways_are_a_reset_to_both() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    lab.shut(&b, Shutdown::Both).expect("shut");
    lab.run(ms(5));
    assert_eq!((lab.error(&a), lab.error(&b)), (None, None));
    lab.send(&a, b"x").expect("sent");
    lab.run(ms(5));
    assert_eq!((lab.error(&a), lab.error(&b)), (Some(CallError::Broken), Some(CallError::Reset)));
}

#[test]
fn the_side_that_ended_first_lingers() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options { reuse: true, ..Options::default() });
    lab.close(&a);
    lab.run(ms(5));
    assert_eq!(lab.drain(&b), (vec![], Ok(())));
    // The last acknowledgement of all is lost once, and somebody must give it again.
    let mut lost = false;
    lab.fate = Box::new(move |s, _| (*s.from.ip() != *Lab::addr(A, 0).ip() || core::mem::replace(&mut lost, true)).then_some(ms(1)));
    lab.close(&b);
    let start = lab.now;
    lab.run(secs(1));
    assert_eq!(lab.hosts[B].far.conns().count(), 0, "the other side has nothing to answer for");
    assert_eq!(lab.next(), None, "and the one that stays asks for no event");
    let held = |lab: &mut Lab, t| lab.hosts[A].far.held(t).collect::<Vec<_>>();
    assert_eq!(held(&mut lab, start + secs(60)), [(Lab::addr(A, 40000), true)]);
    assert_eq!(held(&mut lab, start + secs(61)), []);
}

#[test]
fn a_reset_does_not_hurt_a_connection_that_is_done() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    lab.shut(&a, Shutdown::Write).expect("shut");
    lab.run(ms(5));
    lab.send(&b, b"the last").expect("sent");
    lab.close(&b);
    lab.run(ms(5));
    let (mine, theirs) = lab.hosts[A].far.conn(a.id).map(|c| (c.mine, c.theirs)).expect("it stays");
    let reset = super::super::Segment {
        from: Lab::addr(B, 4002),
        to: Lab::addr(A, 40000),
        sender: theirs,
        receiver: mine,
        what: What::Reset,
    };
    lab.on(A, |far, now, line| far.take(&reset, now, line));
    assert_eq!((lab.error(&a), lab.drain(&a)), (None, (b"the last".to_vec(), Ok(()))));
}

#[test]
fn a_program_that_is_gone_does_not_wait_for_ever() {
    let mut lab = Lab::calm();
    let (a, _b) = lab.met(Options::default());
    lab.close(&a);
    lab.run(ms(5));
    let soon = lab.now + secs(59);
    assert_eq!(lab.hosts[A].far.held(soon).count(), 1, "its peer has not ended");
    assert_eq!(lab.hosts[A].far.held(soon + secs(1)).count(), 0);

    let mut lab = Lab::calm();
    let (a, _b) = lab.met(Options::default());
    cut(&mut lab);
    lab.send(&a, b"into nothing").expect("sent");
    lab.close(&a);
    lab.run(ms(102_199));
    assert_eq!(lab.hosts[A].far.conns().count(), 1);
    lab.run(ms(1));
    assert_eq!(lab.hosts[A].far.conns().count(), 0);

    let mut lab = Lab::calm();
    let (a, _b) = lab.met(Options::default());
    while lab.send(&a, &[0; 8192]).is_ok() {
        lab.run(ms(5));
    }
    lab.close(&a);
    lab.run(ms(204_599));
    assert_eq!(lab.hosts[A].far.conns().count(), 1);
    lab.run(ms(1));
    assert_eq!(lab.hosts[A].far.conns().count(), 0, "the peer answers, and never reads");
}

#[test]
fn an_acknowledgement_of_the_unsent_is_ignored() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    cut(&mut lab);
    lab.send(&a, b"hello").expect("sent");
    let (mine, theirs) = lab.hosts[A].far.conn(a.id).map(|c| (c.mine, c.theirs)).expect("open");
    for upto in [6, 1 << 40] {
        let ack = super::super::Segment {
            from: Lab::addr(B, 4002),
            to: Lab::addr(A, 40000),
            sender: theirs,
            receiver: mine,
            what: What::Ack { upto, room: 1 << 50, echo: None },
        };
        lab.on(A, |far, now, line| far.take(&ack, now, line));
    }
    heal(&mut lab);
    lab.run(secs(1));
    assert_eq!(lab.drain(&b).0, b"hello");
}

#[test]
fn an_answer_that_comes_after_the_timer_still_counts() {
    let mut lab = Lab::calm();
    lab.size = 100_000;
    let (a, b) = lab.met(Options::default());
    // The bytes arrive. The first acknowledgement is lost, and the second, which speaks of
    // everything, takes longer than the timer.
    let mut lost = false;
    lab.fate = Box::new(move |s, _| if is_data(&s.what) { Some(ms(1)) } else { core::mem::replace(&mut lost, true).then_some(ms(700)) });
    let bytes = [5; 8192].repeat(3);
    assert_eq!(lab.send(&a, &bytes), Ok(24_576));
    lab.run(ms(702));
    assert!(!lab.hosts[A].far.conn(a.id).expect("open").outward.owes(), "acknowledged by the first answer");
    assert_eq!(lab.drain(&b).0, bytes);
    assert_eq!(lab.times(A, is_data).len(), 4, "two segments, and the first of them twice more");
}
