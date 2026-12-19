//! What every case is given: [`Bench`], the rig opened, and [`Running`], its port started.

use core::{
    cell::{Cell, RefCell},
    ffi::c_int,
    fmt,
    ops::Range,
    ptr,
    time::Duration,
};

use cleantest_conformance::{Armed, Stop};
use devlib_dpdk::{Eal, Mempool, MempoolSpec, abi};
use worldports::{Timestamp, prelude::*};

use super::{
    far::{Far, packet},
    frame::{self, EVERYBODY},
    tables::Library,
};
use crate::model::{Model, Refilled};

/// No step takes longer than this.
pub(crate) const PATIENCE: Duration = Duration::from_secs(10);
/// How long nothing must happen for a case to say that nothing does.
pub(crate) const QUIET: Duration = Duration::from_millis(50);
/// How many descriptors a queue is given, unless a case asks for others.
pub(crate) const RING: u16 = 256;

/// Stops the case as failed where `holds` is false.
pub(crate) fn require(holds: bool, why: impl FnOnce() -> String) -> Result<(), Stop> {
    if holds { Ok(()) } else { Err(Stop::Failed(why())) }
}

/// Stops the case where `got` is not what is `wanted` of `what`.
pub(crate) fn same<T: PartialEq + fmt::Debug>(what: &str, got: T, wanted: T) -> Result<(), Stop> {
    require(got == wanted, || format!("{what}: {got:?}, not {wanted:?}"))
}

/// Stops the case where a call it needs is refused.
pub(crate) fn code(what: &str, code: c_int) -> Result<(), Stop> {
    require(code == 0, || format!("{what} answered {code}"))
}

/// [`Bench::poll`], for what has no bench yet.
pub(crate) fn poll_by<W: World, T>(w: &W, within: Duration, mut poll: impl FnMut() -> Option<T>) -> Option<T> {
    const REST: Duration = Duration::from_micros(20);
    let clock = w.clock();
    let until = clock.now() + within;
    loop {
        // The clock is read first: what came before the deadline is seen.
        let now = clock.now();
        if let Some(found) = poll() {
            return Some(found);
        }
        if now >= until {
            return None;
        }
        clock.sleep_by(now + REST);
    }
}

/// The rig, opened.
pub(crate) struct Bench<'r, A: Armed> {
    pub(crate) armed: &'r A,
    pub(crate) dpdk: Library<A::World>,
    /// The port under test, by its number.
    pub(crate) port: u16,
    pub(crate) model: &'static Model,
    pub(crate) address: [u8; 6],
    pub(crate) far: RefCell<Far<'r, A::World>>,
    /// The pool the cases use where they need none of their own.
    pub(crate) pool: Mempool<A::World>,
    pub(crate) eal: Eal<A::World>,
    /// The number the next frame gets.
    pub(crate) next: Cell<u32>,
}

/// How a case wants the port.
#[derive(Clone, Copy)]
pub(crate) struct Shape {
    pub(crate) rx_queues: u16,
    pub(crate) descriptors: u16,
    pub(crate) pool: *mut abi::rte_mempool,
    /// Of the port, for every queue.
    pub(crate) offloads: u64,
    pub(crate) tx_offloads: u64,
    pub(crate) rx_conf: Option<abi::rte_eth_rxconf>,
}

impl<'r, A: Armed> Bench<'r, A> {
    pub(crate) fn world(&self) -> &A::World {
        self.armed.world()
    }
    pub(crate) fn now(&self) -> Timestamp {
        self.world().clock().now()
    }
    pub(crate) fn rest(&self, time: Duration) {
        self.world().clock().sleep_by(self.now() + time);
    }

    /// Polls until it answers, up to `within`, with a rest between two looks: a world that records
    /// its calls is told hundreds and not millions of a wait.
    pub(crate) fn poll<T>(&self, within: Duration, poll: impl FnMut() -> Option<T>) -> Option<T> {
        poll_by(self.world(), within, poll)
    }

    /// One queue each way, its packets from the suite's pool.
    pub(crate) fn plain(&self) -> Shape {
        Shape {
            rx_queues: 1,
            descriptors: RING,
            pool: self.pool.as_ptr(),
            offloads: 0,
            tx_offloads: 0,
            rx_conf: None,
        }
    }

    pub(crate) fn new_pool(&self, spec: MempoolSpec<'_>) -> Result<Mempool<A::World>, Stop> {
        Mempool::new(&self.dpdk, &self.eal, spec).map_err(|e| Stop::Failed(format!("a pool: {}", e.error())))
    }

    /// Configures the port and sets its queues up: the first refusal, as `(call, code)`.
    pub(crate) fn set_up(&self, shape: &Shape) -> Result<(), (&'static str, c_int)> {
        let answer = |what, code| if code == 0 { Ok(()) } else { Err((what, code)) };
        let mut conf = abi::rte_eth_conf::default();
        (conf.rxmode.offloads, conf.txmode.offloads) = (shape.offloads, shape.tx_offloads);
        // SAFETY: the port is the suite's alone and is stopped; `conf` outlives the call.
        answer("configure", unsafe { self.dpdk.rte_eth_dev_configure(self.port, shape.rx_queues, 1, &raw const conf) })?;
        let rx_conf = shape.rx_conf.as_ref().map_or(ptr::null(), ptr::from_ref);
        for queue in 0..shape.rx_queues {
            // SAFETY: the port is configured; the case keeps the pools until the port is stopped.
            let code = unsafe { self.dpdk.rte_eth_rx_queue_setup(self.port, queue, shape.descriptors, 0, rx_conf, shape.pool) };
            answer("rx_queue_setup", code)?;
        }
        // SAFETY: the port is configured.
        answer("tx_queue_setup", unsafe { self.dpdk.rte_eth_tx_queue_setup(self.port, 0, RING, 0, ptr::null()) })
    }

    pub(crate) fn start_code(&self) -> c_int {
        // SAFETY: the port is the suite's alone.
        unsafe { self.dpdk.rte_eth_dev_start(self.port) }
    }
    pub(crate) fn stop_code(&self) -> c_int {
        // SAFETY: no burst runs on the port: the suite has one thread.
        unsafe { self.dpdk.rte_eth_dev_stop(self.port) }
    }

    /// The port started as `shape` says, its link up and a frame through it.
    pub(crate) fn start(&self, shape: &Shape) -> Result<Running<'_, 'r, A>, Stop> {
        self.set_up(shape).map_err(|(what, code)| Stop::Failed(format!("{what} answered {code}")))?;
        code("start", self.start_code())?;
        let running = Running {
            bench: self,
            descriptors: shape.descriptors.into(),
            refilled: Cell::default(),
        };
        running.settle()?;
        Ok(running)
    }

    fn is_up(&self) -> Result<bool, Stop> {
        let mut link = abi::rte_eth_link { val64: 0 };
        // SAFETY: the port exists, and `link` is valid for the write.
        code("link", unsafe { self.dpdk.rte_eth_link_get_nowait(self.port, &raw mut link) })?;
        Ok(link.link_status())
    }

    /// Waits until the port may send: its link is up, and stays so.
    pub(crate) fn link_settles(&self) -> Result<(), Stop> {
        self.stays("a started port has no link", || self.is_up())
    }

    /// Waits until `holds` has held for as long as a port that just started may work before it
    /// loses its link: `QUIET`, or twice the longest that was seen of this driver's.
    fn stays(&self, why: &str, holds: impl Fn() -> Result<bool, Stop>) -> Result<(), Stop> {
        let long = self.model.waking.map_or(QUIET, |w| 2 * w.up.most());
        let until = self.now() + PATIENCE;
        let mut since = None;
        while self.now() < until {
            let now = self.now();
            since = if holds()? { since.or(Some(now)) } else { None };
            if since.is_some_and(|since| now >= since + long) {
                return Ok(());
            }
            self.rest(QUIET);
        }
        Err(Stop::Failed(why.into()))
    }

    /// The port started again after a stop, its queues as they were.
    pub(crate) fn start_again(&self) -> Result<Running<'_, 'r, A>, Stop> {
        code("start", self.start_code())?;
        let running = Running {
            bench: self,
            descriptors: RING.into(),
            refilled: Cell::default(),
        };
        running.settle()?;
        Ok(running)
    }

    /// `n` numbers no frame had yet.
    pub(crate) fn numbers(&self, n: u32) -> Range<u32> {
        let from = self.next.get();
        self.next.set(from + n);
        from..from + n
    }

    /// Sends `n` frames of `len` bytes from the far end to `to`, and answers their numbers.
    pub(crate) fn far_sends(&self, to: [u8; 6], n: u32, len: usize) -> Result<Vec<u32>, Stop> {
        let numbers: Vec<u32> = self.numbers(n).collect();
        let mut far = self.far.borrow_mut();
        for number in &numbers {
            far.send(&frame::frame(to, *number, len))?;
        }
        Ok(numbers)
    }

    /// The suite's frames that come to the far end, `(number, length)`: up to `n` of them, from
    /// `first` on, each waited for up to `within`. `sent` is how long each was as it was sent.
    pub(crate) fn far_gets(&self, first: u32, n: usize, sent: usize, within: Duration) -> Result<Vec<(u32, usize)>, Stop> {
        let mut far = self.far.borrow_mut();
        let mut got = Vec::new();
        while got.len() < n {
            let Some(frame) = far.next(within) else { break };
            let Some(number) = frame::number(&frame).filter(|n| *n >= first) else { continue };
            if let Some(at) = frame::first_wrong(&frame, sent) {
                return Err(Stop::Failed(format!("frame {number} of {} bytes: byte {at} is wrong", frame.len())));
            }
            got.push((number, frame.len()));
        }
        Ok(got)
    }

    pub(crate) fn stats(&self) -> Result<abi::rte_eth_stats, Stop> {
        let mut stats = abi::rte_eth_stats::default();
        // SAFETY: the port exists, and `stats` is valid for the write.
        code("stats", unsafe { self.dpdk.rte_eth_stats_get(self.port, &raw mut stats) })?;
        Ok(stats)
    }

    pub(crate) fn info(&self) -> Result<abi::rte_eth_dev_info, Stop> {
        let mut info = abi::rte_eth_dev_info::default();
        // SAFETY: the port exists, and `info` is valid for the write.
        code("info", unsafe { self.dpdk.rte_eth_dev_info_get(self.port, &raw mut info) })?;
        Ok(info)
    }

    /// A packet of the suite's pool with frame `number`, of `len` bytes, to everybody.
    pub(crate) fn packet(&self, number: u32, len: usize) -> Result<*mut abi::rte_mbuf, Stop> {
        packet(&self.dpdk, self.pool.as_ptr(), &frame::frame(EVERYBODY, number, len))
    }

    /// Gives packets back.
    pub(crate) fn free(&self, packets: &mut [*mut abi::rte_mbuf]) {
        let n = u32::try_from(packets.len()).unwrap_or(0);
        // SAFETY: the packets are the suite's, and not used again.
        unsafe { self.dpdk.rte_pktmbuf_free_bulk(packets.as_mut_ptr(), n) };
    }
}

/// One buffer of a frame that was received.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Piece {
    pub(crate) pool: *mut abi::rte_mempool,
    pub(crate) offset: u16,
    pub(crate) len: u16,
    /// The address of its data.
    pub(crate) at: usize,
}

/// A frame that was received.
#[derive(Clone, Debug)]
pub(crate) struct Got {
    pub(crate) number: u32,
    pub(crate) pieces: Vec<Piece>,
}

impl Got {
    pub(crate) fn len(&self) -> usize {
        self.pieces.iter().map(|p| usize::from(p.len)).sum()
    }
}

/// The port, started. It is stopped as this goes.
pub(crate) struct Running<'b, 'r, A: Armed> {
    pub(crate) bench: &'b Bench<'r, A>,
    descriptors: usize,
    /// Where queue 0's driver is with its buffers, by the driver's rule.
    refilled: Cell<Refilled>,
}

impl<A: Armed> Drop for Running<'_, '_, A> {
    fn drop(&mut self) {
        let _ = self.bench.stop_code();
    }
}

impl<A: Armed> Running<'_, '_, A> {
    /// Waits until frames come through and go on coming: a port that just started may pass one
    /// and then lose its link for seconds.
    fn settle(&self) -> Result<(), Stop> {
        let b = self.bench;
        b.stays("no frame comes through a started port", || Ok(b.is_up()? && self.passes_one()?))?;
        // What an earlier start left on the way.
        while b.far.borrow_mut().next(Duration::from_millis(1)).is_some() {}
        Ok(())
    }

    /// Whether a frame the far end sends now comes.
    fn passes_one(&self) -> Result<bool, Stop> {
        let sent = self.bench.far_sends(self.bench.address, 1, 60)?;
        Ok(self.gets(1, Duration::from_millis(1))?.iter().any(|g| sent.contains(&g.number)))
    }

    /// The driver looks at queue 0's descriptors, and refills them by its rule.
    fn looks(&self) {
        let mut at = self.refilled.get();
        at.add(self.bench.model.refill.wants(at, self.descriptors), self.descriptors);
        self.refilled.set(at);
    }
    /// How many packets queue 0 holds, by the driver's rule, where a frame takes one buffer.
    pub(crate) fn held(&self) -> usize {
        self.descriptors - self.refilled.get().used
    }

    /// One burst of up to `N` packets, which are the caller's.
    pub(crate) fn burst<const N: usize>(&self, queue: u16) -> ([*mut abi::rte_mbuf; N], usize) {
        if queue == 0 {
            self.looks();
        }
        let mut packets = [ptr::null_mut(); N];
        // SAFETY: the port is started, the queue was set up, and the suite alone uses it.
        let n = unsafe { self.bench.dpdk.rx_burst(self.bench.port, queue, &mut packets) };
        if queue == 0 {
            let mut at = self.refilled.get();
            at.used += usize::from(n);
            self.refilled.set(at);
            if self.bench.model.refill.looks_again(n.into(), N) {
                self.looks();
            }
        }
        (packets, n.into())
    }

    /// The suite's frames that come to queue 0: up to `n`, each waited for up to `within`.
    pub(crate) fn gets(&self, n: usize, within: Duration) -> Result<Vec<Got>, Stop> {
        self.gets_on(0, n, within)
    }

    /// The suite's frames that come to `queue`, each looked at and given back.
    pub(crate) fn gets_on(&self, queue: u16, n: usize, within: Duration) -> Result<Vec<Got>, Stop> {
        let b = self.bench;
        let mut got = Vec::new();
        while got.len() < n {
            let came = b.poll(within, || {
                let (packets, n) = self.burst::<32>(queue);
                (n > 0).then_some((packets, n))
            });
            let Some((mut packets, came)) = came else { break };
            let read: Result<Vec<Option<Got>>, Stop> = packets[..came].iter().map(|m| read(b, *m)).collect();
            b.free(&mut packets[..came]);
            got.extend(read?.into_iter().flatten());
        }
        Ok(got)
    }

    /// Hands packets to the port: how many it took. The caller keeps the rest.
    pub(crate) fn hand_over(&self, packets: &mut [*mut abi::rte_mbuf]) -> usize {
        // SAFETY: the port is started with one transmit queue, and the packets are the caller's.
        usize::from(unsafe { self.bench.dpdk.tx_burst(self.bench.port, 0, packets) })
    }

    /// Sends `n` frames of `len` bytes in one burst: the numbers of those the port took. The
    /// rest go back to the pool.
    pub(crate) fn sends(&self, n: u32, len: usize) -> Result<Vec<u32>, Stop> {
        let numbers: Vec<u32> = self.bench.numbers(n).collect();
        let packets: Result<Vec<_>, Stop> = numbers.iter().map(|n| self.bench.packet(*n, len)).collect();
        let mut packets = packets?;
        let taken = self.hand_over(&mut packets);
        self.bench.free(&mut packets[taken..]);
        Ok(numbers[..taken].to_vec())
    }

    /// Stops the port, and checks that the suite's pool has every packet back.
    pub(crate) fn stop(self) -> Result<(), Stop> {
        let b = self.bench;
        drop(self);
        same("packets out of the pool after the stop", b.pool.in_use(), 0)
    }
}

/// Reads a received packet, every header field a receive fills in checked: `None` for a frame
/// that is not the suite's.
fn read<A: Armed>(b: &Bench<'_, A>, packet: *mut abi::rte_mbuf) -> Result<Option<Got>, Stop> {
    // SAFETY: the port handed the packet over, and the suite gives it back only later.
    let head = unsafe { &*packet };
    let (mut pieces, mut bytes) = (Vec::new(), Vec::new());
    let mut next = packet;
    while !next.is_null() {
        // SAFETY: a buffer of the packet's chain.
        let m = unsafe { &*next };
        pieces.push(Piece {
            pool: m.pool,
            offset: m.data_off,
            len: m.data_len,
            // SAFETY: the buffer is the packet's own.
            at: unsafe { m.data_ptr() }.addr(),
        });
        // SAFETY: the port wrote the data before it handed the packet over.
        bytes.extend_from_slice(unsafe { m.data() });
        require((m.refcnt, m.port) == (1, b.port), || format!("a buffer with {} uses, of port {}", m.refcnt, m.port))?;
        next = m.next;
    }
    let Some(number) = frame::number(&bytes) else { return Ok(None) };
    let said = (usize::from(head.nb_segs), head.pkt_len as usize, head.packet_type);
    same("a packet's buffers, length and kind", said, (pieces.len(), bytes.len(), 1))?;
    same("a packet's flags", head.ol_flags & !abi::RTE_MBUF_F_EXTERNAL, 0)?;
    if let Some(at) = frame::first_wrong(&bytes, bytes.len()) {
        return Err(Stop::Failed(format!("frame {number} of {} bytes: byte {at} is wrong", bytes.len())));
    }
    Ok(Some(Got { number, pieces }))
}
