//! The laboratory: pairs of sockets made of two queues, two machines, and a link that loses,
//! delays and queues as a test says. Nothing in it waits: time goes from one event to the next.

use core::{cell::RefCell, time::Duration};
use std::{
    boxed::Box,
    collections::{BTreeMap, VecDeque},
    io::Read,
    net::{Ipv4Addr, Shutdown, SocketAddrV4},
    rc::Rc,
    vec,
    vec::Vec,
};

use worldports::Timestamp;

use super::super::{CallError, ConnId, Door, Far, Got, Half, Line, ListenerId, Options, Pair, Put, Segment, TRAIN, Told, What};

pub(super) const A: usize = 0;
pub(super) const B: usize = 1;
/// The port the tests listen on.
pub(super) const PORT: u16 = 4002;

/// Draws, the same for the same seed.
pub(super) struct Draws(pub(super) u64);

impl Draws {
    pub(super) fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % n.max(1)
    }

    pub(super) fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

/// What lies between a program's socket and the half.
#[derive(Default)]
struct Between {
    inward: VecDeque<u8>,
    outward: VecDeque<u8>,
    size: usize,
    /// The half writes no more, or neither way goes on.
    half_done: bool,
    half_shut: bool,
    done: bool,
    closed: bool,
    unread: bool,
}

/// Takes as many bytes as `into` holds from the front of `queue`.
fn take(queue: &mut VecDeque<u8>, into: &mut [u8]) {
    queue.read_exact(into).expect("no more than there are");
}

/// The network's end of a pair.
pub(super) struct TestHalf(Rc<RefCell<Between>>);

impl Half for TestHalf {
    fn put(&mut self, bytes: &[u8]) -> Put {
        let mut p = self.0.borrow_mut();
        if p.closed {
            return Put::Broken;
        }
        let n = bytes.len().min(p.size - p.inward.len());
        p.inward.extend(&bytes[..n]);
        Put::Taken(n)
    }

    fn get(&mut self, into: &mut [u8]) -> Got {
        let mut p = self.0.borrow_mut();
        let n = into.len().min(p.outward.len());
        take(&mut p.outward, &mut into[..n]);
        match n {
            0 if p.unread => Got::Broken,
            0 if p.done || p.closed => Got::End,
            0 => Got::Nothing,
            n => Got::Bytes(n),
        }
    }

    fn waiting(&mut self) -> usize {
        self.0.borrow().outward.len()
    }

    fn broken(&mut self) -> bool {
        self.0.borrow().unread
    }

    fn shut_writing(&mut self) {
        self.0.borrow_mut().half_done = true;
    }

    fn shut(&mut self) {
        let mut p = self.0.borrow_mut();
        (p.half_done, p.half_shut) = (true, true);
    }
}

type Queue = Rc<RefCell<VecDeque<Rc<RefCell<Between>>>>>;

pub(super) struct TestDoor {
    queue: Queue,
    size: usize,
}

impl Door for TestDoor {
    type Half = TestHalf;

    fn admit(&mut self) -> Option<TestHalf> {
        let between = Rc::new(RefCell::new(Between {
            size: self.size,
            ..Between::default()
        }));
        self.queue.borrow_mut().push_back(Rc::clone(&between));
        Some(TestHalf(between))
    }
}

/// A machine's way out: what it sends is collected, and the link asked when it has left.
pub(super) struct Port {
    ip: Ipv4Addr,
    out: Vec<(Timestamp, Segment)>,
    /// The line is busy until then, and takes so long a byte.
    free: Timestamp,
    byte: Duration,
    /// The time since this machine's boot, of which `boot` is the beginning.
    now: Timestamp,
    boot: Timestamp,
    draws: Draws,
    /// The longest segment, or a draw up to it.
    train: usize,
    drawn: bool,
}

impl Line for Port {
    fn send(&mut self, segment: Segment) -> Timestamp {
        let len = if let What::Data { bytes, .. } = &segment.what { bytes.len() } else { 0 };
        self.free = self.free.max(self.now) + self.byte * u32::try_from(len + 90).expect("a short segment");
        self.out.push((self.free, segment));
        self.free
    }

    fn train(&mut self, _: Ipv4Addr, _: Ipv4Addr) -> usize {
        if self.drawn {
            1 + usize::try_from(self.draws.below(self.train as u64)).expect("a length")
        } else {
            self.train
        }
    }

    fn number(&mut self) -> u64 {
        self.draws.below(u64::MAX - 1) + 1
    }

    fn is_own(&self, at: Ipv4Addr) -> bool {
        at == self.ip
    }
}

pub(super) struct Host {
    pub(super) far: Far<TestDoor>,
    pub(super) port: Port,
    pub(super) listener: Option<ListenerId>,
    queue: Queue,
    /// What the listener's queue holds, in the order of the pairs in `queue`.
    waiting: VecDeque<ConnId>,
    pub(super) told: Vec<Told>,
}

impl Host {
    /// When this machine's time began.
    pub(super) const fn port_boot(&self) -> Timestamp {
        self.port.boot
    }
}

/// A program's socket.
pub(super) struct Sock {
    pub(super) host: usize,
    pub(super) id: ConnId,
    between: Rc<RefCell<Between>>,
}

/// What becomes of a segment on its way.
pub(super) type Fate = Box<dyn FnMut(&Segment, Timestamp) -> Option<Duration>>;

pub(super) struct Lab {
    pub(super) now: Timestamp,
    pub(super) hosts: [Host; 2],
    flight: BTreeMap<(Timestamp, u64), (usize, Segment)>,
    sent: u64,
    /// The last arrival at each machine, by the addresses: what is of one flow stays in order.
    last: BTreeMap<(SocketAddrV4, SocketAddrV4), Timestamp>,
    pub(super) in_order: bool,
    /// The delay of a segment, or `None` if it is lost.
    pub(super) fate: Fate,
    /// How much a pair holds each way.
    pub(super) size: usize,
    /// Everything that was sent, when a test wants to read it.
    pub(super) seen: Vec<(Timestamp, Segment)>,
}

pub(super) const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

pub(super) fn at(t: Duration) -> Timestamp {
    Timestamp::ZERO + t
}

impl Lab {
    pub(super) fn new(seed: u64, fate: Fate) -> Self {
        let host = |n: u8| Host {
            far: Far::default(),
            port: Port {
                ip: Ipv4Addr::new(10, 0, 0, n),
                out: vec![],
                free: Timestamp::ZERO,
                byte: Duration::ZERO,
                now: Timestamp::ZERO,
                boot: Timestamp::ZERO,
                draws: Draws(seed ^ (u64::from(n) << 40)),
                train: TRAIN,
                drawn: false,
            },
            listener: None,
            queue: Queue::default(),
            waiting: VecDeque::new(),
            told: vec![],
        };
        Self {
            now: Timestamp::ZERO,
            hosts: [host(1), host(2)],
            flight: BTreeMap::new(),
            sent: 0,
            last: BTreeMap::new(),
            in_order: true,
            fate,
            size: 8192,
            seen: vec![],
        }
    }

    /// Two machines a millisecond apart, that lose nothing.
    pub(super) fn calm() -> Self {
        Self::new(1, Box::new(|_, _| Some(ms(1))))
    }

    /// Segments of drawn lengths, at most `most`.
    pub(super) fn draw_trains(&mut self, most: usize) {
        for h in &mut self.hosts {
            (h.port.train, h.port.drawn) = (most, true);
        }
    }

    pub(super) fn slow_line(&mut self, host: usize, byte: Duration) {
        self.hosts[host].port.byte = byte;
    }

    /// Does `f` on a machine, and puts what it sends on its way.
    pub(super) fn on<R>(&mut self, host: usize, f: impl FnOnce(&mut Far<TestDoor>, Timestamp, &mut Port) -> R) -> R {
        let h = &mut self.hosts[host];
        h.port.now = at(self.now.saturating_since(h.port.boot));
        let answer = f(&mut h.far, h.port.now, &mut h.port);
        let told = h.far.told();
        h.waiting.extend(told.iter().filter_map(|t| if let Told::Admitted(_, id) = t { Some(*id) } else { None }));
        h.told.extend(told);
        let boot = h.port.boot.saturating_since(Timestamp::ZERO);
        for (leaves, segment) in h.port.out.split_off(0) {
            self.seen.push((self.now, segment.clone()));
            let Some(delay) = (self.fate)(&segment, self.now) else { continue };
            let mut arrives = leaves + boot + delay;
            let last = self.last.entry((segment.from, segment.to)).or_default();
            if self.in_order {
                arrives = arrives.max(*last);
            }
            *last = arrives.max(*last);
            self.sent += 1;
            self.flight.insert((arrives, self.sent), (1 - host, segment));
        }
        answer
    }

    pub(super) fn addr(host: usize, port: u16) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, if host == A { 1 } else { 2 }), port)
    }

    pub(super) fn listen(&mut self, host: usize, backlog: usize, options: Options) {
        let door = TestDoor {
            queue: Rc::clone(&self.hosts[host].queue),
            size: self.size,
        };
        let id = self.on(host, |far, _, _| far.listen(Self::addr(host, PORT), backlog, options, door));
        self.hosts[host].listener = Some(id);
    }

    pub(super) fn close_listener(&mut self, host: usize) {
        if let Some(id) = self.hosts[host].listener.take() {
            self.hosts[host].queue = Queue::default();
            self.hosts[host].waiting.clear();
            self.on(host, |far, _, port| far.close_listener(id, port));
        }
    }

    /// Dials the other machine's [`PORT`] from `port`.
    pub(super) fn dial(&mut self, host: usize, port: u16, options: Options) -> Result<Sock, CallError> {
        let pair = Pair {
            own: Self::addr(host, port),
            far: Self::addr(1 - host, PORT),
        };
        let between = Rc::new(RefCell::new(Between {
            size: self.size,
            ..Between::default()
        }));
        let half = TestHalf(Rc::clone(&between));
        let id = self.on(host, |far, now, line| far.dial(pair, half, options, now, line))?;
        Ok(Sock { host, id, between })
    }

    pub(super) fn accept(&mut self, host: usize) -> Option<Sock> {
        let h = &mut self.hosts[host];
        let id = h.waiting.pop_front()?;
        let between = h.queue.borrow_mut().pop_front().expect("a pair for each that waits");
        h.far.accepted(id);
        Some(Sock { host, id, between })
    }

    pub(super) fn send(&mut self, s: &Sock, bytes: &[u8]) -> Result<usize, CallError> {
        self.on(s.host, |far, _, _| far.may_send(s.id))?;
        let n = {
            let mut p = s.between.borrow_mut();
            assert!(!p.half_shut && !p.done, "a send the model allowed finds the pair shut");
            let n = bytes.len().min(p.size - p.outward.len());
            p.outward.extend(&bytes[..n]);
            n
        };
        self.look(s);
        if n == 0 && !bytes.is_empty() { Err(CallError::WouldWait) } else { Ok(n) }
    }

    pub(super) fn look(&mut self, s: &Sock) {
        self.on(s.host, |far, now, line| far.look(s.id, now, line));
    }

    /// The next bytes; none, at the end.
    pub(super) fn recv(&mut self, s: &Sock, most: usize) -> Result<Vec<u8>, CallError> {
        let (bytes, end) = {
            let mut p = s.between.borrow_mut();
            let n = most.min(p.inward.len());
            let mut bytes = vec![0; n];
            take(&mut p.inward, &mut bytes);
            (bytes, p.half_done)
        };
        if !bytes.is_empty() {
            self.look(s);
            return Ok(bytes);
        }
        let answer = self.on(s.host, |far, _, _| far.no_bytes(s.id));
        assert!(!(end && answer == Err(CallError::WouldWait)), "the pair is at its end and the model says to wait");
        assert!(end || answer != Ok(()), "the model says the end and the pair does not");
        answer.map(|()| bytes)
    }

    pub(super) fn shut(&mut self, s: &Sock, how: Shutdown) -> Result<(), CallError> {
        if how != Shutdown::Read && self.hosts[s.host].far.state(s.id) != Some(2) {
            s.between.borrow_mut().done = true;
        }
        self.on(s.host, |far, now, line| far.shut(s.id, how, now, line))
    }

    pub(super) fn close(&mut self, s: &Sock) {
        {
            let mut p = s.between.borrow_mut();
            (p.closed, p.unread) = (true, !p.inward.is_empty());
        }
        self.on(s.host, |far, now, line| far.close(s.id, now, line));
    }

    pub(super) fn error(&mut self, s: &Sock) -> Option<CallError> {
        self.hosts[s.host].far.error(s.id)
    }

    /// The machine loses its power and is back: nobody says goodbye, and its time starts anew.
    pub(super) fn reboot(&mut self, host: usize) {
        let h = &mut self.hosts[host];
        h.far = Far::default();
        (h.listener, h.queue, h.waiting) = (None, Queue::default(), VecDeque::new());
        (h.port.boot, h.port.free) = (self.now, Timestamp::ZERO);
    }

    /// When something next happens.
    pub(super) fn next(&self) -> Option<Timestamp> {
        let timers = self.hosts.iter().filter_map(|h| Some(h.far.deadline()? + h.port.boot.saturating_since(Timestamp::ZERO)));
        timers.chain(self.flight.keys().map(|k| k.0).next()).min().map(|t| t.max(self.now))
    }

    /// Lets the next thing happen, if it does by `until`.
    pub(super) fn step(&mut self, until: Timestamp) -> bool {
        let Some(next) = self.next().filter(|t| *t <= until) else { return false };
        self.now = next;
        if let Some(entry) = self.flight.first_entry()
            && entry.key().0 <= next
        {
            let (host, segment) = entry.remove();
            self.on(host, |far, now, line| far.take(&segment, now, line));
        } else {
            for host in [A, B] {
                self.on(host, |far, now, line| far.tick(now, line));
            }
        }
        true
    }

    /// Lets everything happen for `time`.
    pub(super) fn run(&mut self, time: Duration) {
        let until = self.now + time;
        let mut steps = 0;
        while self.step(until) {
            steps += 1;
            assert!(steps < 1_000_000, "time stands still at {}", self.now);
        }
        self.now = until;
    }

    /// Two programs that have just met, the dialler on [`A`].
    pub(super) fn met(&mut self, options: Options) -> (Sock, Sock) {
        if self.hosts[B].listener.is_none() {
            self.listen(B, 8, Options::default());
        }
        let a = self.dial(A, 40000, options).expect("a dial");
        self.run(ms(20));
        let b = self.accept(B).expect("a caller");
        (a, b)
    }

    /// When `host` sent what `which` picks, and how often.
    pub(super) fn times(&self, host: usize, which: impl Fn(&What) -> bool) -> Vec<Duration> {
        let from = *Self::addr(host, 0).ip();
        self.seen
            .iter()
            .filter(|(_, s)| *s.from.ip() == from && which(&s.what))
            .map(|(t, _)| t.saturating_since(Timestamp::ZERO))
            .collect()
    }

    /// Everything the socket can read for now, and what stopped it: the end, or an error.
    pub(super) fn drain(&mut self, s: &Sock) -> (Vec<u8>, Result<(), CallError>) {
        let mut all = vec![];
        loop {
            match self.recv(s, 1 << 20) {
                Ok(bytes) if bytes.is_empty() => return (all, Ok(())),
                Ok(bytes) => all.extend(bytes),
                Err(e) => return (all, Err(e)),
            }
        }
    }

    pub(super) fn state(&self, s: &Sock) -> Option<u8> {
        self.hosts[s.host].far.state(s.id)
    }

    pub(super) fn revents(&self, s: &Sock) -> i16 {
        let p = s.between.borrow();
        let mut shown = 0;
        if !p.inward.is_empty() || p.half_done {
            shown |= libc::POLLIN;
        }
        if p.outward.len() < p.size {
            shown |= libc::POLLOUT;
        }
        if p.half_done {
            shown |= libc::POLLRDHUP;
        }
        if p.half_shut || (p.half_done && p.done) {
            shown |= libc::POLLHUP;
        }
        self.hosts[s.host].far.revents(s.id, libc::POLLIN | libc::POLLOUT | libc::POLLRDHUP, shown)
    }
}
