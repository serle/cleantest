//! What a refused call leaves: the world refuses it, the library is not called, and the owner
//! gives back what it was given.

use core::ptr;
use std::io;

use cleantest_conformance::{Armed, Stop};
use devlib::lease::SubmitError;
use devlib_ibverbs::abi::{ibv_access_flags, ibv_qp_cap, ibv_wc_status};
use devlib_ibverbs::{CreateError, Mr, MrSpec, Qp, QpSpec, Range, ibv_create_qp, ibv_dereg_mr, ibv_reg_dmabuf_mr, ibv_reg_mr, ibv_reg_mr_iova2, post_send};
use worldports::{Call as _, World};

use crate::conformance::link::{LinkSpec, require};
use crate::conformance::memory::{BYTES, Memory};
use crate::conformance::suite::Bench;
use crate::conformance::tables::Library;

/// Refuses the next call of `entry` with `reason`, runs `attempt`, which answers the error it
/// got, and checks that the error is `code` and that the library was not called.
fn refused<A: Armed>(bench: &Bench<'_, A>, entry: &'static str, (reason, code): (&'static str, i32), attempt: impl FnOnce() -> Option<i32>) -> Result<(), Stop> {
    let before = bench.armed.told(entry);
    bench.armed.refuse_next(entry, reason);
    let got = attempt();
    let after = bench.armed.told(entry);
    require(got == Some(code), || format!("{entry} refused with {reason} answered {got:?}, not {code}"))?;
    require(after.refused == before.refused + 1, || format!("{entry} was not refused once: {before:?}, then {after:?}"))?;
    require(after.succeeded == before.succeeded, || format!("{entry} ran although it was refused"))
}

const ENOMEM: (&str, i32) = ("ENOMEM", 12);
const EBUSY: (&str, i32) = ("EBUSY", 16);

/// [`Mr::register`], for the access the library's flags say.
///
/// # Safety
///
/// As it asks.
unsafe fn registered<'a, W: World>(verbs: &Library<W>, spec: MrSpec<'a, W>) -> Result<Mr<W>, CreateError<MrSpec<'a, W>>> {
    // SAFETY: the caller's, whole.
    unsafe { Mr::register(verbs, spec) }
}

fn code_of(error: &io::Error) -> Option<i32> {
    error.raw_os_error()
}

/// A refused pair is no pair, and its queues and domain take the next one.
pub(super) fn create_qp<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let link = bench.link(LinkSpec::default())?;
    let qp = link.a.qp();
    let spec = QpSpec {
        pd: qp.pd(),
        send_cq: qp.send_cq(),
        recv_cq: qp.recv_cq(),
        srq: None,
        cap: ibv_qp_cap {
            max_send_wr: 1,
            max_recv_wr: 1,
            max_send_sge: 1,
            max_recv_sge: 1,
            max_inline_data: 0,
        },
        qp_type: qp.qp_type(),
        sq_sig_all: false,
        qp_context: ptr::null_mut(),
    };
    refused(bench, ibv_create_qp::ENTRY, ENOMEM, || code_of(Qp::new(&bench.verbs, spec).err()?.error()))?;
    Qp::new(&bench.verbs, spec).map(drop).map_err(|e| Stop::Failed(format!("no pair after a refused one: {}", e.error())))
}

/// A refused registration leaves the memory free to register, at its own address or another.
pub(super) fn register<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let memory = Memory::register(&bench.verbs, &bench.a.pd, ibv_access_flags::LOCAL_WRITE)?;
    let addr = memory.mr.addr().ok_or_else(|| Stop::Failed("a registration of host memory names no address".into()))?;
    let at_its_own = MrSpec {
        pd: &bench.a.pd,
        range: Range::Host { addr, len: BYTES },
        access: ibv_access_flags::LOCAL_WRITE,
        iova: None,
    };
    let elsewhere = MrSpec {
        // As far into a page as the memory is, as the kernel asks.
        iova: Some(0x10_0000_0000 + (memory.mr.iova() & 0xfff)),
        ..at_its_own
    };
    for (entry, spec) in [(ibv_reg_mr::ENTRY, at_its_own), (ibv_reg_mr_iova2::ENTRY, elsewhere)] {
        // SAFETY: the memory is `memory`'s, which outlives every registration made here.
        let register = || unsafe { registered(&bench.verbs, spec) };
        refused(bench, entry, ENOMEM, || code_of(register().err()?.error()))?;
        let mr = register().map_err(|e| Stop::Failed(format!("{entry} after a refusal: {}", e.error())))?;
        let want = spec.iova.unwrap_or_else(|| memory.mr.iova());
        require(mr.iova() == want, || format!("the card knows the memory at {:#x}, not {want:#x}", mr.iova()))?;
    }
    Ok(())
}

/// The same for a dma-buf: the descriptor is not looked at.
pub(super) fn register_dmabuf<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    if bench.verbs.offered::<ibv_reg_dmabuf_mr>().is_none() {
        return Err(Stop::Absent("the library registers no dma-buf".into()));
    }
    let spec = MrSpec {
        pd: &bench.a.pd,
        range: Range::Dmabuf {
            // Any open file: the refusal comes before the library sees it.
            fd: bench.a.pd.device().async_fd(),
            offset: 0,
            len: BYTES,
        },
        access: ibv_access_flags::LOCAL_WRITE,
        iova: Some(0),
    };
    refused(bench, ibv_reg_dmabuf_mr::ENTRY, ENOMEM, || {
        // SAFETY: no host memory is named, and the refused call registers nothing.
        let answer = unsafe { registered(&bench.verbs, spec) };
        code_of(answer.err()?.error())
    })
}

/// A refused deregistration gives the registration back, and it still works.
pub(super) fn deregister<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let link = bench.link(LinkSpec::default())?;
    // SAFETY: the memory is the link's, which outlives the registration.
    let again = unsafe {
        registered(
            &bench.verbs,
            MrSpec {
                pd: &bench.a.pd,
                range: Range::Host {
                    addr: link.a.memory.mr.addr().expect("host memory"),
                    len: BYTES,
                },
                access: ibv_access_flags::LOCAL_WRITE,
                iova: None,
            },
        )
    };
    let mr = again.map_err(|e| Stop::Failed(format!("a second registration: {}", e.error())))?;
    let key = mr.lkey();
    let mut back = None;
    refused(bench, ibv_dereg_mr::ENTRY, EBUSY, || {
        let (mr, error) = mr.deregister().err()?.into_parts();
        back = Some(mr);
        code_of(&error)
    })?;
    let mr = back.ok_or_else(|| Stop::Failed("the registration did not come back".into()))?;
    require(mr.lkey() == key, || "another registration came back".into())?;
    mr.deregister().map_err(|e| Stop::Failed(format!("after the refusal: {}", e.error())))
}

/// A refused send gives its buffer back and completes nothing; the next one goes.
pub(super) fn post<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let link = bench.link(LinkSpec::default())?;
    let (a, b) = (&link.a, &link.b);
    let lent = a.memory.lend(0, 64);
    b.recv(b.memory.lend(0, 64))?;
    refused(bench, post_send::ENTRY, ENOMEM, || {
        // SAFETY: the functions are this device's.
        let answer = unsafe { a.done.send(&a.side.ops, a.qp(), lent) };
        match answer {
            Err(SubmitError::Refused { code, lent: back }) if back.addr == lent.addr => Some(code),
            _ => None,
        }
    })?;
    a.expect_none("the send was refused")?;
    a.send(lent)?;
    a.expect("the send after the refused one", ibv_wc_status::SUCCESS)?;
    b.expect("its receive", ibv_wc_status::SUCCESS).map(drop)
}
