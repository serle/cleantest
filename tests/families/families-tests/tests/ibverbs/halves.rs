//! The two halves of a connection on a link that loses, delays and is cut: what each side knows,
//! what lands, and when.

use core::{fmt::Debug, ptr::NonNull, time::Duration};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
    thread,
};

use cleantest_contract::{
    SimClock, SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use devlib_ibverbs::{
    ConnectSpec,
    abi::{ibv_access_flags as Access, ibv_event_type, ibv_mtu, ibv_port_state, ibv_qp_state, ibv_send_wr_atomic, ibv_send_wr_rdma, ibv_wc_status as Status, ibv_wr_opcode as Opcode},
};
use worldports::prelude::*;

use super::program::{BYTES, GID, Program, SOON, Side, Verbs};
use crate::support::world_on;

/// Words that start at a line.
#[repr(align(64))]
struct Lines([u64; 2 * WORDS]);

const SEEDS: u64 = 200;
const WORDS: usize = BYTES / 8;
/// Longer than a quick pair's every try.
const LONG: Duration = Duration::from_secs(5);

fn cards(clock: SimClock, link: &str) -> SimWorld {
    let yaml = format!(
        "{{ host: {{ devices: [ {{ nic: {{ name: rdma0, driver: mlx5_core, address: 192.168.7.1 }} }}, \
           {{ nic: {{ name: rdma1, driver: mlx5_core, address: 192.168.7.2 }} }} ] }}, \
           links: [ {{ cable: [rdma0, rdma1]{link} }} ], libraries: {{ libibverbs.so.1: {{}} }} }}"
    );
    world_on(clock, &yaml, "verbs-halves")
}

fn run<T: Send + 'static>(link: &str, seed: u64, body: impl Fn(&SimWorld) -> T + Send + 'static) -> T {
    let out = Arc::new(Mutex::new(None));
    let put = Arc::clone(&out);
    let ran = cards(SimClock::at_zero(), link).run_scheduled(&RunSettings::seeded(seed), move |w| *put.lock().expect("whole") = Some(body(&w)));
    assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    out.lock().expect("whole").take().expect("an answer")
}

/// What `body` answers under every seed, each the same when it runs again.
fn every_seed<T: PartialEq + Debug + Send + 'static>(link: &str, body: impl Fn(&SimWorld) -> T + Copy + Send + Sync + 'static) -> Vec<T> {
    let part = |from: u64| -> Vec<T> {
        let of = |seed| {
            let first = run(link, seed, body);
            if seed % 10 == 0 {
                assert_eq!(run(link, seed, body), first, "seed {seed} again");
            }
            first
        };
        (1..=SEEDS).skip(usize::try_from(from).expect("few")).step_by(8).map(of).collect()
    };
    thread::scope(|all| {
        let parts: Vec<_> = (0..8)
            .map(|from| {
                all.spawn({
                    let part = &part;
                    move || part(from)
                })
            })
            .collect();
        parts.into_iter().flat_map(|p| p.join().expect("every seed holds")).collect()
    })
}

/// A pair that gives its peer up soon, in small packets.
fn quick() -> ConnectSpec {
    ConnectSpec {
        timeout: 8,
        retry_cnt: 2,
        mtu: ibv_mtu::MTU_256,
        access: Access::REMOTE_WRITE | Access::REMOTE_READ | Access::REMOTE_ATOMIC,
        ..ConnectSpec::default()
    }
}

fn all_access() -> Access {
    Access::LOCAL_WRITE | Access::REMOTE_WRITE | Access::REMOTE_READ | Access::REMOTE_ATOMIC
}

fn program(w: &SimWorld, spec: &ConnectSpec) -> Program {
    let mut p = Program::new(w, spec);
    p.b.register_again(&p.verbs, all_access());
    p
}

fn fetch_and_add(p: &Program, id: u64, word: u64, add: u64) {
    let (remote_addr, rkey) = p.there(word * 8);
    let code = p.a.post(id, Opcode::ATOMIC_FETCH_AND_ADD, true, |wr| {
        wr.wr.atomic = ibv_send_wr_atomic {
            remote_addr,
            compare_add: add,
            swap: 0,
            rkey,
        };
    });
    assert_eq!(code, 0);
}

/// Writes all of `a`'s memory, whose words are `1..`, to `b`.
fn write_all(p: &Program, id: u64) {
    for n in 0..WORDS {
        p.a.set(n, n as u64 + 1);
    }
    let (remote_addr, rkey) = p.there(0);
    let code = p.a.post_of((0, 4096), id, Opcode::RDMA_WRITE, true, |wr| wr.wr.rdma = ibv_send_wr_rdma { remote_addr, rkey });
    assert_eq!(code, 0);
}

fn landed(p: &Program) -> usize {
    (0..WORDS).filter(|n| p.b.word(*n) == *n as u64 + 1).count()
}

/// The write was done and its answer never came: the sender is told it failed.
fn unanswered(w: &SimWorld) -> (Option<(u64, Status)>, u64) {
    let p = program(w, &quick());
    w.links().cut_one_way("rdma1", "rdma0").expect("two ends");
    p.a.set(0, 77);
    assert_eq!(p.a.write(1, p.there(0), true), 0);
    (p.a.completion(LONG), p.b.word(0))
}

#[test]
fn a_lost_answer_ends_in_retry_exc_with_the_bytes_landed() {
    for ended in every_seed("", unanswered) {
        assert_eq!(ended, (Some((1, Status::RETRY_EXC_ERR)), 77));
    }
    assert_eq!(unanswered(&cards(SimClock::machine(), "")), (Some((1, Status::RETRY_EXC_ERR)), 77));
}

/// What comes after a lost request tells the peer, which asks for it long before a timer would.
#[test]
fn a_gap_is_asked_for_at_once() {
    let ended = every_seed("", |w| {
        let p = program(w, &ConnectSpec { timeout: 14, ..quick() });
        w.links().cut("rdma0", "rdma1").expect("two ends");
        assert_eq!(p.a.write(1, p.there(0), true), 0);
        assert_eq!(p.a.completion(Duration::from_micros(200)), None);
        w.links().heal("rdma0", "rdma1").expect("two ends");
        assert_eq!(p.a.write(2, p.there(8), true), 0);
        [p.a.completion(SOON), p.a.completion(SOON)]
    });
    assert!(ended.iter().all(|e| *e == [Some((1, Status::SUCCESS)), Some((2, Status::SUCCESS))]), "{ended:?}");
}

/// Cuts the link once the first bytes of a long write are there.
fn cut_half_way(w: &SimWorld) -> (Option<(u64, Status)>, usize) {
    let p = program(w, &quick());
    write_all(&p, 1);
    let first = w.spin_poll_by(w.clock().now() + LONG, || (landed(&p) > 0).then_some(()));
    assert!(first.is_some(), "nothing landed");
    w.links().cut("rdma0", "rdma1").expect("two ends");
    (p.a.completion(LONG), landed(&p))
}

#[test]
fn a_cut_leaves_a_write_half_landed() {
    let all = every_seed(", bandwidth: 100Mb/s", cut_half_way);
    assert!(all.iter().all(|(ended, words)| *ended == Some((1, Status::RETRY_EXC_ERR)) && *words > 0), "{all:?}");
    let half = all.iter().filter(|(_, words)| *words < WORDS).count();
    assert!(half > all.len() / 2, "{half} of {} were cut half way", all.len());
    // Where threads run free a train is as long as the link's queue lets it be.
    let free = cards(SimClock::machine(), ", bandwidth: 1Mb/s, latency: 1us, queue: 2KiB");
    let (ended, words) = cut_half_way(&free);
    assert!(ended == Some((1, Status::RETRY_EXC_ERR)) && (1..WORDS).contains(&words), "{ended:?}, {words} words");
}

/// A reader that takes the last word of a write for its end finds words missing; one that waits
/// for the completion does not.
#[test]
fn a_flag_at_the_end_of_its_own_data_is_caught() {
    let all = every_seed("", |w| {
        let p = program(w, &quick());
        write_all(&p, 1);
        let flag = w.spin_poll_by(w.clock().now() + LONG, || (p.b.word(WORDS - 1) != 0).then(|| landed(&p)));
        assert_eq!(p.a.completion(LONG), Some((1, Status::SUCCESS)));
        (flag.expect("the flag"), landed(&p))
    });
    assert!(all.iter().all(|(_, at_the_end)| *at_the_end == WORDS));
    let caught = all.iter().filter(|(by_flag, _)| *by_flag < WORDS).count();
    assert!(caught > 0, "no seed showed the flag before its data");
}

/// Every state that `to`'s words are seen in until a request of `by`'s ends.
fn seen_landing(w: &SimWorld, by: &Side, to: &Side) -> Vec<Vec<u64>> {
    let mut seen = Vec::new();
    let ended = w.spin_poll_by(w.clock().now() + LONG, || {
        let now: Vec<u64> = (0..WORDS).map(|n| to.word(n)).collect();
        if seen.last() != Some(&now) {
            seen.push(now);
        }
        by.completion(Duration::ZERO)
    });
    assert!(matches!(ended, Some((_, Status::SUCCESS))), "{ended:?}");
    seen
}

/// A write, a message and a read between two buffers that start `shift` words into a line.
fn torn(w: &SimWorld, shift: usize) -> Vec<Vec<u64>> {
    let verbs = Verbs::resolve(w).expect("the library binds");
    let [a, b] = ["rdma0", "rdma1"].map(|card| {
        let lines = Box::leak(Box::new(Lines([0; 2 * WORDS])));
        let start = NonNull::from(&mut lines.0[shift..]).cast();
        // SAFETY: a page of words follows, which is leaked and nobody else's.
        unsafe { Side::over(&verbs, (card, GID), start) }
    });
    a.connect(&verbs, &b, &quick()).expect("the pair connects");
    b.connect(&verbs, &a, &quick()).expect("the pair connects");
    let whole = (0, 4096);
    let fill = |side: &Side, first: u64| (0..WORDS).for_each(|n| side.set(n, first + n as u64));
    let rdma = ibv_send_wr_rdma {
        remote_addr: b.mr.iova(),
        rkey: b.mr.rkey(),
    };

    fill(&a, 1000);
    assert_eq!(a.post_of(whole, 1, Opcode::RDMA_WRITE, true, |wr| wr.wr.rdma = rdma), 0);
    let mut seen = seen_landing(w, &a, &b);
    fill(&a, 2000);
    assert_eq!(b.receive(whole, 2), 0);
    assert_eq!(a.post_of(whole, 3, Opcode::SEND, true, |_| ()), 0);
    seen.extend(seen_landing(w, &a, &b));
    fill(&b, 3000);
    assert_eq!(a.post_of(whole, 4, Opcode::RDMA_READ, true, |wr| wr.wr.rdma = rdma), 0);
    seen.extend(seen_landing(w, &a, &a));
    seen
}

/// Where an allocator puts a buffer is no part of a seed.
#[test]
fn a_transfer_is_torn_at_the_same_bytes_wherever_its_memory_lies() {
    let aligned = every_seed("", |w| torn(w, 0));
    assert!(aligned.iter().flatten().any(|words| words.contains(&0)), "no seed tore the write");
    assert!(aligned == every_seed("", |w| torn(w, 1)), "torn elsewhere, 8 bytes into a line");
    assert!(aligned == every_seed("", |w| torn(w, 5)), "torn elsewhere, 40 bytes into a line");
}

/// The first answer to a fetch-and-add is lost: it is asked for again, and counts once.
fn add_once(w: &SimWorld) -> (Option<(u64, Status)>, u64, u64) {
    let p = program(w, &quick());
    p.b.set(1, 40);
    w.links().cut_one_way("rdma1", "rdma0").expect("two ends");
    fetch_and_add(&p, 1, 1, 2);
    let done = w.spin_poll_by(w.clock().now() + LONG, || (p.b.word(1) != 40).then_some(()));
    assert!(done.is_some(), "the peer added nothing");
    w.links().heal("rdma1", "rdma0").expect("two ends");
    (p.a.completion(LONG), p.a.word(0), p.b.word(1))
}

#[test]
fn an_atomic_whose_answer_is_lost_is_done_once() {
    for ended in every_seed("", add_once) {
        assert_eq!(ended, (Some((1, Status::SUCCESS)), 40, 42));
    }
}

/// An atomic is one among the card's own: a store of the program's may fall between its read and
/// its write, and is lost.
#[test]
fn a_store_of_the_program_s_may_be_lost_to_an_atomic() {
    let all = every_seed("", |w| {
        let p = program(w, &quick());
        fetch_and_add(&p, 1, 1, 1);
        let mut stored = 0;
        loop {
            let now = p.b.word(1);
            if now != stored {
                assert_eq!(p.a.completion(LONG), Some((1, Status::SUCCESS)));
                return now < stored;
            }
            stored += 1000;
            p.b.set(1, stored);
            w.clock().sleep_by(w.clock().now() + Duration::from_nanos(40));
        }
    });
    let lost = all.iter().filter(|lost| **lost).count();
    assert!((1..all.len()).contains(&lost), "{lost} of {} lost a store", all.len());
}

#[test]
fn requests_of_every_kind_are_done_once_and_in_order_under_loss() {
    const ROUNDS: u64 = 6;
    let all = every_seed(", loss: 5%", |w| {
        let p = program(w, &ConnectSpec { retry_cnt: 7, ..quick() });
        for n in 0..ROUNDS {
            assert_eq!(p.b.receive((2048 + n * 8, 8), 100 + n), 0);
        }
        for n in 0..ROUNDS {
            // A message, a write, an atomic, and a read of what the write left.
            p.a.set(0, 500 + n);
            assert_eq!(p.a.post(n * 4, Opcode::SEND, true, |_| {}), 0);
            assert_eq!(p.a.completion(LONG), Some((n * 4, Status::SUCCESS)));
            assert_eq!(p.a.write(n * 4 + 1, p.there(8 * (10 + n)), true), 0);
            let (remote_addr, rkey) = p.there(8 * (10 + n));
            let read = p.a.post_of((64, 8), n * 4 + 2, Opcode::RDMA_READ, true, |wr| wr.wr.rdma = ibv_send_wr_rdma { remote_addr, rkey });
            assert_eq!(read, 0);
            for id in [n * 4 + 1, n * 4 + 2] {
                assert_eq!(p.a.completion(LONG), Some((id, Status::SUCCESS)));
            }
            assert_eq!(p.a.word(8), 500 + n);
            fetch_and_add(&p, n * 4 + 3, 1, 1);
            assert_eq!(p.a.completion(LONG), Some((n * 4 + 3, Status::SUCCESS)));
            assert_eq!(p.a.word(0), n);
        }
        for n in 0..ROUNDS {
            assert_eq!(p.b.completion(SOON), Some((100 + n, Status::SUCCESS)));
            assert_eq!(p.b.word(256 + usize::try_from(n).expect("few")), 500 + n);
        }
        (p.b.word(1), w.clock().now())
    });
    assert!(all.iter().all(|(added, _)| *added == ROUNDS), "{all:?}");
}

/// Many requests out at once, and a long read and write among them.
#[test]
fn a_full_queue_goes_again_from_the_first_that_was_lost() {
    let all = every_seed(", loss: 10%", |w| {
        let p = program(w, &ConnectSpec { retry_cnt: 7, ..quick() });
        write_all(&p, 0);
        for id in 1..8 {
            let (remote_addr, rkey) = p.there(0);
            let to = (2048, 2048);
            let code = p.a.post_of(to, id, Opcode::RDMA_READ, true, |wr| wr.wr.rdma = ibv_send_wr_rdma { remote_addr, rkey });
            assert_eq!(code, 0);
        }
        let ended: Vec<_> = (0..8).map(|_| p.a.completion(LONG)).collect();
        assert_eq!(ended, (0..8).map(|id| Some((id, Status::SUCCESS))).collect::<Vec<_>>());
        assert!((0..256).all(|n| p.a.word(256 + n) == n as u64 + 1), "the read's bytes");
        (landed(&p), w.clock().now())
    });
    assert!(all.iter().all(|(words, _)| *words == WORDS));
}

/// A request that fails on its own card waits for the one before it, which is still out.
#[test]
fn a_failure_at_home_completes_behind_what_is_still_out() {
    let ended = every_seed("", |w| {
        let p = program(w, &quick());
        w.links().cut("rdma0", "rdma1").expect("two ends");
        assert_eq!(p.a.write(1, p.there(0), true), 0);
        let (remote_addr, rkey) = p.there(0);
        // Bytes no registration holds.
        let code = p.a.post_of((1 << 20, 8), 2, Opcode::RDMA_WRITE, true, |wr| wr.wr.rdma = ibv_send_wr_rdma { remote_addr, rkey });
        assert_eq!(code, 0);
        let early = p.a.completion(Duration::from_micros(200));
        w.links().heal("rdma0", "rdma1").expect("two ends");
        (early, p.a.completion(LONG), p.a.completion(LONG))
    });
    for e in ended {
        assert_eq!(e, (None, Some((1, Status::SUCCESS)), Some((2, Status::LOC_PROT_ERR))));
    }
}

/// Two pairs add to one word at once, each through a registration of its own.
#[test]
fn atomics_of_two_pairs_on_one_word_all_count() {
    const EACH: u64 = 8;
    let all = every_seed("", |w| {
        let (p, mut q) = (program(w, &quick()), Program::apart(w));
        q.b.share(&q.verbs, &p.b, all_access());
        q.a.connect(&q.verbs, &q.b, &quick()).expect("connects");
        q.b.connect(&q.verbs, &q.a, &quick()).expect("connects");
        for id in 0..EACH {
            for pair in [&p, &q] {
                let (remote_addr, rkey) = pair.there(8);
                let code = pair.a.post(id, Opcode::ATOMIC_FETCH_AND_ADD, true, |wr| {
                    wr.wr.atomic = ibv_send_wr_atomic {
                        remote_addr,
                        compare_add: 1,
                        swap: 0,
                        rkey,
                    };
                });
                assert_eq!(code, 0);
            }
        }
        for id in 0..EACH {
            assert_eq!([&p.a, &q.a].map(|s| s.completion(LONG)), [Some((id, Status::SUCCESS)); 2]);
        }
        p.b.word(1)
    });
    assert!(all.iter().all(|sum| *sum == 2 * EACH), "{all:?}");
}

#[test]
fn a_pulled_cable_takes_the_port_down_and_back() {
    let ports = every_seed("", |w| {
        let p = program(w, &quick());
        let mut seen = vec![];
        for up in [false, true] {
            w.links().set_carrier("rdma0", up).expect("an end");
            let kind = if up { ibv_event_type::PORT_ACTIVE } else { ibv_event_type::PORT_ERR };
            seen.push((p.is_told(&p.a, kind), p.port(&p.a).state));
        }
        p.a.set(0, 9);
        assert_eq!(p.a.write(1, p.there(0), true), 0);
        (seen, p.a.completion(LONG))
    });
    for (seen, ended) in ports {
        assert_eq!(seen, [(true, ibv_port_state::DOWN), (true, ibv_port_state::ACTIVE)]);
        assert_eq!(ended, Some((1, Status::SUCCESS)));
    }
}

/// A peer no link leads to has no address to resolve.
#[test]
fn a_pair_does_not_connect_to_a_card_no_link_leads_to() {
    let yaml = "{ host: { devices: [ { nic: { name: rdma0, driver: mlx5_core, address: 192.168.7.1 } }, \
                { nic: { name: rdma1, driver: mlx5_core, address: 192.168.7.2 } } ] }, libraries: { libibverbs.so.1: {} } }";
    let w = world_on(SimClock::at_zero(), yaml, "verbs-unlinked");
    let p = Program::apart(&w);
    let refused = p.a.connect(&p.verbs, &p.b, &quick()).expect_err("no way there");
    assert_eq!(refused.step(), ibv_qp_state::RTR);
    assert_eq!(refused.error().raw_os_error(), Some(libc::ETIMEDOUT));
}

/// A packet of the card's fits a link's frame, its headers included.
#[test]
fn a_port_s_active_mtu_is_the_largest_its_link_carries() {
    for (mtu, active) in [(1500, ibv_mtu::MTU_1024), (4200, ibv_mtu::MTU_4096), (9000, ibv_mtu::MTU_4096)] {
        let w = cards(SimClock::at_zero(), &format!(", mtu: {mtu}"));
        let p = Program::apart(&w);
        assert_eq!(p.port(&p.a).active_mtu, active, "a link of {mtu}");
    }
}

/// What the two cards gave out, and how a write under the writer's own key ended.
fn numbers(w: &SimWorld) -> ([(u32, u32); 2], Status) {
    let p = Program::new(w, &ConnectSpec::default());
    let given = [&p.a, &p.b].map(|side| (side.mr.rkey(), side.qp.qp_num()));
    assert_eq!(p.a.write(1, (p.there(0).0, p.a.mr.rkey()), true), 0);
    (given, p.a.completion(SOON).expect("an end").1)
}

/// The keys and the pair numbers are each card's and each run's own, with a scheduler and without.
#[test]
fn a_card_gives_numbers_that_name_nothing_on_another() {
    let free = numbers(&cards(SimClock::machine(), ""));
    let all: Vec<_> = (1..=4).map(|seed| run("", seed, numbers)).chain([free]).collect();
    let (mut keys, mut pairs) = (BTreeSet::new(), BTreeSet::new());
    for (given, ended) in &all {
        assert_eq!(*ended, Status::REM_ACCESS_ERR, "{given:x?}");
        for (key, pair) in given {
            assert!(keys.insert(key >> 8) && pairs.insert(pair), "given twice: {all:x?}");
            assert!((2..0xff_ffff).contains(pair), "{pair:#x} is no pair's number");
        }
    }
}
