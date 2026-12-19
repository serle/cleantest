// The programs and maps the conformance cases load on a real kernel. The rules of simulated.rs
// say the same of each program, for the simulated library.
//
// Built by build.sh, which also writes refused.bpf.o from the second half (-DREFUSED).
#include <linux/bpf.h>
#include <linux/if_ether.h>
#include <bpf/bpf_helpers.h>
#include <bpf/bpf_endian.h>

#ifndef REFUSED
struct { __uint(type, BPF_MAP_TYPE_XSKMAP); __uint(max_entries, 64); __type(key, __u32); __type(value, __u32); } xsks SEC(".maps");
struct { __uint(type, BPF_MAP_TYPE_ARRAY); __uint(max_entries, 8); __type(key, __u32); __type(value, __u64); } seen SEC(".maps");
struct { __uint(type, BPF_MAP_TYPE_ARRAY); __uint(map_flags, BPF_F_MMAPABLE); __uint(max_entries, 16); __type(key, __u32); __type(value, __u64); } stats SEC(".maps");
struct { __uint(type, BPF_MAP_TYPE_HASH); __uint(max_entries, 4); __type(key, __u32); __type(value, __u64); } last SEC(".maps");
struct { __uint(type, BPF_MAP_TYPE_RINGBUF); __uint(max_entries, 4096); } events SEC(".maps");
struct { __uint(type, BPF_MAP_TYPE_ARENA); __uint(map_flags, BPF_F_MMAPABLE); __uint(max_entries, 4); } arena SEC(".maps");

// A suite's frame: an Ethernet header of type 0x88B5, the way it asks for, a byte the program
// adds 1 to, and its number.
struct asked { struct ethhdr eth; __u8 way; __u8 touched; __u64 number; } __attribute__((packed));

static __always_inline struct asked *of_the_suite(struct xdp_md *ctx)
{
	struct asked *f = (void *)(long)ctx->data;
	if ((void *)(f + 1) > (void *)(long)ctx->data_end) return 0;
	return f->eth.h_proto == bpf_htons(0x88B5) ? f : 0;
}

// Each frame goes the way its own byte says: 0 to 3 are the verdicts' numbers, 4 and 5 the
// socket of its queue, or on, or nowhere, where there is none.
SEC("xdp")
int way(struct xdp_md *ctx)
{
	struct asked *f = of_the_suite(ctx);
	if (!f) return XDP_PASS;
	__u32 way = f->way, queue = ctx->rx_queue_index;
	__u64 number = f->number;
	f->touched += 1;
	__u64 *n = bpf_map_lookup_elem(&seen, &way);
	if (n) __sync_fetch_and_add(n, 1);
	bpf_map_update_elem(&last, &way, &number, BPF_ANY);
	switch (way) {
	case 0: return XDP_ABORTED;
	case 1: return XDP_DROP;
	case 3: return XDP_TX;
	case 4: return bpf_redirect_map(&xsks, queue, XDP_PASS);
	case 5: return bpf_redirect_map(&xsks, queue, XDP_DROP);
	default: return XDP_PASS;
	}
}

// One record for each frame, and a count of those that found no room.
SEC("xdp")
int notify(struct xdp_md *ctx)
{
	struct asked *f = of_the_suite(ctx);
	if (!f) return XDP_PASS;
	struct { __u32 queue, ifindex; __u64 number; } record = { ctx->rx_queue_index, ctx->ingress_ifindex, f->number };
	__u32 which = bpf_ringbuf_output(&events, &record, sizeof record, 0) ? 1 : 0;
	__u64 *n = bpf_map_lookup_elem(&stats, &which);
	if (n) __sync_fetch_and_add(n, 1);
	return XDP_PASS;
}

SEC("xdp")
int pass(struct xdp_md *ctx) { return XDP_PASS; }

#else
// Reads the frame without looking where it ends: the verifier refuses it.
SEC("xdp")
int unchecked(struct xdp_md *ctx) { return *(__u8 *)(long)ctx->data; }
#endif

// This source is under the MIT licence (or Apache-2.0), which the kernel counts as compatible
// with its own under this name.
char _license[] SEC("license") = "Dual MIT/GPL";
