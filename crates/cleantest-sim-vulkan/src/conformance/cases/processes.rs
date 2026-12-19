//! One allocation in two processes: lent with its timeline over a socket, written by one while
//! the other watches, and read once it is said to be whole. The turns go over the socket, since two
//! processes of a simulated world do not share a clock to wait by.

use core::time::Duration;
use std::{io, path::Path, thread::sleep};

use cleantest_conformance::{Armed, Stop};
use devlib_vulkan::{Exports, Memory, OpaqueImport, Properties, Semaphore, Timeline, abi::VkExternalMemoryHandleTypeFlags as Handles};
use worldports::{Clock as _, Net as _, OpaqueFd, Os as _, ShareFds, World};

use super::memory::{contents, filled};
use crate::conformance::bench::{Bench, PATIENCE, made, require};

const SIZE: u64 = 1 << 20;
const ROUNDS: u32 = 8;

fn socket<T>(what: &str, got: io::Result<Option<T>>) -> Result<T, Stop> {
    match got {
        Ok(Some(value)) => Ok(value),
        Ok(None) => Err(Stop::Failed(format!("{what}: nothing after {PATIENCE:?}"))),
        Err(e) => Err(Stop::Environment(format!("{what}: {e}"))),
    }
}

/// Lends the memory, then writes it once for each turn the borrower gives back.
pub(in crate::conformance) fn lend<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>, path: &Path) -> Result<(), Stop> {
    let w = bench.world();
    let (net, clock) = (w.net(), w.clock());
    let program = bench.program()?;
    let (area, turn) = (program.local(SIZE, Exports::OPAQUE_FD)?, program.timeline()?);
    filled(&program, &area, 0)?;
    let memory = made("the memory's export", area.memory.export_opaque_fd())?;
    let timeline = made("the timeline's export", turn.export_opaque_fd())?;
    let listener = net
        .unix_seqpacket_listen(path, 1, &[])
        .map_err(|e| Stop::Environment(format!("no socket at {}: {e}", path.display())))?;
    // The other process starts the library first, which takes a real one a while.
    let (peer, _) = socket("the other process connects", net.unix_seqpacket_accept_by(&listener, clock.now() + PATIENCE * 4))?;
    socket("the descriptors are sent", net.send_fds_by(&peer, &[&memory, &timeline], b"memory", clock.now() + PATIENCE))?;
    for round in 1..=ROUNDS {
        let command = program.begin()?;
        program.fill(command, &area, (0, SIZE), round);
        program.in_order(command, &area);
        let (written, read) = (u64::from(round) * 2 - 1, u64::from(round) * 2);
        program.submit(command, &[], &[(turn.as_ptr(), written)])?;
        program.comes(&turn, written)?;
        socket("the turn is given", net.send_by(&peer, b"written", clock.now() + PATIENCE))?;
        let mut said = [0; 8];
        let n = socket("the turn comes back", net.recv_by(&peer, &mut said, clock.now() + PATIENCE))?;
        require(&said[..n] == b"read", || format!("the other process said {:?}", &said[..n]))?;
        let seen = turn.value();
        require(seen == Ok(read), || format!("round {round}: the timeline the other process signalled to {read} is at {seen:?}"))?;
    }
    Ok(())
}

pub(in crate::conformance) fn borrow<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>, path: &Path) -> Result<(), Stop> {
    let w = bench.world();
    let (net, clock) = (w.net(), w.clock());
    // The lender is a process of its own, and this one's clock may not move while it waits: the
    // tries are counted, and spaced in real time.
    let mut tries = (PATIENCE * 4).as_millis();
    let peer = loop {
        match net.unix_seqpacket_connect(path, &[]) {
            Ok(Some(peer)) => break peer,
            answer if tries == 0 => return socket("the lender listens", answer).map(drop),
            _ => sleep(Duration::from_millis(1)),
        }
        tries -= 1;
    };
    let mut said = [0; 8];
    let (_, fds) = socket("the descriptors come", net.recv_fds_by(&peer, &mut said, 2, clock.now() + PATIENCE))?;
    let mut ours = Vec::new();
    for fd in &fds {
        ours.push(w.os().dup_cloexec(fd).map_err(|e| Stop::Environment(format!("no duplicate: {e}")))?);
    }
    let (Some(timeline), Some(memory)) = (ours.pop(), ours.pop()) else {
        return Err(Stop::Failed("fewer than two descriptors came".into()));
    };
    let program = bench.program()?;
    let import = OpaqueImport {
        fd: OpaqueFd::new(memory),
        size: SIZE,
        memory_type: program.memory_type(SIZE, Exports::OPAQUE_FD, Properties::DEVICE_LOCAL)?,
    };
    // SAFETY: the lender runs this suite on the same card: the length and the type are its own.
    let memory = made("the memory's import", unsafe { Memory::import_opaque_fd(&program.device, import) })?;
    // SAFETY: the second descriptor is the lender's timeline.
    let timeline = unsafe { OpaqueFd::new(timeline).label::<Timeline>() };
    // SAFETY: as above.
    let turn = made("the timeline's import", unsafe { Semaphore::import_opaque_fd(&program.device, timeline) })?;
    let area = program.over(memory, SIZE, Handles::OPAQUE_FD_BIT)?;
    for round in 1..=ROUNDS {
        // A look while the lender may be writing: each word is of this round or the last.
        let early = contents(&program, &area)?;
        require(early.iter().all(|w| *w == round || *w == round - 1), || format!("round {round}: a word of neither round"))?;
        let mut said = [0; 8];
        socket("the turn comes", net.recv_by(&peer, &mut said, clock.now() + PATIENCE))?;
        let at = turn.value();
        require(at == Ok(u64::from(round) * 2 - 1), || format!("round {round}: the lender's timeline is at {at:?}"))?;
        let seen = contents(&program, &area)?;
        require(seen.iter().all(|w| *w == round), || format!("round {round}: the lender said it was written, and it was not"))?;
        // SAFETY: the lender signals the next value once it is told of this one.
        made("a signal", unsafe { turn.signal(u64::from(round) * 2) })?;
        socket("the turn goes back", net.send_by(&peer, b"read", clock.now() + PATIENCE))?;
    }
    Ok(())
}
