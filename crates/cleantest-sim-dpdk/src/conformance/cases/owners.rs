//! The last cases ([`last`]): devlib's owners over the port and the program's memory, whose end
//! is the port's and then the environment's.

use core::num::NonZeroUsize;
use std::io;

use cleantest_conformance::{Armed, Stop};
use devlib_dpdk::{Eal, External, ExternalPoolSpec, Mempool, Packets, Port, PortSpec, RxQueue, TxQueue, abi, rte_dev_dma_unmap, rte_eth_dev_configure};
use worldports::{Call as _, World};

use super::memory::{BYTES, pages};
use crate::conformance::{
    bench::{Bench, PATIENCE, RING, require, same},
    frame,
};

/// The cases that end what they are given, in order: the port is closed, and the environment
/// cleaned up.
pub(crate) fn last<A: Armed>(bench: Bench<'_, A>) -> Vec<(&'static str, Result<(), Stop>)> {
    let refused = refused_start(&bench);
    let owned = match start(&bench) {
        Ok(port) => {
            let shared = shared_memory(&bench, &port);
            let sent = from_the_programs_memory(&bench, &port);
            vec![("dpdk_shared_mapping", shared), ("dpdk_owned_port", sent.and_then(|pool| close(&bench, port, &pool)))]
        }
        Err(stop) => vec![("dpdk_owned_port", Err(stop))],
    };
    let mut ends = vec![("dpdk_start_refused", refused)];
    ends.extend(owned);
    ends.push(("dpdk_environment_ends", end(bench)));
    ends
}

/// A pool over the program's memory.
const SPEC: ExternalPoolSpec<'static> = ExternalPoolSpec {
    name: c"own",
    packets: 511,
    cache: 0,
    private: 0,
    room: 2176,
    node: None,
};

type Owned<W> = (Port<W>, External<W, worldports::MappingOf<W>>);

fn failed(what: &str) -> impl FnOnce(&io::Error) -> Stop {
    move |e| Stop::Failed(format!("{what}: {e}"))
}

fn spec<'a, W: World>(id: u16, conf: &'a abi::rte_eth_conf, rx: &'a [RxQueue<'a, W>]) -> PortSpec<'a, W> {
    const TX: [TxQueue<'static>; 1] = [TxQueue {
        descriptors: RING,
        node: None,
        conf: None,
    }];
    PortSpec { id, conf, rx, tx: &TX }
}

const fn queue<W: World>(pool: &Mempool<W>) -> RxQueue<'_, W> {
    RxQueue {
        descriptors: RING,
        node: None,
        conf: None,
        pool,
        split: None,
    }
}

/// A start the world refuses at its first call leaves the port as it was.
fn refused_start<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let conf = abi::rte_eth_conf::default();
    let rx = [queue(&bench.pool)];
    bench.armed.refuse_next(rte_eth_dev_configure::ENTRY, "EIO");
    // SAFETY: the suite alone uses the port, which is stopped.
    let answer = unsafe { Port::start(&bench.dpdk, &bench.eal, spec(bench.port, &conf, &rx)) };
    let refused = answer.err().and_then(|e| e.error().raw_os_error());
    same("the refused start", refused, Some(libc::EIO))?;
    same("the queues' set-up after it", bench.set_up(&bench.plain()), Ok(()))
}

/// The port, started by its owner on a pool in the program's memory.
fn start<A: Armed>(bench: &Bench<'_, A>) -> Result<Owned<A::World>, Stop> {
    let (dpdk, eal) = (&bench.dpdk, &bench.eal);
    let memory = External::register(dpdk, eal, pages(bench.world())?, 4096).map_err(|e| failed("the registration")(e.error()))?;
    let conf = abi::rte_eth_conf::default();
    let rx = [queue(&bench.pool)];
    // SAFETY: the suite alone uses the port, which is stopped.
    let port = unsafe { Port::start(dpdk, eal, spec(bench.port, &conf, &rx)) }.map_err(|e| failed("the port's start")(e.error()))?;
    bench.link_settles()?;
    Ok((port, memory))
}

/// A range mapped twice, and shared with another library that reaches it, stays mapped until the
/// last of them lets it go: each mapping is undone then, and not before.
fn shared_memory<A: Armed>(bench: &Bench<'_, A>, (port, memory): &Owned<A::World>) -> Result<(), Stop> {
    let unmapped = || bench.armed.told(rte_dev_dma_unmap::ENTRY).entered;
    let before = unmapped();
    let map = || memory.dma_map(&bench.dpdk, port).map_err(|e| Stop::Failed(format!("the mapping: {e}")));
    let (one, other) = (map()?, map()?);
    let len = NonZeroUsize::new(BYTES).expect("invariant: not zero");
    let elsewhere = bench.eal.share(memory.as_ptr(), len).map_err(|e| Stop::Failed(format!("the share: {e}")))?;
    drop(one);
    same("unmappings, one of the mappings gone", unmapped() - before, 0)?;
    drop(other);
    same("unmappings, both gone and the range still shared", unmapped() - before, 0)?;
    drop(elsewhere);
    same("unmappings, nobody left", unmapped() - before, 2)
}

/// A pool in the program's memory has its buffers there, and the port sends from them. It answers
/// the pool, some of whose packets the port still has.
fn from_the_programs_memory<A: Armed>(bench: &Bench<'_, A>, (port, memory): &Owned<A::World>) -> Result<Mempool<A::World>, Stop> {
    let dpdk = &bench.dpdk;
    let pool = Mempool::over(dpdk, memory, SPEC).map_err(|e| failed("the pool")(e.error()))?;
    let lcore = devlib_dpdk::per_lcore__lcore_id::resolve(bench.world()).map_err(|e| Stop::Failed(format!("the lcore's number: {e}")))?;
    let map = memory.dma_map(dpdk, port).map_err(|e| Stop::Failed(format!("the mapping: {e}")))?;
    let mut packets = Packets::<_, 4>::new(dpdk);
    // SAFETY: the number is the calling thread's.
    same("packets of the pool", unsafe { packets.allocate(dpdk, &lcore, &pool) }, 0)?;
    let range = memory.as_ptr().addr()..memory.as_ptr().addr() + memory.len();
    let numbers: Vec<u32> = bench.numbers(4).collect();
    for (m, number) in packets.as_slice().iter().zip(&numbers) {
        // SAFETY: a fresh packet of the suite's alone.
        let m = unsafe { &mut **m };
        require(range.contains(&m.buf_addr.addr()), || format!("a buffer at {:p} is outside the range", m.buf_addr))?;
        (m.data_len, m.pkt_len) = (100, 100);
        // SAFETY: the bytes are inside the packet's buffer.
        unsafe { m.data_mut() }.copy_from_slice(&frame::frame(frame::EVERYBODY, *number, 100));
    }
    // SAFETY: the port is started with one transmit queue, and the suite alone uses it.
    same("packets taken", unsafe { packets.send(dpdk, port.id(), 0) }, 4)?;
    let wanted = numbers.iter().map(|n| (*n, 100)).collect();
    same("the frames at the far end", bench.far_gets(numbers[0], 4, 100, PATIENCE)?, wanted)?;
    // The card is done with them: the mapping, which holds the port, may go before it.
    drop(map);
    Ok(pool)
}

/// The owner's close gives everything back, and the port's number is nobody's after it.
fn close<A: Armed>(bench: &Bench<'_, A>, (port, memory): Owned<A::World>, pool: &Mempool<A::World>) -> Result<(), Stop> {
    let id = port.id();
    port.close().map_err(|e| Stop::Failed(format!("the close: {e}")))?;
    let mut info = abi::rte_eth_dev_info::default();
    // SAFETY: the call checks the number, and `info` is valid for the write.
    same("the closed port's facts", unsafe { bench.dpdk.rte_eth_dev_info_get(id, &raw mut info) }, -libc::ENODEV)?;
    // SAFETY: the call checks the number.
    same("a second close", unsafe { bench.dpdk.rte_eth_dev_close(id) }, -libc::ENODEV)?;
    same("packets out of the two pools", (bench.pool.in_use(), pool.in_use()), (0, 0))?;
    drop(memory);
    Ok(())
}

/// The environment ends once everything in it has, and does not start again.
fn end<A: Armed>(bench: Bench<'_, A>) -> Result<(), Stop> {
    let Bench { dpdk, far, pool, eal, .. } = bench;
    drop((far, pool));
    eal.cleanup().map_err(|e| Stop::Failed(format!("the clean-up: {}", e.error())))?;
    // SAFETY: the environment ended, and a second start is refused before it does anything.
    let again = unsafe { Eal::init(&dpdk, &["--in-memory"]) };
    same("a second start", again.err().and_then(|e| e.error().raw_os_error()), Some(libc::EALREADY))
}
