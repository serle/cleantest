//! The software-device level: a real library over a device with no hardware, selected
//! with `backend: software`. The world derives the capability from that declaration: a host
//! without the device skips (a scenario, with kind `requires`); these tests say why and return,
//! unless `CLEANTEST_HW=1` asks for the hardware lane, where a missing device fails.
//!
//! The root setup for rxe is `build/s7/ROOT-SETUP.md`'s; lavapipe and DPDK's virtual devices need
//! none.

use core::ffi::{CStr, c_char, c_int, c_void};
use std::{env, io::Write as _, ptr::NonNull};

use cleantest_contract::{__private::WorldDecl, SimWorld, verb};
use worldports::{Library, LoadFlags, Loader as _, World as _};

use crate::support::{expect, world_from};

/// The world of `yaml`, or `None` when this host lacks the software device it declares (and the
/// hardware lane did not ask for it).
fn software_world(yaml: &str, name: &str) -> Option<SimWorld> {
    let decl: WorldDecl = serde_yaml_ng::from_str(yaml).expect("a declaration");
    if let Some((cap, why)) = decl.missing_software() {
        assert!(env::var_os("CLEANTEST_HW").is_none(), "the hardware lane needs `{cap}`: {why}");
        let _ = writeln!(std::io::stderr(), "skipped: requires {cap}: {why}");
        return None;
    }
    // The Vulkan loader reads its driver list from the real environment before the program runs:
    // the test names lavapipe's manifest there, so the loader sees lavapipe alone.
    let yaml = match hostprobes::lavapipe_icd() {
        Some(icd) if yaml.contains("libvulkan") => format!("{yaml}\nenv: {{ VK_ICD_FILENAMES: \"{}\" }}", icd.display()),
        _ => yaml.to_owned(),
    };
    Some(world_from(&yaml, name).expect("a world"))
}

/// Opens `soname` through `w`'s loader, which routes it to the real dynamic linker.
fn open(w: &SimWorld, soname: &CStr) -> Library {
    // SAFETY: libibverbs, the Vulkan loader and DPDK's EAL are built to be loaded at run time;
    // their initialisers register providers and drivers and touch no state this test holds.
    // Loaded `LOCAL`, they interpose on nothing; each symbol is used at the type its header
    // gives (`sym`).
    unsafe { w.loader().open(soname, LoadFlags::standard()) }.unwrap_or_else(|e| panic!("{}: {e}", soname.to_string_lossy()))
}

/// The symbol `name` of `lib` as a function of type `F`.
///
/// # Safety
///
/// `F` is the C function type the library's header gives `name`.
unsafe fn sym<F: Copy>(w: &SimWorld, lib: Library, name: &CStr) -> F {
    let at: NonNull<c_void> = w.loader().symbol(lib, name).unwrap_or_else(|| panic!("the library has no {}", name.to_string_lossy()));
    // A type of another size is no function pointer: refused when `sym` is instantiated.
    const { assert!(size_of::<F>() == size_of::<*mut c_void>(), "`F` must be a function pointer") };
    // SAFETY: the caller's contract: `at` is a function of type `F`.
    unsafe { core::mem::transmute_copy::<*mut c_void, F>(&at.as_ptr()) }
}

type GetDeviceList = unsafe extern "C" fn(*mut c_int) -> *mut *mut c_void;
type FreeDeviceList = unsafe extern "C" fn(*mut *mut c_void);
type GetDeviceName = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type OpenDevice = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type CloseDevice = unsafe extern "C" fn(*mut c_void) -> c_int;
type AllocPd = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type DeallocPd = unsafe extern "C" fn(*mut c_void) -> c_int;
type RegMr = unsafe extern "C" fn(*mut c_void, *mut c_void, usize, c_int) -> *mut c_void;
type DeregMr = unsafe extern "C" fn(*mut c_void) -> c_int;

/// `IBV_ACCESS_LOCAL_WRITE`.
const LOCAL_WRITE: c_int = 1;

/// libibverbs over Soft-RoCE: the real library lists `rxe0`, opens it, and registers memory.
#[test]
#[cfg_attr(miri, ignore = "loads a real library")]
fn libibverbs_runs_over_soft_roce() {
    let Some(w) = software_world("libraries: { libibverbs.so.1: { backend: software } }", "rxe") else {
        return;
    };
    let lib = open(&w, c"libibverbs.so.1");
    // SAFETY: here and in each `sym` below, the type is the one `infiniband/verbs.h` (rdma-core 61) gives
    // the symbol.
    let list = unsafe { sym::<GetDeviceList>(&w, lib, c"ibv_get_device_list") };
    // SAFETY: as above.
    let free = unsafe { sym::<FreeDeviceList>(&w, lib, c"ibv_free_device_list") };
    // SAFETY: as above.
    let name = unsafe { sym::<GetDeviceName>(&w, lib, c"ibv_get_device_name") };
    // SAFETY: as above.
    let open_dev = unsafe { sym::<OpenDevice>(&w, lib, c"ibv_open_device") };
    // SAFETY: as above.
    let close = unsafe { sym::<CloseDevice>(&w, lib, c"ibv_close_device") };
    // SAFETY: as above.
    let alloc_pd = unsafe { sym::<AllocPd>(&w, lib, c"ibv_alloc_pd") };
    // SAFETY: as above.
    let dealloc_pd = unsafe { sym::<DeallocPd>(&w, lib, c"ibv_dealloc_pd") };
    // SAFETY: as above.
    let reg_mr = unsafe { sym::<RegMr>(&w, lib, c"ibv_reg_mr") };
    // SAFETY: as above.
    let dereg_mr = unsafe { sym::<DeregMr>(&w, lib, c"ibv_dereg_mr") };
    let mut n = 0;
    // SAFETY: `n` is valid for one write; the list is freed below, once.
    let devices = unsafe { list(&raw mut n) };
    assert!(!devices.is_null(), "ibv_get_device_list: {}", std::io::Error::last_os_error());
    // SAFETY: the list holds `n` devices, then NULL, live until it is freed below.
    let devices_slice = unsafe { core::slice::from_raw_parts(devices, usize::try_from(n).expect("a count")) };
    let is_rxe = |d: *mut c_void| {
        // SAFETY: `d` is a device of the live list.
        let at = unsafe { name(d) };
        // SAFETY: a device's name is NUL-terminated and lives as long as the list.
        unsafe { CStr::from_ptr(at) }.to_bytes().starts_with(b"rxe")
    };
    let rxe = devices_slice.iter().copied().find(|d| is_rxe(*d)).expect("an rxe device");
    // SAFETY: `rxe` is a device of the live list.
    let ctx = unsafe { open_dev(rxe) };
    assert!(!ctx.is_null(), "ibv_open_device: {}", std::io::Error::last_os_error());
    // SAFETY: `ctx` is an open context.
    let pd = unsafe { alloc_pd(ctx) };
    assert!(!pd.is_null(), "ibv_alloc_pd: {}", std::io::Error::last_os_error());
    let mut buf = vec![0_u8; 64 * 1024];
    // SAFETY: `pd` is live; `buf` is valid for its length and outlives the registration.
    let mr = unsafe { reg_mr(pd, buf.as_mut_ptr().cast(), buf.len(), LOCAL_WRITE) };
    assert!(!mr.is_null(), "ibv_reg_mr: {}", std::io::Error::last_os_error());
    // SAFETY: here and in the three releases below, each object is live and released once, in reverse order of
    // its making.
    expect(&unsafe { dereg_mr(mr) }).eq(0);
    // SAFETY: as above.
    expect(&unsafe { dealloc_pd(pd) }).eq(0);
    // SAFETY: as above.
    expect(&unsafe { close(ctx) }).eq(0);
    // SAFETY: as above.
    unsafe { free(devices) };
    expect(&w.journal().lines().iter().any(|l| l.contains("libibverbs.so.1 (the real dynamic linker)"))).eq(true);
}

/// `VkApplicationInfo` and `VkInstanceCreateInfo`, the fields `vkCreateInstance` reads.
#[repr(C)]
struct InstanceCreateInfo {
    s_type: c_int,
    p_next: *const c_void,
    flags: u32,
    app: *const c_void,
    layers: u32,
    layer_names: *const *const c_char,
    extensions: u32,
    extension_names: *const *const c_char,
}

/// `VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO`.
const INSTANCE_CREATE_INFO: c_int = 1;
/// `VkPhysicalDeviceProperties`' size and its `deviceName`'s offset (`vulkan_core.h`).
const PROPERTIES: usize = 824;
const DEVICE_NAME: usize = 20;

type CreateInstance = unsafe extern "C" fn(*const InstanceCreateInfo, *const c_void, *mut *mut c_void) -> c_int;
type DestroyInstance = unsafe extern "C" fn(*mut c_void, *const c_void);
type EnumerateDevices = unsafe extern "C" fn(*mut c_void, *mut u32, *mut *mut c_void) -> c_int;
type DeviceProperties = unsafe extern "C" fn(*mut c_void, *mut u8);

/// In a child, whose real environment the world builds: the Vulkan loader's physical devices,
/// by name, joined with `;`.
#[verb]
fn vulkan_devices(w: SimWorld) -> String {
    let lib = open(&w, c"libvulkan.so.1");
    // SAFETY: here and in each `sym` below, the type is the one `vulkan_core.h` gives the symbol.
    let create = unsafe { sym::<CreateInstance>(&w, lib, c"vkCreateInstance") };
    // SAFETY: as above.
    let destroy = unsafe { sym::<DestroyInstance>(&w, lib, c"vkDestroyInstance") };
    // SAFETY: as above.
    let enumerate = unsafe { sym::<EnumerateDevices>(&w, lib, c"vkEnumeratePhysicalDevices") };
    // SAFETY: as above.
    let properties = unsafe { sym::<DeviceProperties>(&w, lib, c"vkGetPhysicalDeviceProperties") };
    let info = InstanceCreateInfo {
        s_type: INSTANCE_CREATE_INFO,
        p_next: core::ptr::null(),
        flags: 0,
        app: core::ptr::null(),
        layers: 0,
        layer_names: core::ptr::null(),
        extensions: 0,
        extension_names: core::ptr::null(),
    };
    let mut instance = core::ptr::null_mut();
    // SAFETY: `info` is a valid create-info with no chain; `instance` is valid for one write.
    expect(&unsafe { create(&raw const info, core::ptr::null(), &raw mut instance) }).eq(0);
    let mut n = 0_u32;
    // SAFETY: `instance` is live; a null list asks for the count.
    expect(&unsafe { enumerate(instance, &raw mut n, core::ptr::null_mut()) }).eq(0);
    let mut devices = vec![core::ptr::null_mut(); n as usize];
    // SAFETY: `devices` holds `n` slots.
    expect(&unsafe { enumerate(instance, &raw mut n, devices.as_mut_ptr()) }).eq(0);
    let names: Vec<String> = devices
        .iter()
        .map(|d| {
            let mut props = vec![0_u8; PROPERTIES];
            // SAFETY: `d` is a physical device of the live instance; `props` is the struct's size.
            unsafe { properties(*d, props.as_mut_ptr()) };
            CStr::from_bytes_until_nul(&props[DEVICE_NAME..]).expect("a NUL-terminated name").to_string_lossy().into_owned()
        })
        .collect();
    // SAFETY: the instance is live and destroyed once.
    unsafe { destroy(instance, core::ptr::null()) };
    names.join(";")
}

/// The Vulkan loader over lavapipe: the world names lavapipe's ICD in the child's real
/// environment, so the loader sees lavapipe alone, whatever GPUs the host has.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn the_vulkan_loader_runs_over_lavapipe() {
    let Some(w) = software_world("libraries: { libvulkan.so.1: { backend: software } }", "lavapipe") else {
        return;
    };
    let c = w.child("vulkan").spawn(vulkan_devices);
    let names = c.value().as_str().map(str::to_owned).expect("the device names");
    expect(&(!names.is_empty() && names.split(';').all(|n| n.starts_with("llvmpipe")))).eq(true);
}

type EalInit = unsafe extern "C" fn(c_int, *mut *mut c_char) -> c_int;
type EalCleanup = unsafe extern "C" fn() -> c_int;
type EthCount = unsafe extern "C" fn() -> u16;

/// In a child, since EAL initialises once per process: EAL over two null virtual devices, and
/// the ports ethdev counts.
#[verb]
fn dpdk_ports(w: SimWorld) -> u64 {
    let eal = open(&w, c"librte_eal.so.26");
    let eth = open(&w, c"librte_ethdev.so.26");
    // SAFETY: here and in each `sym` below, the type is the one `rte_eal.h` and `rte_ethdev.h` (DPDK
    // 25.11) give the symbol.
    let init = unsafe { sym::<EalInit>(&w, eal, c"rte_eal_init") };
    // SAFETY: as above.
    let cleanup = unsafe { sym::<EalCleanup>(&w, eal, c"rte_eal_cleanup") };
    // SAFETY: as above.
    let count = unsafe { sym::<EthCount>(&w, eth, c"rte_eth_dev_count_avail") };
    let args = [
        "ct-dpdk",
        "--no-huge",
        "-m",
        "64",
        "--no-pci",
        "--in-memory",
        "--vdev=net_null0",
        "--vdev=net_null1",
        "--log-level=lib.*:error",
    ];
    let mut owned: Vec<Vec<u8>> = args.iter().map(|a| [a.as_bytes(), b"\0"].concat()).collect();
    let mut argv: Vec<*mut c_char> = owned.iter_mut().map(|a| a.as_mut_ptr().cast()).collect();
    // SAFETY: `argv` holds `args.len()` NUL-terminated strings, live for the call (EAL may
    // permute the array, which is ours).
    let done = unsafe { init(c_int::try_from(argv.len()).expect("a count"), argv.as_mut_ptr()) };
    assert!(done >= 0, "rte_eal_init: {done}");
    // SAFETY: EAL is initialised.
    let ports = unsafe { count() };
    // SAFETY: EAL is initialised, and nothing of it is used after.
    unsafe { cleanup() };
    u64::from(ports)
}

/// DPDK over its virtual devices: two `net_null` ports, with no hugepages and no NIC.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn dpdk_runs_over_its_virtual_devices() {
    let Some(w) = software_world("libraries: { librte_eal.so.26: { backend: software }, librte_ethdev.so.26: { backend: software } }", "dpdk") else {
        return;
    };
    let c = w.child("dpdk").spawn(dpdk_ports);
    expect(&c.value().as_u64()).eq(Some(2));
}

/// A software backend for a library no linked crate states a device for is refused, naming the
/// linked probes.
#[test]
fn a_software_backend_names_its_device() {
    // Miri reads no link section: the test hands the blocks over, as a scenario's
    // `with_providers` does.
    #[cfg(miri)]
    cleantest_sim::provider::hand_over(&[&hostprobes::RXE, &hostprobes::LAVAPIPE, &hostprobes::DPDK_VDEV]);
    let e = world_from("libraries: { libcuda.so.1: { backend: software } }", "no_device")
        .map(drop)
        .expect_err("refused")
        .to_string();
    expect(&e).contains_substring("world.libraries.libcuda.so.1.backend: no linked crate states a software device for `libcuda.so.1`");
    let probes = e.split_once("the linked probes: ").map(|(_, list)| list.to_owned()).unwrap_or_default();
    for probe in ["rxe", "lavapipe", "dpdk_vdev"] {
        expect(&probes).contains_substring(probe);
    }
}
