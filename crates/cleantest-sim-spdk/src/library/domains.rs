//! Memory domains: memory as one kind of device addresses it, each with the function that
//! translates it for another. And what of the drive's own memory a program may map, which is none.

use core::{
    ffi::{CStr, c_char, c_int, c_void},
    fmt, ptr,
};
use std::{ffi::CString, sync::Arc};

use cleantest_sim::provider::{Provider, fake};
use devlib_spdk as spdk;
use devlib_spdk::abi::{
    spdk_dma_device_type, spdk_memory_domain, spdk_memory_domain_ctx, spdk_memory_domain_translate_memory_cb, spdk_memory_domain_translation_ctx, spdk_memory_domain_translation_result,
    spdk_nvme_ctrlr, spdk_nvme_rdma_hooks,
};

use super::{
    BARE, EINVAL, Refused, code,
    drives::{Context, Transport, controller, handle},
    held,
};

const ENOTSUP: Refused = code(libc::ENOTSUP);

/// The number of the domain that is there from the load: host memory.
const SYSTEM: usize = 0x5bd0_0001;

/// A domain's copy of the context it was made with.
struct Kept(spdk_memory_domain_ctx);

impl fmt::Debug for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Kept").field(&self.0.user_ctx).finish()
    }
}

// SAFETY: its pointer is the program's, only ever given back to it.
unsafe impl Send for Kept {}
// SAFETY: as above.
unsafe impl Sync for Kept {}

#[derive(Clone, Debug)]
struct Domain {
    number: usize,
    kind: spdk_dma_device_type,
    name: Option<Arc<CString>>,
    context: Option<Arc<Kept>>,
    translate: Option<spdk_memory_domain_translate_memory_cb>,
}

/// The process's domains, in the order they were made.
#[derive(Clone, Debug)]
pub(super) struct Domains {
    list: Vec<Domain>,
    made: usize,
}

impl Default for Domains {
    fn default() -> Self {
        let system = Domain {
            number: SYSTEM,
            kind: spdk_dma_device_type::TYPE_DMA,
            name: Some(Arc::new(c"system".to_owned())),
            context: None,
            translate: None,
        };
        Self { list: vec![system], made: 0 }
    }
}

impl Domains {
    /// The first domain from `from` on, named `name` where one is asked for.
    fn find(&self, from: usize, name: Option<&CStr>) -> *mut spdk_memory_domain {
        let named = |d: &&Domain| name.is_none_or(|name| d.name.as_ref().is_some_and(|its| its.as_c_str() == name));
        self.list[from..].iter().find(named).map_or(ptr::null_mut(), |d| handle(d.number))
    }
}

/// Runs `f` on a domain: `None` for one that is not there, which fails the test.
fn domain<R>(e: &Provider<'_>, at: *mut spdk_memory_domain, f: impl FnOnce(&mut Domain) -> R) -> Option<R> {
    let found = held(e, |l| l.domains.list.iter_mut().find(|d| d.number == at.addr()).map(f));
    if found.is_none() {
        e.fail(format!("{at:p} is no memory domain the program has"));
    }
    found
}

/// Makes a domain, at the end of the process's list.
#[fake(entry = spdk::spdk_memory_domain_create)]
pub(super) unsafe extern "C" fn spdk_memory_domain_create(
    e: &Provider<'_>,
    domain: *mut *mut spdk_memory_domain,
    type_: spdk_dma_device_type,
    ctx: *mut spdk_memory_domain_ctx,
    id: *const c_char,
) -> Result<c_int, Refused> {
    if domain.is_null() {
        return Err(EINVAL);
    }
    let context = if ctx.is_null() {
        None
    } else {
        // SAFETY: not null, so valid for a read of the size, which is its first field.
        let size = unsafe { ctx.cast::<usize>().read() };
        if size == 0 {
            return Err(EINVAL);
        }
        let mut kept = spdk_memory_domain_ctx {
            size: 0,
            user_ctx: ptr::null_mut(),
            user_ctx_size: 0,
        };
        let len = size.min(size_of::<spdk_memory_domain_ctx>());
        // SAFETY: both are valid for `len` bytes, and one is this function's own.
        unsafe { ptr::copy_nonoverlapping(ctx.cast::<u8>(), (&raw mut kept).cast::<u8>(), len) };
        kept.size = len;
        Some(Arc::new(Kept(kept)))
    };
    // SAFETY: null, or a C string, by the caller's promise.
    let name = (!id.is_null()).then(|| Arc::new(unsafe { CStr::from_ptr(id) }.to_owned()));
    let number = held(e, |l| {
        l.domains.made += 1;
        let number = SYSTEM + 64 * l.domains.made;
        l.domains.list.push(Domain {
            number,
            kind: type_,
            name,
            context,
            translate: None,
        });
        number
    });
    // SAFETY: valid for a write, by the caller's promise.
    unsafe { domain.write(handle(number)) };
    Ok(0)
}

#[fake(entry = spdk::spdk_memory_domain_destroy, on = domain)]
pub(super) extern "C" fn spdk_memory_domain_destroy(e: &Provider<'_>, domain: *mut spdk_memory_domain) {
    if domain.is_null() {
        return;
    }
    if domain.addr() == SYSTEM {
        return e.fail("the system domain is nobody's to destroy");
    }
    let gone = held(e, |l| l.domains.list.extract_if(.., |d| d.number == domain.addr()).count());
    if gone == 0 {
        e.fail(format!("{domain:p} is no memory domain the program has"));
    }
}

#[fake(entry = spdk::spdk_memory_domain_get_dma_device_type, on = domain)]
pub(super) extern "C" fn spdk_memory_domain_get_dma_device_type(e: &Provider<'_>, domain: *mut spdk_memory_domain) -> spdk_dma_device_type {
    self::domain(e, domain, |d| d.kind).unwrap_or(spdk_dma_device_type::TYPE_DMA)
}

#[fake(entry = spdk::spdk_memory_domain_get_dma_device_id, on = domain)]
pub(super) extern "C" fn spdk_memory_domain_get_dma_device_id(e: &Provider<'_>, domain: *mut spdk_memory_domain) -> *const c_char {
    self::domain(e, domain, |d| d.name.as_ref().map_or(ptr::null(), |name| name.as_ptr())).unwrap_or(ptr::null())
}

#[fake(entry = spdk::spdk_memory_domain_get_context, on = domain)]
pub(super) extern "C" fn spdk_memory_domain_get_context(e: &Provider<'_>, domain: *mut spdk_memory_domain) -> *mut spdk_memory_domain_ctx {
    self::domain(e, domain, |d| d.context.as_ref().map_or(ptr::null_mut(), |kept| (&raw const kept.0).cast_mut())).unwrap_or(ptr::null_mut())
}

#[fake(entry = spdk::spdk_memory_domain_get_system_domain)]
pub(super) extern "C" fn spdk_memory_domain_get_system_domain(_: &Provider<'_>) -> *mut spdk_memory_domain {
    handle(SYSTEM)
}

#[fake(entry = spdk::spdk_memory_domain_get_first)]
pub(super) unsafe extern "C" fn spdk_memory_domain_get_first(e: &Provider<'_>, id: *const c_char) -> *mut spdk_memory_domain {
    // SAFETY: null, or a C string, by the caller's promise.
    let name = (!id.is_null()).then(|| unsafe { CStr::from_ptr(id) });
    held(e, |l| l.domains.find(0, name))
}

#[fake(entry = spdk::spdk_memory_domain_get_next, on = prev)]
pub(super) unsafe extern "C" fn spdk_memory_domain_get_next(e: &Provider<'_>, prev: *mut spdk_memory_domain, id: *const c_char) -> *mut spdk_memory_domain {
    // SAFETY: null, or a C string, by the caller's promise.
    let name = (!id.is_null()).then(|| unsafe { CStr::from_ptr(id) });
    held(e, |l| {
        let at = l.domains.list.iter().position(|d| d.number == prev.addr());
        at.map_or(ptr::null_mut(), |at| l.domains.find(at + 1, name))
    })
}

#[fake(entry = spdk::spdk_memory_domain_set_translation, on = domain)]
pub(super) extern "C" fn spdk_memory_domain_set_translation(e: &Provider<'_>, domain: *mut spdk_memory_domain, translate_cb: spdk_memory_domain_translate_memory_cb) {
    self::domain(e, domain, |d| d.translate = Some(translate_cb));
}

/// Asks a domain's own translation, if it has one.
#[fake(entry = spdk::spdk_memory_domain_translate_data, on = src_domain)]
pub(super) unsafe extern "C" fn spdk_memory_domain_translate_data(
    e: &Provider<'_>,
    src_domain: *mut spdk_memory_domain,
    src_domain_ctx: *mut c_void,
    dst_domain: *mut spdk_memory_domain,
    dst_domain_ctx: *mut spdk_memory_domain_translation_ctx,
    addr: *mut c_void,
    len: usize,
    result: *mut spdk_memory_domain_translation_result,
) -> Result<c_int, Refused> {
    let translate = domain(e, src_domain, |d| d.translate).flatten().ok_or(ENOTSUP)?;
    // SAFETY: the program's translation, given what the caller gave.
    let ask = || unsafe { translate(src_domain, src_domain_ctx, dst_domain, dst_domain_ctx, addr, len, result) };
    Ok(e.call_program::<spdk::spdk_memory_domain_set_translation, _>(ask))
}

/// The domain a command's buffer is in, and the context its translation is given.
#[derive(Clone, Copy, Debug)]
pub(super) struct Within {
    pub(super) domain: Context,
    pub(super) context: Context,
}

/// Where the host finds a command's buffer: as given, or as its domain translates it. `None`
/// where that refuses, or answers in pieces.
pub(super) fn in_host(e: &Provider<'_>, within: Option<Within>, at: *mut c_void, len: usize) -> Option<*mut c_void> {
    let Some(Within { domain: of, context }) = within else { return Some(at) };
    let translate = domain(e, of.0.cast(), |d| d.translate).flatten()?;
    let mut result = spdk_memory_domain_translation_result {
        size: size_of::<spdk_memory_domain_translation_result>(),
        ..Default::default()
    };
    // SAFETY: the program's translation, which it keeps good while the command is out.
    let ask = || unsafe { translate(of.0.cast(), context.0, handle(SYSTEM), ptr::null_mut(), at, len, &raw mut result) };
    let code = e.call_program::<spdk::spdk_memory_domain_set_translation, _>(ask);
    (code == 0 && result.iov_count == 1).then_some(result.iov.iov_base)
}

/// Over TCP the host's memory is the one domain; a drive on the bus says it has none.
#[fake(entry = spdk::spdk_nvme_ctrlr_get_memory_domains, on = ctrlr)]
pub(super) unsafe extern "C" fn spdk_nvme_ctrlr_get_memory_domains(e: &Provider<'_>, ctrlr: *const spdk_nvme_ctrlr, domains: *mut *mut spdk_memory_domain, array_size: c_int) -> c_int {
    if controller(e, ctrlr.cast_mut(), |c| c.identity.transport) != Some(Transport::Tcp) {
        return 0;
    }
    if !domains.is_null() && array_size > 0 {
        // SAFETY: valid for a write of at least one, by the caller's promise.
        unsafe { domains.write(handle(SYSTEM)) };
    }
    1
}

/// No simulated drive has a memory buffer of its own.
#[fake(entry = spdk::spdk_nvme_ctrlr_reserve_cmb, on = ctrlr)]
pub(super) extern "C" fn spdk_nvme_ctrlr_reserve_cmb(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) -> Result<c_int, Refused> {
    controller(e, ctrlr, |_| ());
    Err(ENOTSUP)
}

#[fake(entry = spdk::spdk_nvme_ctrlr_map_cmb, on = ctrlr)]
pub(super) unsafe extern "C" fn spdk_nvme_ctrlr_map_cmb(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr, size: *mut usize) -> Result<*mut c_void, Refused> {
    if controller(e, ctrlr, |c| c.identity.transport) == Some(Transport::Bus) {
        // SAFETY: valid for a write, by the caller's promise.
        unsafe { size.write(0) };
    }
    Err(BARE)
}

#[fake(entry = spdk::spdk_nvme_ctrlr_unmap_cmb, on = ctrlr)]
pub(super) extern "C" fn spdk_nvme_ctrlr_unmap_cmb(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) {
    controller(e, ctrlr, |_| ());
}

/// Nothing calls the hooks: no controller over RDMA is simulated.
#[fake(entry = spdk::spdk_nvme_rdma_init_hooks)]
pub(super) extern "C" fn spdk_nvme_rdma_init_hooks(_: &Provider<'_>, hooks: *mut spdk_nvme_rdma_hooks) {
    let _ = hooks;
}
