//! What the library reads of a module's image: its kernels, where the image is PTX text. Nothing
//! is compiled, and a kernel does what its twin does.

use core::ffi::{CStr, c_void};

use devlib_cuda::abi::CUresult;

use crate::model::PTX;

/// The kernels of an image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kernels {
    /// Each kernel's name and the sizes of its parameters.
    Text(Vec<(String, Vec<usize>)>),
    /// A compiled image: its kernels are whatever has a twin.
    Compiled,
}

/// The first bytes of an ELF file (a `cubin`), and of a fat binary.
const ELF: [u8; 4] = *b"\x7fELF";
const FAT: [u8; 4] = [0x50, 0xed, 0x55, 0xba];

/// Reads the image at `image`.
///
/// # Safety
///
/// It is a compiled image, or NUL-terminated text.
pub(crate) unsafe fn read(image: *const c_void) -> Result<Kernels, CUresult> {
    let bytes = image.cast::<u8>();
    let starts = |with: [u8; 4]| {
        // SAFETY: (of each read) the bytes before it matched and were not NUL, so the text or
        // image goes on.
        with.iter().enumerate().all(|(i, b)| unsafe { bytes.wrapping_add(i).read() } == *b)
    };
    if starts(ELF) || starts(FAT) {
        return Ok(Kernels::Compiled);
    }
    // SAFETY: the caller's promise: it is no compiled image, so text.
    let text = unsafe { CStr::from_ptr(image.cast()) }.to_str().map_err(|_| CUresult::INVALID_IMAGE)?;
    parse(text)
}

/// Reads PTX text: its version, and its `.entry` lines.
fn parse(text: &str) -> Result<Kernels, CUresult> {
    let text = uncommented(text);
    let version = text.trim_start().strip_prefix(".version").ok_or(CUresult::INVALID_IMAGE)?;
    let version = version.split_whitespace().next().and_then(|v| v.split_once('.'));
    let version = version.and_then(|(major, minor)| Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?)));
    if version.ok_or(CUresult::INVALID_PTX)? > PTX {
        return Err(CUresult::UNSUPPORTED_PTX_VERSION);
    }
    let kernels = text.split(".entry").skip(1).map(|rest| {
        let end = rest.find(['(', '{']).unwrap_or(rest.len());
        let name = rest[..end].trim().to_owned();
        let list = rest[end..].strip_prefix('(').and_then(|r| r.split_once(')'));
        let sizes = list.map_or(Ok(Vec::new()), |(list, _)| {
            list.split(',').filter(|p| !p.trim().is_empty()).map(|p| size(p).ok_or(CUresult::INVALID_PTX)).collect()
        });
        Ok((name, sizes?))
    });
    kernels.collect::<Result<_, _>>().map(Kernels::Text)
}

/// The bytes a parameter takes: `.param .u64 out`, `.param .align 8 .b8 quote[24]`.
fn size(parameter: &str) -> Option<usize> {
    let bits = parameter.split_whitespace().find_map(|w| {
        let w = w.strip_prefix('.')?;
        w.strip_prefix(['u', 's', 'b', 'f'])?.parse::<usize>().ok()
    })?;
    let many = parameter.split_once('[').map_or(Some(1), |(_, n)| n.trim_end().strip_suffix(']')?.trim().parse().ok())?;
    Some(bits / 8 * many)
}

fn uncommented(text: &str) -> String {
    let lines = text.lines().map(|l| l.split("//").next().unwrap_or_default());
    let mut text = lines.collect::<Vec<_>>().join("\n");
    while let Some(start) = text.find("/*") {
        let end = text[start..].find("*/").map_or(text.len(), |n| start + n + 2);
        text.replace_range(start..end, " ");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{CUresult, Kernels, parse};

    #[test]
    fn a_kernel_is_read_with_the_size_of_each_parameter() {
        let text =
            "// prices\n.version 6.4\n.target sm_52 /* a\ncomment */\n.visible .entry price(.param .u64 out, .param .align 8 .b8 quote[24],\n .param .f32 rate)\n{ ret; }\n.entry idle() { ret; }";
        let wanted = vec![("price".to_owned(), vec![8, 24, 4]), ("idle".to_owned(), vec![])];
        assert_eq!(parse(text), Ok(Kernels::Text(wanted)));
    }

    #[test]
    fn what_is_no_module_is_refused_as_the_driver_refuses_it() {
        assert_eq!(parse("garbage, not an image"), Err(CUresult::INVALID_IMAGE));
        assert_eq!(parse(".version 9.9\n.target sm_99\n"), Err(CUresult::UNSUPPORTED_PTX_VERSION));
    }
}
