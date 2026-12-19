//! What the library says of itself and of the card, and which context a thread is in.

use core::{
    ffi::{CStr, c_char, c_int, c_void},
    mem, ptr,
};

use cleantest_conformance::{Armed, Stop};
use devlib::Version;
use devlib_cuda::{
    Cuda,
    abi::{CUcontext, CUdevice, CUdevice_attribute, CUdriverProcAddressQueryResult as Found, CUresult},
};
use worldports::{Clock as _, LoadFlags, Loader as _, Threads as _, World};

use crate::{
    conformance::{
        bench::{Bench, PATIENCE, calls, require},
        tables::{Entries, Library},
    },
    library::FUNCTIONS,
    model::Model,
};

/// The card is what its model says: every fact the simulated card answers was read here.
pub(super) fn facts<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let model = Model::named(&bench.name).ok_or_else(|| Stop::Failed(format!("nothing was measured of a {}", bench.name)))?;
    let (mut count, mut bytes, mut domain) = (0, 0, -1);
    let mut address = [0; 32];
    let mut again = CUdevice(-1);
    calls!(bench.gpu;
        cuDeviceGetCount(&raw mut count) => SUCCESS;
        cuDeviceTotalMem_v2(&raw mut bytes, bench.device) => SUCCESS;
        cuDeviceGetPCIBusId(address.as_mut_ptr(), 32, bench.device) => SUCCESS;
        cuDeviceGetByPCIBusId(&raw mut again, address.as_ptr()) => SUCCESS;
        cuDeviceGetAttribute(&raw mut domain, CUdevice_attribute::PCI_DOMAIN_ID, bench.device) => SUCCESS;
    );
    require(count > bench.device.0 && again == bench.device, || format!("{count} devices; its address names {again:?}"))?;
    require(bytes as u64 == model.memory, || format!("{bytes} bytes, not {}", model.memory))?;
    let mut wrong = Vec::new();
    // Whether a card reaches ordinary host memory is the kernel module's to say: the A1000 does
    // under the open one, and its model is the card that does not.
    for (attribute, want) in model.attributes.iter().filter(|(a, _)| *a != CUdevice_attribute::PAGEABLE_MEMORY_ACCESS) {
        let mut got = -99;
        calls!(bench.gpu; cuDeviceGetAttribute(&raw mut got, *attribute, bench.device) => SUCCESS;);
        if got != *want {
            wrong.push(format!("{attribute:?} is {got}, not {want}"));
        }
    }
    require(wrong.is_empty(), || wrong.join("; "))
}

type Getter = unsafe extern "C" fn(*const c_char, *mut *mut c_void, c_int, u64, *mut c_int) -> CUresult;

/// The getter has each function from the version that brought it, and not before; and a name
/// that has meant another function since is not answered with the old one.
pub(super) fn symbols<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let loader = bench.world().loader();
    let no = |what: &str| Stop::Failed(what.to_owned());
    // SAFETY: the suite has the library open already, so nothing is run.
    let library = unsafe { loader.open(c"libcuda.so.1", LoadFlags::standard()) }.map_err(|e| Stop::Environment(format!("libcuda does not open: {e}")))?;
    let getter = loader.symbol(library, c"cuGetProcAddress_v2").ok_or_else(|| no("no cuGetProcAddress_v2"))?;
    // SAFETY: the exported function of that name has this signature.
    let getter = unsafe { mem::transmute::<*mut c_void, Getter>(getter.as_ptr()) };
    let get = |name: &CStr, version: u32| {
        let (mut at, mut found) = (ptr::null_mut(), -1);
        // SAFETY: a C string, and places of this function's own.
        let code = unsafe { getter(name.as_ptr(), &raw mut at, version.cast_signed(), 0, &raw mut found) };
        (code, at, Found(found.cast_unsigned()))
    };
    let mut wrong = Vec::new();
    for (name, _) in FUNCTIONS {
        let row = Cuda::CATALOGUE.iter().find(|r| r.name == *name).ok_or_else(|| no(name))?;
        let symbol = std::ffi::CString::new(row.symbol).map_err(|_| no(name))?;
        let since = row.since.and_then(Version::as_number).unwrap_or(0);
        let there = get(&symbol, since);
        if there.1.is_null() || (there.0, there.2) != (CUresult::SUCCESS, Found::SUCCESS) {
            wrong.push(format!("{name} at {since}: {there:?}"));
        }
    }
    for (name, version, how) in [(c"cuMemCreate", 10_010, Found::VERSION_NOT_SUFFICIENT), (c"cuNoSuchThing", 13_000, Found::SYMBOL_NOT_FOUND)] {
        let missing = get(name, version);
        if missing != (CUresult::SUCCESS, ptr::null_mut(), how) {
            wrong.push(format!("{name:?} at {version}: {missing:?}"));
        }
    }
    // From 11.4 the name means a function with other parameters.
    let (old, new) = (get(c"cuCtxCreate", 11_030), get(c"cuCtxCreate", 13_000));
    if old.1.is_null() || old.1 == new.1 {
        wrong.push(format!("cuCtxCreate at 11030 and 13000: {old:?} and {new:?}"));
    }
    require(wrong.is_empty(), || wrong.join("; "))
}

/// An error has the name its header gives it, and a sentence; a number that is none has neither.
pub(super) fn error_names<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (mut name, mut sentence) = (ptr::null(), ptr::null());
    calls!(bench.gpu;
        cuGetErrorName(CUresult::INVALID_VALUE, &raw mut name) => SUCCESS;
        cuGetErrorString(CUresult::INVALID_VALUE, &raw mut sentence) => SUCCESS;
    );
    // SAFETY: a string the library owns for good.
    let name = unsafe { CStr::from_ptr(name) };
    // SAFETY: as above.
    let sentence = unsafe { CStr::from_ptr(sentence) };
    require(name == c"CUDA_ERROR_INVALID_VALUE" && sentence == c"invalid argument", || format!("{name:?}, {sentence:?}"))?;
    let mut none = ptr::null();
    calls!(bench.gpu; cuGetErrorName(CUresult(12_345), &raw mut none) => INVALID_VALUE;);
    Ok(())
}

/// A context is current on the thread that made it so and on no other; pushing one leaves the
/// last beneath it.
pub(super) fn contexts<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut now: CUcontext = ptr::null_mut();
    let mut device = CUdevice(-1);
    let (mut flags, mut active) = (9, 9);
    calls!(bench.gpu;
        cuDevicePrimaryCtxGetState(bench.device, &raw mut flags, &raw mut active) => SUCCESS;
        cuCtxGetDevice(&raw mut device) => SUCCESS;
        cuCtxPushCurrent_v2(bench.context) => SUCCESS;
        cuCtxSetCurrent(ptr::null_mut()) => SUCCESS;
        cuCtxGetCurrent(&raw mut now) => SUCCESS;
    );
    require(active == 1 && device == bench.device, || format!("active {active}, on {device:?}"))?;
    // Setting none current takes the top of the stack away, so the one beneath is current.
    require(now == bench.context, || format!("{now:p} is current, not {:p}", bench.context))?;
    let w = bench.world().clone();
    let elsewhere = move || -> Result<(), Stop> {
        let gpu = Entries::resolve(&w).map_err(|e| Stop::Failed(format!("a second thread does not bind: {e}")))?;
        let (mut at, mut stream, mut current) = (7, ptr::null_mut(), ptr::dangling_mut());
        calls!(gpu;
            cuCtxGetCurrent(&raw mut current) => SUCCESS;
            cuMemAlloc_v2(&raw mut at, 64) => INVALID_CONTEXT;
            cuStreamCreate(&raw mut stream, 1) => INVALID_CONTEXT;
            cuCtxSynchronize() => INVALID_CONTEXT;
        );
        require(current.is_null() && at == 0, || format!("{current:p} is current on a new thread; the address is {at:#x}"))
    };
    let (threads, clock) = (bench.world().threads(), bench.world().clock());
    let mut other = threads.spawn("no-context", elsewhere).map_err(|e| Stop::Environment(format!("no thread: {e}")))?;
    match threads.join_by(&mut other, clock.now() + PATIENCE) {
        Ok(Some(Ok(answer))) => answer,
        ended => Err(Stop::Failed(format!("the second thread: {ended:?}"))),
    }
}

/// A reset ends the primary context and leaves the holds on it, each of which is still let go;
/// one more is refused.
pub(in crate::conformance) fn reset<A: Armed>(gpu: &Library<A::World>, device: CUdevice) -> Result<(), Stop> {
    let mut context: CUcontext = ptr::null_mut();
    let mut active = [9; 4];
    let mut flags = 0;
    calls!(gpu;
        cuDevicePrimaryCtxGetState(device, &raw mut flags, &raw mut active[0]) => SUCCESS;
        cuDevicePrimaryCtxRetain(&raw mut context, device) => SUCCESS;
        cuDevicePrimaryCtxRetain(&raw mut context, device) => SUCCESS;
        cuDevicePrimaryCtxReset_v2(device) => SUCCESS;
        cuDevicePrimaryCtxGetState(device, &raw mut flags, &raw mut active[1]) => SUCCESS;
        cuDevicePrimaryCtxRelease_v2(device) => SUCCESS;
        cuDevicePrimaryCtxRetain(&raw mut context, device) => SUCCESS;
        cuDevicePrimaryCtxGetState(device, &raw mut flags, &raw mut active[2]) => SUCCESS;
        cuDevicePrimaryCtxRelease_v2(device) => SUCCESS;
        cuDevicePrimaryCtxRelease_v2(device) => SUCCESS;
        cuDevicePrimaryCtxGetState(device, &raw mut flags, &raw mut active[3]) => SUCCESS;
        cuDevicePrimaryCtxRelease_v2(device) => INVALID_CONTEXT;
    );
    require(active == [0, 0, 1, 0], || format!("active, unheld, reset, held again and let go: {active:?}"))
}
