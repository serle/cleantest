//! One GPU and two ports: memory of the GPU's that either card reaches, and a connected pair.

use core::{ffi::c_int, ptr::null_mut, time::Duration};

use cleantest_sim_ibverbs::conformance::Port;
use devlib::Version;
use devlib_cuda::{
    Bound as Cuda, Context, Location, VmmAllocation, VmmSpec,
    abi::{CUdevice_attribute, CUdeviceptr},
};
use devlib_ibverbs::{
    Bound, ConnectSpec, Cq, CqSpec, Mr, MrSpec, Pd, Qp, QpSpec, Range,
    abi::{ibv_access_flags as Access, ibv_context, ibv_gid, ibv_qp_cap, ibv_qp_type, ibv_send_flags, ibv_send_wr, ibv_send_wr_rdma, ibv_sge, ibv_wc, ibv_wc_status, ibv_wr_opcode},
};
use worldports::{LendFd as _, ShareFds, World, prelude::*};

use crate::cuda_vulkan::bench::cuda;

/// How long a request that should end is waited for.
const PATIENCE: Duration = Duration::from_secs(5);
/// The reads a side has out at once.
const READS: u8 = 4;

#[devlib::table(library = devlib_cuda::Cuda, requires("gpu:dmabuf" = Version::number(11070)))]
pub struct Gpu {
    cuInit: _,
    cuDeviceGet: _,
    cuDeviceGetUuid_v2: _,
    cuDeviceGetAttribute: _,
    cuDevicePrimaryCtxRetain: _,
    cuDevicePrimaryCtxRelease_v2: _,
    cuCtxPushCurrent_v2: _,
    cuCtxPopCurrent_v2: _,
    cuMemGetAllocationGranularity: _,
    cuMemAddressReserve: _,
    cuMemAddressFree: _,
    cuMemCreate: _,
    cuMemRelease: _,
    cuMemMap: _,
    cuMemUnmap: _,
    cuMemSetAccess: _,
    cuMemGetHandleForAddressRange: _,
    cuFlushGPUDirectRDMAWrites: _,
    cuMemcpyHtoD_v2: _,
    cuMemcpyDtoD_v2: _,
    cuMemcpyDtoH_v2: _,
}

/// The floor is the node that brought registrations of a dma-buf.
#[devlib::table(library = devlib_ibverbs::Ibverbs, requires("rdma:dmabuf" = Version::node("IBVERBS_1.12")))]
pub struct Verbs {
    ibv_get_device_list: _,
    ibv_free_device_list: _,
    ibv_get_device_name: _,
    ibv_open_device: _,
    ibv_close_device: _,
    ibv_query_gid: _,
    ibv_alloc_pd: _,
    ibv_dealloc_pd: _,
    ibv_reg_mr: _,
    ibv_reg_mr_iova2: Option<_>,
    ibv_reg_dmabuf_mr: _,
    ibv_dereg_mr: _,
    ibv_create_cq: _,
    ibv_destroy_cq: _,
    ibv_create_qp: _,
    ibv_modify_qp: _,
    ibv_query_qp: _,
    ibv_destroy_qp: _,
}

/// An open card's own functions.
#[devlib::table(library = devlib_ibverbs::Ibverbs, per_handle(handle = *mut ibv_context))]
struct Ops {
    post_send: _,
    poll_cq: _,
}

/// The GPU, with a context.
pub struct Card<W: World> {
    pub gpu: Cuda<W, &'static Gpu>,
    pub context: Context<W>,
}

impl<W: World> Card<W> {
    pub fn open(w: &W) -> Self {
        let gpu = Gpu::resolve(w).expect("libcuda");
        let context = Context::primary(&gpu, 0).expect("a CUDA device");
        Self { gpu, context }
    }

    /// What the driver answers of one attribute.
    pub fn says(&self, attribute: CUdevice_attribute) -> c_int {
        let mut value = 0;
        cuda!(self.gpu; cuDeviceGetAttribute(&raw mut value, attribute, self.context.device()););
        value
    }

    /// Memory of the card's that a network card may reach, with `bytes` in its beginning. The
    /// context is current.
    pub fn holding(&self, bytes: &[u8]) -> VmmAllocation<W> {
        let spec = VmmSpec {
            size: bytes.len(),
            location: Location::Device,
            exportable: false,
            rdma: true,
        };
        let memory = VmmAllocation::new(&self.gpu, &self.context, spec).expect("an allocation");
        cuda!(self.gpu; cuMemcpyHtoD_v2(memory.ptr(), bytes.as_ptr().cast(), bytes.len()););
        memory
    }

    /// What the card's own work finds at `at`: it is copied on the card first, and that copy read.
    /// The context is current.
    pub fn finds(&self, at: CUdeviceptr, len: usize) -> Vec<u8> {
        let copy = self.holding(&vec![0; len]);
        let mut bytes = vec![0; len];
        cuda!(self.gpu;
            cuMemcpyDtoD_v2(copy.ptr(), at, len);
            cuMemcpyDtoH_v2(bytes.as_mut_ptr().cast(), copy.ptr(), len);
        );
        bytes
    }
}

/// A queue pair on one port, and the GPU's memory as that port's card has it.
pub struct End<W: World> {
    qp: Qp<W>,
    cq: Cq<W>,
    mr: Mr<W>,
    ops: Bound<W, Ops>,
    gid: ([u8; 16], u8),
    /// Declared last: the registration goes first.
    pub memory: VmmAllocation<W>,
}

impl<W: ShareFds> End<W> {
    /// Opens `port` and registers `memory` with its card, by a dma-buf.
    pub fn open(verbs: &Bound<W, &'static Verbs>, port: &Port, gpu: &Cuda<W, &'static Gpu>, memory: VmmAllocation<W>) -> Self {
        let pd = Pd::open(verbs, &port.device).expect("the card opens");
        let context = pd.device().context().as_ptr();
        // SAFETY: the context is open, and the pair below holds its domain, which holds it.
        let ops = unsafe { verbs.resolve_for::<Ops>(context) }.expect("its functions bind");
        let spec = CqSpec {
            device: pd.device(),
            cqe: 16,
            channel: None,
            comp_vector: 0,
            cq_context: null_mut(),
        };
        let cq = Cq::new(verbs, spec).expect("a completion queue");
        let spec = QpSpec {
            pd: &pd,
            send_cq: &cq,
            recv_cq: &cq,
            srq: None,
            cap: ibv_qp_cap {
                max_send_wr: 16,
                max_recv_wr: 1,
                max_send_sge: 1,
                max_recv_sge: 1,
                max_inline_data: 0,
            },
            qp_type: ibv_qp_type::RC,
            sq_sig_all: false,
            qp_context: null_mut(),
        };
        let qp = Qp::new(verbs, spec).expect("a pair");
        let buffer = memory.export_dma_buf(gpu).expect("the GPU's memory as a dma-buf");
        let spec = MrSpec {
            pd: &pd,
            range: Range::Dmabuf {
                fd: buffer.descriptor().lend_fd().expect("a descriptor"),
                offset: 0,
                len: memory.len(),
            },
            access: Access::LOCAL_WRITE | Access::REMOTE_WRITE | Access::REMOTE_READ,
            iova: None,
        };
        // SAFETY: the end holds the allocation, and drops it after the registration.
        let mr = unsafe { Mr::register(verbs, spec) }.expect("a registration");
        let mut gid = ibv_gid { raw: [0; 16] };
        // SAFETY: the context is open, and `gid` is valid for the write.
        let code = unsafe { verbs.ibv_query_gid(context, 1, c_int::from(port.gid), &raw mut gid) };
        assert_eq!(code, 0, "ibv_query_gid");
        Self {
            qp,
            cq,
            mr,
            ops,
            // SAFETY: every bit pattern is 16 bytes.
            gid: (unsafe { gid.raw }, port.gid),
            memory,
        }
    }

    pub fn connect(&self, verbs: &Bound<W, &'static Verbs>, peer: &Self) {
        let spec = ConnectSpec {
            gid_index: self.gid.1,
            peer_qp_num: peer.qp.qp_num(),
            peer_gid: peer.gid.0,
            max_rd_atomic: READS,
            max_dest_rd_atomic: READS,
            ..ConnectSpec::default()
        };
        self.qp.connect(verbs, &spec).expect("the pair connects");
    }

    /// Posts a request of the `len` bytes `at` into this end's memory and into `peer`'s. Only a
    /// `last` one completes.
    pub fn post(&self, opcode: ibv_wr_opcode, peer: &Self, (at, len): (usize, usize), last: bool) {
        let mut piece = ibv_sge {
            addr: self.mr.iova() + at as u64,
            length: u32::try_from(len).expect("a small request"),
            lkey: self.mr.lkey(),
        };
        let mut wr = ibv_send_wr {
            sg_list: &raw mut piece,
            num_sge: 1,
            opcode,
            send_flags: if last { ibv_send_flags::SIGNALED.bits() } else { 0 },
            ..Default::default()
        };
        wr.wr.rdma = ibv_send_wr_rdma {
            remote_addr: peer.mr.iova() + at as u64,
            rkey: peer.mr.rkey(),
        };
        let mut bad = null_mut();
        // SAFETY: the pair is live, and both registrations outlive the request, which is waited for.
        let code = unsafe { self.ops.post_send(self.qp.as_ptr(), &raw mut wr, &raw mut bad) };
        assert_eq!(code, 0, "post_send");
    }

    /// Polls until the one request that completes has.
    pub fn completes(&self) {
        let w = self.ops.world();
        let ended = w.spin_poll_by(w.clock().now() + PATIENCE, || {
            let mut wc = ibv_wc::default();
            // SAFETY: the queue is live, with room for one.
            let n = unsafe { self.ops.poll_cq(self.cq.as_ptr(), 1, &raw mut wc) };
            assert!(n >= 0, "poll_cq: {n}");
            (n == 1).then_some(wc.status)
        });
        assert_eq!(ended, Some(ibv_wc_status::SUCCESS), "the requests complete");
    }
}
