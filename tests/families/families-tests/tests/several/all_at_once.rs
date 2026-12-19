//! Four ways to send between two machines, on one port of each and one cable that loses some of all,
//! while the machine that serves them stands still for a while, and later loses its power.
//!
//! ```text
//!   machine a, whose programs ask until they have it           machine b, whose programs answer
//!     quotes      a datagram, again until it is answered  ◀──▶  quotes     echoes
//!     book        TCP, dialled again after each error     ◀──▶  book       echoes what it read to its end
//!     news        QUIC, connected again when it is lost   ◀──▶  news       echoes a stream
//!     words       RDMA writes, each read back             ───▶  memory     is written to
//!                                                               ├─ its programs stand still, then go on
//!                                                               └─ power off, boot, all started again
//! ```
//!
//! Each client notes how every try of its ended. A way may end a try only as its protocol does when
//! the peer dies, and each has all of its work done at last.

use std::{
    io,
    net::SocketAddr,
    ops::RangeInclusive,
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::Duration,
};

use cleantest_contract::several::{ClockDecl, ClusterDecl, Drift, MachineDecl, PowerOff, Program, SimCluster};
use cleantest_contract::{
    __private::test_id,
    ChildOutcome, SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use cleantest_sim::__private::run_one;
use devlib_ibverbs::{
    ConnectSpec,
    abi::{ibv_send_wr_rdma, ibv_wc_status, ibv_wr_opcode},
};
use worldports::{NetAddr, Shutdown, TcpOf, Timestamp, prelude::*};

use super::{Body, Peer, peer};
use crate::{
    ibverbs::program::{Side, Verbs},
    one_port::quic,
    support::LONG,
};

const MS: Duration = Duration::from_millis(1);
const US: Duration = Duration::from_micros(1);
const QUOTES: u32 = 12;
const WORDS: u64 = 12;
/// How long a TCP client waits for a byte. A peer that died having acknowledged everything is never
/// heard of again, so that a reader without a deadline would wait for ever.
const PATIENCE: Duration = Duration::from_secs(2);

/// How one try of a client's ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Try {
    Whole,
    /// The peer's machine said that it knows nothing of this.
    Reset,
    /// Nobody answered until the way gave up.
    Silent,
}

/// What the clients note, and the numbers by which an RDMA pair finds its peer: the try that asked,
/// and the pair.
#[derive(Debug, Default)]
struct Board {
    tries: [Vec<Try>; 4],
    asks: Option<(usize, Peer)>,
    answers: Option<(usize, Peer)>,
}

type Shared = Arc<Mutex<Board>>;

fn on(board: &Shared) -> MutexGuard<'_, Board> {
    board.lock().expect("whole")
}

fn at(machine: u8, port: u16) -> SocketAddr {
    SocketAddr::from(([10, 0, 0, machine], port))
}

fn sleep(w: &SimWorld, d: Duration) {
    w.clock().sleep_by(w.clock().now() + d);
}

/// Bytes of which each place has its own.
fn pages(n: u32) -> Vec<u8> {
    (0..n).map(|i| i.to_le_bytes()[usize::from(i % 3 == 0)]).collect()
}

/// Tries until one is whole, and notes each.
fn until_whole(board: &Shared, way: usize, mut once: impl FnMut(usize) -> Try) {
    for n in 0..50 {
        let ended = once(n);
        on(board).tries[way].push(ended);
        if ended == Try::Whole {
            return;
        }
    }
    panic!("way {way} never had its work done");
}

// ── datagrams ─────────────────────────────────────────────────────────────────────────────────────

fn quotes(w: &SimWorld, board: &Shared) {
    let socket = w.net().udp_bind(at(1, 9000), &[]).expect("a socket");
    let mut buf = [0; 8];
    for quote in 0..QUOTES {
        until_whole(board, 0, |_| {
            w.net().send_to(&socket, &quote.to_le_bytes(), at(2, 9000)).expect("sent");
            let until = w.clock().now() + 500 * US;
            // An answer to an earlier quote may be late, or come twice.
            while let Some(n) = w.net().recv_by(&socket, &mut buf, until).transpose() {
                match n {
                    Ok(n) if buf[..n] == quote.to_le_bytes() => return Try::Whole,
                    Ok(_) => {}
                    Err(e) => panic!("{e}"),
                }
            }
            Try::Silent
        });
        sleep(w, 50 * US);
    }
}

fn echoes_quotes(w: &SimWorld) {
    let socket = w.net().udp_bind(at(2, 9000), &[]).expect("a socket");
    let mut buf = [0; 8];
    loop {
        let Some((n, NetAddr::Ip(from))) = w.net().recv_from_by(&socket, &mut buf, Timestamp::MAX).expect("a read") else {
            return;
        };
        w.net().send_to(&socket, &buf[..n], from).expect("sent");
    }
}

// ── TCP ───────────────────────────────────────────────────────────────────────────────────────────

fn book(w: &SimWorld, board: &Shared) {
    let book = pages(40_000);
    until_whole(board, 1, |_| match asks_for(w, &book) {
        Ok(Some(echo)) => {
            assert!(echo == book, "{} bytes of {}", echo.len(), book.len());
            Try::Whole
        }
        Ok(None) => Try::Silent,
        Err(e) => match e.raw_os_error() {
            // Refused while its program has not begun to listen.
            Some(libc::ECONNREFUSED) => {
                sleep(w, 100 * US);
                Try::Reset
            }
            Some(libc::ECONNRESET | libc::EPIPE) => Try::Reset,
            Some(libc::ETIMEDOUT) => Try::Silent,
            _ => panic!("{e}"),
        },
    });
}

/// Sends `book`, and reads what comes back to its end; `None` when a wait is too long.
fn asks_for(w: &SimWorld, book: &[u8]) -> io::Result<Option<Vec<u8>>> {
    let soon = || w.clock().now() + PATIENCE;
    let Some(s) = w.net().tcp_connect_by(at(2, 7000), &[], soon())? else { return Ok(None) };
    let mut left = book;
    while !left.is_empty() {
        let Some(n) = w.net().send_by(&s, left, soon())? else { return Ok(None) };
        left = &left[n..];
    }
    w.net().shutdown(&s, Shutdown::Write)?;
    let (mut echo, mut buf) = (Vec::new(), [0; 8192]);
    loop {
        match w.net().recv_by(&s, &mut buf, soon())? {
            None => return Ok(None),
            Some(0) => return Ok(Some(echo)),
            Some(n) => echo.extend_from_slice(&buf[..n]),
        }
    }
}

fn echoes_books(w: &SimWorld) {
    let listener = w.net().tcp_listen(at(2, 7000), 8, &[]).expect("listening");
    loop {
        let (s, _) = w.net().tcp_accept_by(&listener, Timestamp::MAX).expect("accepted").expect("a connection");
        // A caller that gave up has another connection by now.
        let _gone = echoes_one(w, &s);
    }
}

fn echoes_one(w: &SimWorld, s: &TcpOf<SimWorld>) -> io::Result<()> {
    let (mut book, mut buf) = (Vec::new(), [0; 8192]);
    while let Some(n @ 1..) = w.net().recv_by(s, &mut buf, Timestamp::MAX)? {
        book.extend_from_slice(&buf[..n]);
    }
    let mut left = &book[..];
    while !left.is_empty() {
        let n = w.net().send_by(s, left, Timestamp::MAX)?.unwrap_or(0);
        left = &left[n..];
    }
    Ok(())
}

// ── QUIC ──────────────────────────────────────────────────────────────────────────────────────────

fn news(w: &SimWorld, board: &Shared, seed: u64) {
    let news = pages(24_000);
    until_whole(board, 2, |n| {
        let mut client = quic::Peer::client(w, (at(1, 4433), at(2, 4433)), seed + 2 * n as u64);
        client.ask(&news, w.clock().now() + LONG);
        match client.lost.as_deref() {
            None if client.is_whole => {
                assert!(client.got == news, "{} bytes of {}", client.got.len(), news.len());
                Try::Whole
            }
            Some("timed out") => Try::Silent,
            Some("reset by peer") => Try::Reset,
            lost => panic!("{lost:?}, {} bytes", client.got.len()),
        }
    });
}

fn echoes_news(w: &SimWorld, seed: u64) {
    let mut seed = seed + 1;
    loop {
        quic::Peer::server(w, at(2, 4433), seed).serve(Timestamp::MAX);
        seed += 2;
    }
}

// ── RDMA ──────────────────────────────────────────────────────────────────────────────────────────

fn retries() -> ConnectSpec {
    ConnectSpec {
        timeout: 8,
        retry_cnt: 7,
        ..ConnectSpec::default()
    }
}

fn words(w: &SimWorld, board: &Shared) {
    let verbs = Verbs::resolve(w).expect("the library binds");
    until_whole(board, 3, |n| {
        let side = Side::open(&verbs, "rdma0");
        on(board).asks = Some((n, peer(&side)));
        let (pair, (there, key)) = loop {
            if let Some((_, peer)) = on(board).answers.filter(|(to, _)| *to == n) {
                break peer;
            }
            sleep(w, 20 * US);
        };
        side.connect_to(&verbs, pair, &retries()).expect("the card is not told that a machine is gone");
        for word in 0..WORDS {
            let to = (there + word * 8, key);
            side.set(0, 1000 + word);
            assert_eq!(side.write(2 * word, to, true), 0);
            let wrote = completes(w, &side);
            side.set(0, 0);
            let read = || {
                let posted = side.post(2 * word + 1, ibv_wr_opcode::RDMA_READ, true, |wr| {
                    wr.wr.rdma = ibv_send_wr_rdma { remote_addr: to.0, rkey: to.1 };
                });
                assert_eq!(posted, 0);
                completes(w, &side)
            };
            match if wrote == ibv_wc_status::SUCCESS { read() } else { wrote } {
                ibv_wc_status::SUCCESS => assert_eq!(side.word(0), 1000 + word, "what was written is read"),
                ibv_wc_status::RETRY_EXC_ERR => return Try::Silent,
                other => panic!("{other:?}"),
            }
        }
        Try::Whole
    });
}

/// How the side's one request ended. It looks less and less often, since a card tries a dead peer for
/// a long time.
fn completes(w: &SimWorld, side: &Side) -> ibv_wc_status {
    let until = w.clock().now() + LONG;
    let mut rest = 2 * US;
    loop {
        if let Some((_, status)) = side.look() {
            return status;
        }
        assert!(w.clock().now() < until, "no completion came");
        sleep(w, rest);
        rest = (rest * 2).min(MS);
    }
}

/// Gives each pair that asks one of its own to write to. A life begun later answers the ask that an
/// earlier one had not.
fn memory(w: &SimWorld, board: &Shared) {
    let verbs = Verbs::resolve(w).expect("the library binds");
    let mut sides = Vec::new();
    // Longer after each look in vain: the others wait for seconds when their peer is dead.
    let mut rest = 20 * US;
    loop {
        rest = (rest * 2).min(10 * MS);
        let asked = on(board).asks.filter(|(n, _)| sides.last().is_none_or(|(last, _)| last != n));
        if let Some((n, (pair, _))) = asked {
            let side = Side::open(&verbs, "rdma0");
            side.connect_to(&verbs, pair, &retries()).expect("connected");
            on(board).answers = Some((n, peer(&side)));
            sides.push((n, side));
            rest = 20 * US;
        }
        sleep(w, rest);
    }
}

// ── the run ───────────────────────────────────────────────────────────────────────────────────────

fn body(run: impl FnOnce(&SimWorld) + Send + 'static) -> Body {
    Box::new(move |w| {
        run(&w);
    })
}

fn servers(machines: &SimCluster, board: &Shared, seed: u64) -> Vec<Program> {
    let board = Arc::clone(board);
    let all = [
        ("quotes", body(echoes_quotes)),
        ("book", body(echoes_books)),
        ("news", body(move |w| echoes_news(w, seed))),
        ("memory", body(move |w| memory(w, &board))),
    ];
    all.into_iter().map(|(name, body)| machines.start("b", name, body)).collect()
}

fn clients(machines: &SimCluster, board: &Shared, seed: u64) -> Vec<Program> {
    let [q, b, n, r] = [(); 4].map(|()| Arc::clone(board));
    let all = [
        ("quotes", body(move |w| quotes(w, &q))),
        ("book", body(move |w| book(w, &b))),
        ("news", body(move |w| news(w, &n, seed))),
        ("words", body(move |w| words(w, &r))),
    ];
    all.into_iter().map(|(name, body)| machines.start("a", name, body)).collect()
}

fn cluster() -> ClusterDecl {
    let machine = |name: &str, host: u8, drift: Drift| MachineDecl {
        name: name.into(),
        world: serde_yaml_ng::from_str(&format!(
            "{{ host: {{ devices: [ {{ nic: {{ name: rdma0, driver: mlx5_core, ports: [ {{ name: eth0, address: 10.0.0.{host}/24 }} ] }} }} ] }}, \
               libraries: {{ libibverbs.so.1: {{}} }} }}"
        ))
        .expect("a world block"),
        clock: ClockDecl { drift, ..ClockDecl::default() },
    };
    ClusterDecl {
        machines: vec![machine("a", 1, Drift::ppm(40.0)), machine("b", 2, Drift::between(-50.0..=50.0))],
        links: serde_yaml_ng::from_str("[ { cable: [a.eth0, b.eth0], latency: [2us, 20us], bandwidth: 10Gb/s, loss: 2% } ]").expect("links"),
        ..ClusterDecl::default()
    }
}

/// What a run came to: its schedule, what each machine recorded, and how each way's tries ended.
#[derive(Debug, PartialEq)]
struct Ran {
    schedule: Vec<u8>,
    record: Vec<String>,
    tries: [Vec<Try>; 4],
}

/// A line of a record without what the host chooses anew each time: the addresses of real memory, and
/// the numbers of real sockets.
fn blanked(line: &str) -> String {
    ["0x", "socket:["].iter().fold(line.to_owned(), |line, before| {
        let mut parts = line.split(before);
        let first = parts.next().unwrap_or_default().to_owned();
        parts.fold(first, |all, part| all + before + part.trim_start_matches(|c: char| c.is_ascii_hexdigit()))
    })
}

fn run(seed: u64) -> Ran {
    let id = test_id(thread::current().name().unwrap_or("all-at-once"), None);
    let machines = Arc::new(SimCluster::build(cluster(), &id).expect("the machines"));
    let (board, quiet) = (Shared::default(), Arc::new(Mutex::new(Vec::new())));
    let (driven, noted, spans) = (Arc::clone(&machines), Arc::clone(&board), Arc::clone(&quiet));
    let ran = run_one(&RunSettings::seeded(seed), machines.names(), move || {
        driven.attach();
        let w = driven.machine("a").world();
        let rests = |micros: u64| {
            let from = w.clock().now();
            sleep(w, Duration::from_micros(micros));
            from..w.clock().now()
        };
        let _first = servers(&driven, &noted, seed << 16);
        rests(50);
        let asking = clients(&driven, &noted, (seed << 16) + 4096);
        rests(50 + seed * 53 % 300);
        let still = 20 + seed * 71 % 900;
        driven.pause("b", Some(Duration::from_micros(still + 10)));
        let still = rests(still);
        rests(50 + seed * 37 % 1500);
        driven.power_off("b", PowerOff::default());
        let down = rests(200 + seed * 101 % 5000);
        spans.lock().expect("whole").extend([still, down]);
        driven.boot("b");
        let second = servers(&driven, &noted, (seed << 16) + 8192);
        for program in asking {
            let how = program.wait();
            assert!(matches!(how, ChildOutcome::Exited(_)), "{program:?}: {how:?}");
        }
        second.iter().for_each(|program| program.kill());
    });
    assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    assert_eq!(machines.end(false), [], "seed {seed}");
    let told = machines.journal();
    for span in quiet.lock().expect("whole").iter() {
        // Its cards and the links go on; its programs say nothing. The instants are of `a`'s clock, which gains less than this on the run's in so short a run.
        let [from, to] = [span.start, span.end].map(|at| Duration::from_nanos(at.as_nanos()));
        let said: Vec<_> = told
            .iter()
            .filter(|t| t.machine == "b" && !t.line.starts_with("links.") && t.run_at > from + US && t.run_at + US < to)
            .collect();
        assert!(said.is_empty(), "seed {seed}: {said:?} between {from:?} and {to:?}");
    }
    Ran {
        schedule: ran.schedule,
        record: told.iter().map(|t| format!("{:?} {} {}", t.run_at, t.machine, blanked(&t.line))).collect(),
        tries: on(&board).tries.clone(),
    }
}

/// Runs each of `seeds` twice.
fn sweep(seeds: RangeInclusive<u64>) {
    const SIDE_BY_SIDE: usize = 8;
    let part = |from| -> Vec<Ran> {
        let of = |seed| {
            let ran = run(seed);
            assert!(run(seed) == ran, "seed {seed} again is another run");
            ran
        };
        seeds.clone().skip(from).step_by(SIDE_BY_SIDE).map(of).collect()
    };
    let all: Vec<Ran> = thread::scope(|s| {
        let part = &part;
        let parts: Vec<_> = (0..SIDE_BY_SIDE).map(|from| s.spawn(move || part(from))).collect();
        parts.into_iter().flat_map(|p| p.join().expect("every seed holds")).collect()
    });
    // The loss of b's power met every way at its work, and TCP in both of the ways it can.
    for (way, end) in [(0, Try::Silent), (1, Try::Reset), (1, Try::Silent), (2, Try::Silent), (3, Try::Silent)] {
        assert!(all.iter().any(|ran| ran.tries[way].contains(&end)), "no seed in which way {way} met {end:?}");
    }
}

#[test]
fn every_way_has_its_work_done_and_replays_to_seed_50() {
    sweep(1..=50);
}

#[test]
fn every_way_has_its_work_done_and_replays_to_seed_100() {
    sweep(51..=100);
}

#[test]
fn every_way_has_its_work_done_and_replays_to_seed_150() {
    sweep(101..=150);
}

#[test]
fn every_way_has_its_work_done_and_replays_to_seed_200() {
    sweep(151..=200);
}
