//! A small verbs program: one connected pair on each of the world's two cards, posted to and
//! polled through the library's own functions.

use core::{cell::UnsafeCell, iter, ptr, ptr::NonNull, time::Duration};

use cleantest_contract::SimWorld;
use devlib::Version;
use devlib_ibverbs::{
    AsyncEvent, Bound, ConnectError, ConnectSpec, Cq, CqSpec, Mr, MrSpec, Pd, Qp, QpSpec, Range,
    abi::{
        ibv_access_flags as Access, ibv_context, ibv_event_type, ibv_gid, ibv_port_attr, ibv_qp_attr, ibv_qp_attr_mask, ibv_qp_cap, ibv_qp_init_attr, ibv_qp_state, ibv_qp_type, ibv_recv_wr,
        ibv_send_flags, ibv_send_wr, ibv_send_wr_rdma, ibv_sge, ibv_wc, ibv_wc_status, ibv_wr_opcode,
    },
};
use worldports::prelude::*;

/// The entries found by name.
#[devlib::table(library = devlib_ibverbs::Ibverbs, requires("rdma:cleantest" = Version::node("IBVERBS_1.1")))]
pub struct Verbs {
    pub ibv_get_device_list: _,
    pub ibv_free_device_list: _,
    pub ibv_get_device_name: _,
    pub ibv_open_device: _,
    pub ibv_close_device: _,
    pub ibv_query_gid: _,
    pub ibv_query_port: _,
    pub ibv_alloc_pd: _,
    pub ibv_dealloc_pd: _,
    pub ibv_reg_mr: _,
    pub ibv_reg_mr_iova2: Option<_>,
    pub ibv_reg_dmabuf_mr: Option<_>,
    pub ibv_dereg_mr: _,
    pub ibv_create_cq: _,
    pub ibv_destroy_cq: _,
    pub ibv_ack_cq_events: _,
    pub ibv_create_srq: _,
    pub ibv_query_srq: _,
    pub ibv_destroy_srq: _,
    pub ibv_create_qp: _,
    pub ibv_modify_qp: _,
    pub ibv_query_qp: _,
    pub ibv_destroy_qp: _,
    pub ibv_get_async_event: _,
    pub ibv_ack_async_event: _,
}

/// An open device's own functions.
#[devlib::table(library = devlib_ibverbs::Ibverbs, per_handle(handle = *mut ibv_context))]
pub struct Ops {
    pub post_send: _,
    pub post_recv: _,
    pub post_srq_recv: _,
    pub poll_cq: _,
    pub alloc_mw: _,
    pub dealloc_mw: _,
}

/// How many requests each queue of a pair holds.
pub const DEPTH: u32 = 16;
/// How many bytes each side registers.
pub const BYTES: usize = 4096;
/// The index of the GID a simulated card sends from.
pub const GID: u8 = 1;
/// Longer than anything a card does but a retry.
pub const SOON: Duration = Duration::from_millis(5);

/// Whole lines: a card writes by the line, so where a write is cut is the same in every run.
#[repr(align(64))]
struct Memory(UnsafeCell<[u64; BYTES / 8]>);

/// One card's side: a pair, a queue for both of its ends, and registered memory.
pub struct Side<W: World = SimWorld> {
    pub qp: Qp<W>,
    pub cq: Cq<W>,
    pub mr: Mr<W>,
    pub pd: Pd<W>,
    ops: Bound<W, Ops>,
    gid: [u8; 16],
    index: u8,
    memory: NonNull<u64>,
}

/// Two sides, each connected to the other.
pub struct Program {
    pub verbs: Bound<SimWorld, &'static Verbs>,
    pub a: Side,
    pub b: Side,
}

impl Program {
    /// Binds the library, opens both cards, and connects a pair between them as `spec` says.
    pub fn new(w: &SimWorld, spec: &ConnectSpec) -> Self {
        let p = Self::apart(w);
        p.a.connect(&p.verbs, &p.b, spec).expect("the pair connects");
        p.b.connect(&p.verbs, &p.a, spec).expect("the pair connects");
        p
    }

    /// Binds the library and opens both cards, each with a pair connected to nothing.
    pub fn apart(w: &SimWorld) -> Self {
        let verbs = Verbs::resolve(w).expect("the library binds");
        let (a, b) = (Side::open(&verbs, "rdma0"), Side::open(&verbs, "rdma1"));
        Self { verbs, a, b }
    }

    /// Where `b`'s memory is for its peer, `from` bytes in.
    pub fn there(&self, from: u64) -> (u64, u32) {
        (self.b.mr.iova() + from, self.b.mr.rkey())
    }

    /// The next event of `side`'s device.
    pub fn event(&self, side: &Side) -> Option<AsyncEvent> {
        side.pd.device().next_async_event(&self.verbs).expect("the events are read")
    }

    /// Whether `kind` is among the events that wait on `side`'s device.
    pub fn is_told(&self, side: &Side, kind: ibv_event_type) -> bool {
        iter::from_fn(|| self.event(side)).any(|e| e.kind == kind)
    }

    /// What `side`'s port says of itself.
    pub fn port(&self, side: &Side) -> ibv_port_attr {
        let mut port = ibv_port_attr::default();
        // SAFETY: the context is open and `port` is valid for the write.
        let code = unsafe { self.verbs.ibv_query_port(side.pd.device().context().as_ptr(), 1, (&raw mut port).cast()) };
        assert_eq!(code, 0);
        port
    }

    /// The state of `side`'s pair.
    pub fn state(&self, side: &Side) -> ibv_qp_state {
        let (mut now, mut with) = (ibv_qp_attr::default(), ibv_qp_init_attr::default());
        let which = ibv_qp_attr_mask::STATE.bits().cast_signed();
        // SAFETY: the pair is live and both structures are valid for the write.
        let code = unsafe { self.verbs.ibv_query_qp(side.qp.as_ptr(), &raw mut now, which, &raw mut with) };
        assert_eq!(code, 0);
        now.qp_state
    }
}

/// Registers a side's whole memory.
fn register<W: World>(verbs: &Bound<W, &'static Verbs>, pd: &Pd<W>, memory: NonNull<u64>, access: Access) -> Mr<W> {
    let spec = MrSpec {
        pd,
        range: Range::Host { addr: memory.cast(), len: BYTES },
        access,
        iova: None,
    };
    // SAFETY: the memory is leaked, so it outlives the registration.
    unsafe { Mr::register(verbs, spec) }.expect("a registration")
}

impl<W: World> Side<W> {
    pub fn open(verbs: &Bound<W, &'static Verbs>, name: &str) -> Self {
        // Left to the process's end: a side's memory outlives its registration.
        let memory = NonNull::new(Box::leak(Box::new(Memory(UnsafeCell::new([0; BYTES / 8])))).0.get().cast::<u64>()).expect("never null");
        // SAFETY: the memory is leaked, and nothing else has it.
        unsafe { Self::over(verbs, (name, GID), memory) }
    }

    /// Opens the card `name`, which sends from its GID `index`, and registers the [`BYTES`] at
    /// `memory` with it.
    ///
    /// # Safety
    ///
    /// They outlive the side, and nothing else touches a word of them as the side does.
    pub unsafe fn over(verbs: &Bound<W, &'static Verbs>, (name, index): (&str, u8), memory: NonNull<u64>) -> Self {
        let pd = Pd::open(verbs, name).expect("the device opens");
        let context = pd.device().context().as_ptr();
        // SAFETY: the context is open, and the side holds its domain, which holds it.
        let ops = unsafe { verbs.resolve_for::<Ops>(context) }.expect("its functions bind");
        let cq = CqSpec {
            device: pd.device(),
            cqe: 64,
            channel: None,
            comp_vector: 0,
            cq_context: ptr::null_mut(),
        };
        let cq = Cq::new(verbs, cq).expect("a completion queue");
        let cap = ibv_qp_cap {
            max_send_wr: DEPTH,
            max_recv_wr: DEPTH,
            max_send_sge: 1,
            max_recv_sge: 1,
            max_inline_data: 0,
        };
        let qp = QpSpec {
            pd: &pd,
            send_cq: &cq,
            recv_cq: &cq,
            srq: None,
            cap,
            qp_type: ibv_qp_type::RC,
            sq_sig_all: false,
            qp_context: ptr::null_mut(),
        };
        let qp = Qp::new(verbs, qp).expect("a pair");
        let remote = Access::REMOTE_WRITE | Access::REMOTE_READ;
        let mr = register(verbs, &pd, memory, Access::LOCAL_WRITE | remote);
        let mut gid = ibv_gid { raw: [0; 16] };
        // SAFETY: the context is open and `gid` is valid for the write.
        let code = unsafe { verbs.ibv_query_gid(context, 1, index.into(), &raw mut gid) };
        assert_eq!(code, 0);
        Self {
            qp,
            cq,
            mr,
            pd,
            ops,
            // SAFETY: every bit pattern is 16 bytes.
            gid: unsafe { gid.raw },
            index,
            memory,
        }
    }

    /// Registers the side's memory afresh, for `access`.
    pub fn register_again(&mut self, verbs: &Bound<W, &'static Verbs>, access: Access) {
        self.mr = register(verbs, &self.pd, self.memory, access);
    }

    /// Takes `other`'s memory for its own, registered for `access`.
    pub fn share(&mut self, verbs: &Bound<W, &'static Verbs>, other: &Self, access: Access) {
        self.memory = other.memory;
        self.register_again(verbs, access);
    }

    /// Connects the side's pair to `peer`'s.
    pub fn connect(&self, verbs: &Bound<W, &'static Verbs>, peer: &Self, spec: &ConnectSpec) -> Result<(), ConnectError> {
        self.connect_to(verbs, (peer.qp.qp_num(), peer.gid), spec)
    }

    /// Connects the side's pair to pair `number` of the card `gid` names, in whatever process.
    pub fn connect_to(&self, verbs: &Bound<W, &'static Verbs>, (number, gid): (u32, [u8; 16]), spec: &ConnectSpec) -> Result<(), ConnectError> {
        let spec = ConnectSpec {
            gid_index: self.index,
            peer_qp_num: number,
            peer_gid: gid,
            ..*spec
        };
        self.qp.connect(verbs, &spec)
    }

    /// What names the side's card on the network.
    pub const fn gid(&self) -> [u8; 16] {
        self.gid
    }

    /// Word `n` of the side's memory.
    pub fn word(&self, n: usize) -> u64 {
        assert!(n < BYTES / 8);
        // SAFETY: inside the side's memory, read after the completion of what wrote it.
        unsafe { self.memory.as_ptr().wrapping_add(n).read_volatile() }
    }

    /// Sets word `n`.
    pub fn set(&self, n: usize, value: u64) {
        assert!(n < BYTES / 8);
        // SAFETY: inside the side's memory, written before a request that reads it is posted.
        unsafe { self.memory.as_ptr().wrapping_add(n).write_volatile(value) };
    }

    /// `len` bytes of the side's memory, `from` bytes in, as one piece of a request.
    fn piece(&self, (from, len): (u64, u32)) -> ibv_sge {
        ibv_sge {
            addr: self.mr.iova() + from,
            length: len,
            lkey: self.mr.lkey(),
        }
    }

    /// Posts a write of the first word to `to`, as request `id`: the code.
    pub fn write(&self, id: u64, to: (u64, u32), signalled: bool) -> i32 {
        self.post(id, ibv_wr_opcode::RDMA_WRITE, signalled, |wr| {
            wr.wr.rdma = ibv_send_wr_rdma { remote_addr: to.0, rkey: to.1 };
        })
    }

    /// Posts a request of the first word, whose other fields `fill` writes: the code.
    pub fn post(&self, id: u64, opcode: ibv_wr_opcode, signalled: bool, fill: impl FnOnce(&mut ibv_send_wr)) -> i32 {
        self.post_of((0, 8), id, opcode, signalled, fill)
    }

    /// [`post`](Self::post), of the `(from, len)` bytes of the side's memory.
    pub fn post_of(&self, bytes: (u64, u32), id: u64, opcode: ibv_wr_opcode, signalled: bool, fill: impl FnOnce(&mut ibv_send_wr)) -> i32 {
        let mut piece = self.piece(bytes);
        let mut wr = ibv_send_wr {
            wr_id: id,
            sg_list: &raw mut piece,
            num_sge: 1,
            opcode,
            send_flags: if signalled { ibv_send_flags::SIGNALED.bits() } else { 0 },
            ..Default::default()
        };
        fill(&mut wr);
        let mut bad = ptr::null_mut();
        // SAFETY: the pair is live, and its one piece is registered memory that outlives it.
        unsafe { self.ops.post_send(self.qp.as_ptr(), &raw mut wr, &raw mut bad) }
    }

    /// Posts a receive of the `(from, len)` bytes of the side's memory.
    pub fn receive(&self, bytes: (u64, u32), id: u64) -> i32 {
        let mut piece = self.piece(bytes);
        let mut wr = ibv_recv_wr {
            wr_id: id,
            sg_list: &raw mut piece,
            num_sge: 1,
            ..Default::default()
        };
        let mut bad = ptr::null_mut();
        // SAFETY: as in `post_of`.
        unsafe { self.ops.post_recv(self.qp.as_ptr(), &raw mut wr, &raw mut bad) }
    }

    /// The device's own functions.
    pub const fn ops(&self) -> &Bound<W, Ops> {
        &self.ops
    }

    /// The next completion that comes within `within`: its request and its status.
    pub fn completion(&self, within: Duration) -> Option<(u64, ibv_wc_status)> {
        let w = self.ops.world();
        w.spin_poll_by(w.clock().now() + within, || self.look())
    }

    /// The next completion, if it is there.
    pub fn look(&self) -> Option<(u64, ibv_wc_status)> {
        let mut wc = ibv_wc::default();
        // SAFETY: the queue is live, with room for one.
        let n = unsafe { self.ops.poll_cq(self.cq.as_ptr(), 1, &raw mut wc) };
        assert!(n >= 0, "the queue is polled: {n}");
        (n == 1).then_some((wc.wr_id, wc.status))
    }
}
