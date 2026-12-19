//! Device memory and who sees its bytes: the world's own pages a simulated library hands the
//! program, the program's registered bytes a card writes, and the visibility log's rules (a
//! card's write hidden from a GPU's kernels until a flush, a weak GPU store the host sees late,
//! a write-combined host store held until a fence).

use core::{ptr::NonNull, time::Duration};
use std::os::fd::AsFd as _;

use cleantest_contract::{
    SimWorld,
    device::{Agent, Health, MapOptions, Origin, Route, Scope},
};
use worldports::{DmaBuf, Os as _, SyncAccess, World as _};

use crate::support::world_from;

const GPU: &str = "GPU-5e8f0d1c-0000-0000-0000-000000000001";

/// A world with one GPU whose entry has `knobs` beside its model and UUID.
fn with_gpu(name: &str, knobs: &str) -> SimWorld {
    let sep = if knobs.is_empty() { "" } else { ", " };
    world_from(&format!("host: {{ devices: [ {{ gpu: {{ model: L4, uuid: {GPU}{sep}{knobs} }} }} ] }}"), name).expect("world")
}

#[test]
fn a_device_memory_is_one_memory_for_every_handle_and_ends_once() {
    let w = world_from("{}", "devmem-handles").expect("world");
    let m = w.memories().map_memory("ring", 64);
    assert_eq!(m.len(), 4096, "whole pages");
    m.write_u32(0, 0xfeed);
    // SAFETY: the program's address of memory that is not device-only, a page long.
    let seen = unsafe { m.address().cast::<u32>().read_volatile() };
    assert_eq!(seen, 0xfeed, "the program reads what the engine wrote");
    let at = NonNull::new(m.address().as_ptr().wrapping_add(8)).expect("an address");
    let (found, offset) = w.memories().memory_at(at).expect("found by address");
    assert_eq!((found.name(), offset), ("ring", 8));
    assert_eq!(found, m, "every handle is the one memory");
    assert_eq!(m.compare_exchange_u64(8, 0, 7), Ok(0));
    assert_eq!(found.take_u64(8), 7);
    assert_eq!(m.read_u64(8), 0, "a take leaves zero");

    m.retire();
    assert!(found.is_retired(), "retired for every holder");
    assert_eq!(found.read_u32(0), 0, "a read of retired memory answers zero");
    let declined: Vec<String> = w.take_declined().iter().map(ToString::to_string).collect();
    assert_eq!(declined.len(), 1, "one recorded failure: {declined:?}");
    assert!(declined[0].contains("read from `ring`, retired device memory"), "{declined:?}");
}

#[test]
#[should_panic(expected = "device memory `ring`: an access of 8 bytes at offset 4096 is past its end")]
fn an_access_past_the_end_is_a_panic_that_names_the_memory() {
    let w = world_from("{}", "devmem-bounds").expect("world");
    let _ = w.memories().map_memory("ring", 1).read_u64(4096);
}

/// The program's own bytes, registered: a card writes them until the library lets go, and a
/// later write is the program's bug, recorded.
#[test]
fn registered_memory_is_the_programs_until_it_is_let_go() {
    let w = world_from("{}", "devmem-registered").expect("world");
    let mut buf = vec![0_u64; 4];
    let at = NonNull::new(buf.as_mut_ptr().cast::<u8>()).expect("a buffer");
    // SAFETY: `buf` outlives the registration, which is released below before it is read; the
    // test touches it only after that.
    let mr = unsafe { w.memories().register_memory("mr 1", at, 32) };
    mr.write_bytes(8, &[1, 2, 3, 4]);
    mr.write_u64(16, 99);
    mr.release();
    mr.write_u64(24, 5);
    assert_eq!(buf[2], 99);
    assert_eq!(buf[1].to_ne_bytes()[..4], [1, 2, 3, 4]);
    assert_eq!(buf[3], 0, "a write after release writes nothing");
    let declined: Vec<String> = w.take_declined().iter().map(ToString::to_string).collect();
    assert!(declined.iter().any(|d| d.contains("wrote to `mr 1`, registered memory the library has let go")), "{declined:?}");
}

/// A card's write into a GPU's memory is not what its kernels read until a
/// flush that began after it; a write during the flush is not covered (the adversarial
/// default).
#[test]
fn a_cards_write_is_stale_to_kernels_until_a_flush_that_began_after_it() {
    let w = with_gpu("devmem-flush", "");
    let m = w.memories().map_with("vram", 4096, MapOptions::new().device_only().on(GPU));
    m.by(Agent::Card).write_bytes(0, b"packet-1");
    let mut kernel = [0_u8; 8];
    m.by(Agent::Gpu).read_bytes(0, &mut kernel);
    assert_eq!(&kernel, &[0; 8], "the kernel reads the old bytes");
    let mut host = [0_u8; 8];
    m.read_bytes(0, &mut host);
    assert_eq!(&host, b"packet-1", "the engine's own read is the latest");

    let flush = w.memories().begin_flush(Some(GPU), Agent::Card, Agent::Gpu);
    m.by(Agent::Card).write_bytes(8, b"late....");
    flush.end();
    m.by(Agent::Gpu).read_bytes(0, &mut kernel);
    assert_eq!(&kernel, b"packet-1", "the flush covers the write before it");
    m.by(Agent::Gpu).read_bytes(8, &mut kernel);
    assert_eq!(&kernel, &[0; 8], "a write that landed during the flush is not covered");
    assert_eq!(w.memories().stale(), [0, 8, 0]);
    w.memories().begin_flush(Some(GPU), Agent::Card, Agent::Gpu).end();
    m.by(Agent::Gpu).read_bytes(8, &mut kernel);
    assert_eq!(&kernel, b"late....");
}

/// The measured setting, from the GPU's knob: a card's write is seen at its completion.
#[test]
fn at_completion_a_cards_write_is_seen_at_once() {
    let w = with_gpu("devmem-measured", "card_writes: { visible_to_kernels: at_completion }");
    let m = w.memories().map_with("vram", 4096, MapOptions::new().on(GPU));
    m.by(Agent::Card).write_u64(0, 42);
    assert_eq!(m.by(Agent::Gpu).read_u64(0), 42);
    assert_eq!(w.memories().stale(), [0, 0, 0], "nothing is logged");
}

/// A relaxed GPU store may reach the host after a later system-scope one: the
/// host sees a head before its record. It shows after `window` more stores, or at a publish.
#[test]
fn a_relaxed_gpu_store_reaches_the_host_after_a_later_one() {
    let w = with_gpu("devmem-reorder", "pcie_reorder: { relaxed: 1.0, device: 0, window: 2 }");
    let m = w.memories().map_with("ring", 4096, MapOptions::new().on(GPU));
    let gpu = m.by(Agent::Gpu);
    gpu.scoped(Scope::Relaxed).write_u64(64, 0xabcd);
    gpu.write_u64(0, 1);
    let host = m.by(Agent::Host);
    assert_eq!((host.read_u64(0), host.read_u64(64)), (1, 0), "the head is seen before its record");
    gpu.write_u64(8, 0);
    assert_eq!(host.read_u64(64), 0xabcd, "two later stores and it shows");
    gpu.scoped(Scope::Device).write_u64(128, 3);
    assert_eq!(host.read_u64(128), 3, "a device-scope store at share 0 is in order");
    gpu.scoped(Scope::Relaxed).write_u64(192, 4);
    assert_eq!(host.read_u64(192), 0);
    m.publish(Agent::Gpu, Agent::Host);
    assert_eq!(host.read_u64(192), 4, "a host wait on the GPU publishes every store");
}

/// A host store to write-combined memory waits for the storing thread's fence, or
/// for its buffer to fill.
#[test]
fn a_write_combined_store_waits_for_a_fence() {
    let w = with_gpu("devmem-wc", "");
    let m = w.memories().map_with("bar", 4096, MapOptions::new().on(GPU).write_combined());
    m.by(Agent::Host).write_u32(0, 7);
    assert_eq!(m.by(Agent::Gpu).read_u32(0), 0, "held in the buffer");
    m.store_fence();
    assert_eq!(m.by(Agent::Gpu).read_u32(0), 7, "the fence drains it");
    m.by(Agent::Host).write_bytes(64, &[9; 600]);
    let mut out = [0_u8; 4];
    m.by(Agent::Card).read_bytes(64, &mut out);
    assert_eq!(out, [9; 4], "a store past the buffer's size drains it");
}

/// A GPU's knob on a device that is no GPU is refused at load.
#[test]
fn a_gpu_knob_on_a_nic_is_refused() {
    let e = world_from("host: { devices: [ { nic: { model: ConnectX-7, wc: { hold: until_fence } } } ] }", "devmem-nic").expect_err("refused");
    assert!(e.to_string().contains("devices[0].nic.wc"), "{e}");
}

/// On queue-owned memory a Vulkan queue family reads another agent's write
/// only after it acquired it, and poison before; its own write reaches a host wait only
/// through the host barrier.
#[test]
fn a_queue_family_reads_what_it_acquired_and_poison_before() {
    let w = with_gpu("devmem-queues", "");
    let m = w.memories().map_with("image", 4096, MapOptions::new().on(GPU).queue_owned());
    m.by(Agent::Gpu).write_u32(0, 0x1234_5678);
    assert_eq!(m.by(Agent::Queue(1)).read_u32(0), 0xa5a5_a5a5, "not acquired: poison");
    w.memories().publish(Agent::Gpu, Agent::Queue(1));
    assert_eq!(m.by(Agent::Queue(1)).read_u32(0), 0x1234_5678, "acquired from the writer");
    m.by(Agent::Queue(1)).write_u32(4, 9);
    assert_eq!(m.by(Agent::Queue(1)).read_u32(4), 9, "its own write");
    assert_eq!(m.by(Agent::Queue(2)).read_u32(4), 0xa5a5_a5a5, "another family has not acquired it");
    assert_eq!(m.by(Agent::Host).read_u32(4), 0, "no host barrier yet");
    w.memories().publish(Agent::Queue(1), Agent::Host);
    assert_eq!(m.by(Agent::Host).read_u32(4), 9);
}

/// The measured setting: `unacquired_reads: pass`.
#[test]
fn with_unacquired_reads_passing_a_queue_reads_at_once() {
    let w = with_gpu("devmem-queues-pass", "unacquired_reads: pass");
    let m = w.memories().map_with("image", 4096, MapOptions::new().on(GPU).queue_owned());
    m.by(Agent::Gpu).write_u32(0, 3);
    assert_eq!(m.by(Agent::Queue(0)).read_u32(0), 3);
}

/// A freed sub-allocation's range goes to the next one, and a registration that
/// still holds the chunk writes the new owner's bytes: named, and landed.
#[test]
fn a_registration_of_a_freed_slice_that_writes_the_next_owner_is_named() {
    let w = world_from("{}", "devmem-slices").expect("world");
    let chunk = w.memories().map_memory("cuda chunk 1", 2 << 20);
    let a = chunk.slice("alloc A", 0, 4096);
    let registration = a.chunk();
    a.write_u64(0, 1);
    a.retire();
    assert_eq!(a.read_u64(0), 0, "a freed slice reads zero");
    let c = chunk.slice("alloc C", 0, 4096);
    registration.write_u64(0, 7);
    assert_eq!(c.read_u64(0), 7, "the late write lands in the new owner's bytes");
    let declined: Vec<String> = w.take_declined().iter().map(ToString::to_string).collect();
    assert_eq!(declined.len(), 2, "{declined:?}");
    assert!(declined[0].contains("read from `alloc A`, a retired slice of `cuda chunk 1`"), "{declined:?}");
    assert!(declined[1].contains("the registration of `alloc A` wrote `alloc C`"), "{declined:?}");
    assert_eq!(c.address().as_ptr().addr(), chunk.address().as_ptr().addr());
}

/// A dma-buf exported from a GPU's memory names its exporter and route to an
/// importing fake, and `fdinfo`; its CPU bracket publishes the device's writes to the host and
/// the host's to the devices; a host access outside a bracket is a named failure.
#[test]
#[cfg_attr(miri, ignore = "a dma-buf is a memory file")]
fn an_exported_dma_buf_names_its_route_and_brackets_the_host() {
    let w = with_gpu("devmem-export", "");
    let vram = w.memories().map_with("vram", 4096, MapOptions::new().on(GPU));
    let fd = w.memories().export_dma_buf(&vram, "nv_dmabuf", Route::Bar).expect("exported");
    let e = w.memories().dma_buf(fd.as_fd()).expect("an export of device memory");
    assert_eq!((e.exporter(), e.route(), e.memory()), ("nv_dmabuf", Route::Bar, &vram));
    let adopted = w.os().adopt_fd(fd).map_err(|e| e.to_string()).expect("adopted");
    let buf = DmaBuf::from_exported(adopted, 4096);
    let info = w.os().dma_buf_info(&buf).expect("fdinfo");
    assert_eq!((info.exporter.as_str(), info.size), ("nv_dmabuf", 4096));

    vram.by(Agent::Card).write_u64(0, 5);
    let host = vram.by(Agent::Host);
    let _ = host.read_u64(0);
    let declined: Vec<String> = w.take_declined().iter().map(ToString::to_string).collect();
    assert!(declined.iter().any(|d| d.contains("outside a DMA_BUF_IOCTL_SYNC bracket")), "{declined:?}");
    w.os().dma_buf_sync_start(&buf, SyncAccess::ReadWrite).expect("bracket");
    assert_eq!(host.read_u64(0), 5, "the bracket's start publishes the card's write");
    host.write_u64(8, 6);
    w.os().dma_buf_sync_end(&buf, SyncAccess::ReadWrite).expect("bracket ends");
    assert_eq!(vram.by(Agent::Gpu).read_u64(8), 6);
    assert!(w.take_declined().is_empty());
}

/// Two GPUs of the inventory have two UUIDs, and memory says whose it is.
#[test]
fn memory_says_which_gpu_it_is_on() {
    let w = world_from("host: { devices: [ { gpu: { model: L4 } }, { gpu: { model: L4 } } ] }", "devmem-two").expect("world");
    let uuids = w.memories().gpus();
    assert_eq!(uuids, ["GPU-00000000-0000-0000-0000-000000010000", "GPU-00000000-0000-0000-0000-000000011000"]);
    let a = w.memories().map_with("a", 1, MapOptions::new().on(&uuids[1]));
    assert_eq!(a.device(), Some(uuids[1].as_str()));
}

/// A BAR1 account per GPU, from the inventory.
#[test]
fn bar1_is_charged_and_refused_past_its_size() {
    let w = with_gpu("devmem-bar1", "bar1: 256MiB");
    let m = w.memories();
    assert_eq!((m.bar1_size(GPU), m.bar1_free(GPU)), (Some(256 << 20), Some(256 << 20)));
    let held = m.charge_bar1(GPU, 200 << 20).expect("fits");
    let e = m.charge_bar1(GPU, 100 << 20).expect_err("past it");
    assert_eq!((e.asked, e.free), (100 << 20, 56 << 20));
    drop(held);
    assert_eq!(m.bar1_free(GPU), Some(256 << 20));
}

/// A fault is silent for its window, then the GPU is lost.
#[test]
fn a_faulted_gpu_is_silent_then_lost() {
    let w = with_gpu("devmem-fault", "");
    assert_eq!(w.memories().health(GPU), Health::Healthy);
    w.memories().fault(GPU, Duration::from_millis(200));
    assert!(matches!(w.memories().health(GPU), Health::Silent { .. }));
    w.clock().advance(Duration::from_millis(200));
    assert_eq!(w.memories().health(GPU), Health::Lost);
}

/// A completion's origin is journaled, and a device write into a range handed back on a
/// synthesized end is too.
#[test]
fn a_late_write_after_a_synthesized_end_is_journaled() {
    let w = world_from("{}", "devmem-origin").expect("world");
    let ring = w.memories().map_memory("ring", 4096);
    w.memories().completed(&ring, 0..64, Origin::Device);
    w.memories().completed(&ring, 64..128, Origin::Synthesized);
    ring.by(Agent::Card).write_u64(72, 1);
    ring.by(Agent::Card).write_u64(0, 1);
    let lines = w.journal().lines().join("\n");
    assert!(lines.contains("device.completion `ring` [0, 64) device"), "{lines}");
    assert!(lines.contains("device.completion `ring` [64, 128) synthesized"), "{lines}");
    assert!(lines.contains("device.late_write `ring` [72, 80) by Card after a synthesized end"), "{lines}");
    assert_eq!(lines.matches("late_write").count(), 1, "{lines}");
}

/// A pin is counted in `VmPin` and refused past the memlock limit.
#[test]
#[cfg_attr(miri, ignore = "reads the projected status file")]
fn a_pin_counts_in_vmpin_and_is_refused_past_the_limit() {
    let w = world_from("host: { user: { uid: 1000, caps: [] }, rlimits: { memlock: 64KiB } }", "devmem-pins").expect("world");
    let buf = vec![0_u8; 1 << 20];
    let at = NonNull::new(buf.as_ptr().cast_mut()).expect("a buffer");
    let pin = w.memories().pin(at, 4096 * 4).expect("pinned");
    assert!(pin.bytes() >= 4096 * 4);
    assert_eq!(w.os().memory_pins().expect("VmPin").pinned, pin.bytes());
    let e = w.memories().pin(at, 1 << 20).expect_err("past RLIMIT_MEMLOCK");
    assert_eq!(e.raw_os_error(), Some(libc::ENOMEM));
    drop(pin);
    assert_eq!(w.os().memory_pins().expect("VmPin").pinned, 0);
}

/// A GPU's atomic on host memory is no atomic with the host's unless the GPU says so.
#[test]
fn a_device_rmw_on_host_memory_is_atomic_only_where_the_gpu_says_so() {
    let w = with_gpu("devmem-rmw", "");
    assert!(!w.memories().host_native_atomics(GPU));
    let w2 = with_gpu("devmem-rmw-native", "host_native_atomics: true");
    assert!(w2.memories().host_native_atomics(GPU));
    let mut word = 0_u64;
    let at = NonNull::new((&raw mut word).cast::<u8>()).expect("a word");
    // SAFETY: `word` outlives the registration, released before it is read.
    let mr = unsafe { w.memories().register_memory("counter", at, 8) };
    assert_eq!(mr.device_rmw_u64(GPU, 0, |v| v + 1), 0);
    assert_eq!(mr.read_u64(0), 1);
    mr.release();
}

/// A family's simulated driver gives a device kind with host pages: its fakes map a GPU's
/// memory through their `Provider`, hand the program its address, and any other library's fakes (or the test) find
/// it by that address, with the file that mapped it.
#[test]
#[cfg_attr(miri, ignore = "names a library: Miri cannot read the link section")]
fn a_fakes_device_memory_is_found_by_address_from_another_library() {
    let w = world_from(
        &format!("libraries: {{ libctquote.so.1: {{}} }}\nhost: {{ devices: [ {{ gpu: {{ model: L4, uuid: {GPU} }} }} ] }}"),
        "devmem-o2",
    )
    .expect("world");
    let p = w.provider("libctquote.so.1").expect("simulated");
    let vram = p.memories().map_with("cuda allocation 1", 1 << 16, MapOptions::new().on(GPU));
    vram.write_u64(0, 11);
    let (found, offset) = w.memories().memory_at(vram.address()).expect("found");
    assert_eq!((found.file(), found.device(), offset, found.read_u64(0)), ("libctquote.so.1", Some(GPU), 0, 11));
}

/// Two worlds of one process are never handed the same bytes: the second registration is
/// refused, naming the first, and is free to be made once the first has let go.
#[test]
fn two_worlds_never_register_the_same_bytes() {
    let (ours, theirs) = (world_from("{}", "devmem-claim-a").expect("world"), world_from("{}", "devmem-claim-b").expect("world"));
    let mut buf = vec![0_u64; 4];
    let at = NonNull::new(buf.as_mut_ptr().cast::<u8>()).expect("a buffer");
    let from = |n: usize| NonNull::new(at.as_ptr().wrapping_add(n)).expect("an address");
    // SAFETY: `buf` outlives both registrations, and the test touches it through neither.
    let first = unsafe { ours.memories().register_memory("mr 1", at, 16) };
    // SAFETY: as above; the last byte of the first registration and one more.
    let over = || unsafe { theirs.memories().register_memory("mr 2", from(15), 2) };
    let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(over)).expect_err("refused");
    let why = refused.downcast_ref::<String>().expect("a message");
    assert!(why.contains("`mr 2`: these bytes lie in `mr 1`") && why.contains("another world of this process"), "{why}");
    // SAFETY: as above, past the first registration's end.
    let beside = unsafe { theirs.memories().register_memory("mr 3", from(16), 16) };
    first.release();
    over().release();
    beside.release();
}
