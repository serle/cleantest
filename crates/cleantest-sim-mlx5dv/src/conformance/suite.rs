//! The suite: [`Suite`], which opens the rig, checks it, and runs every case.

use cleantest_conformance::{Armed, Stop, SuiteReport};
use cleantest_sim_ibverbs::conformance::{Port, Rig};
use devlib::Version;
use devlib_ibverbs::{Pd, abi};
use worldports::World;

use crate::conformance::{cases, link::require};

/// The entries of libibverbs found by name.
#[devlib::table(library = devlib_ibverbs::Ibverbs, requires("rdma:direct" = Version::node("IBVERBS_1.1")))]
pub(crate) struct Verbs {
    ibv_get_device_list: _,
    ibv_free_device_list: _,
    ibv_get_device_name: _,
    ibv_open_device: _,
    ibv_close_device: _,
    ibv_query_device: _,
    ibv_query_gid: _,
    ibv_query_port: _,
    ibv_alloc_pd: _,
    ibv_dealloc_pd: _,
    ibv_reg_mr: _,
    ibv_reg_mr_iova2: Option<_>,
    ibv_reg_dmabuf_mr: Option<_>,
    ibv_dereg_mr: _,
    ibv_create_comp_channel: _,
    ibv_destroy_comp_channel: _,
    ibv_get_cq_event: _,
    ibv_ack_cq_events: _,
    ibv_create_cq: _,
    ibv_destroy_cq: _,
    ibv_create_srq: _,
    ibv_destroy_srq: _,
    ibv_create_qp: _,
    ibv_modify_qp: _,
    ibv_query_qp: _,
    ibv_destroy_qp: _,
    ibv_get_async_event: _,
    ibv_ack_async_event: _,
}

/// The entries of libmlx5.
#[devlib::table(library = devlib_mlx5dv::Mlx5dv, requires("rdma:direct" = Version::node("MLX5_1.8")))]
pub(crate) struct Direct {
    mlx5dv_is_supported: _,
    mlx5dv_init_obj: _,
}

/// verbs' own data path, as an open device answers it.
#[devlib::table(library = devlib_ibverbs::Ibverbs, per_handle(handle = *mut abi::ibv_context))]
pub(crate) struct Path {
    post_send: _,
    post_recv: _,
    poll_cq: _,
}

/// One side of the rig, open.
pub(crate) struct Side<W: World> {
    pub(crate) pd: Pd<W>,
    pub(crate) path: devlib_ibverbs::Bound<W, Path>,
    pub(crate) gid: (u8, [u8; 16]),
}

/// What every case is given: the rig, opened.
pub(crate) struct Bench<'r, A: Armed> {
    pub(crate) armed: &'r A,
    pub(crate) verbs: devlib_ibverbs::Bound<A::World, &'static Verbs>,
    pub(crate) direct: devlib_mlx5dv::Bound<A::World, &'static Direct>,
    pub(crate) a: Side<A::World>,
    pub(crate) b: Side<A::World>,
}

impl<'r, A: Armed> Bench<'r, A> {
    fn open(armed: &'r A, rig: &Rig) -> Result<Self, Stop> {
        let w = armed.world();
        let verbs = Verbs::resolve(w).map_err(|e| Stop::Environment(format!("libibverbs does not bind: {e}")))?;
        let direct = Direct::resolve(w).map_err(|e| Stop::Environment(format!("libmlx5 does not bind: {e}")))?;
        let open = |port: &Port| -> Result<Side<A::World>, Stop> {
            let name = &port.device;
            let pd = Pd::open(&verbs, name).map_err(|e| Stop::Environment(format!("{name} does not open: {}", e.error())))?;
            let context = pd.device().context().as_ptr();
            let mut is = abi::ibv_device_attr::default();
            // SAFETY: the context is open, and the structure valid for the write.
            let code = unsafe { verbs.ibv_query_device(context, &raw mut is) };
            let declared = &rig.identity;
            if code != 0 || (is.vendor_id, is.vendor_part_id) != (declared.vendor, declared.part) {
                return Err(Stop::Environment(format!("{name} is vendor {:#06x} part {}, not {declared:?}", is.vendor_id, is.vendor_part_id)));
            }
            let mut gid = abi::ibv_gid { raw: [0; 16] };
            // SAFETY: the context is open and `gid` is valid for the write.
            let code = unsafe { verbs.ibv_query_gid(context, 1, i32::from(port.gid), &raw mut gid) };
            // SAFETY: every bit pattern is 16 bytes.
            let gid = unsafe { gid.raw };
            require(code == 0 && gid != [0; 16], || format!("{name}: port 1 has no GID {}", port.gid))?;
            // SAFETY: the context is open, and the side holds its domain, which holds it.
            let path = unsafe { verbs.resolve_for::<Path>(context) }.map_err(|e| Stop::Environment(format!("{name}'s functions do not bind: {e}")))?;
            Ok(Side { pd, path, gid: (port.gid, gid) })
        };
        let (a, b) = (open(&rig.a)?, open(&rig.b)?);
        Ok(Self { armed, verbs, direct, a, b })
    }
}

/// The cases of driven queues over one rig.
#[derive(Clone, Debug)]
pub struct Suite {
    rig: Rig,
}

impl Suite {
    /// The suite over `rig`.
    #[must_use]
    pub const fn new(rig: Rig) -> Self {
        Self { rig }
    }

    /// Runs every case in `armed`'s world and reports each.
    ///
    /// A rig that does not open, or is not the card it was declared to be, is the report's one
    /// entry, `rig`.
    ///
    /// It makes queue pairs, completion queues and small registrations on both ports and sends
    /// traffic between them, and destroys what it made. It changes no port.
    pub fn run<A: Armed>(&self, armed: &A) -> SuiteReport {
        let mut report = SuiteReport::default();
        match Bench::open(armed, &self.rig) {
            Ok(bench) => {
                for (name, case) in cases::all::<A>() {
                    report.record(name, case(&bench));
                }
            }
            Err(stop) => report.record("rig", Err(stop)),
        }
        report
    }
}
