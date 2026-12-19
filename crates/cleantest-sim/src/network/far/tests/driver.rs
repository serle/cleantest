//! Two machines under a seed: drawn loss, delay and order, reboots, and programs that do anything
//! at any time. Whatever happens, what is read was written, in order and once; nothing waits for
//! ever; and the two ends finish knowing the same.

use core::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use std::{
    boxed::Box,
    collections::BTreeMap,
    env, format,
    net::Shutdown,
    panic,
    string::String,
    sync::{LazyLock, Mutex},
    thread, vec,
    vec::Vec,
};

use worldports::Timestamp;

use super::{
    super::{CallError, KeepAlive, Options, conn::Stage},
    lab::{A, B, Draws, Lab, Sock, ms},
};

/// A program and its socket.
struct Program {
    sock: Sock,
    /// This end's number, by which the other end's program finds it, and the bytes it writes.
    number: u64,
    wrote: u64,
    read: u64,
    /// What it means to write in all.
    plan: u64,
    finished: bool,
    deaf: bool,
    /// How reading ended.
    end: Option<Result<(), CallError>>,
    closed: bool,
    /// While the programs wind down it reads only now and then, next at `reads`.
    lazy: bool,
    reads: Timestamp,
    /// Its machine lost its power.
    dead: bool,
}

/// Bytes that look like no other place among them, of which each program writes its own turn.
static TEXT: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let mut draws = Draws(7);
    let once: Vec<u8> = (0..ROUND).map(|_| draws.below(256).to_le_bytes()[0]).collect();
    // Twice, so that a piece may begin anywhere.
    once.repeat(2)
});
const ROUND: u64 = 100_003;

/// The `n` bytes that the number `number` writes from `at`.
fn text(number: u64, at: u64, n: usize) -> &'static [u8] {
    let from = usize::try_from((number % ROUND + at) % ROUND).expect("small");
    &TEXT[from..from + n]
}

struct Run {
    lab: Lab,
    draws: Draws,
    programs: Vec<Program>,
    /// The programs are well behaved and the machines stay up.
    calm: bool,
    next_port: u16,
    /// The most one program writes.
    most: u64,
}

impl Run {
    fn new(seed: u64) -> Self {
        let mut draws = Draws(seed);
        let calm = draws.one_in(3);
        let mut road = Draws(seed ^ 0xface);
        // Past a twentieth now and then a program that closed gives its rest up, as it may.
        let loss = [0, 10, 50, 200][usize::try_from(draws.below(if calm { 3 } else { 4 })).expect("small")];
        let least = [0, 5_000, 1_000_000, 90_000_000][usize::try_from(draws.below(4)).expect("small")];
        let slowest = least + [1, 10_000, 5_000_000, 400_000_000][usize::try_from(draws.below(4)).expect("small")];
        let mut lab = Lab::new(
            seed,
            Box::new(move |_, _| {
                let delay = Duration::from_nanos(least + road.below(slowest - least));
                (road.below(1000) >= loss).then_some(delay)
            }),
        );
        lab.in_order = !draws.one_in(8);
        lab.size = [1, 100, 3000, 100_000][usize::try_from(draws.below(4)).expect("small")];
        let mut most = [300, 10_000, 200_000, 400_000][usize::try_from(draws.below(4)).expect("small")];
        most = most.min(lab.size as u64 * 100);
        if draws.one_in(2) {
            let train = [3, 1448, 16 * 1024][usize::try_from(draws.below(3)).expect("small")];
            lab.draw_trains(train);
            most = most.min(train as u64 * 300);
        }
        // Where an answer waits long behind other bytes, few tries fit into the patience of a program
        // that closed, and a few losses end it.
        if draws.one_in(4) && !(calm && loss > 0) {
            lab.slow_line(A, Duration::from_micros(draws.below(130)));
        }
        Self {
            lab,
            draws,
            programs: vec![],
            calm,
            next_port: 40000,
            most,
        }
    }

    fn enter(&mut self, sock: Sock) {
        let number = self.lab.hosts[sock.host].far.conn(sock.id).expect("a new socket").mine;
        let plan = if self.draws.one_in(3) { self.draws.below(3) } else { self.draws.below(self.most) };
        self.programs.push(Program {
            sock,
            number,
            wrote: 0,
            read: 0,
            plan,
            finished: false,
            deaf: false,
            end: None,
            closed: false,
            lazy: self.draws.one_in(3),
            reads: Timestamp::ZERO,
            dead: false,
        });
    }

    fn write(&mut self, i: usize, most: u64) -> bool {
        let p = &mut self.programs[i];
        let n = most.min(p.plan - p.wrote).min(self.lab.size as u64);
        if n == 0 || p.finished || self.lab.revents(&p.sock) & (libc::POLLOUT | libc::POLLERR) == 0 {
            return false;
        }
        let bytes = text(p.number, p.wrote, usize::try_from(n).expect("small"));
        match self.lab.send(&p.sock, bytes) {
            Ok(n) => p.wrote += n as u64,
            Err(CallError::WouldWait) => return false,
            // It writes no more, and goes on to read what had arrived.
            Err(e) => {
                assert!(!self.calm, "a well-behaved pair broke: a send answers: {e}");
                p.finished = true;
            }
        }
        true
    }

    fn read(&mut self, i: usize, most: usize) -> bool {
        let p = &mut self.programs[i];
        if p.end.is_some() {
            return false;
        }
        let theirs = self.lab.hosts[p.sock.host].far.conn(p.sock.id).expect("an open socket").theirs;
        match self.lab.recv(&p.sock, most) {
            Ok(bytes) if bytes.is_empty() => {
                let conn = self.lab.hosts[p.sock.host].far.conn(p.sock.id).expect("an open socket");
                let whole = conn.inward.ended && !p.deaf;
                let read = p.read;
                p.end = Some(Ok(()));
                if whole {
                    let peer = self.programs.iter().find(|q| q.number == theirs).expect("the peer's program");
                    assert!(peer.finished || peer.closed, "an end that nobody sent");
                    assert_eq!(read, peer.wrote, "the end came, and not everything before it");
                }
            }
            Ok(bytes) => {
                assert!(bytes == text(theirs, p.read, bytes.len()), "the {} bytes from {} are others", bytes.len(), p.read);
                p.read += bytes.len() as u64;
                let read = p.read;
                let peer = self.programs.iter().find(|q| q.number == theirs);
                // A peer that was never accepted wrote nothing.
                assert!(peer.is_some_and(|q| read <= q.wrote), "more was read than written");
            }
            Err(CallError::WouldWait) => return false,
            Err(e) => {
                assert!(!self.calm, "a well-behaved pair broke: a receive answers: {e}");
                p.end = Some(Err(e));
            }
        }
        true
    }

    fn finish(&mut self, i: usize) {
        let p = &mut self.programs[i];
        if !p.finished {
            let _ = self.lab.shut(&p.sock, Shutdown::Write);
            p.finished = true;
        }
    }

    fn close(&mut self, i: usize) {
        self.lab.close(&self.programs[i].sock);
        self.programs[i].closed = true;
    }

    fn dial(&mut self, host: usize) {
        // A machine counts its ports from the start after a boot, so old names come back.
        self.next_port = if self.draws.one_in(3) { 40000 } else { self.next_port + 1 };
        let options = self.options();
        if let Ok(sock) = self.lab.dial(host, self.next_port, options) {
            self.enter(sock);
        }
    }

    fn options(&mut self) -> Options {
        let keep_alive = self.draws.one_in(3).then(|| KeepAlive {
            idle: Duration::from_secs(1 + self.draws.below(20)),
            // An answer may stand behind a slow line's whole queue.
            interval: Duration::from_secs(if self.calm { 100 } else { 1 + self.draws.below(5) }),
            count: 9,
        });
        let user_timeout = (!self.calm && self.draws.one_in(4)).then(|| ms(100 + self.draws.below(20_000)));
        Options {
            reuse: false,
            keep_alive,
            user_timeout,
        }
    }

    fn accept(&mut self, host: usize) -> bool {
        let Some(sock) = self.lab.accept(host) else { return false };
        self.enter(sock);
        true
    }

    /// Any program does anything.
    fn act(&mut self) {
        let host = usize::from(self.draws.one_in(2));
        match self.draws.below(40) {
            0..4 if self.programs.len() < 12 => return self.dial(host),
            4..8 => {
                self.accept(host);
                return;
            }
            8 if !self.calm && self.draws.one_in(2) => {
                self.lab.reboot(host);
                for p in self.programs.iter_mut().filter(|p| p.sock.host == host) {
                    (p.dead, p.closed) = (true, true);
                }
                return;
            }
            9 if !self.calm => return self.lab.close_listener(host),
            10..12 if self.lab.hosts[host].listener.is_none() => {
                let (backlog, options) = (usize::try_from(self.draws.below(3)).expect("small"), self.options());
                return self.lab.listen(host, backlog, options);
            }
            12..20 => {
                let time = 1 << self.draws.below(if self.calm { 34 } else { 37 });
                let until = self.lab.now + Duration::from_nanos(time);
                while self.lab.step(until) {
                    self.check();
                }
                self.lab.now = until;
                return;
            }
            _ => {}
        }
        let open: Vec<usize> = (0..self.programs.len()).filter(|i| !self.programs[*i].closed).collect();
        let Some(&i) = open.get(usize::try_from(self.draws.below(open.len() as u64)).expect("small")) else {
            return;
        };
        let most = 1 + self.draws.below(30_000);
        match self.draws.below(40) {
            0..18 => drop(self.write(i, most)),
            18..36 => drop(self.read(i, usize::try_from(most).expect("small"))),
            36 if !self.calm => self.finish(i),
            37 if !self.calm => {
                let _ = self.lab.shut(&self.programs[i].sock, Shutdown::Read);
                self.programs[i].deaf = true;
            }
            38 if !self.calm => self.close(i),
            39 => {
                let (host, id, options) = (self.programs[i].sock.host, self.programs[i].sock.id, self.options());
                self.lab.on(host, |far, now, _| far.set(id, options, now));
            }
            _ => {}
        }
    }

    /// What holds at every instant.
    fn check(&self) {
        for (host, h) in self.lab.hosts.iter().enumerate() {
            let deadline = h.far.deadline();
            for c in h.far.conns() {
                let owes = match c.stage {
                    Stage::Dialling | Stage::HalfOpen => true,
                    Stage::Up => c.outward.owes(),
                    Stage::Lingering | Stage::Over => false,
                };
                assert!(
                    !owes || c.due().is_some_and(|due| deadline.is_some_and(|d| d <= due)),
                    "{:?} owes something and has no deadline",
                    c.pair
                );
                let Some(peer) = self.lab.hosts[1 - host].far.conns().find(|p| p.mine == c.theirs && p.theirs == c.mine) else {
                    continue;
                };
                if c.stage != Stage::Over && peer.stage != Stage::Over {
                    assert!(c.outward.acked <= peer.inward.wanted, "{:?} believes acknowledged what is not", c.pair);
                }
            }
        }
    }

    /// Every program writes what it still means to, says so, reads to the end and closes.
    fn wind_down(&mut self) {
        let keep_alive = Some(KeepAlive {
            idle: Duration::from_secs(10),
            interval: Duration::from_secs(5),
            count: 4,
        });
        for host in [A, B] {
            if self.lab.hosts[host].listener.is_none() {
                self.lab.listen(host, 100, Options::default());
            }
        }
        let start = self.lab.now;
        loop {
            while self.accept(A) || self.accept(B) {}
            let mut moved = false;
            for i in 0..self.programs.len() {
                if self.programs[i].closed {
                    continue;
                }
                // In a world where a goodbye can be lost for good only a question finds it out.
                if !self.calm {
                    let (host, id) = (self.programs[i].sock.host, self.programs[i].sock.id);
                    let fresh = self.lab.hosts[host].far.conn(id).is_some_and(|c| c.options.keep_alive != keep_alive);
                    if fresh {
                        self.lab.on(host, |far, now, _| far.set(id, Options { keep_alive, ..Options::default() }, now));
                    }
                }
                moved |= self.write(i, 1 << 20);
                if self.programs[i].reads <= self.lab.now && self.read(i, 1 << 20) {
                    moved = true;
                    if self.programs[i].lazy {
                        self.programs[i].reads = self.lab.now + ms(self.draws.below(5000));
                    }
                }
                // A dial that gave no answer yet is waited for.
                if self.programs[i].wrote == self.programs[i].plan && self.lab.state(&self.programs[i].sock) != Some(2) {
                    moved |= !self.programs[i].finished;
                    self.finish(i);
                }
                if self.programs[i].finished && self.programs[i].end.is_some() {
                    self.close(i);
                    moved = true;
                }
            }
            self.check();
            let reads = self.programs.iter().filter(|p| !p.closed && p.reads > self.lab.now).map(|p| p.reads).min();
            if !moved && !self.lab.step(reads.unwrap_or(Timestamp::MAX)) {
                let Some(reads) = reads else { break };
                self.lab.now = reads;
            }
            assert!(self.lab.now.saturating_since(start) < Duration::from_secs(50_000), "they are never done: {}", self.state());
        }
        assert!(self.programs.iter().all(|p| p.closed), "nothing is due, and somebody waits: {}", self.state());
        for h in &mut self.lab.hosts {
            let later = self.lab.now.saturating_since(h.port_boot()) + Duration::from_secs(61);
            assert_eq!(h.far.held(Timestamp::ZERO + later).count(), 0, "an address is never given back");
            assert_eq!(h.far.conns().count(), 0, "a connection is never forgotten");
        }
    }

    fn state(&self) -> String {
        let open: String = self
            .programs
            .iter()
            .filter(|p| !p.closed)
            .map(|p| {
                let c = self.lab.hosts[p.sock.host].far.conn(p.sock.id).expect("an open socket");
                format!(
                    "\n  {:?} {:?} wrote {} of {} read {} end {:?}; in {} ended {}, out acked {} owes {}, due {:?}",
                    c.pair,
                    c.stage,
                    p.wrote,
                    p.plan,
                    p.read,
                    p.end,
                    c.inward.wanted,
                    c.inward.ended,
                    c.outward.acked,
                    c.outward.owes(),
                    c.due()
                )
            })
            .collect();
        format!("well behaved: {}{open}", self.calm)
    }

    /// Both programs of a well-behaved pair wrote everything and read everything.
    fn agree(&self) {
        let by: BTreeMap<u64, &Program> = self.programs.iter().map(|p| (p.number, p)).collect();
        assert_eq!(by.len(), self.programs.len(), "two ends of one number");
        for p in self.programs.iter().filter(|_| self.calm) {
            assert_eq!((p.wrote, p.end), (p.plan, Some(Ok(()))), "a well-behaved pair broke");
        }
    }
}

fn run(seed: u64) -> u64 {
    let mut r = Run::new(seed);
    for host in [A, B] {
        r.lab.listen(host, 100, Options::default());
    }
    for _ in 0..40 + r.draws.below(200) {
        r.act();
        r.check();
    }
    r.wind_down();
    r.agree();
    r.lab.seen.len() as u64
}

/// `FAR_SEED` runs one seed, and `FAR_SEEDS` so many of them.
#[test]
fn whatever_two_machines_do_their_connections_hold() {
    let asked = |name| env::var(name).ok().and_then(|s| s.parse::<u64>().ok());
    let seeds = match (asked("FAR_SEED"), asked("FAR_SEEDS")) {
        (Some(one), _) => one..one + 1,
        (None, many) => 0..many.unwrap_or(600),
    };
    let next = AtomicU64::new(seeds.start);
    let bad = Mutex::new(vec![]);
    thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, Ordering::Relaxed);
                    if !seeds.contains(&seed) {
                        return;
                    }
                    if panic::catch_unwind(|| run(seed)).is_err() {
                        bad.lock().expect("nobody panics with it").push(seed);
                    }
                }
            });
        }
    });
    let bad = bad.into_inner().expect("nobody panics with it");
    assert!(bad.is_empty(), "these seeds fail: {bad:?}");
}

#[test]
fn a_seed_gives_the_same_segments_again() {
    for seed in 0..20 {
        assert_eq!(run(seed), run(seed), "seed {seed}");
    }
}
