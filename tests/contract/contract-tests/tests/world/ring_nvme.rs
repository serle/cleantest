//! The simulated NVMe namespace behind a ring: its generic character device
//! `/dev/ng<c>n<ns>` reads as its `host.block[]` declaration, the ring's typed commands are
//! checked as the host checks them, and with a volatile cache a flush makes durable only the
//! writes completed before it was submitted.

use std::{io, time::Duration};

use cleantest_contract::{
    SimFs, SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use worldports::{Cns, Completion as _, NvmeNamespace, OpenOptions, RingConfig, RingOf, RingOp, Token, prelude::*};

use crate::support::{expect, world_from};

/// A drive of two namespaces on controller 0, 4 KiB blocks; `nvme` is namespace 1's `nvme:`
/// block and `cache` its `write_cache`.
fn drive(nvme: &str, cache: &str, name: &str) -> SimWorld {
    let yaml = format!(
        "
host:
  block:
    - {{ name: nvme0n1, size: 64MiB, logical_block: 4KiB, physical_block: 4KiB, write_cache: {cache}, model: SimDrive, firmware: 2.1, nvme: {nvme} }}
    - {{ name: nvme0n2, size: 16MiB }}
"
    );
    world_from(&yaml, name).expect("the drive")
}

/// A ring with 128-byte submissions when `big`.
fn ring_cfg(big: bool) -> RingConfig {
    RingConfig {
        entries: 8,
        recv_slots: 0,
        send_slots: 4,
        slot_len: 8192,
        files: 2,
        big_entries: big,
        buffers: 0,
        drop_within: Duration::from_secs(1),
        sq_poll: None,
    }
}

/// Namespace 1's generic device, opened for reading and writing.
fn open(w: &SimWorld) -> <SimFs as Fs>::File {
    w.fs().open("/dev/ng0n1", OpenOptions::new().read(true).write(true)).expect("open /dev/ng0n1")
}

/// A slot of `len` bytes, each `byte`.
fn slot_of(w: &SimWorld, ring: &mut RingOf<SimWorld>, byte: u8, len: usize) -> worldports::Slot {
    let mut slot = w.os().ring_take_slot(ring).expect("take").expect("a slot");
    expect(&w.os().ring_fill(ring, &mut slot, &vec![byte; len]).expect("fill")).eq(len);
    slot
}

/// Runs `body` as a scheduled run of `seed`.
fn scheduled<T: Send + 'static>(w: &SimWorld, seed: u64, body: impl FnOnce(&SimWorld) -> T + Send + 'static) -> T {
    let out = std::sync::Arc::new(std::sync::Mutex::new(None));
    let put = std::sync::Arc::clone(&out);
    let ran = w.run_scheduled(&RunSettings::seeded(seed), move |w| {
        *put.lock().expect("the answer") = Some(body(&w));
    });
    assert!(matches!(ran.end, RunEnded::Finished), "the run ended {:?}", ran.end);
    out.lock().expect("the answer").take().expect("the run's answer")
}

/// One completion as a test reads it: its token, result, NVMe status and bytes.
type Reaped = (u64, Result<usize, Option<i32>>, Option<u16>, Vec<u8>);

/// Each completion due now: its token, result, NVMe status and bytes, its slot given back.
fn reap(w: &SimWorld, ring: &mut RingOf<SimWorld>) -> Vec<Reaped> {
    let (mut out, mut slots) = (Vec::new(), Vec::new());
    while let Some(mut c) = w.os().ring_next(ring).expect("ring_next") {
        out.push((c.token().0, c.result().map_err(|e| e.raw_os_error()), c.nvme().map(|n| n.status), c.bytes().to_vec()));
        slots.extend(c.take_slot());
    }
    for slot in slots {
        w.os().ring_give_back(ring, slot).map_err(|e| e.error).expect("give back");
    }
    out
}

/// Pushes `op`; a refusal's kind, its slot given back.
fn push(w: &SimWorld, ring: &mut RingOf<SimWorld>, op: RingOp<'_>) -> Result<(), io::ErrorKind> {
    w.os().ring_push(ring, op).map_err(|e| {
        if let Some(slot) = e.value.into_slot() {
            w.os().ring_give_back(ring, slot).map_err(|e| e.error).expect("give back");
        }
        e.error.kind()
    })
}

/// Gives `file` back to `ring`.
fn unregister(w: &SimWorld, ring: &mut RingOf<SimWorld>, file: worldports::FixedFile) {
    w.os().ring_unregister(ring, file).map_err(|e| e.error).expect("unregister");
}

/// The namespace's device reads as its declaration: `nvme_namespace` its block size and id,
/// the Identify pages its format, its controller's cache and its namespaces; any other
/// descriptor is refused as no character device.
///
/// Doors: `os.nvme_namespace`, `os.nvme_identify`.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_namespace_reads_as_its_declaration() {
    let w = drive("{}", "write_back", "nvme-facts");
    let os = w.os();
    let f = open(&w);
    let ns = os.nvme_namespace(&f).expect("the namespace");
    expect(&(ns.nsid(), ns.lba_size(), ns.metadata_size(), ns.extended_lba())).eq((1, 4096, 0, false));
    expect(&ns.rdev()).eq(libc::makedev(240, 0));
    let page = os.nvme_identify(&f, Cns::Namespace).expect("Identify Namespace");
    let p = page.as_bytes();
    expect(&u64::from_le_bytes(p[0..8].try_into().expect("NSZE"))).eq(64 * 1024 * 1024 / 4096);
    expect(&(p[26], p[130])).eq((0, 12));
    let ctrl = os.nvme_identify(&f, Cns::Controller).expect("Identify Controller");
    let c = ctrl.as_bytes();
    expect(&String::from_utf8_lossy(&c[24..64]).trim_end().to_owned()).eq("SimDrive".to_owned());
    expect(&(c[525], u32::from_le_bytes(c[516..520].try_into().expect("NN")))).eq((1, 2));
    let list = os.nvme_identify(&f, Cns::ActiveNamespaces).expect("the active namespaces");
    let l = list.as_bytes();
    expect(&(u32::from_le_bytes(l[0..4].try_into().expect("first")), u32::from_le_bytes(l[4..8].try_into().expect("second")), l[8])).eq((1, 2, 0));
    w.fs().write("/plain", "x").expect("a plain file");
    let plain = w.fs().open("/plain", OpenOptions::new().read(true)).expect("open");
    expect(&os.nvme_namespace(&plain).expect_err("no namespace").kind()).eq(io::ErrorKind::InvalidInput);
}

/// A write and a read through the ring move whole blocks of the namespace; one past its end
/// answers LBA Out of Range.
///
/// Doors: `os.ring_push`, `os.ring_register`.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn an_nvme_write_reads_back() {
    let w = drive("{}", "write_back", "nvme-rw");
    let os = w.os();
    let f = open(&w);
    let ns = os.nvme_namespace(&f).expect("the namespace");
    let mut ring = os.ring_setup(ring_cfg(true)).expect("ring");
    let file = os.ring_register(&mut ring, &f).expect("register");
    let slot = slot_of(&w, &mut ring, b'q', 8192);
    push(&w, &mut ring, RingOp::nvme_write(&file, &ns, 2, slot, Token(1))).expect("push");
    os.ring_submit(&mut ring).expect("submit");
    let done = reap(&w, &mut ring);
    expect(&done[0].1).eq(Ok(0));
    expect(&done[0].2).eq(Some(0));
    let mut back = vec![0u8; 8192];
    w.fs().read_at(&f, &mut back, 2 * 4096).expect("read the node");
    assert!(back.iter().all(|b| *b == b'q'), "the blocks hold the write");
    let mut slot = os.ring_take_slot(&mut ring).expect("take").expect("a slot");
    os.ring_set_len(&mut ring, &mut slot, 4096).expect("len");
    push(&w, &mut ring, RingOp::nvme_read(&file, &ns, 3, slot, Token(2))).expect("push");
    os.ring_submit(&mut ring).expect("submit");
    let done = reap(&w, &mut ring);
    expect(&(done[0].1, done[0].3.len(), done[0].3[4095])).eq((Ok(0), 4096, b'q'));
    let end = 64 * 1024 * 1024 / 4096;
    let slot = slot_of(&w, &mut ring, b'z', 4096);
    push(&w, &mut ring, RingOp::nvme_write(&file, &ns, end, slot, Token(3))).expect("push");
    os.ring_submit(&mut ring).expect("submit");
    let done = reap(&w, &mut ring);
    expect(&(done[0].1, done[0].2)).eq((Ok(0x80), Some(0x80)));
    unregister(&w, &mut ring, file);
}

/// The push checks the host makes: a ring without 128-byte submissions, a slot of no whole
/// number of blocks, a namespace read from another device, and one formatted with metadata
/// (`Unsupported`).
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn the_push_checks_an_nvme_command_as_the_host_does() {
    let w = drive("{ metadata: 8 }", "write_back", "nvme-checks");
    let os = w.os();
    let f = open(&w);
    let ns = os.nvme_namespace(&f).expect("the namespace");
    expect(&ns.metadata_size()).eq(8);
    let refused = |big: bool, ns: &NvmeNamespace| {
        let mut ring = os.ring_setup(ring_cfg(big)).expect("ring");
        let file = os.ring_register(&mut ring, &f).expect("register");
        let slot = slot_of(&w, &mut ring, b'a', 4096);
        let r = push(&w, &mut ring, RingOp::nvme_write(&file, ns, 0, slot, Token(1)));
        unregister(&w, &mut ring, file);
        r
    };
    expect(&refused(false, &ns)).eq(Err(io::ErrorKind::InvalidInput));
    expect(&refused(true, &ns)).eq(Err(io::ErrorKind::Unsupported));
    let w2 = drive("{}", "write_back", "nvme-checks-plain");
    let f2 = open(&w2);
    let plain = w2.os().nvme_namespace(&f2).expect("the namespace");
    let other = w2.fs().open("/dev/ng0n2", OpenOptions::new().read(true).write(true)).expect("open");
    let theirs = w2.os().nvme_namespace(&other).expect("namespace 2");
    expect(&theirs.nsid()).eq(2);
    let mut ring = w2.os().ring_setup(ring_cfg(true)).expect("ring");
    let file = w2.os().ring_register(&mut ring, &f2).expect("register");
    for (len, ns) in [(1000, &plain), (4096, &theirs)] {
        let slot = slot_of(&w2, &mut ring, b'a', len);
        expect(&push(&w2, &mut ring, RingOp::nvme_write(&file, ns, 0, slot, Token(1)))).eq(Err(io::ErrorKind::InvalidInput));
    }
    unregister(&w2, &mut ring, file);
}

/// What one write leaves on the namespace after a crash: written through the ring, then
/// flushed as `flush` says, then the machine crashed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flush {
    /// No flush.
    None,
    /// A flush submitted after the write's completion was reaped.
    After,
    /// A flush pushed beside the write, unlinked, in one submit.
    Beside,
    /// A flush linked after the write.
    Linked,
}

fn crashed_after(seed: u64, cache: &str, flush: Flush) -> u8 {
    let w = drive("{}", cache, &format!("nvme-crash-{seed}-{cache}-{flush:?}"));
    scheduled(&w, seed, move |w| {
        let os = w.os();
        let f = open(w);
        let ns = os.nvme_namespace(&f).expect("the namespace");
        let mut ring = os.ring_setup(ring_cfg(true)).expect("ring");
        let file = os.ring_register(&mut ring, &f).expect("register");
        let slot = slot_of(w, &mut ring, b'w', 4096);
        let write = RingOp::nvme_write(&file, &ns, 5, slot, Token(1));
        let flushed = RingOp::nvme_flush(&file, &ns, Token(2));
        let by = |w: &SimWorld| w.clock().now() + Duration::from_secs(1);
        match flush {
            Flush::None | Flush::After => {
                push(w, &mut ring, write).expect("push");
                os.ring_enter_by(&mut ring, 1, by(w)).expect("enter").expect("the write");
                drop(reap(w, &mut ring));
                if flush == Flush::After {
                    push(w, &mut ring, flushed).expect("push");
                    os.ring_enter_by(&mut ring, 1, by(w)).expect("enter").expect("the flush");
                }
            }
            Flush::Beside => {
                push(w, &mut ring, write).expect("push");
                push(w, &mut ring, flushed).expect("push");
                os.ring_enter_by(&mut ring, 2, by(w)).expect("enter").expect("both");
            }
            Flush::Linked => {
                os.ring_push_chain(&mut ring, [write, flushed]).map_err(|e| e.error).expect("chain");
                os.ring_enter_by(&mut ring, 2, by(w)).expect("enter").expect("both");
            }
        }
        drop(reap(w, &mut ring));
        unregister(w, &mut ring, file);
    });
    w.machine().crash();
    let mut b = [0u8; 1];
    w.fs().read_at(&open(&w), &mut b, 5 * 4096).expect("read the node");
    b[0]
}

/// With a volatile cache a write no flush covers is lost at a crash; a flush covers the
/// writes completed before it was submitted, so one submitted after the write's
/// completion, or linked after it, keeps it, and one pushed beside it never does, whatever
/// order the seed executes them in. With no volatile cache the write is durable at once.
///
/// Doors: `os.ring_push`, `os.ring_push_chain`.
#[test]
#[cfg_attr(miri, ignore = "real files and threads")]
fn a_flush_covers_the_writes_completed_before_it_was_submitted() {
    for seed in 1..=6 {
        expect(&crashed_after(seed, "write_back", Flush::None)).eq(0);
        expect(&crashed_after(seed, "write_back", Flush::After)).eq(b'w');
        expect(&crashed_after(seed, "write_back", Flush::Linked)).eq(b'w');
        expect(&crashed_after(seed, "write_back", Flush::Beside)).eq(0);
        expect(&crashed_after(seed, "write_through", Flush::None)).eq(b'w');
    }
}

/// The order a ring's NVMe commands complete in: as they were taken, unless the controller is
/// declared to complete them in any order (`complete_out_of_order`), when some seed reorders.
#[test]
#[cfg_attr(miri, ignore = "real files and threads")]
fn a_controller_completes_in_order_unless_declared_otherwise() {
    let order = |nvme: &'static str, seed: u64| {
        let w = drive(nvme, "write_back", &format!("nvme-order-{seed}-{}", nvme.len()));
        scheduled(&w, seed, |w| {
            let os = w.os();
            let f = open(w);
            let ns = os.nvme_namespace(&f).expect("the namespace");
            let mut ring = os.ring_setup(ring_cfg(true)).expect("ring");
            let file = os.ring_register(&mut ring, &f).expect("register");
            for t in 0..4 {
                let slot = slot_of(w, &mut ring, b'a', 4096);
                push(w, &mut ring, RingOp::nvme_write(&file, &ns, t, slot, Token(t))).expect("push");
            }
            os.ring_enter_by(&mut ring, 4, w.clock().now() + Duration::from_secs(1)).expect("enter").expect("all four");
            let order = reap(w, &mut ring).into_iter().map(|d| d.0).collect::<Vec<_>>();
            unregister(w, &mut ring, file);
            order
        })
    };
    let orders: Vec<_> = (1..=12).map(|s| order("{}", s)).collect();
    assert!(orders.iter().all(|o| *o == [0, 1, 2, 3]), "an in-order controller reordered: {orders:?}");
    let any: Vec<_> = (1..=12).map(|s| order("{ complete_out_of_order: true }", s)).collect();
    assert!(any.iter().any(|o| *o != any[0]), "no seed reordered: {any:?}");
}

/// A flush that lies leaves the writes in the drive's cache: a crash loses them, and a later
/// honest flush still covers them.
#[test]
#[cfg_attr(miri, ignore = "real files and threads")]
fn a_lying_flush_leaves_the_writes_for_the_next_one() {
    let after = |flushes: u64| {
        let yaml = "
host:
  block:
    - { name: nvme0n1, size: 64MiB, logical_block: 4KiB, physical_block: 4KiB, write_cache: write_back }
faults: { os.io_uring.nvme_flush: { lie: true, nth: 1 } }
";
        let w = world_from(yaml, &format!("nvme-lie-{flushes}")).expect("the drive");
        {
            let os = w.os();
            let f = open(&w);
            let ns = os.nvme_namespace(&f).expect("the namespace");
            let mut ring = os.ring_setup(ring_cfg(true)).expect("ring");
            let file = os.ring_register(&mut ring, &f).expect("register");
            let slot = slot_of(&w, &mut ring, b'w', 4096);
            push(&w, &mut ring, RingOp::nvme_write(&file, &ns, 5, slot, Token(1))).expect("push");
            os.ring_submit(&mut ring).expect("submit");
            expect(&reap(&w, &mut ring)[0].1).eq(Ok(0));
            for t in 0..flushes {
                push(&w, &mut ring, RingOp::nvme_flush(&file, &ns, Token(2 + t))).expect("push");
                os.ring_submit(&mut ring).expect("submit");
                expect(&reap(&w, &mut ring)[0].1).eq(Ok(0));
            }
            unregister(&w, &mut ring, file);
        }
        w.machine().crash();
        let mut b = [0u8; 1];
        w.fs().read_at(&open(&w), &mut b, 5 * 4096).expect("read the node");
        b[0]
    };
    expect(&after(1)).eq(0);
    expect(&after(2)).eq(b'w');
}
