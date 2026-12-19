//! Two connected pairs ([`Link`]): the near one's queues driven by the case itself, the far one
//! verbs' own.

use core::ptr::{self, NonNull};
use core::time::Duration;
use std::os::fd::{AsFd as _, AsRawFd as _};

use cleantest_conformance::{Armed, Stop};
use devlib_ibverbs::abi::{self, ibv_access_flags as Access, ibv_wc_status};
use devlib_ibverbs::{CompChannel, ConnectSpec, Cq as VerbsCq, CqSpec, Mr, MrSpec, Qp, QpSpec, Range};
use devlib_mlx5dv::abi::{mlx5_cqe_opcode, mlx5_cqe_syndrome};
use devlib_mlx5dv::{self as mlx5dv, Cq, Local, MsgLen, PostError, Remote, Sq, Wqe};
use worldports::{Clock as _, Interest, LibraryFd, Os as _, PollEntry, World};

use crate::conformance::suite::{Bench, Side};

/// No step takes longer than this.
pub(crate) const PATIENCE: Duration = Duration::from_secs(5);
/// How long nothing must happen for a case to say that nothing does.
pub(crate) const QUIET: Duration = Duration::from_millis(20);
/// How many sends and receives a pair is made for, and how many bytes a request may copy.
pub(crate) const DEPTH: u32 = 64;
pub(crate) const INLINE: u32 = 220;
/// How much memory each side registers.
const BYTES: usize = 8192;

/// Stops the case as failed where `holds` is false.
pub(crate) fn require(holds: bool, why: impl FnOnce() -> String) -> Result<(), Stop> {
    if holds { Ok(()) } else { Err(Stop::Failed(why())) }
}

/// Registered memory, read and written by copies only, since the card writes it.
pub(crate) struct Memory<W: World> {
    /// Deregistered, by its drop, before the memory is freed.
    pub(crate) mr: Mr<W>,
    at: NonNull<u8>,
    _bytes: Box<[u64]>,
}

impl<W: World> Memory<W> {
    fn register<A: Armed<World = W>>(bench: &Bench<'_, A>, side: &Side<W>) -> Result<Self, Stop> {
        let mut bytes = vec![0_u64; BYTES / 8].into_boxed_slice();
        let at = NonNull::from(&mut *bytes).cast::<u8>();
        let spec = MrSpec {
            pd: &side.pd,
            range: Range::Host { addr: at, len: BYTES },
            access: Access::LOCAL_WRITE | Access::REMOTE_WRITE | Access::REMOTE_READ | Access::REMOTE_ATOMIC,
            iova: None,
        };
        // SAFETY: the memory is this value's, freed only after the registration: fields drop in
        // order, and a box's bytes do not move with it.
        let mr = unsafe { Mr::register(&bench.verbs, spec) }.map_err(|e| Stop::Failed(format!("the memory registers: {}", e.error())))?;
        Ok(Self { mr, at, _bytes: bytes })
    }

    /// Writes `bytes` at `to`.
    pub(crate) fn write(&self, to: usize, bytes: &[u8]) {
        assert!(to + bytes.len() <= BYTES, "inside the memory");
        let to = self.at.as_ptr().wrapping_add(to);
        // SAFETY: inside this value's memory, and no request that writes it is out.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len()) };
    }

    /// The `len` bytes at `from`.
    pub(crate) fn read(&self, from: usize, len: usize) -> Vec<u8> {
        assert!(from + len <= BYTES, "inside the memory");
        let from = self.at.as_ptr().wrapping_add(from);
        // SAFETY: (each) inside this value's memory; volatile, for the card wrote it.
        (0..len).map(|i| unsafe { from.wrapping_add(i).read_volatile() }).collect()
    }

    /// The bytes at `from`, as the other side's requests name them.
    pub(crate) fn remote(&self, from: usize) -> Remote {
        Remote {
            iova: self.mr.iova() + from as u64,
            rkey: self.mr.rkey(),
        }
    }
}

/// What a completion said.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Done {
    pub(crate) opcode: mlx5_cqe_opcode,
    pub(crate) why: Option<mlx5_cqe_syndrome>,
    pub(crate) block: u16,
    pub(crate) byte_len: u32,
    pub(crate) carried: Option<Vec<u8>>,
}

/// How a case wants its near pair.
#[derive(Clone, Copy)]
pub(crate) struct LinkSpec {
    pub(crate) sq_sig_all: bool,
    /// How many completions its sends' queue is asked to hold.
    pub(crate) cqe: u32,
    /// Short requests are copied into the card's register.
    pub(crate) push: bool,
}

impl Default for LinkSpec {
    fn default() -> Self {
        Self {
            sq_sig_all: false,
            cqe: 1023,
            push: false,
        }
    }
}

/// One side's pair through verbs, with its memory.
pub(crate) struct Far<W: World> {
    pub(crate) qp: Qp<W>,
    pub(crate) sends: VerbsCq<W>,
    pub(crate) receives: VerbsCq<W>,
    pub(crate) memory: Memory<W>,
}

/// Two pairs connected to each other. The near one sends through its own hands.
pub(crate) struct Link<'s, W: World> {
    pub(crate) sq: Sq<W>,
    pub(crate) cq: Cq<W>,
    pub(crate) receives: VerbsCq<W>,
    pub(crate) channel: CompChannel<W>,
    pub(crate) memory: Memory<W>,
    pub(crate) far: Far<W>,
    pub(crate) a: &'s Side<W>,
    pub(crate) b: &'s Side<W>,
}

impl<A: Armed> Bench<'_, A> {
    /// A completion queue on `side`.
    pub(crate) fn queue(&self, side: &Side<A::World>, cqe: u32, channel: Option<&CompChannel<A::World>>) -> Result<VerbsCq<A::World>, Stop> {
        let spec = CqSpec {
            device: side.pd.device(),
            cqe,
            channel,
            comp_vector: 0,
            cq_context: ptr::null_mut(),
        };
        VerbsCq::new(&self.verbs, spec).map_err(|e| Stop::Failed(format!("no completion queue: {}", e.error())))
    }

    /// A pair on `side`, not connected.
    pub(crate) fn pair(&self, side: &Side<A::World>, sends: &VerbsCq<A::World>, receives: &VerbsCq<A::World>, sq_sig_all: bool) -> Result<Qp<A::World>, Stop> {
        let spec = QpSpec {
            pd: &side.pd,
            send_cq: sends,
            recv_cq: receives,
            srq: None,
            cap: abi::ibv_qp_cap {
                max_send_wr: DEPTH,
                max_recv_wr: DEPTH,
                max_send_sge: 1,
                max_recv_sge: 1,
                max_inline_data: INLINE,
            },
            qp_type: abi::ibv_qp_type::RC,
            sq_sig_all,
            qp_context: ptr::null_mut(),
        };
        Qp::new(&self.verbs, spec).map_err(|e| Stop::Failed(format!("no queue pair: {}", e.error())))
    }

    fn connect(&self, side: &Side<A::World>, qp: &Qp<A::World>, peer: &Side<A::World>, to: &Qp<A::World>) -> Result<(), Stop> {
        let spec = ConnectSpec {
            gid_index: side.gid.0,
            peer_qp_num: to.qp_num(),
            peer_gid: peer.gid.1,
            access: Access::REMOTE_WRITE | Access::REMOTE_READ | Access::REMOTE_ATOMIC,
            ..ConnectSpec::default()
        };
        qp.connect(&self.verbs, &spec).map_err(|e| Stop::Environment(format!("the pairs do not connect: {e}: {}", e.error())))
    }

    /// Two fresh pairs, connected, the near one attached.
    pub(crate) fn link(&self, spec: LinkSpec) -> Result<Link<'_, A::World>, Stop> {
        let (a, b) = (&self.a, &self.b);
        let channel = CompChannel::new(&self.verbs, a.pd.device()).map_err(|e| Stop::Failed(format!("no channel: {}", e.error())))?;
        let (sends, receives) = (self.queue(a, spec.cqe, Some(&channel))?, self.queue(a, DEPTH, None)?);
        let near = self.pair(a, &sends, &receives, spec.sq_sig_all)?;
        let (far_sends, far_receives) = (self.queue(b, DEPTH, None)?, self.queue(b, DEPTH, None)?);
        let far = self.pair(b, &far_sends, &far_receives, false)?;
        self.connect(a, &near, b, &far)?;
        self.connect(b, &far, a, &near)?;
        let (mut sq, cq) = mlx5dv::attach(&self.direct, &self.verbs, near, sends).map_err(|e| Stop::Failed(format!("the pair is not attached: {}", e.error())))?;
        if spec.push {
            // SAFETY: the context has two pairs at most, so each has a register of its own.
            let pushes = unsafe { sq.push_requests() };
            require(pushes, || "the register takes no request".into())?;
        }
        Ok(Link {
            sq,
            cq,
            receives,
            channel,
            memory: Memory::register(self, a)?,
            far: Far {
                qp: far,
                sends: far_sends,
                receives: far_receives,
                memory: Memory::register(self, b)?,
            },
            a,
            b,
        })
    }
}

/// `len` bytes of `memory` at `at`, as `sq`'s requests name them.
pub(crate) fn local<'m, W: World>(memory: &'m Memory<W>, sq: &Sq<W>, at: usize, len: usize) -> Result<Local<'m>, Stop> {
    let failed = |e: &dyn core::fmt::Display| Stop::Failed(format!("{len} bytes at {at}: {e}"));
    let len = MsgLen::try_from(len).map_err(|e| failed(&e))?;
    let region = sq.region(&memory.mr).map_err(|e| failed(&e))?;
    region.local(at as u64, len).map_err(|e| failed(&e))
}

impl<W: World> Link<'_, W> {
    fn world(&self) -> &W {
        self.a.path.world()
    }

    /// Posts a request of the near side's.
    pub(crate) fn post(&mut self, wqe: &Wqe<'_>) -> Result<(), PostError> {
        // SAFETY: the memory is the link's, deregistered after the pair is gone; a case reads it
        // only once the request completed; nothing sends on the pair through verbs.
        unsafe { self.sq.post(wqe) }
    }

    /// The near side's next completion within `within`, given back to its send queue.
    pub(crate) fn completion(&mut self, within: Duration) -> Option<Done> {
        let w = self.world().clone();
        let (sq, cq) = (&mut self.sq, &mut self.cq);
        w.spin_poll_by(w.clock().now() + within, || {
            let cqe = cq.poll()?;
            sq.retire(&cqe);
            Some(Done {
                opcode: cqe.opcode(),
                why: cqe.syndrome(),
                block: cqe.wqe_counter(),
                byte_len: cqe.byte_len(),
                carried: cqe.inline_data().map(<[u8]>::to_vec),
            })
        })
    }

    /// The next completion, which must come.
    pub(crate) fn done(&mut self, what: &str) -> Result<Done, Stop> {
        self.completion(PATIENCE).ok_or_else(|| Stop::Failed(format!("no completion of {what}")))
    }

    /// Posts, and waits for a completion that says it succeeded.
    pub(crate) fn run(&mut self, wqe: &Wqe<'_>) -> Result<Done, Stop> {
        self.post(wqe).map_err(|e| Stop::Failed(format!("{wqe:?} was not posted: {e}")))?;
        let done = self.done("a request")?;
        require((done.opcode, done.why) == (mlx5_cqe_opcode::REQ, None), || format!("{wqe:?} ended {done:?}"))?;
        Ok(done)
    }

    /// Whether the near side's channel is readable within `within`.
    pub(crate) fn told(&self, within: Duration) -> Result<bool, Stop> {
        let w = self.world();
        // SAFETY: the channel, and so its file, outlives this call.
        let fd = unsafe { LibraryFd::borrow_raw(self.channel.as_fd().as_raw_fd()) };
        let mut entries = [PollEntry::new(&fd, Interest::READABLE)];
        let ready = w.os().poll_by(&mut entries, w.clock().now() + within);
        ready.map(|r| r.is_some()).map_err(|e| Stop::Failed(format!("the channel's file is not polled: {e}")))
    }
}

/// One piece of `memory`, as verbs names it.
fn piece<W: World>(memory: &Memory<W>, at: usize, len: u32) -> abi::ibv_sge {
    abi::ibv_sge {
        addr: memory.mr.iova() + at as u64,
        length: len,
        lkey: memory.mr.lkey(),
    }
}

/// Posts a receive of `len` bytes at `at` of `memory` on `qp`, through verbs.
pub(crate) fn receive<W: World>(side: &Side<W>, qp: &Qp<W>, memory: &Memory<W>, at: usize, len: u32) -> Result<(), Stop> {
    let mut sge = piece(memory, at, len);
    let mut wr = abi::ibv_recv_wr {
        wr_id: 7,
        next: ptr::null_mut(),
        sg_list: &raw mut sge,
        num_sge: 1,
    };
    let mut bad = ptr::null_mut();
    // SAFETY: the pair is live and of the side's device, and the memory outlives it.
    let code = unsafe { side.path.post_recv(qp.as_ptr(), &raw mut wr, &raw mut bad) };
    require(code == 0, || format!("ibv_post_recv answered {code}"))
}

/// Sends `len` bytes at `at` of `memory` on `qp`, through verbs.
pub(crate) fn send<W: World>(side: &Side<W>, qp: &Qp<W>, memory: &Memory<W>, at: usize, len: u32) -> Result<(), Stop> {
    let mut sge = piece(memory, at, len);
    let mut wr = abi::ibv_send_wr {
        sg_list: &raw mut sge,
        num_sge: 1,
        opcode: abi::ibv_wr_opcode::SEND,
        send_flags: abi::ibv_send_flags::SIGNALED.bits(),
        ..Default::default()
    };
    let mut bad = ptr::null_mut();
    // SAFETY: the pair is live and of the side's device, and the memory outlives it.
    let code = unsafe { side.path.post_send(qp.as_ptr(), &raw mut wr, &raw mut bad) };
    require(code == 0, || format!("ibv_post_send answered {code}"))
}

/// The next completion of a queue verbs reads, which must come and have succeeded.
pub(crate) fn polled<W: World>(side: &Side<W>, cq: &VerbsCq<W>) -> Result<abi::ibv_wc, Stop> {
    let w = side.path.world();
    let wc = w.spin_poll_by(w.clock().now() + PATIENCE, || {
        let mut wc = abi::ibv_wc::default();
        // SAFETY: the queue is live and of the side's device, and `wc` has room for one.
        let polled = unsafe { side.path.poll_cq(cq.as_ptr(), 1, &raw mut wc) };
        (polled != 0).then_some(wc)
    });
    let wc = wc.ok_or_else(|| Stop::Failed("nothing completed on the library's own queue".into()))?;
    require(wc.status == ibv_wc_status::SUCCESS, || format!("it ended {:?}", wc.status))?;
    Ok(wc)
}

/// `n` bytes that differ from their neighbours and from another `seed`'s.
pub(crate) fn pattern(n: usize, seed: usize) -> Vec<u8> {
    (0..n).map(|i| ((i * 7 + seed * 31 + 1) % 251).to_le_bytes()[0]).collect()
}
