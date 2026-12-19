//! Frames over several buffers: a pool whose buffers are small, and a split at a length.

use core::{ffi::CStr, ptr};

use cleantest_conformance::{Armed, Stop};
use devlib_dpdk::{Mempool, MempoolSpec, abi};

use crate::{
    conformance::bench::{Bench, PATIENCE, Shape, same},
    model::{BUFFER_SPLIT, SCATTER},
};

fn pool<A: Armed>(bench: &Bench<'_, A>, name: &'static CStr, room: u16) -> Result<Mempool<A::World>, Stop> {
    bench.new_pool(MempoolSpec {
        name,
        packets: 1023,
        cache: 0,
        private: 0,
        room,
        node: None,
    })
}

/// Sends a frame of each length and checks the buffers it comes in, `(pool, offset, length)`.
fn lands<A: Armed>(bench: &Bench<'_, A>, shape: &Shape, wanted: &[(usize, Vec<Place>)]) -> Result<(), Stop> {
    let running = bench.start(shape)?;
    for (len, buffers) in wanted {
        let sent = bench.far_sends(bench.address, 2, *len)?;
        let got = running.gets(2, PATIENCE)?;
        same("the frames", got.iter().map(|g| g.number).collect::<Vec<_>>(), sent)?;
        for g in got {
            let pieces: Vec<_> = g.pieces.iter().map(|p| (p.pool, p.offset, p.len)).collect();
            same(&format!("the buffers of {} bytes", g.len()), &pieces, buffers)?;
        }
    }
    Ok(())
}

type Place = (*mut abi::rte_mempool, u16, u16);

/// Puts the suite's own pool back on the queue, so a case's may go.
fn put_back<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    same("the queues' set-up", bench.set_up(&bench.plain()), Ok(()))
}

/// A pool whose buffers do not take the longest frame is refused as the queue is set up, where
/// nothing lets a frame scatter.
pub(super) fn small_buffers<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    for (name, room) in [(c"tiny", 192), (c"small", 640)] {
        let pool = pool(bench, name, room)?;
        let shape = Shape { pool: pool.as_ptr(), ..bench.plain() };
        let refusal = if bench.model.chains { -libc::EINVAL } else { -libc::ENOMEM };
        same(&format!("a queue of buffers of {room}"), bench.set_up(&shape), Err(("rx_queue_setup", refusal)))?;
    }
    Ok(())
}

/// A frame longer than a buffer takes several: headroom in the first alone where a descriptor is
/// made of several buffers, and in each where a frame takes several descriptors.
pub(super) fn scatter<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let room = if bench.model.chains { 1152 } else { 640 };
    let pool = pool(bench, c"scatter", room)?;
    let at = pool.as_ptr();
    let shape = Shape {
        pool: at,
        offloads: SCATTER,
        ..bench.plain()
    };
    let wanted = if bench.model.chains {
        vec![
            (1024, vec![(at, 128, 1024)]),
            (1025, vec![(at, 128, 1024), (at, 128, 1)]),
            (1514, vec![(at, 128, 1024), (at, 128, 490)]),
        ]
    } else {
        vec![
            (512, vec![(at, 128, 512)]),
            (513, vec![(at, 128, 512), (at, 0, 1)]),
            (1500, vec![(at, 128, 512), (at, 0, 640), (at, 0, 348)]),
        ]
    };
    lands(bench, &shape, &wanted)?;
    same("packets out of the pool after the stop", pool.in_use(), 0)?;
    put_back(bench)
}

/// A frame is split at a length over two pools by the one driver; the other takes the queue and
/// does not start. Without the offload that asks for it, both refuse the queue.
pub(super) fn split<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let heads = pool(bench, c"heads", 256)?;
    let segment = |mp, length| abi::rte_eth_rxseg {
        split: abi::rte_eth_rxseg_split { mp, length, offset: 0, proto_hdr: 0 },
    };
    let mut segments = [segment(heads.as_ptr(), 64), segment(bench.pool.as_ptr(), 0)];
    let mut conf = bench.info()?.default_rxconf;
    (conf.rx_seg, conf.rx_nseg) = (segments.as_mut_ptr(), 2);
    let shape = |offloads| Shape {
        pool: ptr::null_mut(),
        rx_conf: Some(abi::rte_eth_rxconf { offloads, ..conf }),
        ..bench.plain()
    };
    same("a split nobody asked for", bench.set_up(&shape(0)), Err(("rx_queue_setup", -libc::EINVAL)))?;
    if !bench.model.splits_at_length {
        same("the queues' set-up", bench.set_up(&shape(BUFFER_SPLIT)), Ok(()))?;
        same("the start", bench.start_code(), -libc::EIO)?;
        return put_back(bench);
    }
    same("a split with no scatter", bench.set_up(&shape(BUFFER_SPLIT)), Err(("rx_queue_setup", -libc::ENOMEM)))?;
    let (head, rest) = (heads.as_ptr(), bench.pool.as_ptr());
    let wanted = [
        (60, vec![(head, 128, 60)]),
        (64, vec![(head, 128, 64)]),
        (65, vec![(head, 128, 64), (rest, 0, 1)]),
        (606, vec![(head, 128, 64), (rest, 0, 542)]),
    ];
    lands(bench, &shape(BUFFER_SPLIT | SCATTER), &wanted)?;
    same("packets out of the pools after the stop", (heads.in_use(), bench.pool.in_use()), (0, 0))?;
    put_back(bench)
}
