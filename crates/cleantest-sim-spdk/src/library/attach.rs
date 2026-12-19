//! Controllers found, attached and detached.

use core::ffi::{c_char, c_int, c_void};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use cleantest_sim::{
    device::Card,
    provider::{Provider, fake},
};
use cleantest_sim_dpdk::eal;
use devlib_spdk as spdk;
use devlib_spdk::abi::{
    spdk_nvme_attach_cb, spdk_nvme_ctrlr, spdk_nvme_ctrlr_opts, spdk_nvme_detach_ctx, spdk_nvme_probe_cb, spdk_nvme_qp_failure_reason as reason, spdk_nvme_remove_cb, spdk_nvme_transport_id,
    spdk_nvme_transport_type as transport_type,
};

use super::{
    BARE, EINVAL, Refused, code,
    drives::{Context, Controller, Identity, Transport, controller, handle},
    env, facts, held, memory, options, pairs,
    text::{pci_address, put},
};
use crate::drive::{NvmeDrive, Place};

/// The subsystem every target has, which names the others.
const DISCOVERY: &str = "nqn.2014-08.org.nvmexpress.discovery";

/// A field of plain letters, up to its first zero.
fn words(field: &[c_char]) -> String {
    let bytes: Vec<u8> = field.iter().map(|c| c.cast_unsigned()).take_while(|b| *b != 0).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Which controller `trid` names, for the host in `opts`; `None` for a transport that is not
/// simulated or an address that is none.
fn identity(trid: &spdk_nvme_transport_id, opts: &spdk_nvme_ctrlr_opts) -> Option<Identity> {
    let host = words(&opts.hostnqn);
    match trid.trtype {
        transport_type::PCIE => Some(Identity {
            transport: Transport::Bus,
            address: env::address(&pci_address(words(&trid.traddr).as_bytes())?),
            service: String::new(),
            nqn: String::new(),
            host,
        }),
        transport_type::TCP => Some(Identity {
            transport: Transport::Tcp,
            address: words(&trid.traddr),
            service: words(&trid.trsvcid),
            nqn: words(&trid.subnqn),
            host,
        }),
        _ => None,
    }
}

/// Where a drive is, as an attach names it: `None` for one the program cannot reach.
fn identity_of(e: &Provider<'_>, card: Card<NvmeDrive>, host: &str) -> Option<Identity> {
    let place = e.card(card, |drive, _| (!drive.is_gone()).then(|| drive.place().clone()))?;
    match place {
        Place::Bus { pci, kernel } => (!kernel && eal::has_bus(e)).then(|| Identity {
            transport: Transport::Bus,
            address: pci,
            service: String::new(),
            nqn: String::new(),
            host: host.to_owned(),
        }),
        Place::Target(target) => Some(Identity {
            transport: Transport::Tcp,
            address: target.address,
            service: target.port.to_string(),
            nqn: target.nqn,
            host: host.to_owned(),
        }),
    }
}

/// Every drive the program can reach, with its identity.
fn reachable(e: &Provider<'_>, host: &str) -> Vec<(Card<NvmeDrive>, Identity)> {
    e.cards::<NvmeDrive>().into_iter().filter_map(|(_, card)| Some((card, identity_of(e, card, host)?))).collect()
}

/// Attaches the controller at `trid`.
pub(super) fn at(e: &Provider<'_>, trid: &spdk_nvme_transport_id, opts: &spdk_nvme_ctrlr_opts) -> Result<usize, Refused> {
    attach(e, &identity(trid, opts).ok_or(BARE)?, opts)
}

/// Attaches the controller `wanted`: the one the program has, again, or a new one. A drive on the
/// bus is attached once: the bus refuses a second time.
fn attach(e: &Provider<'_>, wanted: &Identity, opts: &spdk_nvme_ctrlr_opts) -> Result<usize, Refused> {
    let again = held(e, |l| {
        let (number, found) = l.drives.controllers.iter_mut().find(|(_, c)| c.identity.is_at(wanted))?;
        if wanted.transport == Transport::Bus {
            return Some(Err(BARE));
        }
        found.attached += 1;
        Some(Ok(*number))
    });
    if let Some(again) = again {
        return again;
    }
    let (card, identity) = reachable(e, &wanted.host).into_iter().find(|(_, i)| i == wanted).ok_or(BARE)?;
    let facts = e.card(card, |drive, _| drive.facts().clone());
    let entries = opts.io_queue_size.clamp(2, 1024);
    let made = Controller {
        card,
        attached: 1,
        data: Arc::new(facts::identify(&facts, &identity.nqn)),
        namespace: Arc::new(facts::identify_namespace(&facts)),
        entries,
        requests: opts.io_queue_requests.max(entries),
        most_pairs: u16::try_from(opts.num_io_queues).unwrap_or(u16::MAX).min(facts.queues),
        taken: BTreeSet::new(),
        facts,
        identity,
        failed: false,
        admin_failure: reason::NONE,
        resetting: false,
        admin: BTreeMap::new(),
        last_admin: 0,
        removed: false,
        timeouts: None,
        on_removal: None,
    };
    let (number, first) = held(e, |l| {
        let first = made.identity.transport == Transport::Bus && l.drives.on_the_bus() == 0;
        let number = l.drives.number();
        l.drives.controllers.insert(number, made);
        (number, first)
    });
    if first {
        memory::map_registered(e);
    }
    Ok(number)
}

#[fake(entry = spdk::spdk_nvme_connect)]
pub(super) unsafe extern "C" fn spdk_nvme_connect(e: &Provider<'_>, trid: *const spdk_nvme_transport_id, opts: *const spdk_nvme_ctrlr_opts, opts_size: usize) -> Result<*mut spdk_nvme_ctrlr, Refused> {
    // SAFETY: null, or a transport id, by the caller's promise.
    let trid = unsafe { trid.as_ref() }.ok_or(BARE)?;
    if !held(e, |l| l.layer.is_up()) {
        return Err(BARE);
    }
    // SAFETY: null, or valid for a read of the size beside it.
    let opts = unsafe { options::over_defaults(opts, opts_size, options::defaults(e)) };
    let wanted = identity(trid, &opts).ok_or(BARE)?;
    if wanted.nqn == DISCOVERY {
        e.fail("a controller of the discovery subsystem is not simulated: look for subsystems with spdk_nvme_probe");
        return Err(BARE);
    }
    attach(e, &wanted, &opts).map(handle)
}

/// Whether a probe of `asked` finds the controller `there`.
fn finds(asked: &Identity, anywhere: bool, there: &Identity) -> bool {
    let place = asked.transport == there.transport && (anywhere || asked.address == there.address);
    place && asked.service == there.service && (asked.nqn == there.nqn || asked.nqn == DISCOVERY)
}

/// The transport id of a controller.
fn transport_id(of: &Identity, asked: &spdk_nvme_transport_id) -> spdk_nvme_transport_id {
    let mut trid = *asked;
    let written = [(&of.address, &mut trid.traddr[..]), (&of.nqn, &mut trid.subnqn[..])];
    for (value, field) in written {
        // Both came from a scenario: what does not fit is nobody's address.
        let _ = put(field, value.as_bytes());
    }
    trid
}

/// Finds the controllers at an address, asks about each, and attaches those the program wants.
#[fake(entry = spdk::spdk_nvme_probe)]
pub(super) unsafe extern "C" fn spdk_nvme_probe(
    e: &Provider<'_>,
    trid: *const spdk_nvme_transport_id,
    cb_ctx: *mut c_void,
    probe_cb: Option<spdk_nvme_probe_cb>,
    attach_cb: Option<spdk_nvme_attach_cb>,
    remove_cb: Option<spdk_nvme_remove_cb>,
) -> Result<c_int, Refused> {
    let asked = if trid.is_null() {
        spdk_nvme_transport_id {
            trtype: transport_type::PCIE,
            ..spdk_nvme_transport_id::default()
        }
    } else {
        // SAFETY: a transport id, by the caller's promise.
        unsafe { trid.read() }
    };
    if !held(e, |l| l.layer.is_up()) {
        return Err(BARE);
    }
    let defaults = options::defaults(e);
    let anywhere = asked.trtype == transport_type::PCIE && asked.traddr[0] == 0;
    let wanted = if anywhere {
        Identity {
            transport: Transport::Bus,
            address: String::new(),
            service: String::new(),
            nqn: String::new(),
            host: words(&defaults.hostnqn),
        }
    } else {
        identity(&asked, &defaults).ok_or(BARE)?
    };
    let mut found: Vec<_> = reachable(e, &wanted.host).into_iter().map(|(_, i)| i).filter(|i| finds(&wanted, anywhere, i)).collect();
    found.sort_by(|a, b| a.address.cmp(&b.address));
    if found.is_empty() && !anywhere {
        return Err(BARE);
    }
    // At an address the program gave, what is refused is the probe's own failure.
    let direct = !anywhere && wanted.nqn != DISCOVERY;
    for mut there in found {
        let attached = there.transport == Transport::Bus && held(e, |l| l.drives.controllers.values().any(|c| c.identity.is_at(&there)));
        if attached && direct {
            return Err(BARE);
        }
        if attached || anywhere && !eal::sees(e, &there.address) {
            continue;
        }
        let (trid, mut opts) = (transport_id(&there, &asked), defaults);
        // SAFETY: the program's callback, given what SPDK gives it.
        let takes = probe_cb.is_none_or(|ask| e.call_program::<spdk::spdk_nvme_probe, _>(|| unsafe { ask(cb_ctx, &raw const trid, &raw mut opts) }));
        if !takes && direct {
            return Err(BARE);
        }
        if !takes {
            continue;
        }
        there.host = words(&opts.hostnqn);
        let number = match attach(e, &there, &opts) {
            Ok(number) => number,
            Err(why) if direct => return Err(why),
            Err(_) => continue,
        };
        held(e, |l| {
            if let Some(controller) = l.drives.controllers.get_mut(&number) {
                controller.on_removal = remove_cb.map(|f| (f, Context(cb_ctx)));
            }
        });
        if let Some(tell) = attach_cb {
            // SAFETY: as above.
            e.call_program::<spdk::spdk_nvme_probe, _>(|| unsafe { tell(cb_ctx, &raw const trid, handle(number), &raw const opts) });
        }
    }
    Ok(0)
}

/// Lets go of one attach; with the last, the controller's pairs are freed and it is gone. Whether
/// it was the last.
pub(super) fn let_go(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) -> Result<bool, Refused> {
    let left = controller(e, ctrlr, |c| {
        c.attached -= 1;
        c.attached
    });
    if left.ok_or(EINVAL)? > 0 {
        return Ok(false);
    }
    let mine = held(e, |l| l.drives.pairs.iter().filter(|(_, p)| p.controller == ctrlr.addr()).map(|(n, _)| *n).collect::<Vec<_>>());
    mine.into_iter().for_each(|number| pairs::free(e, number));
    let last = held(e, |l| {
        let gone = l.drives.controllers.remove(&ctrlr.addr());
        gone.is_some_and(|c| c.identity.transport == Transport::Bus) && l.drives.on_the_bus() == 0
    });
    if last {
        memory::unmap_registered(e);
    }
    Ok(true)
}

#[fake(entry = spdk::spdk_nvme_detach, on = ctrlr)]
pub(super) extern "C" fn spdk_nvme_detach(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) -> Result<c_int, Refused> {
    let_go(e, ctrlr).map(|_| 0)
}

/// Starts a detach; several may share one context. A controller attached again elsewhere has
/// nothing to wait for, and leaves the context as it was.
#[fake(entry = spdk::spdk_nvme_detach_async, on = ctrlr)]
pub(super) unsafe extern "C" fn spdk_nvme_detach_async(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr, detach_ctx: *mut *mut spdk_nvme_detach_ctx) -> Result<c_int, Refused> {
    if ctrlr.is_null() || detach_ctx.is_null() {
        return Err(EINVAL);
    }
    // SAFETY: valid for a read, by the caller's promise.
    let had = unsafe { detach_ctx.read() };
    if !let_go(e, ctrlr)? {
        return Ok(0);
    }
    let polls = 1 + e.random("detach", |r| r.next_u64()) % 3;
    let number = held(e, |l| {
        let number = if had.is_null() { l.drives.number() } else { had.addr() };
        *l.drives.detaches.entry(number).or_default() += polls;
        number
    });
    // SAFETY: valid for a write, by the caller's promise.
    unsafe { detach_ctx.write(handle(number)) };
    Ok(0)
}

/// Whether the detaches of a context are over: the context is gone with the last.
#[fake(entry = spdk::spdk_nvme_detach_poll_async, on = detach_ctx)]
pub(super) extern "C" fn spdk_nvme_detach_poll_async(e: &Provider<'_>, detach_ctx: *mut spdk_nvme_detach_ctx) -> Result<c_int, Refused> {
    if detach_ctx.is_null() {
        return Err(EINVAL);
    }
    let left = held(e, |l| {
        let left = l.drives.detaches.get_mut(&detach_ctx.addr())?;
        *left -= 1;
        let left = *left;
        if left == 0 {
            l.drives.detaches.remove(&detach_ctx.addr());
        }
        Some(left)
    });
    match left {
        Some(0) => Ok(0),
        Some(_) => Err(code(libc::EAGAIN)),
        None => {
            e.fail(format!("{detach_ctx:p} is no detach in progress: the context goes with the poll that answers 0"));
            Err(EINVAL)
        }
    }
}
