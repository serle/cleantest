//! The transfer faults: `short: <bytes>` cuts what one read or write
//! moves, and `truncate: fds` drops a received message's descriptors as `MSG_CTRUNC` reports.

use std::io::{Read, Write};

use cleantest::prelude::*;
use worldports::{FdsTruncated, MemfdFlags, OpenOptions, ReceivedFdOf, Timestamp, prelude::*};

use crate::support::caught;

#[test]
fn a_short_read_moves_at_most_its_bytes_and_a_loop_still_reads_the_whole_file() {
    let s = Scenario::from_yaml("world:\n  fs: { files: { /book: \"4800\" } }\n  faults: { fs.file.read: { short: 2 } }\nchecks: { book: \"4800\" }");
    let w = s.world();
    let mut f = w.fs().open("/book", OpenOptions::new().read(true)).expect("open");
    let mut buf = [0_u8; 8];
    let first = f.read(&mut buf).expect("the first read");
    expect(&first).is("2");
    let mut book = buf[..first].to_vec();
    loop {
        let n = f.read(&mut buf).expect("a read");
        if n == 0 {
            break;
        }
        book.extend_from_slice(&buf[..n]);
    }
    s.check("book", &String::from_utf8(book).expect("UTF-8"));
    expect(&w.journal().lines().iter().any(|l| l.starts_with("fs.file.read /book short 2 of 8"))).is("true");
}

#[test]
fn a_short_write_moves_its_first_bytes_once() {
    let s = Scenario::from_yaml("world:\n  fs: { files: { /book: \"\" } }\n  faults: { fs.file.write: { short: 1, nth: 1 } }\nchecks: { moved: [1, 3] }");
    let w = s.world();
    let mut f = w.fs().open("/book", OpenOptions::new().write(true)).expect("open");
    let moved = vec![f.write(b"480").expect("the short write"), f.write(b"800").expect("a whole write")];
    s.check("moved", &moved);
}

#[test]
fn a_truncated_receive_delivers_the_bytes_and_drops_the_descriptors() {
    let s = Scenario::from_yaml("world:\n  faults: { net.recv_fds: { truncate: fds } }\nchecks: { cut: [2, 0] }");
    let w = s.world();
    let (a, b) = w.net().unix_seqpacket_pair().expect("unix_seqpacket_pair");
    let fd = w.os().memfd_create(c"quotes", MemfdFlags::CLOEXEC).expect("memfd_create");
    w.net().send_fds(&a, &[&fd], b"hi").expect("send_fds");
    let mut buf = [0_u8; 8];
    let e = w.net().recv_fds_by(&b, &mut buf, 4, Timestamp::MAX).expect_err("MSG_CTRUNC");
    let cut = e
        .get_ref()
        .and_then(|e| e.downcast_ref::<FdsTruncated<ReceivedFdOf<SimWorld>>>())
        .map(|t| vec![t.bytes, t.fds.len()])
        .expect("the truncation");
    s.check("cut", &cut);
}

#[test]
fn a_transfer_fault_on_a_call_it_cannot_cut_is_refused_at_load() {
    for (fault, says) in [
        ("fs.rename: { short: 2 }", "`short:` applies to a call that transfers bytes: fs.file.read, fs.file.write, net.recv_fds"),
        ("fs.file.read: { short: 0 }", "a short transfer moves at least one byte"),
        ("net.recv_fds: { truncate: bytes }", "`truncate: fds` applies to `net.recv_fds`"),
        ("fs.file.read: { short: 2, fail: EIO }", "a fault is one action"),
    ] {
        let m = caught(|| drop(Scenario::from_yaml(&format!("world: {{ faults: {{ {fault} }} }}\nchecks: {{ x: 1 }}"))));
        expect(&m).contains_substring(says);
    }
}
