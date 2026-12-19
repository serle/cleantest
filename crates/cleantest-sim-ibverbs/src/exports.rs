//! The functions the simulated library exports, with the version each is the default of.

use core::ffi::CStr;

/// The names and versions of `library::PROVIDERS`, which a conformance case looks up in the
/// real library too.
pub(crate) const EXPORTS: [(&CStr, &CStr); 37] = [
    (c"ibv_get_device_list", c"IBVERBS_1.1"),
    (c"ibv_free_device_list", c"IBVERBS_1.1"),
    (c"ibv_get_device_name", c"IBVERBS_1.1"),
    (c"ibv_get_device_guid", c"IBVERBS_1.1"),
    (c"ibv_open_device", c"IBVERBS_1.1"),
    (c"ibv_close_device", c"IBVERBS_1.1"),
    (c"ibv_query_device", c"IBVERBS_1.1"),
    (c"ibv_query_gid", c"IBVERBS_1.1"),
    (c"_ibv_query_gid_ex", c"IBVERBS_1.11"),
    (c"ibv_query_port", c"IBVERBS_1.1"),
    (c"ibv_query_pkey", c"IBVERBS_1.1"),
    (c"ibv_get_pkey_index", c"IBVERBS_1.5"),
    (c"ibv_fork_init", c"IBVERBS_1.1"),
    (c"ibv_is_fork_initialized", c"IBVERBS_1.13"),
    (c"ibv_get_async_event", c"IBVERBS_1.1"),
    (c"ibv_ack_async_event", c"IBVERBS_1.1"),
    (c"ibv_alloc_pd", c"IBVERBS_1.1"),
    (c"ibv_dealloc_pd", c"IBVERBS_1.1"),
    (c"ibv_reg_mr", c"IBVERBS_1.1"),
    (c"ibv_reg_mr_iova2", c"IBVERBS_1.8"),
    (c"ibv_reg_dmabuf_mr", c"IBVERBS_1.12"),
    (c"ibv_dereg_mr", c"IBVERBS_1.1"),
    (c"ibv_create_comp_channel", c"IBVERBS_1.0"),
    (c"ibv_destroy_comp_channel", c"IBVERBS_1.0"),
    (c"ibv_create_cq", c"IBVERBS_1.1"),
    (c"ibv_resize_cq", c"IBVERBS_1.1"),
    (c"ibv_destroy_cq", c"IBVERBS_1.1"),
    (c"ibv_get_cq_event", c"IBVERBS_1.1"),
    (c"ibv_ack_cq_events", c"IBVERBS_1.1"),
    (c"ibv_create_srq", c"IBVERBS_1.1"),
    (c"ibv_modify_srq", c"IBVERBS_1.1"),
    (c"ibv_query_srq", c"IBVERBS_1.1"),
    (c"ibv_destroy_srq", c"IBVERBS_1.1"),
    (c"ibv_create_qp", c"IBVERBS_1.1"),
    (c"ibv_modify_qp", c"IBVERBS_1.1"),
    (c"ibv_query_qp", c"IBVERBS_1.1"),
    (c"ibv_destroy_qp", c"IBVERBS_1.1"),
];

#[cfg(test)]
mod tests {
    use super::EXPORTS;

    #[test]
    fn every_function_the_library_is_declared_with_is_listed() {
        let declared = include_str!("library/mod.rs").lines().filter(|l| l.trim_start().starts_with("{ symbol: "));
        let declared: Vec<&str> = declared.collect();
        assert_eq!(declared.len(), EXPORTS.len());
        for (line, (name, node)) in declared.iter().zip(EXPORTS) {
            let wanted = format!("{{ symbol: {}, node: {node:?}, default: true", name.to_str().expect("a name"));
            assert!(line.contains(&wanted), "{line}: {wanted}");
        }
    }
}
