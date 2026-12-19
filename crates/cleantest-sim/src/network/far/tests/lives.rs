//! Whose segment is it? Machines that lived before, and addresses that are somebody else's.

use core::time::Duration;
use std::{boxed::Box, vec, vec::Vec};

use super::{
    super::{CallError, Options, Segment, What, conn::Stage},
    lab::{A, B, Lab, Sock, ms},
};

/// Machine a speaks with b, loses its power, and dials again from the same port.
fn second_life(lab: &mut Lab, old_speaks: bool) -> (Sock, Sock) {
    let (a, old) = lab.met(Options::default());
    lab.send(&a, b"of the first life").expect("sent");
    lab.run(ms(5));
    lab.reboot(A);
    if old_speaks {
        lab.send(&old, b"are you there").expect("sent");
    }
    let a = lab.dial(A, 40000, Options::default()).expect("a dial");
    (a, old)
}

#[test]
fn a_second_life_on_the_same_port_begins_anew() {
    for old_speaks in [true, false] {
        let mut lab = Lab::calm();
        let (a, old) = second_life(&mut lab, old_speaks);
        lab.run(ms(9));
        assert_eq!(lab.state(&a), Some(1), "no second passes before the new Syn");
        assert_eq!(lab.drain(&old), (b"of the first life".to_vec(), Err(CallError::Reset)));
        let b = lab.accept(B).expect("the second life");
        lab.send(&a, b"of the second").expect("sent");
        lab.run(ms(5));
        assert_eq!(lab.drain(&b).0, b"of the second");
        assert_eq!(lab.hosts[A].far.conns().count(), 1);
    }
}

#[test]
fn a_dead_connection_gives_its_address_up_while_its_program_still_reads() {
    let mut lab = Lab::calm();
    let (_, old) = second_life(&mut lab, false);
    lab.run(ms(50));
    assert_eq!(lab.hosts[B].far.conns().filter(|c| c.stage == Stage::Over).count(), 1);
    assert!(lab.accept(B).is_some(), "the old one is not read yet, and the new one is here");
    assert_eq!(lab.recv(&old, 100).expect("bytes").len(), 17);
}

#[test]
fn a_server_that_was_away_answers_with_a_reset() {
    let mut lab = Lab::calm();
    let (a, _old) = lab.met(Options::default());
    lab.reboot(B);
    lab.run(Duration::from_secs(100));
    assert_eq!(lab.error(&a), None, "nobody told it");
    lab.send(&a, b"hello").expect("sent");
    lab.run(ms(5));
    assert_eq!(lab.error(&a), Some(CallError::Reset));
}

#[test]
fn a_new_syn_ends_the_lingering_at_once() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    lab.close(&b);
    lab.run(ms(5));
    lab.close(&a);
    lab.run(ms(5));
    assert_eq!(lab.hosts[B].far.conns().filter(|c| c.stage == Stage::Lingering).count(), 1);
    let again = lab.dial(A, 40000, Options::default()).expect("a dial");
    lab.run(ms(2));
    assert_eq!(lab.state(&again), Some(1));
}

#[test]
fn one_address_holds_one_connection() {
    let mut lab = Lab::calm();
    let (a, b) = lab.met(Options::default());
    assert_eq!(lab.dial(A, 40000, Options::default()).err(), Some(CallError::AddressTaken));
    lab.close(&a);
    lab.run(ms(5));
    lab.close(&b);
    lab.run(ms(5));
    assert_eq!(lab.dial(A, 40000, Options::default()).err(), Some(CallError::AddressTaken), "it lingers");
    lab.run(Duration::from_secs(60));
    assert!(lab.dial(A, 40000, Options::default()).is_ok());
}

#[test]
fn a_stray_segment_is_refused_by_its_own_numbers() {
    let mut lab = Lab::calm();
    let (a, _b) = lab.met(Options::default());
    let (mine, theirs) = lab.hosts[A].far.conn(a.id).map(|c| (c.mine, c.theirs)).expect("open");
    let stray = |to, receiver, what| Segment {
        from: Lab::addr(B, 4002),
        to,
        sender: 77,
        receiver,
        what,
    };
    let data = || What::Data {
        at: 0,
        bytes: b"ghost".to_vec().into(),
        end: false,
        stamp: 0,
    };
    let own = Lab::addr(A, 40000);
    let cases = [
        (stray(own, mine ^ 1, data()), true),
        (stray(own, mine ^ 1, What::Reset), false),
        (stray(Lab::addr(A, 5), 9, data()), true),
        (stray(Lab::addr(A, 5), 9, What::Reset), false),
        (stray(Lab::addr(B, 40000), mine, data()), false),
    ];
    for (segment, answered) in cases {
        lab.seen.clear();
        lab.on(A, |far, now, line| far.take(&segment, now, line));
        let refusal = Segment {
            from: segment.to,
            to: segment.from,
            sender: segment.receiver,
            receiver: 77,
            what: What::Reset,
        };
        let sent: Vec<_> = lab.seen.iter().map(|(_, s)| s.clone()).collect();
        assert_eq!(sent, if answered { vec![refusal] } else { vec![] }, "{segment:?}");
    }
    lab.run(ms(5));
    assert_eq!((lab.error(&a), lab.drain(&a).0), (None, vec![]));
    // A Syn of another life is answered by what is known here, and changes nothing.
    lab.seen.clear();
    lab.on(A, |far, now, line| far.take(&stray(own, 0, What::Syn { room: 9, stamp: 1 }), now, line));
    assert_eq!(lab.seen.len(), 1);
    assert_eq!((lab.seen[0].1.receiver, matches!(lab.seen[0].1.what, What::Ack { .. })), (theirs, true));
}

#[test]
fn a_cut_that_heals_costs_time_and_no_byte() {
    let mut lab = Lab::calm();
    lab.draw_trains(2000);
    lab.size = 100_000;
    let (a, b) = lab.met(Options::default());
    let open = lab.now + ms(901);
    lab.fate = Box::new(move |_, now| (now >= open).then_some(ms(1)));
    let bytes: Vec<u8> = (0..60_000_u32).map(|i| i.to_le_bytes()[0]).collect();
    assert_eq!(lab.send(&a, &bytes), Ok(60_000));
    lab.run(Duration::from_secs(3));
    assert_eq!(lab.drain(&b).0, bytes);
}
