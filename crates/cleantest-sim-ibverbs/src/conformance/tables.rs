//! What the cases bind: the library's entries by name ([`Verbs`]), and a device's own
//! ([`Ops`]).

use devlib::Version;
use devlib_ibverbs::abi;

/// The entries found by name.
#[devlib::table(library = devlib_ibverbs::Ibverbs, requires("rdma:conformance" = Version::node("IBVERBS_1.1")))]
pub(crate) struct Verbs {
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

/// What an open device answers for itself: the data path and the facts.
#[devlib::table(library = devlib_ibverbs::Ibverbs, per_handle(handle = *mut abi::ibv_context))]
pub(crate) struct Ops {
    post_send: _,
    post_recv: _,
    poll_cq: _,
    req_notify_cq: _,
    query_device_ex: _,
}

/// The windows' own functions, which a provider may lack.
#[devlib::table(library = devlib_ibverbs::Ibverbs, per_handle(handle = *mut abi::ibv_context))]
pub(crate) struct WindowOps {
    alloc_mw: _,
    dealloc_mw: _,
}

/// The library, bound in the suite's world.
pub(crate) type Library<W> = devlib_ibverbs::Bound<W, &'static Verbs>;
/// An open device's own functions.
pub(crate) type Device<W> = devlib_ibverbs::Bound<W, Ops>;
