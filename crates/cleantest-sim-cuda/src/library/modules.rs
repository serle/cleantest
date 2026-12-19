//! Modules, their kernels, and a kernel's launch.

use core::{
    ffi::{CStr, c_char, c_uint, c_void},
    slice,
};

use cleantest_sim::provider::{Provider, fake};
use devlib_cuda as cuda;
use devlib_cuda::abi::{CUfunction, CUjit_option, CUmodule, CUresult, CUstream};

use super::{Answer, INVALID_HANDLE, INVALID_VALUE, Kind, OK, Refused, gone, handle, no, number, object, put, quiet, streams::submit, working};
use crate::{
    gpu::{Module, Op, Run},
    model::{MAX_BLOCK, MAX_SHARED},
    module::{Kernels, read},
};

/// Loads a module, once every stream of the context is idle.
///
/// # Safety
///
/// `image` is null, a compiled image or NUL-terminated text, and `module` null or valid for the
/// write.
unsafe fn load(e: &Provider<'_>, module: *mut CUmodule, image: *const c_void, call: &str) -> Answer {
    let (context, card) = working(e, call)?;
    if module.is_null() || image.is_null() {
        return Err(INVALID_VALUE);
    }
    // SAFETY: the caller's.
    let kernels = unsafe { read(image) }.map_err(no)?;
    quiet(e, card, context, call)?;
    let id = number(e, Kind::Module, card);
    e.card(card, |gpu, _| gpu.modules.insert(id, Module { context, kernels }));
    // SAFETY: the caller's.
    unsafe { put(module, handle(id)) }
}

#[fake(entry = cuda::cuModuleLoadData)]
pub(super) unsafe extern "C" fn cuModuleLoadData(e: &Provider<'_>, module: *mut CUmodule, image: *const c_void) -> Result<CUresult, Refused> {
    // SAFETY: the caller's promise, whole.
    unsafe { load(e, module, image, "cuModuleLoadData") }
}

/// The options change nothing here: nothing is compiled.
#[fake(entry = cuda::cuModuleLoadDataEx)]
pub(super) unsafe extern "C" fn cuModuleLoadDataEx(e: &Provider<'_>, module: *mut CUmodule, image: *const c_void, _: c_uint, _: *mut CUjit_option, _: *mut *mut c_void) -> Result<CUresult, Refused> {
    // SAFETY: the caller's promise, whole.
    unsafe { load(e, module, image, "cuModuleLoadDataEx") }
}

#[fake(entry = cuda::cuModuleUnload, on = hmod)]
pub(super) extern "C" fn cuModuleUnload(e: &Provider<'_>, hmod: CUmodule) -> Result<CUresult, Refused> {
    let (context, _) = working(e, "cuModuleUnload")?;
    let (id, card) = object(e, hmod, Kind::Module, "cuModuleUnload")?;
    quiet(e, card, context, "cuModuleUnload")?;
    let functions = e.card(card, |gpu, _| {
        gpu.modules.remove(&id);
        let its: Vec<u64> = gpu.functions.iter().filter(|(_, (m, _))| *m == id).map(|(f, _)| *f).collect();
        its.iter().for_each(|f| drop(gpu.functions.remove(f)));
        its
    });
    functions.into_iter().chain([id]).for_each(|id| gone(e, id));
    Ok(OK)
}

#[fake(entry = cuda::cuModuleGetFunction, on = hmod)]
pub(super) unsafe extern "C" fn cuModuleGetFunction(e: &Provider<'_>, hfunc: *mut CUfunction, hmod: CUmodule, name: *const c_char) -> Result<CUresult, Refused> {
    working(e, "cuModuleGetFunction")?;
    let (module, card) = object(e, hmod, Kind::Module, "cuModuleGetFunction")?;
    if hfunc.is_null() || name.is_null() {
        return Err(INVALID_VALUE);
    }
    // SAFETY: the caller's C string.
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    let has = e.card(card, |gpu, _| match gpu.modules.get(&module).map(|m| &m.kernels) {
        Some(Kernels::Text(kernels)) => kernels.iter().any(|(k, _)| *k == name),
        Some(Kernels::Compiled) => gpu.twin(&name).is_some(),
        None => false,
    });
    if !has {
        // SAFETY: the caller's place for the function, which a name not found leaves null.
        unsafe { hfunc.write(core::ptr::null_mut()) };
        return Err(no(CUresult::NOT_FOUND));
    }
    let known = e.card(card, |gpu, _| gpu.functions.iter().find(|(_, f)| f.0 == module && f.1 == name).map(|(id, _)| *id));
    let id = known.unwrap_or_else(|| {
        let id = number(e, Kind::Function, card);
        e.card(card, |gpu, _| gpu.functions.insert(id, (module, name)));
        id
    });
    // SAFETY: the caller's place for the function.
    unsafe { put(hfunc, handle(id)) }
}

#[fake(entry = cuda::cuLaunchKernel, on = hStream)]
pub(super) unsafe extern "C" fn cuLaunchKernel(
    e: &Provider<'_>,
    f: CUfunction,
    gridDimX: c_uint,
    gridDimY: c_uint,
    gridDimZ: c_uint,
    blockDimX: c_uint,
    blockDimY: c_uint,
    blockDimZ: c_uint,
    sharedMemBytes: c_uint,
    hStream: CUstream,
    kernelParams: *mut *mut c_void,
    extra: *mut *mut c_void,
) -> Result<CUresult, Refused> {
    working(e, "cuLaunchKernel")?;
    let (function, card) = object(e, f, Kind::Function, "cuLaunchKernel")?;
    let (grid, block) = ([gridDimX, gridDimY, gridDimZ], [blockDimX, blockDimY, blockDimZ]);
    let threads = block.iter().try_fold(1_u32, |n, d| n.checked_mul(*d));
    if grid.contains(&0) || block.contains(&0) || threads.is_none_or(|n| n > MAX_BLOCK) || sharedMemBytes > MAX_SHARED {
        return Err(INVALID_VALUE);
    }
    let (name, sizes, twin) = e
        .card(card, |gpu, _| {
            let (module, name) = gpu.functions.get(&function)?;
            let sizes = match &gpu.modules.get(module)?.kernels {
                Kernels::Text(kernels) => kernels.iter().find(|(k, _)| k == name).map(|(_, sizes)| sizes.clone()),
                Kernels::Compiled => None,
            };
            Some((name.clone(), sizes, gpu.twin(name).cloned()))
        })
        .ok_or(INVALID_HANDLE)?;
    let Some(twin) = twin else {
        e.fail(format!("the kernel `{name}` was launched and has no twin: register `Twin::of({name:?}, ..)` in the test"));
        return Err(no(CUresult::NOT_SUPPORTED));
    };
    if let Some(sizes) = sizes.filter(|s| *s != twin.parameters) {
        e.fail(format!("the twin of `{name}` has parameters of {:?} bytes, and the module's kernel of {sizes:?}", twin.parameters));
        return Err(INVALID_VALUE);
    }
    if !extra.is_null() {
        e.fail("cuLaunchKernel: parameters given through `extra` are not simulated");
        return Err(no(CUresult::NOT_SUPPORTED));
    }
    if kernelParams.is_null() && !twin.parameters.is_empty() {
        return Err(INVALID_VALUE);
    }
    let argument = |(i, size): (usize, &usize)| {
        // SAFETY: the caller's array has a pointer for each parameter.
        let at = unsafe { kernelParams.wrapping_add(i).read() };
        // SAFETY: each points to the parameter's value.
        unsafe { slice::from_raw_parts(at.cast::<u8>(), *size) }.to_vec()
    };
    let arguments = twin.parameters.iter().enumerate().map(argument).collect();
    submit(
        e,
        hStream,
        "cuLaunchKernel",
        Op::Kernel(Run {
            twin,
            arguments,
            grid,
            block,
            step: 0,
        }),
    )?;
    Ok(OK)
}
