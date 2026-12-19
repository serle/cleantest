//! The `pNext` chains: each structure begins with its type and the next one's address.

use core::ffi::c_void;

use cleantest_sim::provider::Provider;
use devlib_vulkan::abi::VkStructureType;

/// How every structure of a chain begins.
#[repr(C)]
#[derive(Clone, Copy)]
struct Link {
    r#type: VkStructureType,
    next: *const c_void,
}

/// The structures chained to one the program gave.
pub(crate) struct Chain(Vec<(VkStructureType, *const c_void)>);

impl Chain {
    /// Walks the chain that begins at `next`. A structure that is not in `known` fails the test:
    /// the simulated driver would pass over what the program asks for.
    ///
    /// # Safety
    ///
    /// `next` is null or begins a valid chain, as every Vulkan call demands.
    pub(crate) unsafe fn read(e: &Provider<'_>, call: &str, mut next: *const c_void, known: &[VkStructureType]) -> Self {
        let mut links = Vec::new();
        while !next.is_null() {
            // SAFETY: the caller's: a live structure of a chain, which begins as `Link` does.
            let link = unsafe { next.cast::<Link>().read() };
            if known.contains(&link.r#type) {
                links.push((link.r#type, next));
            } else {
                e.fail(format!("{call} was given a structure of type {}, which the simulated driver does not read", link.r#type.0));
            }
            next = link.next;
        }
        Self(links)
    }

    /// Where the structure of `r#type` is.
    pub(crate) fn find(&self, r#type: VkStructureType) -> Option<*const c_void> {
        self.0.iter().find(|(t, _)| *t == r#type).map(|(_, at)| *at)
    }
}

/// Reads the structure a call was given, which says it is of `r#type`.
///
/// # Safety
///
/// `at` is null, or a live `T` that begins with a structure type.
pub(crate) unsafe fn structure<T: Copy>(e: &Provider<'_>, call: &str, at: *const T, r#type: VkStructureType) -> Option<T> {
    if at.is_null() {
        e.fail(format!("{call} was given a null structure"));
        return None;
    }
    // SAFETY: the caller's: every such structure begins with its type.
    let is = unsafe { at.cast::<VkStructureType>().read() };
    if is != r#type {
        e.fail(format!("{call} was given a structure whose sType is {}, where {} belongs", is.0, r#type.0));
        return None;
    }
    // SAFETY: the caller's: a live `T`.
    Some(unsafe { at.read() })
}

/// Reads a program's array of `len` elements.
///
/// # Safety
///
/// `at` is valid for reads of `len` elements, or `len` is 0.
pub(crate) unsafe fn array<T: Copy>(at: *const T, len: u32) -> Vec<T> {
    (0..len as usize)
        // SAFETY: the caller's: within the array.
        .map(|i| unsafe { at.wrapping_add(i).read() })
        .collect()
}
