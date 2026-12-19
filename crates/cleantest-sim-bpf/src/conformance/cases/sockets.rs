//! A map of `AF_XDP` sockets, and the frames a program hands them.

use core::time::Duration;

use cleantest_conformance::Stop;
use devlib_bpf::{MapError, Object, XskMap, abi::bpf_map_type, codes};
use worldports::{Clock as _, Frames, Net as _, Received, World, XdpBind, XdpRx as _, XdpUmem as _, XdpUmemConfig};

use super::{Bench, failed, maps::answer, require, same};
use crate::conformance::{
    Judged,
    frame::{self, Ask},
};

type Umem<W> = worldports::XdpUmemOf<W>;
type Halves<W> = (<<W as World>::Net as worldports::Net>::XdpRx, <<W as World>::Net as worldports::Net>::XdpTx);

/// A socket on the port's queue, with chunks to receive into.
struct Near<W: World> {
    umem: Umem<W>,
    halves: Halves<W>,
    spare: Frames<64>,
}

impl<W: World> Near<W> {
    /// Binds to `queue`; a socket an earlier case closed may still have it for a moment.
    fn new(w: &W, port: u32, queue: u32) -> Result<Self, Stop> {
        let umem = w.net().xdp_umem(&XdpUmemConfig::default()).map_err(|e| failed("a UMEM")(&e))?;
        let until = w.clock().now() + Duration::from_secs(5);
        let halves = loop {
            match w.net().xdp_bind(&umem, &XdpBind::new(port, queue)) {
                Ok(halves) => break halves,
                Err(e) if e.raw_os_error() == Some(libc::EBUSY) && w.clock().now() < until => {
                    w.clock().sleep_by(w.clock().now() + Duration::from_millis(2));
                }
                Err(e) => return Err(failed("a socket on the port")(&e)),
            }
        };
        let mut spare = Frames::new(&umem);
        let issued = umem.issue(&mut spare);
        let mut near = Self { umem, halves, spare };
        same("the chunks given to the socket", &near.halves.0.fill(&mut near.spare), &issued)?;
        Ok(near)
    }

    /// The frames that come: waits for `want`, and then a little longer for one too many.
    fn received(&mut self, w: &W, want: usize) -> Result<Vec<(u64, u8)>, Stop> {
        let mut got = Received::<64>::new(&self.umem);
        let mut came = Vec::new();
        let mut until = w.clock().now() + Duration::from_secs(2);
        let mut full = false;
        loop {
            let now = w.clock().now();
            if came.len() >= want && !full {
                (full, until) = (true, now + Duration::from_millis(50));
            }
            if now >= until {
                return Ok(came);
            }
            if self.halves.0.receive(&mut got) == 0 {
                w.clock().sleep_by(now + Duration::from_millis(1));
            }
            while let Some(f) = got.pop() {
                came.extend(frame::read(f.bytes(&self.umem)));
                let _ = self.spare.push(f.into_frame());
            }
        }
    }
}

fn sockets<'o, A: Judged>(bench: &Bench<'_, A>, object: &'o Object<A::World>) -> Result<XskMap<'o>, Stop> {
    object.xsk_map(&bench.lib, c"xsks").map_err(|e| failed("the map of sockets")(&e))
}

/// The map takes bound `AF_XDP` sockets alone, and gives none back.
pub(super) fn map<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let object = bench.loaded()?;
    let w = bench.armed.world();
    let other = object.xsk_map(&bench.lib, c"seen");
    let told = matches!(other, Err(MapError::NotSocketMap { kind, .. }) if kind == bpf_map_type::ARRAY);
    require(told, || "an array was taken for a map of sockets".into())?;
    let xsks = sockets(bench, &object)?;
    let near = Near::new(w, bench.port, bench.rig.queue)?;
    let (no, past) = (codes::EOPNOTSUPP.get(), codes::E2BIG.get());
    let set = |slot, socket: &_| answer(&xsks.set(&bench.lib, slot, socket));
    same("a socket in its slot, twice", &(set(0, &near.halves.0), set(0, &near.halves.0)), &(0, 0))?;
    same("a slot past the end", &set(64, &near.halves.0), &past)?;

    let write = |fd: i32| {
        let (key, fd) = (1_u32.to_ne_bytes(), fd.to_ne_bytes());
        // SAFETY: a map of the loaded object, and a key and a value of four bytes.
        unsafe { bench.lib.bpf_map__update_elem(xsks.as_map().as_ptr(), key.as_ptr().cast(), 4, fd.as_ptr().cast(), 4, 0) }
    };
    let file = std::fs::File::open("/dev/null").map_err(|e| failed("a file")(&e))?;
    let socket = std::os::unix::net::UnixDatagram::unbound().map_err(|e| failed("a socket")(&e))?;
    let number = |fd: &dyn std::os::fd::AsRawFd| fd.as_raw_fd();
    same("a descriptor that is closed", &write(-1), &-codes::EBADF.get())?;
    same("a file's", &write(number(&file)), &-libc::ENOTSOCK)?;
    same("another socket's", &write(number(&socket)), &-no)?;

    let mut word = [0; 4];
    let read = xsks.as_map().lookup(&bench.lib, &[0; 4], &mut word);
    same("a socket read back", &answer(&read), &no)?;
    let clear = |slot| answer(&xsks.clear(&bench.lib, slot));
    same("a slot cleared, twice, and one past the end", &[clear(0), clear(0), clear(64)], &[0, 0, codes::EINVAL.get()])
}

/// A frame goes to the socket in its queue's slot, and only while it is there.
pub(super) fn redirect<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let object = bench.loaded()?;
    let w = bench.armed.world();
    let queue = bench.rig.queue;
    let on = bench.attached(&object, c"way")?;
    let mut near = Near::new(w, bench.port, queue)?;
    let xsks = sockets(bench, &object)?;
    // Bound, and in no slot: the socket gets nothing.
    let sent = (bench.send(Ask::SocketOrPass), 1);
    bench.came("a bound socket in no slot", &[sent], &[])?;
    // In the slot of another queue: the same.
    same("another queue's slot", &answer(&xsks.set(&bench.lib, queue + 1, &near.halves.0)), &0)?;
    let sent = (bench.send(Ask::SocketOrPass), 1);
    bench.came("a socket in another queue's slot", &[sent], &[])?;

    same("the queue's slot", &answer(&xsks.set(&bench.lib, queue, &near.halves.0)), &0)?;
    let asks = [Ask::SocketOrPass, Ask::Pass, Ask::SocketOrDrop, Ask::SendBack, Ask::SocketOrPass, Ask::Drop];
    let sent = asks.map(|ask| (bench.send(ask), 1));
    same("the frames the socket got", &near.received(w, 3)?, &vec![sent[0], sent[2], sent[4]])?;
    bench.came("beside a socket", &[sent[1]], &[sent[3]])?;

    same("the slot cleared", &answer(&xsks.clear(&bench.lib, queue)), &0)?;
    let sent = [Ask::SocketOrPass, Ask::SocketOrDrop].map(|ask| (bench.send(ask), 1));
    bench.came("after the slot was cleared", &sent[..1], &[])?;
    same("the frames the socket got after", &near.received(w, 0)?, &Vec::new())?;
    bench.detached(on)
}

/// A socket gets the frames of the queue it is bound to and no others: a frame of another queue
/// that the program hands it is lost, whatever the program says of an empty slot.
pub(super) fn other_queue<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let object = bench.loaded()?;
    let w = bench.armed.world();
    let queue = bench.rig.queue;
    let umem = w.net().xdp_umem(&XdpUmemConfig::default()).map_err(|e| failed("a UMEM")(&e))?;
    let beside = w.net().xdp_bind(&umem, &XdpBind::new(bench.port, queue + 1));
    if beside.is_err_and(|e| e.raw_os_error() == Some(codes::EINVAL.get())) {
        return Err(Stop::Absent(format!("the port has no queue {}", queue + 1)));
    }
    drop(umem);
    let on = bench.attached(&object, c"way")?;
    let mut near = Near::new(w, bench.port, queue + 1)?;
    let xsks = sockets(bench, &object)?;
    same("the queue's slot", &answer(&xsks.set(&bench.lib, queue, &near.halves.0)), &0)?;
    let asks = [Ask::SocketOrPass, Ask::SocketOrDrop, Ask::Pass];
    let sent = asks.map(|ask| (bench.send(ask), 1));
    bench.came("beside a socket of another queue", &sent[2..], &[])?;
    same("the frames the socket got", &near.received(w, 0)?, &Vec::new())?;
    bench.detached(on)
}

/// The kernel takes a socket out of its slot when it is closed.
pub(super) fn closed<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let object = bench.loaded()?;
    let on = bench.attached(&object, c"way")?;
    let near = Near::new(bench.armed.world(), bench.port, bench.rig.queue)?;
    let xsks = sockets(bench, &object)?;
    same("the queue's slot", &answer(&xsks.set(&bench.lib, bench.rig.queue, &near.halves.0)), &0)?;
    drop(near);
    let sent = (bench.send(Ask::SocketOrPass), 1);
    bench.came("a closed socket", &[sent], &[])?;
    bench.detached(on)
}
