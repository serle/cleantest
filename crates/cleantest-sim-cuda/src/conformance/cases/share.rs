//! One allocation in two processes: exported, sent over a socket, opened, and written by both.

use std::{os::fd::AsRawFd as _, path::Path};

use cleantest_conformance::{Armed, Stop};
use devlib_cuda::abi::CUmemAllocationHandleType;
use worldports::{Clock as _, LibraryFd, Net as _, Os as _, World};

use super::memory::{Piece, kind, read_word};
use crate::conformance::bench::{APART, Bench, PATIENCE, calls, require};

const FIRST: u64 = 0x5eed;
const SECOND: u64 = 0xfeed;

fn socket<T>(what: &str, got: std::io::Result<Option<T>>) -> Result<T, Stop> {
    match got {
        Ok(Some(value)) => Ok(value),
        Ok(None) => Err(Stop::Failed(format!("{what}: nothing after {PATIENCE:?}"))),
        Err(e) => Err(Stop::Environment(format!("{what}: {e}"))),
    }
}

/// A kernel's store, ended.
fn store<A: Armed>(bench: &Bench<'_, A>, at: u64, value: u64) -> Result<(), Stop> {
    let stream = bench.stream(APART)?;
    bench.store(stream.stream, at, value)?;
    calls!(bench.gpu; cuStreamSynchronize(stream.stream) => SUCCESS;);
    Ok(())
}

pub(in crate::conformance) fn lend<A: Armed>(bench: &Bench<'_, A>, path: &Path) -> Result<(), Stop> {
    let w = bench.world();
    let (net, clock) = (w.net(), w.clock());
    let piece = Piece::made(bench, &kind(bench, CUmemAllocationHandleType::POSIX_FILE_DESCRIPTOR))?;
    store(bench, piece.at, FIRST)?;
    let fd = piece.descriptor()?;
    // SAFETY: the descriptor is open until this function returns.
    let ours = unsafe { LibraryFd::borrow_raw(fd.as_raw_fd()) };
    let listener = net
        .unix_seqpacket_listen(path, 1, &[])
        .map_err(|e| Stop::Environment(format!("no socket at {}: {e}", path.display())))?;
    // The other process starts the library first, which takes a real one a while.
    let (peer, _) = socket("the other process connects", net.unix_seqpacket_accept_by(&listener, clock.now() + PATIENCE * 4))?;
    socket("the descriptor is sent", net.send_fds_by(&peer, &[&ours], b"memory", clock.now() + PATIENCE))?;
    let mut said = [0; 8];
    let n = socket("the other process answers", net.recv_by(&peer, &mut said, clock.now() + PATIENCE))?;
    require(&said[..n] == b"written", || format!("the other process said {:?}", &said[..n]))?;
    let seen = read_word(bench, piece.at + 8)?;
    require(seen == SECOND, || format!("the other process's store left {seen:#x} here"))
}

pub(in crate::conformance) fn borrow<A: Armed>(bench: &Bench<'_, A>, path: &Path) -> Result<(), Stop> {
    let w = bench.world();
    let (net, clock) = (w.net(), w.clock());
    // The lender is a process of its own, and this one's clock may not move while it waits: the
    // tries are counted, and spaced in real time.
    let mut tries = (PATIENCE * 4).as_millis();
    let peer = loop {
        match net.unix_seqpacket_connect(path, &[]) {
            Ok(Some(peer)) => break peer,
            answer if tries == 0 => return socket("the lender listens", answer).map(drop),
            _ => std::thread::sleep(core::time::Duration::from_millis(1)),
        }
        tries -= 1;
    };
    let mut said = [0; 8];
    let (_, mut fds) = socket("the descriptor comes", net.recv_fds_by(&peer, &mut said, 1, clock.now() + PATIENCE))?;
    let fd = fds.pop().ok_or_else(|| Stop::Failed("no descriptor came".into()))?;
    let theirs = w.os().dup_cloexec_from(&fd, 0).map_err(|e| Stop::Environment(format!("no duplicate for the library: {e}")))?;
    let piece = Piece::opened(bench, theirs.as_raw_fd())?;
    let seen = read_word(bench, piece.at)?;
    require(seen == FIRST, || format!("the lender's store left {seen:#x} here"))?;
    store(bench, piece.at + 8, SECOND)?;
    socket("the answer is sent", net.send_by(&peer, b"written", clock.now() + PATIENCE))?;
    Ok(())
}
