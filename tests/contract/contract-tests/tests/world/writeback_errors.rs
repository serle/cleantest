//! The less obvious cases of the writeback-error model, each pinned to Linux's
//! answer: dirtiness is per page and a rewrite dirties a page whatever its bytes, an `msync`
//! retry is no way round a lost page, the error is reported once to every descriptor
//! (`errseq_t`), `ENOSPC` reverts the pages ext4 could not allocate, `O_DIRECT` bytes are not
//! page-cache bytes, and a park or kill refuses a transfer key at load.

use std::io::Write;

use cleantest_contract::SimWorld;
use worldports::{MapFlags, MsyncFlags, OpenOptions, Prot, prelude::*};

use crate::support::{expect, world_from};

/// `w` with `/d/a` holding `hello`, durable with its names.
fn prepared(w: SimWorld) -> SimWorld {
    w.fs().create_dir_all("/d").expect("mkdir");
    w.fs().write("/d/a", "hello").expect("a file");
    let f = w.fs().open("/d/a", OpenOptions::new().read(true)).expect("open");
    w.fs().sync_all(&f).expect("durable");
    for dir in ["/d", "/"] {
        let d = w.fs().open_dir(dir).expect("open_dir");
        w.fs().sync_all(&d).expect("names");
    }
    w
}

fn faulted(fault: &str, name: &str) -> SimWorld {
    prepared(world_from(&format!("faults: {{ {fault} }}"), name).expect("a world"))
}

fn read(w: &SimWorld, p: &str) -> String {
    w.fs().read_to_string(p).unwrap_or_else(|e| format!("errno {:?}", e.raw_os_error()))
}

fn errno<T>(r: std::io::Result<T>) -> Option<i32> {
    r.err().and_then(|e| e.raw_os_error())
}

/// The textbook recovery: rewrite the same bytes after the error, sync again. The rewrite
/// dirties the page, so the sync makes it durable.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_rewrite_of_the_same_bytes_after_the_error_is_made_durable() {
    let w = faulted("fs.sync_data: { fail: EIO, nth: 1 }", "b1");
    let fs = w.fs();
    fs.write("/d/a", "WORLD").expect("write");
    let f = fs.open("/d/a", OpenOptions::new().read(true)).expect("open");
    expect(&errno(fs.sync_data(&f))).eq(Some(libc::EIO));
    fs.write("/d/a", "WORLD").expect("the same bytes again");
    expect(&fs.sync_data(&f).is_ok()).eq(true);
    drop(f);
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("WORLD");
}

/// A page rewritten and synced after the error is the file's own again; a later return to
/// the bytes it held at the error is a write like any other.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn the_lost_record_ends_once_its_pages_are_rewritten() {
    let w = faulted("fs.sync_data: { fail: EIO, nth: 1 }", "b2");
    let fs = w.fs();
    fs.write("/d/a", "AAAAA").expect("write");
    let f = fs.open("/d/a", OpenOptions::new().read(true)).expect("open");
    expect(&fs.sync_data(&f).is_err()).eq(true);
    fs.write("/d/a", "BBBBB").expect("write");
    expect(&fs.sync_data(&f).is_ok()).eq(true);
    fs.write("/d/a", "AAAAA").expect("write");
    expect(&fs.sync_data(&f).is_ok()).eq(true);
    drop(f);
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("AAAAA");
}

/// One byte written in place dirties its whole page, which the next sync writes back.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_write_in_place_dirties_its_whole_page() {
    let w = faulted("fs.sync_data: { fail: EIO, nth: 1 }", "b5");
    let fs = w.fs();
    fs.write("/d/a", "WORLD").expect("write");
    let mut f = fs.open("/d/a", OpenOptions::new().read(true).write(true)).expect("open");
    expect(&fs.sync_data(&f).is_err()).eq(true);
    f.write_all(b"J").expect("one byte at 0");
    expect(&fs.sync_data(&f).is_ok()).eq(true);
    drop(f);
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("JORLD");
}

/// A page the error left lost stays lost while nothing rewrites it, whatever else is written
/// and synced: page 1 is rewritten, page 0 keeps its durable bytes.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn only_the_rewritten_pages_leave_the_lost_set() {
    let w = faulted("fs.sync_data: { fail: EIO, nth: 1 }", "pages");
    let fs = w.fs();
    let mut f = fs.open("/d/a", OpenOptions::new().read(true).write(true)).expect("open");
    f.write_all(&vec![b'x'; 2 * 4096]).expect("two pages");
    expect(&fs.sync_data(&f).is_err()).eq(true);
    {
        use std::io::{Seek, SeekFrom};
        f.seek(SeekFrom::Start(4096)).expect("seek");
    }
    f.write_all(b"y").expect("page 1 rewritten");
    expect(&fs.sync_data(&f).is_ok()).eq(true);
    drop(f);
    w.machine().crash();
    let b = w.fs().read("/d/a").expect("read");
    expect(&b.len()).eq(2 * 4096);
    expect(&&b[..5]).eq(&b"hello"[..]);
    expect(&b[5]).eq(0);
    expect(&b[4096]).eq(b'y');
    expect(&b[4097]).eq(b'x');
}

/// `errseq_t`: every descriptor open before the error reports it once; one opened after it
/// was reported does not.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn the_error_is_reported_once_to_every_descriptor_open_before_it() {
    let w = faulted("fs.sync_data: { fail: EIO, nth: 1 }", "b3");
    let fs = w.fs();
    let f1 = fs.open("/d/a", OpenOptions::new().read(true)).expect("open");
    let f2 = fs.open("/d/a", OpenOptions::new().read(true)).expect("open");
    fs.write("/d/a", "WORLD").expect("write");
    expect(&errno(fs.sync_data(&f1))).eq(Some(libc::EIO));
    let f3 = fs.open("/d/a", OpenOptions::new().read(true)).expect("open after the error was seen");
    expect(&errno(fs.sync_data(&f2))).eq(Some(libc::EIO));
    expect(&fs.sync_data(&f2).is_ok()).eq(true);
    expect(&fs.sync_data(&f1).is_ok()).eq(true);
    expect(&fs.sync_data(&f3).is_ok()).eq(true);
}

/// An `EIO` at `msync` loses the mapped pages it covered; a retried `msync` answers `Ok`
/// and does not make them durable.
#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn a_retried_msync_after_a_writeback_error_does_not_bring_the_pages_back() {
    let w = faulted("os.msync: { fail: EIO, nth: 1 }", "b4");
    let (fs, os) = (w.fs(), w.os());
    fs.write("/d/m", vec![b'o'; 4096]).expect("one page");
    {
        let f = fs.open("/d/m", OpenOptions::new().read(true).write(true)).expect("open");
        fs.sync_all(&f).expect("durable");
        let m = os.mmap_file(&f, 0, 4096, Prot::READ_WRITE, MapFlags::SHARED).expect("mmap_file");
        // SAFETY: one writable page this test alone maps.
        unsafe { m.as_ptr().write_bytes(b'n', 4096) };
        expect(&errno(os.msync(&m, 0..4096, MsyncFlags::SYNC))).eq(Some(libc::EIO));
        expect(&os.msync(&m, 0..4096, MsyncFlags::SYNC).is_ok()).eq(true);
    }
    fs.sync_all(&fs.open_dir("/d").expect("open_dir")).expect("its name");
    w.machine().crash();
    expect(&fs.read("/d/m").expect("read")[0]).eq(b'o');
}

/// A store through the mapping after the error dirties the page again: the next `msync` makes
/// it durable (the one place the model compares contents, as it cannot see a store).
#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn a_store_through_the_mapping_after_the_error_is_made_durable() {
    let w = faulted("os.msync: { fail: EIO, nth: 1 }", "store");
    let (fs, os) = (w.fs(), w.os());
    fs.write("/d/m", vec![b'o'; 4096]).expect("one page");
    {
        let f = fs.open("/d/m", OpenOptions::new().read(true).write(true)).expect("open");
        fs.sync_all(&f).expect("durable");
        let m = os.mmap_file(&f, 0, 4096, Prot::READ_WRITE, MapFlags::SHARED).expect("mmap_file");
        // SAFETY: one writable page this test alone maps.
        unsafe { m.as_ptr().write_bytes(b'n', 4096) };
        expect(&os.msync(&m, 0..4096, MsyncFlags::SYNC).is_err()).eq(true);
        // SAFETY: as above.
        unsafe { m.as_ptr().write_bytes(b's', 1) };
        expect(&os.msync(&m, 0..4096, MsyncFlags::SYNC).is_ok()).eq(true);
    }
    fs.sync_all(&fs.open_dir("/d").expect("open_dir")).expect("its name");
    w.machine().crash();
    let b = fs.read("/d/m").expect("read");
    expect(&(b[0], b[1])).eq((b's', b'n'));
}

/// m1: `ENOSPC` at writeback is a failed allocation: ext4 invalidates the pages, so the file
/// reads its durable bytes again, and nothing of the write survives.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn an_enospc_at_writeback_reverts_the_pages() {
    let w = faulted("fs.sync_data: { fail: ENOSPC, nth: 1 }", "m1");
    let fs = w.fs();
    fs.write("/d/a", "WORLD").expect("write");
    let f = fs.open("/d/a", OpenOptions::new().read(true)).expect("open");
    expect(&errno(fs.sync_data(&f))).eq(Some(libc::ENOSPC));
    expect(&read(&w, "/d/a")).eq("hello");
    expect(&fs.sync_data(&f).is_ok()).eq(true);
    drop(f);
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("hello");
}

/// m2: bytes written with `O_DIRECT` never sat in the page cache, so an error loses none of
/// them, and a later sync keeps them.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn o_direct_bytes_are_not_lost_to_a_writeback_error() {
    let w = faulted("fs.sync_data: { fail: EIO, nth: 1 }", "m2");
    let fs = w.fs();
    let page = vec![b'D'; 4096];
    {
        let mut d = fs.open("/d/a", OpenOptions::new().write(true).custom_flags(libc::O_DIRECT)).expect("open O_DIRECT");
        d.write_all(&page).expect("a direct page");
    }
    let f = fs.open("/d/a", OpenOptions::new().read(true)).expect("open");
    expect(&errno(fs.sync_data(&f))).eq(Some(libc::EIO));
    expect(&fs.sync_data(&f).is_ok()).eq(true);
    drop(f);
    w.machine().crash();
    expect(&fs.read("/d/a").expect("read")).eq(page);
}

/// m3: a park or kill takes one action, so a transfer key beside it is refused, never ignored.
#[test]
fn a_park_or_kill_refuses_a_transfer_key() {
    for y in [
        "faults: { fs.write: { park: true, of: c, short: 3 } }",
        "faults: { net.recv_fds: { kill: true, of: c, truncate: fds } }",
    ] {
        let e = world_from(y, "i1").map(drop).expect_err("refused").to_string();
        expect(&e.contains("a fault takes one action")).eq(true);
    }
    assert!(world_from("faults: { fs.write: { park: true, of: c, optional: true } }", "i1").is_ok());
}
