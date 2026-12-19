//! The fault sweep: every environmental condition of every `fs.`, `os.` and `shm.` row,
//! armed on a fresh world's first call of its entry, comes back as that errno from the door —
//! a typed `io::Error`, never a panic — and the world's end checks are clean afterwards. An
//! errno a row reaches only with arguments (`needs:`) is swept with a call that has them.
//!
//! Each entry has a driver below: one call of its door. An entry with no driver fails the sweep,
//! so a row added to the catalogue is swept from the day it lands.

use std::{
    ffi::{CStr, c_int, c_void},
    io::{self, Read, Write},
    mem,
    net::{Ipv4Addr, SocketAddr},
    num::NonZeroU32,
    os::fd::{AsFd, AsRawFd},
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    ptr,
    sync::atomic::AtomicU32,
    time::Duration,
};

use cleantest_contract::{
    __private::{
        RunnerWorld,
        catalogue::{Class, Need, rows},
    },
    SimWorld,
};
use worldports::{
    Advice, Command, DiscardAdvice, Event, EventfdFlags, FallocateFlags, FileHandle, FlockOp, HandBackError, Interest, IpFamily, Leak, MapFlags, MbindFlags, MemPolicy, MemfdFlags, MlockAllFlags,
    MoveFlags, MsyncFlags, NodeMask, OfdLock, OpenOptions, PageSize, Pgid, PollEntry, ProcessAdvice, Prot, RecvMsg, RenameFlags, RingConfig, RingOp, Rlimit, RlimitResource, RwFlags, SchedPolicy,
    Seals, SendMeta, SendMsg, Signal, StatFlags, StatxMask, Stdio, SyncKind, Timestamp, Token, UnlinkFlags, WaitEnd, XattrFlags, prelude::*,
};

use crate::support::{BuildError, world_from};

const PAGE: usize = 4096;

/// A world with a file and a directory, and `entry`'s first call failing with `code`.
fn world(entry: &str, code: &str, n: usize) -> Result<SimWorld, BuildError> {
    // An NVMe command needs a namespace to reach.
    let drive = if entry.contains("nvme") {
        "host: { block: [{ name: nvme0n1, size: 16MiB, logical_block: 4KiB }] }\n"
    } else if entry.starts_with("processes.") {
        "host: { commands: { cat: [ { until: stdin_ends } ] } }\n"
    } else {
        ""
    };
    let yaml = format!("{drive}fs: {{ files: {{ /d/a: hello }} }}\nfaults: {{ {entry}: {{ fail: {code}, nth: 1 }} }}");
    world_from(&yaml, &format!("sweep-{n}"))
}

fn ok<T>(r: io::Result<T>) -> io::Result<()> {
    r.map(drop)
}

fn rw() -> OpenOptions {
    let mut o = OpenOptions::new();
    o.read(true).write(true);
    o
}

/// One call of `entry`'s door in `w`, or `None` for an entry the sweep has no driver for.
#[expect(clippy::too_many_lines, reason = "one arm per entry: the table is the point")]
fn drive(w: &SimWorld, entry: &str, need: Option<Need>) -> Option<io::Result<()>> {
    let (fs, os, shm, net, signals) = (w.fs(), w.os(), w.shm(), w.net(), w.signals());
    let file = || fs.open("/d/a", &rw()).expect("the sweep's file");
    let dir = || fs.open_dir("/d").expect("the sweep's directory");
    let map = || os.mmap_anon(2 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("the sweep's mapping");
    let memfd = || os.memfd_create(c"sweep", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).expect("the sweep's memfd");
    let name: &CStr = c"user.sweep";
    let here = SocketAddr::from((Ipv4Addr::LOCALHOST, 4001));
    let datagrams = || net.udp_bind((Ipv4Addr::LOCALHOST, 0).into(), &[]);
    let message = SendMsg {
        bytes: b"x",
        meta: SendMeta {
            to: Some(here),
            ..SendMeta::default()
        },
    };
    Some(match entry {
        "fs.open" => ok(fs.open("/d/a", OpenOptions::new().read(true))),
        "fs.read" => ok(fs.read("/d/a")),
        "fs.read_to_string" => ok(fs.read_to_string("/d/a")),
        "fs.write" => fs.write("/d/b", "x"),
        "fs.read_dir" => ok(fs.read_dir("/d")),
        "fs.metadata" => ok(fs.metadata("/d/a")),
        "fs.statfs" => ok(fs.statfs("/d")),
        "fs.sync_all" => fs.sync_all(&file()),
        "fs.sync_data" => fs.sync_data(&file()),
        "fs.create_dir_all" => fs.create_dir_all("/d/e/f"),
        "fs.remove_file" => fs.remove_file("/d/a"),
        "fs.rename" => fs.rename("/d/a", "/d/c"),
        "fs.read_link" => ok(fs.read_link("/d/a")),
        "fs.symlink_metadata" => ok(fs.symlink_metadata("/d/a")),
        "fs.hard_link" => fs.hard_link("/d/a", "/d/h"),
        "fs.remove_dir" => fs.create_dir_all("/d/e").and_then(|()| fs.remove_dir("/d/e")),
        "fs.open_dir" => ok(fs.open_dir("/d")),
        "fs.open_at" => ok(fs.open_at(&dir(), "a", OpenOptions::new().read(true))),
        "fs.link_at" => fs.link_at(&file(), &dir(), "l"),
        "fs.rename_at" => fs.rename_at(&dir(), "a", &dir(), "c", RenameFlags::NOREPLACE),
        "fs.unlink_at" => fs.unlink_at(&dir(), "a", UnlinkFlags::empty()),
        "fs.stat_at" => ok(fs.stat_at(&dir(), "a", StatFlags::empty())),
        "fs.fstat" => ok(fs.fstat(&file())),
        "fs.fstatfs" => ok(fs.fstatfs(&file())),
        "fs.statx" => ok(fs.statx(&file(), StatxMask::SIZE)),
        "fs.set_len" => fs.set_len(&file(), 64),
        "fs.set_times" => fs.set_times(&file(), worldports::FileTimes::NOW),
        "fs.fallocate" => fs.fallocate(&file(), FallocateFlags::KEEP_SIZE, 0, 64),
        "fs.xattr_get" => ok(fs.xattr_get(&file(), name, &mut [0; 8])),
        "fs.xattr_set" => fs.xattr_set(&file(), name, b"1", XattrFlags::empty()),
        "fs.flock" if need == Some(Need::Waiting) => fs.flock(&file(), FlockOp::EXCLUSIVE),
        "fs.flock" => fs.flock(&file(), FlockOp::EXCLUSIVE | FlockOp::NONBLOCK),
        "fs.ofd_lock" => fs.ofd_lock(&file(), &OfdLock::write(0, 1)),
        "fs.ofd_query" => ok(fs.ofd_query(&file(), &OfdLock::read(0, 1))),
        "fs.open_by_handle_at" => ok(fs.open_by_handle_at(&dir(), &FileHandle::new(1, vec![0; 8]), OpenOptions::new().read(true))),
        "fs.file.read" => ok(file().read(&mut [0; 4])),
        "fs.file.read_to_end" => ok(file().read_to_end(&mut vec![])),
        "fs.file.read_to_string" => ok(file().read_to_string(&mut String::new())),
        "fs.file.read_exact" => file().read_exact(&mut [0; 4]),
        "fs.file.write" => ok(file().write(b"x")),
        "fs.file.write_all" => file().write_all(b"x"),
        "shm.create" => ok(shm.create("sweep", PAGE, PageSize::Base)),
        "shm.open" => shm.create("sweep", PAGE, PageSize::Base).and_then(|r| {
            let again = shm.open("sweep").map(drop);
            drop(r);
            again
        }),
        "shm.unlink" => shm.create("sweep", PAGE, PageSize::Base).and_then(|r| {
            drop(r);
            shm.unlink("sweep")
        }),
        "os.mmap_anon" => ok(os.mmap_anon(PAGE, Prot::READ, MapFlags::PRIVATE)),
        "os.mmap_anon_at" => {
            let at = map();
            let addr = at.as_ptr().addr();
            ok(os.mmap_anon_at(addr + PAGE, PAGE, Prot::READ, MapFlags::PRIVATE)).inspect(|()| drop(at))
        }
        "os.mmap_file" => {
            let fd = memfd();
            truncate(&fd);
            ok(os.mmap_file(&fd, 0, PAGE, Prot::READ, MapFlags::SHARED))
        }
        "os.munmap" => os.munmap(map(), 0..PAGE).map(drop).map_err(|HandBackError { error: e, value: m }| {
            drop(m);
            e
        }),
        "os.munmap_adjacent" => {
            let m = map();
            match os.munmap(m, PAGE..2 * PAGE) {
                Ok(u) => os.munmap_adjacent(u.head.into_iter().collect()).map_err(|HandBackError { error: e, value: ms }| {
                    drop(ms);
                    e
                }),
                Err(HandBackError { error: e, .. }) => Err(e),
            }
        }
        "os.mmap_fixed" => {
            let fd = memfd();
            truncate(&fd);
            os.mmap_fixed(map(), 0..PAGE, &fd, 0, Prot::READ, MapFlags::SHARED)
                .map(drop)
                .map_err(|HandBackError { error: e, value: ms }| {
                    drop(ms);
                    e
                })
        }
        "os.mseal" => {
            let m = map();
            let r = os.mseal(&m, 0..2 * PAGE);
            // A sealed run cannot be unmapped: kept for the process on purpose.
            if r.is_ok() {
                m.leak();
            }
            r
        }
        "os.mincore" => os.mincore(&map(), 0..PAGE, &mut [0]),
        "os.pagemap_scan" => ok(os.pagemap_scan(&map(), 0..PAGE, &Default::default())),
        "os.pagemap_scan_addresses" => {
            let m = map();
            let at = m.as_ptr().addr();
            ok(os.pagemap_scan_addresses(at..at + PAGE, &Default::default()))
        }
        // The device control calls: a test world declines them past a fault, so the armed fault
        // is the whole call and no driver is asked; the memfd stands in for the device.
        // SAFETY: the call faults before any kernel call, so no driver reads the request.
        "os.iommufd_option" => ok(unsafe { os.iommufd_option(&memfd(), Default::default(), 0, Some(1)) }),
        "os.iommufd_map" => {
            let m = map();
            // SAFETY: as `os.iommufd_option`'s: no device ever reaches `m`.
            ok(unsafe { os.iommufd_map(&memfd(), 1, &m, 0..PAGE, 0, Default::default()) })
        }
        "os.dfl_port_dma_map" => {
            let m = map();
            // SAFETY: as `os.iommufd_option`'s: no device ever reaches `m`.
            ok(unsafe { os.dfl_port_dma_map(&memfd(), &m, 0..PAGE) })
        }
        "os.get_mempolicy" => ok(os.get_mempolicy()),
        "os.kcmp_file" => {
            let fd = memfd();
            ok(os.kcmp_file(&fd, &fd))
        }
        "os.mprotect" => os.mprotect(&map(), 0..PAGE, Prot::READ),
        "os.msync" => os.msync(&map(), 0..PAGE, MsyncFlags::SYNC),
        "os.madvise" => os.madvise(&map(), 0..PAGE, Advice::WillNeed),
        "os.madvise_populate" => os.madvise_populate(&map(), 0..PAGE, true),
        "os.madvise_hugepage" => os.madvise_hugepage(&map(), 0..PAGE, true),
        "os.madvise_collapse" => os.madvise_collapse(&map(), 0..PAGE),
        "os.madvise_guard_install" => os.madvise_guard_install(&map(), 0..PAGE),
        "os.process_madvise" => {
            let m = map();
            let pidfd = os.pidfd_open(os.getpid()).expect("pidfd");
            ok(os.process_madvise(&pidfd, &[(m.as_ptr().addr(), PAGE)], ProcessAdvice::Cold))
        }
        "os.process_madvise_discard" => {
            let m = map();
            let pidfd = os.pidfd_open(os.getpid()).expect("pidfd");
            // SAFETY: the range is the first page of `m`, a mapping this arm made and reaches only
            // through its pointer; no Rust reference points into it.
            ok(unsafe { os.process_madvise_discard(&pidfd, &[(m.as_ptr().addr(), PAGE)], DiscardAdvice::DontNeed) })
        }
        "os.mlock" => os.mlock(&map(), 0..PAGE),
        "os.mlock2" => os.mlock2(&map(), 0..PAGE, true),
        "os.munlock" => os.munlock(&map(), 0..PAGE),
        "os.mlock_stack" => os.pthread_getattr_np().and_then(|s| os.mlock_stack(&s, 0..PAGE)),
        "os.munlock_stack" => os.pthread_getattr_np().and_then(|s| os.munlock_stack(&s, 0..PAGE)),
        "os.mincore_stack" => os.pthread_getattr_np().and_then(|s| os.mincore_stack(&s, 0..PAGE, &mut [0])),
        "os.mlockall" => os.mlockall(MlockAllFlags::FUTURE),
        "os.poll" => {
            let fd = memfd();
            ok(os.poll(&mut [PollEntry::new(&fd, Interest::READABLE)]))
        }
        "os.poll_by" => {
            let fd = memfd();
            ok(os.poll_by(&mut [PollEntry::new(&fd, Interest::READABLE)], Timestamp::MAX))
        }
        "os.mbind" => os.mbind(&map(), 0..PAGE, MemPolicy::Default, &NodeMask::default(), MbindFlags::empty()),
        "os.set_mempolicy" => os.set_mempolicy(MemPolicy::Default, Default::default(), &NodeMask::default()),
        "os.move_pages" => {
            let m = map();
            os.move_pages(None, &[m.as_ptr().addr()], None, &mut [0], MoveFlags::empty())
        }
        "os.memfd_create" => ok(os.memfd_create(c"sweep", MemfdFlags::CLOEXEC)),
        "os.add_seals" => os.add_seals(&memfd(), Seals::GROW),
        "os.get_seals" => ok(os.get_seals(&memfd())),
        "os.eventfd" => ok(os.eventfd(0, EventfdFlags::empty())),
        "os.memfd_secret" => ok(os.memfd_secret()),
        "os.dup" => ok(os.dup(&memfd())),
        "os.dup_cloexec" => ok(os.dup_cloexec(&memfd())),
        "os.fcntl_getfd" => ok(os.fcntl_getfd(&memfd())),
        "os.pidfd_open" => ok(os.pidfd_open(os.getpid())),
        "signals.kill" => w.signals().kill(os.getpid(), Signal::from_raw(0)),
        "os.prctl_set_memory_merge" => os.prctl_set_memory_merge(false),
        "os.prctl_get_memory_merge" => ok(os.prctl_get_memory_merge()),
        "os.pthread_getattr_np" => ok(os.pthread_getattr_np()),
        "os.clone_vm" | "os.waitpid_wall" | "os.waitpid_wall_by" => {
            let stack = map();
            // SAFETY: `stack` is this arm's alone and is kept mapped for the process below, so it
            // outlives the helper whether or not the wait is faulted; `quit` touches nothing of
            // the caller's.
            let pid = unsafe { os.clone_vm(quit, ptr::null_mut(), &stack, Default::default()) };
            stack.leak();
            // A faulted wait leaves the helper unreaped: a zombie until the test process exits.
            pid.and_then(|p| {
                if entry == "os.waitpid_wall" {
                    ok(os.waitpid_wall(p))
                } else {
                    ok(os.waitpid_wall_by(p, Timestamp::MAX))
                }
            })
        }
        "os.setrlimit" => {
            let l = os.getrlimit(RlimitResource::Nofile).expect("getrlimit");
            os.setrlimit(RlimitResource::Nofile, Rlimit { soft: l.soft, hard: l.hard })
        }
        "os.sched_setaffinity" => os.sched_getaffinity(None).and_then(|s| os.sched_setaffinity(None, &s)),
        "os.sched_getaffinity" => ok(os.sched_getaffinity(None)),
        "os.sched_setscheduler" => os.sched_setscheduler(None, SchedPolicy::Other, 0),
        "os.sched_getscheduler" => ok(os.sched_getscheduler(None)),
        "os.setpriority" => os.setpriority(None, 1),
        "net.unix_seqpacket_pair" => ok(net.unix_seqpacket_pair()),
        "net.unix_seqpacket_listen" => ok(net.unix_seqpacket_listen(Path::new("/d/s.sock"), 16, &[])),
        "net.unix_seqpacket_connect" => net
            .unix_seqpacket_listen(Path::new("/d/s.sock"), 16, &[])
            .and_then(|l| ok(net.unix_seqpacket_connect(Path::new("/d/s.sock"), &[])).inspect(|()| drop(l))),
        "net.unix_seqpacket_accept" => {
            let l = net.unix_seqpacket_listen(Path::new("/d/s.sock"), 16, &[]).expect("listen");
            let c = net.unix_seqpacket_connect(Path::new("/d/s.sock"), &[]).expect("connect");
            ok(net.unix_seqpacket_accept(&l)).inspect(|()| drop(c))
        }
        "net.tcp_listen" => ok(net.tcp_listen((Ipv4Addr::LOCALHOST, 0).into(), 1, &[])),
        "net.tcp_connect_start" => net
            .tcp_listen((Ipv4Addr::LOCALHOST, 4000).into(), 1, &[])
            .and_then(|_l| ok(net.tcp_connect_start((Ipv4Addr::LOCALHOST, 4000).into(), &[]))),
        "net.tcp_accept" => net.tcp_listen((Ipv4Addr::LOCALHOST, 4000).into(), 1, &[]).and_then(|l| ok(net.tcp_accept(&l))),
        "net.send" => net.unix_stream_pair().and_then(|(a, _b)| ok(net.send(&a, b"x"))),
        "net.recv" => net.unix_stream_pair().and_then(|(a, _b)| ok(net.recv(&a, &mut [0; 4]))),
        "net.send_fds" => net.unix_seqpacket_pair().and_then(|(a, _b)| ok(net.send_fds(&a, &[], b"x"))),
        "net.recv_fds" => net.unix_seqpacket_pair().and_then(|(a, b)| {
            net.send_fds(&a, &[], b"x").expect("send");
            ok(net.recv_fds(&b, &mut [0; 4], 0))
        }),
        "net.unix_stream_send_fds" => net.unix_stream_pair().and_then(|(a, _b)| ok(net.unix_stream_send_fds(&a, &[], b"x"))),
        "net.unix_stream_recv_fds" => net.unix_stream_pair().and_then(|(a, _b)| ok(net.unix_stream_recv_fds(&a, &mut [0; 4], &mut Vec::new()))),
        "net.peer_credentials" => net.unix_stream_pair().and_then(|(a, _b)| ok(net.peer_credentials(&a))),
        "net.tcp_socket" => ok(net.tcp_socket(IpFamily::V4, &[])),
        "net.udp_bind" => ok(datagrams()),
        "net.udp_connect" => datagrams().and_then(|s| ok(net.udp_connect(&s, here))),
        "net.send_to" => datagrams().and_then(|s| ok(net.send_to(&s, b"x", here))),
        "net.recv_from" => datagrams().and_then(|s| ok(net.recv_from(&s, &mut [0; 4]))),
        "net.send_msg" => datagrams().and_then(|s| ok(net.send_msg(&s, &message))),
        "net.recv_msg" => datagrams().and_then(|s| ok(net.recv_msg(&s, &mut RecvMsg::new(&mut [0; 4])))),
        "net.send_batch" => datagrams().and_then(|s| ok(net.send_batch(&s, &[message]))),
        "net.recv_batch" => datagrams().and_then(|s| ok(net.recv_batch(&s, &mut [RecvMsg::new(&mut [0; 4])]))),
        "os.poller_create" => ok(os.poller_create()),
        "os.poller_add" => datagrams().and_then(|s| os.poller_create().and_then(|p| ok(os.poller_add(&p, &s, Interest::READABLE, Token(1))))),
        "os.poller_modify" | "os.poller_delete" => {
            let (p, s) = (os.poller_create().expect("a poller"), datagrams().expect("a socket"));
            os.poller_add(&p, &s, Interest::READABLE, Token(1)).expect("added");
            if entry == "os.poller_modify" {
                ok(os.poller_modify(&p, &s, Interest::WRITABLE, Token(2)))
            } else {
                ok(os.poller_delete(&p, &s))
            }
        }
        "os.poller_wait" => os.poller_create().and_then(|p| ok(os.poller_wait(&p, &mut [Event::default()]))),
        "os.poller_wait_by" => os.poller_create().and_then(|p| ok(os.poller_wait_by(&p, &mut [Event::default()], w.clock().now()))),
        "signals.subscribe" => ok(signals.subscribe(Signal::USR1)),
        "signals.killpg" => signals.killpg(os.getpgrp(), Signal::CHLD),
        "signals.pidfd_send_signal" => os.pidfd_open(os.getpid()).and_then(|me| signals.pidfd_send_signal(&me, Signal::CHLD)),
        "signals.tgkill" => signals.tgkill(os.gettid(), Signal::CHLD),
        "signals.raise" => signals.raise(Signal::CHLD),
        // SAFETY: no stack is given: an alternate stack is taken away.
        "signals.sigaltstack" => unsafe { signals.sigaltstack(None) },
        "os.getpgid" => ok(os.getpgid(os.getpid())),
        "os.setpgid" => os.setpgid(os.getpid(), Pgid::led_by(os.getpid())),
        "os.umask" => ok(os.umask()),
        "processes.spawn" => ok(w.processes().spawn(&Command::new("cat"), &[])),
        e if e.starts_with("processes.") => {
            let p = w.processes();
            let cat = Command {
                stdin: Stdio::Pipe,
                stdout: Stdio::Pipe,
                ..Command::new("cat")
            };
            let (child, pipes) = p.spawn(&cat, &[]).expect("the sweep's child");
            let (to, from) = (pipes.stdin.expect("piped"), pipes.stdout.expect("piped"));
            let now = w.clock().now();
            match e {
                "processes.wait" => ok(p.wait(&child)),
                "processes.wait_by" => ok(p.wait_by(&child, now)),
                "processes.read" => ok(p.read(&from, &mut [0; 8])),
                "processes.read_by" => ok(p.read_by(&from, &mut [0; 8], now)),
                "processes.write" => ok(p.write(&to, b"6050")),
                "processes.write_by" => ok(p.write_by(&to, b"6050", now)),
                _ => return None,
            }
        }
        "net.ethtool_drvinfo" => ok(net.ethtool_drvinfo("ct-none0")),
        "random.fill" => w.random().fill(&mut [0; 8]),
        "os.futex_wait_by" => {
            // The wait's answer is a value, not an errno: each the kernel's errno stands for.
            let word = AtomicU32::new(0);
            let deadline = w.clock().now() + Duration::from_millis(1);
            match os.futex_wait_by(&word, 0, deadline) {
                Some(WaitEnd::Changed) => Err(io::Error::from_raw_os_error(libc::EAGAIN)),
                None => Err(io::Error::from_raw_os_error(libc::ETIMEDOUT)),
                Some(WaitEnd::Interrupted) => Err(io::Error::from_raw_os_error(libc::EINTR)),
                Some(_) => Ok(()),
            }
        }
        "os.futex_wait_bitset_by" => {
            // As the plain wait: the answer is a value, each the kernel's errno stands for.
            let word = AtomicU32::new(0);
            let deadline = w.clock().now() + Duration::from_millis(1);
            match os.futex_wait_bitset_by(&word, 0, NonZeroU32::MIN, deadline) {
                Ok(Some(WaitEnd::Changed)) => Err(io::Error::from_raw_os_error(libc::EAGAIN)),
                Ok(None) => Err(io::Error::from_raw_os_error(libc::ETIMEDOUT)),
                Ok(Some(WaitEnd::Interrupted)) => Err(io::Error::from_raw_os_error(libc::EINTR)),
                Ok(Some(_)) => Ok(()),
                Err(e) => Err(e),
            }
        }
        e if e.starts_with("os.io_uring.") => ring_call(w, &e["os.io_uring.".len()..]),
        _ => return None,
    })
}

/// One operation `opcode` through a ring, on the sweep's file (or an NVMe namespace's device):
/// its completion's answer.
#[expect(unsafe_code, reason = "a fixed operation names a range the sweep maps and keeps until the ring is gone")]
fn ring_call(w: &SimWorld, opcode: &str) -> io::Result<()> {
    let os = w.os();
    let nvme = opcode.starts_with("nvme");
    let cfg = RingConfig {
        entries: 4,
        recv_slots: 0,
        send_slots: 1,
        slot_len: 4096,
        files: 1,
        big_entries: nvme,
        buffers: 1,
        drop_within: Duration::from_secs(1),
        sq_poll: None,
    };
    let f = w.fs().open(if nvme { "/dev/ng0n1" } else { "/d/a" }, &rw()).expect("the ring's file");
    let mut ring = os.ring_setup(cfg).expect("the sweep's ring");
    let file = os.ring_register(&mut ring, &f).expect("register");
    let map = os.mmap_anon(PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("the fixed range");
    let addr = ptr::NonNull::new(map.as_ptr()).expect("a mapping");
    // SAFETY: the sweep's own mapping, kept mapped past the ring and never borrowed while an
    // operation names it.
    let buffer = unsafe { os.ring_register_buffer(&mut ring, addr, PAGE) }.expect("register the range");
    let mut held_slice = Some(buffer.slice(0..5, None).expect("a slice"));
    let mut slot = os.ring_take_slot(&mut ring).expect("take").expect("a slot");
    os.ring_fill(&mut ring, &mut slot, &[0; 4096][..if nvme { 4096 } else { 5 }]).expect("fill");
    let ns = nvme.then(|| os.nvme_namespace(&f).expect("the namespace"));
    let mut held_slot = Some(slot);
    let mut slot = || held_slot.take().expect("one slot");
    let mut slice = || held_slice.take().expect("one slice");
    let op = match (opcode, &ns) {
        ("read", _) => RingOp::read(&file, Some(0), slot(), RwFlags::empty(), Token(1)),
        ("write", _) => RingOp::write(&file, Some(0), slot(), RwFlags::empty(), Token(1)),
        // SAFETY: as the registration: the range stays mapped and unborrowed.
        ("read_fixed", _) => unsafe { RingOp::read_fixed(&file, 0, slice(), RwFlags::empty(), Token(1)) },
        // SAFETY: as the registration.
        ("write_fixed", _) => unsafe { RingOp::write_fixed(&file, 0, slice(), RwFlags::empty(), Token(1)) },
        ("fsync", _) => RingOp::fsync(&file, SyncKind::All, Token(1)),
        ("fdatasync", _) => RingOp::fsync(&file, SyncKind::Data, Token(1)),
        ("nvme_read", Some(ns)) => RingOp::nvme_read(&file, ns, 0, slot(), Token(1)),
        ("nvme_write", Some(ns)) => RingOp::nvme_write(&file, ns, 0, slot(), Token(1)),
        ("nvme_flush", Some(ns)) => RingOp::nvme_flush(&file, ns, Token(1)),
        _ => panic!("no ring driver for `{opcode}`"),
    };
    // What the operation did not take stays the ring's until it is gone: the sweep leaks it.
    mem::forget((held_slot, held_slice));
    let pushed = os.ring_push(&mut ring, op).map_err(|e| mem::forget(e.value));
    pushed.expect("push");
    os.ring_submit(&mut ring).expect("submit");
    let mut c = os.ring_next(&mut ring).expect("ring_next").expect("the completion");
    let answer = c.result().map(drop);
    mem::forget((c.take_slot(), c.take_fixed_slice()));
    drop(c);
    mem::forget((file, buffer));
    mem::forget(ring);
    drop(map);
    answer
}

/// A helper's body that does nothing: no thread-local, no lock, no memory of the caller's.
extern "C" fn quit(_: *mut c_void) -> c_int {
    0
}

fn truncate(fd: &impl AsFd) {
    let len = i64::try_from(PAGE).expect("a page");
    // SAFETY: a plain ftruncate on a descriptor this test owns.
    let r = unsafe { libc::ftruncate(fd.as_fd().as_raw_fd(), len) };
    assert_eq!(r, 0, "ftruncate");
}

#[test]
#[cfg_attr(miri, ignore = "real syscalls")]
fn every_environmental_condition_is_a_typed_error_and_the_world_ends_clean() {
    let mut wrong = vec![];
    let mut swept = 0;
    for row in rows().filter(|r| ["fs.", "os.", "shm.", "net.", "signals.", "random."].iter().any(|p| r.entry().starts_with(p))) {
        // A fault arms an errno, whichever of its conditions: one sweep per errno.
        let mut errnos: Vec<(&str, i32)> = row
            .conds()
            .iter()
            .filter(|c| c.class() == Class::Environmental)
            .map(|c| (c.code().split('/').next().unwrap_or_default(), c.errno()))
            .collect();
        errnos.dedup();
        for (code, errno) in errnos {
            let at = format!("{} {code}", row.entry());
            let w = match world(row.entry(), code, swept) {
                Ok(w) => w,
                Err(e) => {
                    wrong.push(format!("{at}: the world refused it: {e}"));
                    continue;
                }
            };
            swept += 1;
            let need = row.needs().iter().find(|(e, _)| *e == errno).map(|(_, n)| *n);
            let got = catch_unwind(AssertUnwindSafe(|| drive(&w, row.entry(), need)));
            match got {
                Err(_) => wrong.push(format!("{at}: panicked")),
                Ok(None) => {
                    wrong.push(format!("{}: no driver", row.entry()));
                    let _ = w.end_checks();
                    break;
                }
                Ok(Some(Err(e))) if e.raw_os_error() == Some(errno) => {}
                Ok(Some(r)) => wrong.push(format!("{at}: answered {r:?}")),
            }
            let end = w.end_checks();
            if !end.is_empty() {
                wrong.push(format!("{at}: end checks: {end:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} of {swept} conditions went wrong:\n{}", wrong.len(), wrong.join("\n"));
    assert!(swept > 250, "the sweep reached {swept} conditions");
}
