//! `libmlx5.so.1`: which devices it drives, and where an object's queues are.

use core::{ffi::c_int, num::NonZeroI32};
use std::collections::BTreeMap;

use cleantest_sim::{
    device::{Card, DeviceMemory},
    provider::{Provider, fake, library_fakes},
};
use cleantest_sim_ibverbs::{RdmaNic, card_of_device};
use devlib_ibverbs::abi::{ibv_cq, ibv_device, ibv_qp};
use devlib_mlx5dv as mlx5dv;
use devlib_mlx5dv::abi::{mlx5dv_cq, mlx5dv_obj, mlx5dv_obj_type, mlx5dv_qp, mlx5dv_qp_bf, mlx5dv_qp_sq};
use worldports::prelude::*;

use crate::{
    completions::{Completions, CompletionsMemory},
    sends::{BLOCK, HALF, REGISTER, Sends, SendsMemory},
};

library_fakes! {
    /// libmlx5, simulated, over the cards of `cleantest-sim-ibverbs`.
    name: PROVIDERS,
    "libmlx5.so.1": {
        needs: ["libibverbs.so.1"],
        fakes: [
            { symbol: mlx5dv_init_obj, node: "MLX5_1.2", default: true, function: mlx5dv_init_obj },
            { symbol: mlx5dv_is_supported, node: "MLX5_1.8", default: true, function: mlx5dv_is_supported },
        ],
    },
}

/// The one driver whose devices the library drives.
const DRIVER: &str = "mlx5_core";

type Refused = NonZeroI32;

const EINVAL: Refused = NonZeroI32::new(libc::EINVAL).expect("not zero");
const EOPNOTSUPP: Refused = NonZeroI32::new(libc::EOPNOTSUPP).expect("not zero");

/// What was handed over, by the object's number: an object asked about again is where it was.
#[derive(Clone, Debug, Default)]
struct Library {
    sends: BTreeMap<u32, SendsMemory>,
    completions: BTreeMap<(Vec<u8>, u32), CompletionsMemory>,
}

#[fake(entry = mlx5dv::mlx5dv_is_supported, on = device)]
extern "C" fn mlx5dv_is_supported(e: &Provider<'_>, device: *mut ibv_device) -> bool {
    let Some(card) = card_of_device(e, device) else {
        e.fail(format!("mlx5dv_is_supported was given {device:p}, which is no device of libibverbs' list"));
        return false;
    };
    e.card(card, |nic, _| nic.driver()) == DRIVER
}

/// Says where the queues of each object asked about are. Both stay so until the object is
/// destroyed, and the program drives them from here.
#[fake(entry = mlx5dv::mlx5dv_init_obj)]
unsafe extern "C" fn mlx5dv_init_obj(e: &Provider<'_>, obj: *mut mlx5dv_obj, obj_type: u64) -> Result<c_int, Refused> {
    const QP: u64 = mlx5dv_obj_type::QP.0 as u64;
    const CQ: u64 = mlx5dv_obj_type::CQ.0 as u64;
    if obj_type == 0 {
        return Err(EINVAL);
    }
    if obj_type & !(QP | CQ) != 0 {
        e.fail(format!(
            "mlx5dv_init_obj: objects of type {obj_type:#x} are not simulated: only queue pairs (1) and completion queues (2)"
        ));
        return Err(EOPNOTSUPP);
    }
    // SAFETY: the caller's structure, read whole; the fields its type does not name are plain
    // pointers.
    let asked = unsafe { obj.read() };
    if obj_type & QP != 0 {
        let at = pair(e, asked.qp.r#in)?;
        // SAFETY: the caller's place for the answer.
        let mask = unsafe { (*asked.qp.out).comp_mask };
        if mask != 0 {
            e.fail(format!("mlx5dv_init_obj: comp_mask {mask:#x} of a queue pair is not simulated"));
        }
        // SAFETY: as above.
        unsafe { asked.qp.out.write(at) };
    }
    if obj_type & CQ != 0 {
        let at = queue(e, asked.cq.r#in)?;
        // SAFETY: the caller's place for the answer.
        unsafe { asked.cq.out.write(at) };
    }
    Ok(0)
}

/// The card that answers `ask`, and its answer. An object of no card fails the test; one of
/// another provider's card is refused, as the real library refuses it.
fn found<T>(e: &Provider<'_>, what: &str, ask: impl Fn(&RdmaNic) -> Option<T>) -> Result<(String, Card<RdmaNic>, T), Refused> {
    for (name, card) in e.cards::<RdmaNic>() {
        let (driver, answer) = e.card(card, |nic, _| (nic.driver(), ask(nic)));
        if let Some(answer) = answer {
            return if driver == DRIVER { Ok((name, card, answer)) } else { Err(EOPNOTSUPP) };
        }
    }
    e.fail(format!("mlx5dv_init_obj was given {what}, which is no live one of libibverbs"));
    Err(EINVAL)
}

fn pair(e: &Provider<'_>, qp: *mut ibv_qp) -> Result<mlx5dv_qp, Refused> {
    let (_, card, at) = found(e, &format!("queue pair {qp:p}"), |nic| nic.sends_at(qp))?;
    if e.env().var_os("MLX5_QP_SIGNATURE").is_some() {
        e.fail("MLX5_QP_SIGNATURE is set: signed requests are not simulated");
    }
    let known = e.state(|l: &mut Library| l.sends.get(&at.pair).cloned());
    let memory = known.unwrap_or_else(|| {
        let memory = SendsMemory::map(&e.memories(), &at);
        e.state(|l: &mut Library| l.sends.insert(at.pair, memory.clone()));
        e.card(card, |nic, _| nic.drive_sends(qp, Box::new(Sends::new(memory.clone(), &at))));
        memory
    });
    Ok(mlx5dv_qp {
        dbrec: pointer(&memory.record, 0),
        sq: mlx5dv_qp_sq {
            buf: pointer(&memory.sends, 0),
            wqe_cnt: at.blocks,
            stride: BLOCK,
        },
        rq: mlx5dv_qp_sq {
            buf: pointer(&memory.receives, 0),
            wqe_cnt: at.receives,
            stride: at.receive_bytes.max(1),
        },
        bf: mlx5dv_qp_bf {
            reg: pointer(&memory.register, REGISTER),
            size: HALF,
        },
        ..Default::default()
    })
}

fn queue(e: &Provider<'_>, cq: *mut ibv_cq) -> Result<mlx5dv_cq, Refused> {
    let (name, card, at) = found(e, &format!("completion queue {cq:p}"), |nic| nic.completions_at(cq))?;
    if at.receives {
        e.fail("mlx5dv_init_obj: the completion queue is some pair's receives' too, which is not simulated");
        return Err(EOPNOTSUPP);
    }
    let key = (name.into_bytes(), at.number);
    let known = e.state(|l: &mut Library| l.completions.get(&key).cloned());
    let memory = known.unwrap_or_else(|| {
        // The library reads the variable as it makes a queue; here, as it hands one over.
        let wide = e.env().var_os("MLX5_CQE_SIZE").is_some_and(|size| size == "128");
        let memory = CompletionsMemory::map(&e.memories(), &at, if wide { 128 } else { 64 });
        e.state(|l: &mut Library| l.completions.insert(key, memory.clone()));
        e.card(card, |nic, _| nic.drive_completions(cq, Box::new(Completions::new(memory.clone(), &at))));
        memory
    });
    Ok(mlx5dv_cq {
        buf: pointer(&memory.entries, 0),
        dbrec: pointer(&memory.record, 0),
        cqe_cnt: at.entries,
        cqe_size: memory.size,
        cq_uar: pointer(&memory.page, 0),
        cqn: at.number,
        comp_mask: 0,
    })
}

/// The program's address of byte `at` of `memory`.
fn pointer<T>(memory: &DeviceMemory, at: usize) -> *mut T {
    memory.address().as_ptr().wrapping_add(at).cast()
}
