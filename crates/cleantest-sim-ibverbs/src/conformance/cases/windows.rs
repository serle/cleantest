//! A type 2 memory window: the peer's reach to part of a registration, under a key of its own.

use cleantest_conformance::{Armed, Stop};
use devlib_ibverbs::abi::{ibv_access_flags, ibv_wc_opcode, ibv_wc_status, ibv_wr_opcode};
use devlib_ibverbs::{Mw, inc_rkey};
use worldports::World;

use crate::conformance::cases::traffic::pattern;
use crate::conformance::link::{End, LinkSpec, require};
use crate::conformance::memory::{Lent, Memory};
use crate::conformance::suite::Bench;
use crate::conformance::tables::WindowOps;

const OK: ibv_wc_status = ibv_wc_status::SUCCESS;
const EOPNOTSUPP: i32 = 95;

/// A window of `owner`'s domain; absent where the provider makes none.
fn window<A: Armed>(bench: &Bench<'_, A>, owner: &End<'_, A::World>) -> Result<Mw<A::World>, Stop> {
    let context = owner.side.pd.device().context().as_ptr();
    // SAFETY: the context is open, and the link's side holds it.
    let ops = unsafe { bench.verbs.resolve_for::<WindowOps>(context) }.map_err(|e| Stop::Absent(format!("the provider has no window functions: {e}")))?;
    // SAFETY: the functions are the domain's device's.
    unsafe { Mw::new(&ops, &owner.side.pd) }.map_err(|e| match e.error().raw_os_error() {
        Some(EOPNOTSUPP) => Stop::Absent("the provider allocates no type 2 window".into()),
        _ => Stop::Failed(format!("a window: {}", e.error())),
    })
}

/// Binds `window` to `range` under `key`.
fn bind<W: World>(owner: &End<'_, W>, window: &Mw<W>, key: u32, range: Lent) -> Result<(), Stop> {
    // SAFETY: the functions are this device's, and the range outlives the window's use.
    let answer = unsafe { owner.done.post_bind(&owner.side.ops, owner.qp(), window, key, range) };
    answer.map_err(|e| Stop::Failed(format!("a bind was not posted: {e}")))?;
    let (_, record) = owner.expect("a bind", OK)?;
    require(record.wc.opcode == ibv_wc_opcode::BIND_MW, || format!("a bind completed as {:?}", record.wc.opcode))
}

/// A registration is let go although a window is bound to it, and the window reaches nothing
/// from then on.
pub(super) fn outlives_its_memory<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const LEN: usize = 256;
    let link = bench.link(LinkSpec::default())?;
    let (owner, peer) = (&link.a, &link.b);
    let access = ibv_access_flags::LOCAL_WRITE | ibv_access_flags::MW_BIND;
    let memory = Memory::register(&bench.verbs, &owner.side.pd, access)?;
    let window = window(bench, owner)?;
    let (range, key) = (memory.lend(0, LEN), inc_rkey(window.rkey()));
    bind(owner, &window, key, range)?;
    peer.memory.write(0, &pattern(1, LEN));
    peer.remote(ibv_wr_opcode::RDMA_WRITE, peer.memory.lend(0, LEN), (range.addr, key), 0)?;
    peer.expect("a write through the window", OK)?;
    let left = memory.deregister().map_err(|e| Stop::Failed(format!("memory under a bound window was not let go: {e}")))?;
    peer.memory.write(0, &pattern(2, LEN));
    peer.remote(ibv_wr_opcode::RDMA_WRITE, peer.memory.lend(0, LEN), (range.addr, key), 0)?;
    let (_, record) = peer.completed("a write through a window whose memory is gone")?;
    require(left.read(0, LEN) == pattern(1, LEN), || "memory let go was written".into())?;
    require(record.wc.status == ibv_wc_status::REM_ACCESS_ERR, || {
        format!("a write through a window whose memory is gone ended {:?}", record.wc.status)
    })
}

/// Bound, the window takes the peer's writes; invalidated by the peer's send, which names its
/// key at the receive, it can be bound again; invalidated by its owner, the old key reaches
/// nothing.
pub(super) fn bound_and_invalidated<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const AT: usize = 256;
    const LEN: usize = 256;
    let link = bench.link(LinkSpec {
        memory_access: ibv_access_flags::LOCAL_WRITE | ibv_access_flags::MW_BIND,
        ..LinkSpec::default()
    })?;
    let (owner, peer) = (&link.a, &link.b);
    let window = window(bench, owner)?;
    let range = owner.memory.lend(AT, LEN);
    let key = inc_rkey(window.rkey());
    let bind = || bind(owner, &window, key, range);
    let write = |n: u8| {
        peer.memory.write(0, &pattern(n, LEN));
        let from = peer.memory.lend(0, LEN);
        peer.remote(ibv_wr_opcode::RDMA_WRITE, from, (range.addr, key), 0)
    };
    let holds = |n: u8| require(owner.memory.read(AT, LEN) == pattern(n, LEN), || format!("the range does not hold write {n}"));

    bind()?;
    write(1)?;
    peer.expect("a write through the window", OK)?;
    holds(1)?;
    owner.recv_nothing()?;
    peer.remote(ibv_wr_opcode::SEND_WITH_INV, Lent::NOTHING, (0, 0), key)?;
    peer.expect("a send that invalidates", OK)?;
    let (_, record) = owner.expect("its receive", OK)?;
    require(record.invalidated() == Some(key), || format!("the receive names {:x?}, not {key:#x}", record.invalidated()))?;

    bind()?;
    write(2)?;
    peer.expect("a write through the window, bound again", OK)?;
    holds(2)?;
    // SAFETY: the functions are this device's.
    let answer = unsafe { owner.done.post_invalidate(&owner.side.ops, owner.qp(), key, Lent::NOTHING) };
    answer.map_err(|e| Stop::Failed(format!("an invalidate was not posted: {e}")))?;
    let (_, record) = owner.expect("the owner's invalidate", OK)?;
    require(record.wc.opcode == ibv_wc_opcode::LOCAL_INV, || format!("an invalidate completed as {:?}", record.wc.opcode))?;
    write(3)?;
    peer.expect("a write through a stale key", ibv_wc_status::REM_ACCESS_ERR)?;
    holds(2)
}
