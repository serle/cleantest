//! PCI addresses and transport ids, read from words as SPDK reads them.

use core::{
    ffi::{CStr, c_char, c_int},
    str,
};

use cleantest_sim::provider::{Provider, fake};
use devlib_spdk as spdk;
use devlib_spdk::abi::{spdk_nvme_transport_id, spdk_nvme_transport_type, spdk_nvmf_adrfam, spdk_pci_addr};

use super::{EINVAL, Refused};

/// Hexadecimal numbers with `between` between them; what follows the last is not looked at.
fn numbers<const N: usize>(text: &[u8], between: [u8; N]) -> Option<([u32; N], u32)> {
    let mut rest = text;
    let mut number = || {
        let start = rest.iter().position(|b| !b.is_ascii_whitespace())?;
        let digits = &rest[start..];
        let digits = digits.strip_prefix(b"0x").or_else(|| digits.strip_prefix(b"0X")).unwrap_or(digits);
        let len = digits.iter().take_while(|b| b.is_ascii_hexdigit()).count();
        let value = u32::from_str_radix(str::from_utf8(&digits[..len]).ok()?, 16).ok()?;
        rest = &digits[len..];
        let next = rest.first().copied();
        rest = rest.get(1..).unwrap_or_default();
        Some((value, next))
    };
    let mut all = [0; N];
    for (value, between) in all.iter_mut().zip(between) {
        let (read, next) = number()?;
        if next != Some(between) {
            return None;
        }
        *value = read;
    }
    Some((all, number()?.0))
}

/// `domain:bus:device.function` and its shorter forms.
pub(super) fn pci_address(text: &[u8]) -> Option<spdk_pci_addr> {
    let whole = || numbers(text, *b"::.").or_else(|| numbers(text, *b"..."));
    let no_domain = || numbers(text, *b":.").or_else(|| numbers(text, *b".."));
    let no_function = || numbers(text, *b":").or_else(|| numbers(text, *b"."));
    let (domain, bus, dev, func) = whole()
        .map(|([domain, bus, dev], func)| (domain, bus, dev, func))
        .or_else(|| numbers(text, *b"::").map(|([domain, bus], dev)| (domain, bus, dev, 0)))
        .or_else(|| no_domain().map(|([bus, dev], func)| (0, bus, dev, func)))
        .or_else(|| no_function().map(|([bus], dev)| (0, bus, dev, 0)))?;
    let (bus, dev, func) = (u8::try_from(bus).ok()?, u8::try_from(dev).ok()?, u8::try_from(func).ok()?);
    (dev <= 0x1f && func <= 7).then_some(spdk_pci_addr { domain, bus, dev, func })
}

/// Reads a PCI address; one that is none leaves `addr` as it was.
#[fake(entry = spdk::spdk_pci_addr_parse)]
pub(super) unsafe extern "C" fn spdk_pci_addr_parse(_: &Provider<'_>, addr: *mut spdk_pci_addr, bdf: *const c_char) -> Result<c_int, Refused> {
    if addr.is_null() || bdf.is_null() {
        return Err(EINVAL);
    }
    // SAFETY: a C string, by the caller's promise.
    let text = unsafe { CStr::from_ptr(bdf) };
    let read = pci_address(text.to_bytes()).ok_or(EINVAL)?;
    // SAFETY: valid for a write, by the caller's promise.
    unsafe { addr.write(read) };
    Ok(0)
}

/// Writes `value` as a C string: `None` where it does not fit.
pub(super) fn put(into: &mut [c_char], value: &[u8]) -> Option<()> {
    let (text, rest) = into.split_at_mut_checked(value.len())?;
    *rest.first_mut()? = 0;
    for (to, from) in text.iter_mut().zip(value) {
        *to = from.cast_signed();
    }
    Some(())
}

/// The next `key:value` or `key=value` of `text`, and what follows it.
fn next_word(text: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let blank = |b: &u8| matches!(b, b' ' | b'\t' | b'\n');
    let text = &text[text.iter().position(|b| !blank(b)).unwrap_or(text.len())..];
    let (key, rest) = text.split_at_checked(text.iter().position(|b| matches!(b, b':' | b'='))?)?;
    let rest = &rest[1..];
    let (value, rest) = rest.split_at(rest.iter().position(blank).unwrap_or(rest.len()));
    (key.len() < 32 && !value.is_empty() && value.len() < 1024).then_some((key, value, rest))
}

/// Writes one word into `id`: `None` for a value its key cannot have.
fn set(id: &mut spdk_nvme_transport_id, key: &[u8], value: &[u8]) -> Option<()> {
    let is = |name: &str| value.eq_ignore_ascii_case(name.as_bytes());
    match key.to_ascii_lowercase().as_slice() {
        b"trtype" => {
            put(&mut id.trstring, &value.to_ascii_uppercase())?;
            id.trtype = match () {
                () if is("PCIe") => spdk_nvme_transport_type::PCIE,
                () if is("RDMA") => spdk_nvme_transport_type::RDMA,
                () if is("FC") => spdk_nvme_transport_type::FC,
                () if is("TCP") => spdk_nvme_transport_type::TCP,
                () if is("VFIOUSER") => spdk_nvme_transport_type::VFIOUSER,
                () => spdk_nvme_transport_type::CUSTOM,
            };
        }
        b"adrfam" => {
            id.adrfam = match () {
                () if is("IPv4") => spdk_nvmf_adrfam::IPV4,
                () if is("IPv6") => spdk_nvmf_adrfam::IPV6,
                () if is("IB") => spdk_nvmf_adrfam::IB,
                () if is("FC") => spdk_nvmf_adrfam::FC,
                () => return None,
            };
        }
        b"traddr" => put(&mut id.traddr, value)?,
        b"trsvcid" => put(&mut id.trsvcid, value)?,
        b"subnqn" => put(&mut id.subnqn, value)?,
        // Its value is checked for its length alone.
        b"priority" if value.len() <= 4 => id.priority = str::from_utf8(value).ok().and_then(|v| v.parse().ok()).unwrap_or(0),
        b"priority" => return None,
        _ => {}
    }
    Some(())
}

/// Reads a transport id, word by word: the words before a wrong one are written.
#[fake(entry = spdk::spdk_nvme_transport_id_parse)]
pub(super) unsafe extern "C" fn spdk_nvme_transport_id_parse(_: &Provider<'_>, trid: *mut spdk_nvme_transport_id, str: *const c_char) -> Result<c_int, Refused> {
    if str.is_null() {
        return Err(EINVAL);
    }
    // SAFETY: null, or valid for the read and the write, by the caller's promise.
    let id = unsafe { trid.as_mut() }.ok_or(EINVAL)?;
    // SAFETY: a C string, by the caller's promise.
    let mut rest = unsafe { CStr::from_ptr(str) }.to_bytes();
    while !rest.is_empty() {
        let (key, value, after) = next_word(rest).ok_or(EINVAL)?;
        set(id, key, value).ok_or(EINVAL)?;
        rest = after;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::{next_word, pci_address};

    #[test]
    fn an_address_has_its_shorter_forms() {
        let read = |text: &str| pci_address(text.as_bytes()).map(|a| (a.domain, a.bus, a.dev, a.func));
        assert_eq!(read("0001:5e:1f.7"), Some((1, 0x5e, 0x1f, 7)));
        assert_eq!(read("0001.5e.1f.7"), Some((1, 0x5e, 0x1f, 7)));
        assert_eq!(read("1:5e:02"), Some((1, 0x5e, 2, 0)));
        assert_eq!(read("5e:02.1"), Some((0, 0x5e, 2, 1)));
        assert_eq!(read("5e:02"), Some((0, 0x5e, 2, 0)));
        for wrong in ["", "5e", "nonsense", "0:100:0.0", "0:0:20.0", "0:0:0.8"] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_word_has_a_key_and_a_value() {
        assert_eq!(next_word(b" a:b:c d"), Some((b"a".as_slice(), b"b:c".as_slice(), b" d".as_slice())));
        assert_eq!(next_word(b"a=b:c"), Some((b"a".as_slice(), b"b:c".as_slice(), b"".as_slice())));
        assert!(next_word(b"bogus").is_none() && next_word(b"a: b").is_none());
    }
}
