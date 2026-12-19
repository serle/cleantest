//! The library and its devices.

use core::ffi::{CStr, c_char, c_int, c_uint};
use std::ffi::CString;

use cleantest_sim::{
    device::Card,
    provider::{Provider, fake},
};
use devlib_cuda as cuda;
use devlib_cuda::abi::{CUdevice, CUdevice_attribute, CUresult, CUuuid};

use super::{INVALID_VALUE, Library, OK, Refused, enter, no, put, put_text, sentences::SENTENCES};
use crate::gpu::Gpu;

const INVALID_DEVICE: Refused = no(CUresult::INVALID_DEVICE);

/// The card that is device `device`: the world's GPUs in their order.
pub(super) fn card_of(e: &Provider<'_>, device: CUdevice) -> Result<Card<Gpu>, Refused> {
    let at = usize::try_from(device.0).map_err(|_| INVALID_DEVICE)?;
    e.cards::<Gpu>().get(at).map(|(_, card)| *card).ok_or(INVALID_DEVICE)
}

/// The device a card is.
pub(super) fn device_of(e: &Provider<'_>, card: Card<Gpu>) -> CUdevice {
    let at = e.cards::<Gpu>().iter().position(|(_, c)| *c == card);
    CUdevice(at.and_then(|at| c_int::try_from(at).ok()).unwrap_or(-2))
}

fn device(e: &Provider<'_>, device: CUdevice, call: &str) -> Result<Card<Gpu>, Refused> {
    enter(e, call)?;
    card_of(e, device)
}

/// The texts of every code, made once: the library owns them.
fn named(error: CUresult) -> Option<&'static CStr> {
    static NAMES: std::sync::LazyLock<Vec<(u32, CString)>> = std::sync::LazyLock::new(|| {
        let name = |(name, code): &(&str, core::num::NonZeroI32)| (code.get().cast_unsigned(), CString::new(format!("CUDA_ERROR_{name}")).expect("a name"));
        cuda::codes::ALL.iter().map(name).chain([(0, c"CUDA_SUCCESS".to_owned())]).collect()
    });
    NAMES.iter().find(|(code, _)| *code == error.0).map(|(_, name)| name.as_c_str())
}

#[fake(entry = cuda::cuGetErrorName)]
pub(super) unsafe extern "C" fn cuGetErrorName(_: &Provider<'_>, error: CUresult, pStr: *mut *const c_char) -> Result<CUresult, Refused> {
    let name = named(error).ok_or(INVALID_VALUE)?;
    // SAFETY: the caller's place for the pointer.
    unsafe { put(pStr, name.as_ptr()) }
}

#[fake(entry = cuda::cuGetErrorString)]
pub(super) unsafe extern "C" fn cuGetErrorString(_: &Provider<'_>, error: CUresult, pStr: *mut *const c_char) -> Result<CUresult, Refused> {
    let sentence = SENTENCES.iter().find(|(code, _)| *code == error.0).map(|(_, s)| *s).ok_or(INVALID_VALUE)?;
    // SAFETY: the caller's place for the pointer.
    unsafe { put(pStr, sentence.as_ptr()) }
}

#[fake(entry = cuda::cuInit)]
pub(super) extern "C" fn cuInit(e: &Provider<'_>, Flags: c_uint) -> Result<CUresult, Refused> {
    if Flags != 0 {
        return Err(INVALID_VALUE);
    }
    let child = e.is_forked_child();
    let started = e.state(|l: &mut Library| *l.started.get_or_insert(child));
    if started != child {
        return Err(no(CUresult::NOT_INITIALIZED));
    }
    if e.cards::<Gpu>().is_empty() {
        return Err(no(CUresult::NO_DEVICE));
    }
    Ok(OK)
}

#[fake(entry = cuda::cuDeviceGetCount)]
pub(super) unsafe extern "C" fn cuDeviceGetCount(e: &Provider<'_>, count: *mut c_int) -> Result<CUresult, Refused> {
    enter(e, "cuDeviceGetCount")?;
    // SAFETY: the caller's place for the number.
    unsafe { put(count, c_int::try_from(e.cards::<Gpu>().len()).unwrap_or(c_int::MAX)) }
}

#[fake(entry = cuda::cuDeviceGet)]
pub(super) unsafe extern "C" fn cuDeviceGet(e: &Provider<'_>, into: *mut CUdevice, ordinal: c_int) -> Result<CUresult, Refused> {
    device(e, CUdevice(ordinal), "cuDeviceGet")?;
    // SAFETY: the caller's place for the device.
    unsafe { put(into, CUdevice(ordinal)) }
}

#[fake(entry = cuda::cuDeviceGetName, on = dev)]
pub(super) unsafe extern "C" fn cuDeviceGetName(e: &Provider<'_>, name: *mut c_char, len: c_int, dev: CUdevice) -> Result<CUresult, Refused> {
    let card = device(e, dev, "cuDeviceGetName")?;
    let text = CString::new(e.card(card, |gpu, _| gpu.model.name)).expect("a name");
    if name.is_null() || len <= 0 {
        return Err(INVALID_VALUE);
    }
    // SAFETY: the caller's `len` bytes. A name too long is cut, which is no failure.
    unsafe { put_text(&text, name, len) };
    Ok(OK)
}

#[fake(entry = cuda::cuDeviceGetByPCIBusId)]
pub(super) unsafe extern "C" fn cuDeviceGetByPCIBusId(e: &Provider<'_>, dev: *mut CUdevice, pciBusId: *const c_char) -> Result<CUresult, Refused> {
    enter(e, "cuDeviceGetByPCIBusId")?;
    if pciBusId.is_null() {
        return Err(INVALID_VALUE);
    }
    // SAFETY: the caller's C string.
    let wanted = unsafe { CStr::from_ptr(pciBusId) }.to_str().map_err(|_| INVALID_VALUE)?;
    let wanted = crate::gpu::pci(wanted).ok_or(INVALID_VALUE)?;
    let found = e.cards::<Gpu>().into_iter().find(|(_, card)| e.card(*card, |gpu, _| gpu.pci) == wanted);
    let (_, card) = found.ok_or(INVALID_DEVICE)?;
    // SAFETY: the caller's place for the device.
    unsafe { put(dev, device_of(e, card)) }
}

/// A buffer too short for the whole address is refused, and holds what fitted.
#[fake(entry = cuda::cuDeviceGetPCIBusId, on = dev)]
pub(super) unsafe extern "C" fn cuDeviceGetPCIBusId(e: &Provider<'_>, pciBusId: *mut c_char, len: c_int, dev: CUdevice) -> Result<CUresult, Refused> {
    let card = device(e, dev, "cuDeviceGetPCIBusId")?;
    let (domain, bus, slot) = e.card(card, |gpu, _| gpu.pci);
    let text = CString::new(format!("{domain:04X}:{bus:02X}:{slot:02X}.0")).expect("an address");
    if pciBusId.is_null() {
        return Err(INVALID_VALUE);
    }
    // SAFETY: the caller's `len` bytes.
    if unsafe { put_text(&text, pciBusId, len) } { Ok(OK) } else { Err(INVALID_VALUE) }
}

#[fake(entry = cuda::cuDeviceGetUuid_v2, on = dev)]
pub(super) unsafe extern "C" fn cuDeviceGetUuid_v2(e: &Provider<'_>, uuid: *mut CUuuid, dev: CUdevice) -> Result<CUresult, Refused> {
    let card = device(e, dev, "cuDeviceGetUuid")?;
    let text = e.card(card, |gpu, _| gpu.uuid.clone());
    let digits: String = text.trim_start_matches("GPU-").chars().filter(char::is_ascii_hexdigit).collect();
    let mut is = CUuuid::default();
    for (i, byte) in is.bytes.iter_mut().enumerate() {
        let pair = digits.get(2 * i..2 * i + 2).and_then(|d| u8::from_str_radix(d, 16).ok());
        *byte = pair.unwrap_or_default().cast_signed();
    }
    // SAFETY: the caller's place for the identity.
    unsafe { put(uuid, is) }
}

#[fake(entry = cuda::cuDeviceGetAttribute, on = dev)]
pub(super) unsafe extern "C" fn cuDeviceGetAttribute(e: &Provider<'_>, pi: *mut c_int, attrib: CUdevice_attribute, dev: CUdevice) -> Result<CUresult, Refused> {
    /// The first number that names no attribute of this driver's, with room for its successors'.
    const NONE: u32 = 1000;
    let card = device(e, dev, "cuDeviceGetAttribute")?;
    if attrib.0 == 0 || attrib.0 >= NONE {
        return Err(INVALID_VALUE);
    }
    let value = e.card(card, |gpu, _| match attrib {
        CUdevice_attribute::PCI_BUS_ID => c_int::try_from(gpu.pci.1).ok(),
        other => gpu.model.attribute(other),
    });
    let value = value.ok_or_else(|| {
        e.fail(format!(
            "cuDeviceGetAttribute: what a real card answers for attribute {} is not recorded, so the simulated one cannot say",
            attrib.0
        ));
        INVALID_VALUE
    })?;
    // SAFETY: the caller's place for the number.
    unsafe { put(pi, value) }
}

#[fake(entry = cuda::cuDeviceTotalMem_v2, on = dev)]
pub(super) unsafe extern "C" fn cuDeviceTotalMem_v2(e: &Provider<'_>, bytes: *mut usize, dev: CUdevice) -> Result<CUresult, Refused> {
    let card = device(e, dev, "cuDeviceTotalMem")?;
    let total = e.card(card, |gpu, _| gpu.memory.free(0).1);
    // SAFETY: the caller's place for the number.
    unsafe { put(bytes, usize::try_from(total).unwrap_or(usize::MAX)) }
}

/// No device here reaches another's memory.
#[fake(entry = cuda::cuDeviceCanAccessPeer, on = dev)]
pub(super) unsafe extern "C" fn cuDeviceCanAccessPeer(e: &Provider<'_>, canAccessPeer: *mut c_int, dev: CUdevice, peerDev: CUdevice) -> Result<CUresult, Refused> {
    device(e, dev, "cuDeviceCanAccessPeer")?;
    card_of(e, peerDev)?;
    // SAFETY: the caller's place for the answer.
    unsafe { put(canAccessPeer, 0) }
}
