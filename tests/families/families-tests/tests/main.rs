//! One integration binary, a module per device family.

mod bpf;
mod cuda;
mod cuda_ibverbs;
mod cuda_vulkan;
mod dpdk;
mod grid;
mod ibverbs;
mod links;
mod mlx5dv;
mod nvml;
mod one_port;
mod several;
mod spdk;
mod support;
mod vulkan;
mod vulkan_ibverbs;
mod wayland;
