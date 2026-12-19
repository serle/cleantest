//! The version, the instance, and the list of physical devices.

use core::ffi::{CStr, c_char};

use cleantest_sim::provider::{Provider, fake};
use devlib_vulkan as vk;
use devlib_vulkan::abi::{VkAllocationCallbacks, VkExtensionProperties, VkInstance, VkInstanceCreateInfo, VkPhysicalDevice, VkResult, VkStructureType};

use super::{Kind, Library, OK, Refused, UNKNOWN, find, handle, no, number, place, put, put_list};
use crate::{
    chain::{Chain, array, structure},
    gpu::Gpu,
    model::API,
};

pub(super) unsafe extern "C" fn vkEnumerateInstanceVersion(version: *mut u32) -> VkResult {
    if version.is_null() {
        return VkResult::ERROR_UNKNOWN;
    }
    // SAFETY: the caller's place for the number.
    unsafe { version.write(API) };
    OK
}

/// The simulated loader has no instance extension, so it lists none.
#[fake(entry = vk::vkEnumerateInstanceExtensionProperties)]
pub(super) unsafe extern "C" fn vkEnumerateInstanceExtensionProperties(
    _: &Provider<'_>,
    pLayerName: *const c_char,
    pPropertyCount: *mut u32,
    pProperties: *mut VkExtensionProperties,
) -> Result<VkResult, Refused> {
    if !pLayerName.is_null() {
        return Err(no(VkResult::ERROR_LAYER_NOT_PRESENT));
    }
    // SAFETY: the caller's count and array.
    unsafe { put_list(pPropertyCount, pProperties, &[]) }
}

#[fake(entry = vk::vkCreateInstance)]
pub(super) unsafe extern "C" fn vkCreateInstance(
    e: &Provider<'_>,
    pCreateInfo: *const VkInstanceCreateInfo,
    _pAllocator: *const VkAllocationCallbacks,
    pInstance: *mut VkInstance,
) -> Result<VkResult, Refused> {
    let call = "vkCreateInstance";
    // SAFETY: the caller's structure.
    let info = unsafe { structure(e, call, pCreateInfo, VkStructureType::INSTANCE_CREATE_INFO) }.ok_or(UNKNOWN)?;
    // SAFETY: its chain.
    unsafe { Chain::read(e, call, info.pNext, &[]) };
    if info.enabledLayerCount > 0 {
        return Err(no(VkResult::ERROR_LAYER_NOT_PRESENT));
    }
    if info.enabledExtensionCount > 0 {
        return Err(no(VkResult::ERROR_EXTENSION_NOT_PRESENT));
    }
    let instance = number(e);
    place(e, instance, Kind::Instance, None, 0);
    for (_, card) in e.cards::<Gpu>() {
        let physical = number(e);
        place(e, physical, Kind::Physical, Some(card), instance);
    }
    // SAFETY: the caller's place for the handle.
    unsafe { put(pInstance, handle(instance)) }
}

#[fake(entry = vk::vkDestroyInstance, on = instance)]
pub(super) extern "C" fn vkDestroyInstance(e: &Provider<'_>, instance: VkInstance, _pAllocator: *const VkAllocationCallbacks) {
    if instance.is_null() {
        return;
    }
    let Some((id, _)) = find(e, instance, Kind::Instance, "vkDestroyInstance") else { return };
    let devices = e.state(|l: &mut Library| {
        let physical: Vec<u64> = l.places.iter().filter(|(_, p)| p.kind == Kind::Physical && p.parent == id).map(|(p, _)| *p).collect();
        let devices = l.places.values().filter(|p| p.kind == Kind::Device && p.parent == id).count();
        l.places.retain(|at, _| *at != id && !physical.contains(at));
        devices
    });
    if devices > 0 {
        e.fail(format!("vkDestroyInstance: the instance still has {devices} VkDevice (VUID-vkDestroyInstance-instance-00629)"));
    }
}

#[fake(entry = vk::vkEnumeratePhysicalDevices, on = instance)]
pub(super) unsafe extern "C" fn vkEnumeratePhysicalDevices(
    e: &Provider<'_>,
    instance: VkInstance,
    pPhysicalDeviceCount: *mut u32,
    pPhysicalDevices: *mut VkPhysicalDevice,
) -> Result<VkResult, Refused> {
    let (id, _) = find(e, instance, Kind::Instance, "vkEnumeratePhysicalDevices").ok_or(UNKNOWN)?;
    let of = |l: &mut Library| l.places.iter().filter(|(_, p)| p.kind == Kind::Physical && p.parent == id).map(|(p, _)| *p).collect::<Vec<u64>>();
    let list: Vec<VkPhysicalDevice> = e.state(of).into_iter().map(handle).collect();
    // SAFETY: the caller's count and array.
    unsafe { put_list(pPhysicalDeviceCount, pPhysicalDevices, &list) }
}

/// The names in a program's array of C strings.
///
/// # Safety
///
/// `at` is valid for reads of `len` pointers, each to a C string that outlives the answer.
pub(super) unsafe fn names<'n>(at: *const *const c_char, len: u32) -> Vec<&'n CStr> {
    // SAFETY: the caller's.
    let names = unsafe { array(at, len) };
    names
        .into_iter()
        // SAFETY: the caller's C strings.
        .map(|name| unsafe { CStr::from_ptr(name) })
        .collect()
}
