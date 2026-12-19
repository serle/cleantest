//! `libnvidia-ml.so.1`: the four functions and the version.
//!
//! A device that is null, or that the library never gave, or gave before it was last shut down, is
//! undefined behaviour in C (the real library crashes on a null one); here it fails the test and answers `INVALID_ARGUMENT`.

#![expect(non_snake_case, reason = "each function and argument keeps its C name, so the manual reads across")]

use core::{
    ffi::{CStr, c_char, c_uint},
    num::NonZeroI32,
    ptr,
    time::Duration,
};
use std::collections::BTreeMap;

use cleantest_sim::{
    device::{Card, Health, Outbox},
    provider::{Provider, fake, library_fakes},
};
use devlib_nvml::{
    self as nvml,
    abi::{nvmlBAR1Memory_t, nvmlDevice_t, nvmlReturn_t},
    codes,
};

use crate::gpu::{Management, Nvml};

library_fakes! {
    /// NVML, simulated, over the world's GPUs.
    name: PROVIDERS,
    "libnvidia-ml.so.1": {
        fakes: [nvmlSystemGetNVMLVersion, nvmlInit_v2, nvmlShutdown, nvmlDeviceGetHandleByUUID, nvmlDeviceGetBAR1MemoryInfo],
    },
    cards: [Management],
}

type Refused = NonZeroI32;

const OK: nvmlReturn_t = nvmlReturn_t::SUCCESS;
/// The version of the library the conformance cases ran on.
const VERSION: &[u8] = b"13.580.196.07\0";

/// What the library holds in one world.
#[derive(Clone, Debug, Default)]
struct Library {
    /// The starts not undone yet, and whether a forked child made them: a fork's child has its
    /// parent's copy of this.
    starts: u32,
    in_child: bool,
    devices: BTreeMap<usize, Card<Management>>,
    last: usize,
}

/// Writes the library's version, which it answers before it is started.
unsafe extern "C" fn nvmlSystemGetNVMLVersion(version: *mut c_char, length: c_uint) -> nvmlReturn_t {
    if version.is_null() {
        return nvmlReturn_t::INVALID_ARGUMENT;
    }
    if (length as usize) < VERSION.len() {
        return nvmlReturn_t::INSUFFICIENT_SIZE;
    }
    // SAFETY: the caller has room for `length` bytes, which is as many as are written or more.
    unsafe { ptr::copy_nonoverlapping(VERSION.as_ptr().cast(), version, VERSION.len()) };
    OK
}

/// What every call but a start checks first: that the library is started, in this process.
fn started(e: &Provider<'_>, call: &str) -> Result<(), Refused> {
    let (starts, in_child) = e.state(|l: &mut Library| (l.starts, l.in_child));
    if starts == 0 {
        return Err(codes::UNINITIALIZED);
    }
    if in_child != e.is_forked_child() {
        e.fail(format!("{call} was called in a forked child of the process that started NVML, whose connection to the driver it is"));
        return Err(codes::UNINITIALIZED);
    }
    Ok(())
}

/// Counts what others have mapped of the GPU's BAR1, once for the machine.
fn charge(e: &Provider<'_>, card: Card<Management>) {
    let memories = e.memories();
    let uncharged = |gpu: &mut Management, out: &mut Outbox<'_, Management>| (!gpu.is_charged(out)).then(|| gpu.uuid().to_owned());
    let Some(uuid) = e.card(card, uncharged) else { return };
    let Some((size, free)) = memories.bar1_size(&uuid).zip(memories.bar1_free(&uuid)) else { return };
    let others = e.card(card, |gpu, _| gpu.others(size));
    if let Ok(mapped) = memories.charge_bar1(&uuid, others.min(free)) {
        e.card(card, |gpu, _| gpu.charge(mapped));
    }
}

#[fake(entry = nvml::nvmlInit_v2)]
extern "C" fn nvmlInit_v2(e: &Provider<'_>) -> Result<nvmlReturn_t, Refused> {
    let child = e.is_forked_child();
    for (_, card) in e.cards::<Management>() {
        charge(e, card);
    }
    e.state(|l: &mut Library| {
        if l.in_child != child {
            // The parent's starts are none of the child's.
            (l.starts, l.in_child) = (0, child);
            l.devices.clear();
        }
        l.starts += 1;
    });
    Ok(OK)
}

#[fake(entry = nvml::nvmlShutdown)]
extern "C" fn nvmlShutdown(e: &Provider<'_>) -> Result<nvmlReturn_t, Refused> {
    started(e, "nvmlShutdown")?;
    e.state(|l: &mut Library| {
        l.starts -= 1;
        if l.starts == 0 {
            l.devices.clear();
        }
    });
    Ok(OK)
}

/// The GPU answers nothing once it is lost; a question may be the one that finds it so.
fn present(e: &Provider<'_>, card: Card<Management>) -> Result<String, Refused> {
    let (uuid, fault) = e.card(card, |gpu, out| (gpu.uuid().to_owned(), out.reach::<Nvml>()));
    if fault == Some(Nvml::Lost) {
        e.memories().fault(&uuid, Duration::ZERO);
    }
    match e.memories().health(&uuid) {
        Health::Lost => Err(codes::GPU_IS_LOST),
        _ => Ok(uuid),
    }
}

#[fake(entry = nvml::nvmlDeviceGetHandleByUUID)]
unsafe extern "C" fn nvmlDeviceGetHandleByUUID(e: &Provider<'_>, uuid: *const c_char, device: *mut nvmlDevice_t) -> Result<nvmlReturn_t, Refused> {
    started(e, "nvmlDeviceGetHandleByUUID")?;
    if uuid.is_null() || device.is_null() {
        return Err(codes::INVALID_ARGUMENT);
    }
    // SAFETY: not null, so the caller's C string.
    let wanted = unsafe { CStr::from_ptr(uuid) }.to_bytes();
    // As the real library: letter for letter, with the `GPU-` or without it.
    let is = |uuid: &str| uuid.as_bytes() == wanted || uuid.strip_prefix("GPU-").is_some_and(|bare| bare.as_bytes() == wanted);
    let named = |card: &Card<Management>| e.card(*card, |gpu, _| is(gpu.uuid()));
    let card = e.cards::<Management>().into_iter().map(|(_, card)| card).find(named).ok_or(codes::NOT_FOUND)?;
    present(e, card)?;
    let at = e.state(|l: &mut Library| {
        if let Some((at, _)) = l.devices.iter().find(|(_, c)| **c == card) {
            return *at;
        }
        // Like an address, and never one given before.
        l.last += 1;
        let at = 0x6e_0000_0000 + (l.last << 12);
        l.devices.insert(at, card);
        at
    });
    // SAFETY: not null, so the caller's place for the device.
    unsafe { device.write(ptr::without_provenance_mut(at)) };
    Ok(OK)
}

#[fake(entry = nvml::nvmlDeviceGetBAR1MemoryInfo, on = device)]
unsafe extern "C" fn nvmlDeviceGetBAR1MemoryInfo(e: &Provider<'_>, device: nvmlDevice_t, bar1Memory: *mut nvmlBAR1Memory_t) -> Result<nvmlReturn_t, Refused> {
    started(e, "nvmlDeviceGetBAR1MemoryInfo")?;
    if bar1Memory.is_null() {
        return Err(codes::INVALID_ARGUMENT);
    }
    let Some(card) = e.state(|l: &mut Library| l.devices.get(&device.addr()).copied()) else {
        e.fail(format!("nvmlDeviceGetBAR1MemoryInfo was given {device:p}, which is no device of libnvidia-ml since its last start"));
        return Err(codes::INVALID_ARGUMENT);
    };
    let uuid = present(e, card)?;
    let memories = e.memories();
    let (total, free) = memories.bar1_size(&uuid).zip(memories.bar1_free(&uuid)).ok_or(codes::NOT_SUPPORTED)?;
    let memory = nvmlBAR1Memory_t {
        bar1Total: total,
        bar1Free: free,
        bar1Used: total - free,
    };
    // SAFETY: not null, so the caller's place for the structure.
    unsafe { bar1Memory.write(memory) };
    Ok(OK)
}
