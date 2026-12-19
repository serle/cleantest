//! The dynamic fields and flags of a packet's header: bytes and bits named by whoever asks first.

use core::{
    ffi::{CStr, c_char, c_int},
    fmt,
    ops::Range,
};

use cleantest_sim::provider::{Provider, fake};
use devlib_dpdk as dpdk;
use devlib_dpdk::abi::{rte_mbuf_dynfield, rte_mbuf_dynflag};

use super::{EINVAL, Refused, code, held, rte_errno};

/// The free bytes of a header.
const BYTES: Range<usize> = 92..128;
/// The free bits of its flags.
const BITS: Range<u8> = 23..41;

/// What is registered, by everybody in the process.
#[derive(Clone, Default)]
pub(super) struct Fields {
    /// Each field, and where it is.
    fields: Vec<(rte_mbuf_dynfield, u8)>,
    /// Each flag, and its bit.
    flags: Vec<(rte_mbuf_dynflag, u8)>,
}

impl fmt::Debug for Fields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (fields, flags) = (self.fields.iter().map(|(_, at)| at), self.flags.iter().map(|(_, bit)| bit));
        f.debug_struct("Fields").field("at", &fields.collect::<Vec<_>>()).field("bits", &flags.collect::<Vec<_>>()).finish()
    }
}

/// A name in its array, up to its end: `None` where it is empty or has no end.
fn name(array: &[c_char]) -> Option<Vec<u8>> {
    let bytes: Vec<u8> = array.iter().map(|b| b.cast_unsigned()).take_while(|b| *b != 0).collect();
    (!bytes.is_empty() && bytes.len() < array.len()).then_some(bytes)
}

impl Fields {
    fn is_free(&self, at: usize, size: usize) -> bool {
        let inside = at >= BYTES.start && at + size <= BYTES.end;
        inside && self.fields.iter().all(|(f, o)| at + size <= usize::from(*o) || usize::from(*o) + f.size <= at)
    }
    /// The place for a field: in the smallest aligned block of free bytes it fits, so that the
    /// large ones are left for large fields.
    fn place(&self, size: usize, align: usize) -> Option<usize> {
        let mut blocks = Vec::new();
        let mut at = BYTES.start;
        while at < BYTES.end {
            let fits = |n: &usize| at.is_multiple_of(*n) && self.is_free(at, *n);
            match [32, 16, 8, 4, 2, 1].into_iter().find(fits) {
                Some(n) => {
                    blocks.push((n, at));
                    at += n;
                }
                None => at += 1,
            }
        }
        let best = blocks.into_iter().filter(|(n, at)| *n >= size && at.is_multiple_of(align)).min();
        best.map(|(_, at)| at)
    }

    fn register(&mut self, field: rte_mbuf_dynfield, wanted: Option<usize>) -> Result<u8, Refused> {
        let called = name(&field.name).ok_or(EINVAL)?;
        if field.size == 0 || field.size > 128 || !field.align.is_power_of_two() || field.flags != 0 {
            return Err(EINVAL);
        }
        if wanted.is_some_and(|at| at >= 128 || !at.is_multiple_of(field.align)) {
            return Err(EINVAL);
        }
        if let Some((had, at)) = self.fields.iter().find(|(f, _)| name(&f.name).as_ref() == Some(&called)) {
            let same = (had.size, had.align) == (field.size, field.align) && wanted.is_none_or(|w| w == usize::from(*at));
            return if same { Ok(*at) } else { Err(code(libc::EEXIST)) };
        }
        let at = match wanted {
            Some(at) if self.is_free(at, field.size) => at,
            Some(_) => return Err(code(libc::EBUSY)),
            None => self.place(field.size, field.align).ok_or(code(libc::ENOENT))?,
        };
        let at = u8::try_from(at).map_err(|_| EINVAL)?;
        self.fields.push((field, at));
        Ok(at)
    }

    fn register_flag(&mut self, flag: rte_mbuf_dynflag) -> Result<u8, Refused> {
        let called = name(&flag.name).ok_or(EINVAL)?;
        if flag.flags != 0 {
            return Err(EINVAL);
        }
        if let Some((_, bit)) = self.flags.iter().find(|(f, _)| name(&f.name).as_ref() == Some(&called)) {
            return Ok(*bit);
        }
        let bit = BITS.into_iter().find(|b| self.flags.iter().all(|(_, had)| had != b)).ok_or(code(libc::ENOENT))?;
        self.flags.push((flag, bit));
        Ok(bit)
    }
}

#[fake(entry = dpdk::rte_mbuf_dynfield_register, convention = rte_errno)]
pub(super) unsafe extern "C" fn rte_mbuf_dynfield_register(e: &Provider<'_>, params: *const rte_mbuf_dynfield) -> Result<c_int, Refused> {
    // SAFETY: the caller's structure.
    let field = unsafe { params.as_ref() }.copied().ok_or(EINVAL)?;
    held(e, |l| l.fields.register(field, None)).map(c_int::from)
}

#[fake(entry = dpdk::rte_mbuf_dynfield_register_offset, convention = rte_errno)]
pub(super) unsafe extern "C" fn rte_mbuf_dynfield_register_offset(e: &Provider<'_>, params: *const rte_mbuf_dynfield, offset: usize) -> Result<c_int, Refused> {
    // SAFETY: the caller's structure.
    let field = unsafe { params.as_ref() }.copied().ok_or(EINVAL)?;
    // The largest number there is stands for any place.
    let wanted = (offset != usize::MAX).then_some(offset);
    held(e, |l| l.fields.register(field, wanted)).map(c_int::from)
}

/// The one of `known` that is called `wanted`.
///
/// # Safety
///
/// `wanted` is a C string.
unsafe fn find<T: Copy>(known: &[(T, u8)], wanted: *const c_char, name_of: impl Fn(&T) -> &[c_char]) -> Result<(T, u8), Refused> {
    // SAFETY: by the contract.
    let wanted = unsafe { CStr::from_ptr(wanted) }.to_bytes();
    let found = known.iter().find(|(t, _)| name(name_of(t)).as_deref() == Some(wanted));
    found.copied().ok_or(code(libc::ENOENT))
}

#[fake(entry = dpdk::rte_mbuf_dynfield_lookup, convention = rte_errno)]
pub(super) unsafe extern "C" fn rte_mbuf_dynfield_lookup(e: &Provider<'_>, called: *const c_char, params: *mut rte_mbuf_dynfield) -> Result<c_int, Refused> {
    // SAFETY: the caller's C string.
    let (field, at) = held(e, |l| unsafe { find(&l.fields.fields, called, |f| &f.name) })?;
    if !params.is_null() {
        // SAFETY: the caller's place for the structure.
        unsafe { params.write(field) };
    }
    Ok(at.into())
}

#[fake(entry = dpdk::rte_mbuf_dynflag_register, convention = rte_errno)]
pub(super) unsafe extern "C" fn rte_mbuf_dynflag_register(e: &Provider<'_>, params: *const rte_mbuf_dynflag) -> Result<c_int, Refused> {
    // SAFETY: the caller's structure.
    let flag = unsafe { params.as_ref() }.copied().ok_or(EINVAL)?;
    held(e, |l| l.fields.register_flag(flag)).map(c_int::from)
}

#[fake(entry = dpdk::rte_mbuf_dynflag_lookup, convention = rte_errno)]
pub(super) unsafe extern "C" fn rte_mbuf_dynflag_lookup(e: &Provider<'_>, called: *const c_char, params: *mut rte_mbuf_dynflag) -> Result<c_int, Refused> {
    // SAFETY: the caller's C string.
    let (flag, bit) = held(e, |l| unsafe { find(&l.fields.flags, called, |f| &f.name) })?;
    if !params.is_null() {
        // SAFETY: the caller's place for the structure.
        unsafe { params.write(flag) };
    }
    Ok(bit.into())
}

/// Registers the field and the flag a driver's receive time stamps go by. No card here writes one.
#[fake(entry = dpdk::rte_mbuf_dyn_rx_timestamp_register, convention = rte_errno)]
pub(super) unsafe extern "C" fn rte_mbuf_dyn_rx_timestamp_register(e: &Provider<'_>, field_offset: *mut c_int, rx_flag: *mut u64) -> Result<c_int, Refused> {
    let field = rte_mbuf_dynfield::new(c"rte_dynfield_timestamp", 8, 8);
    let flag = rte_mbuf_dynflag::new(c"rte_dynflag_rx_timestamp");
    let (at, bit) = held(e, |l| Ok::<_, Refused>((l.fields.register(field, None)?, l.fields.register_flag(flag)?)))?;
    if !field_offset.is_null() {
        // SAFETY: the caller's place for the offset.
        unsafe { field_offset.write(at.into()) };
    }
    if !rx_flag.is_null() {
        // SAFETY: the caller's place for the flag.
        unsafe { rx_flag.write(1 << bit) };
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::{BITS, Fields, rte_mbuf_dynfield, rte_mbuf_dynflag};

    #[test]
    fn fields_fill_the_smallest_hole_and_run_out() {
        let mut fields = Fields::default();
        let mut field = |name, size, align| fields.register(rte_mbuf_dynfield::new(name, size, align), None).map_err(i32::from);
        assert_eq!(field(c"four", 4, 4), Ok(92), "the four bytes before the aligned ones");
        assert_eq!(field(c"eight", 8, 8), Ok(96));
        assert_eq!(field(c"eight", 8, 8), Ok(96), "the same field again");
        assert_eq!(field(c"eight", 4, 4), Err(libc::EEXIST));
        assert_eq!(field(c"sixteen", 16, 8), Ok(112));
        assert_eq!(field(c"another", 16, 8), Err(libc::ENOENT));
    }

    #[test]
    fn a_flag_is_one_of_eighteen_bits() {
        let mut fields = Fields::default();
        let names = [c"a", c"b", c"c", c"d", c"e", c"f", c"g", c"h", c"i", c"j", c"k", c"l", c"m", c"n", c"o", c"p", c"q", c"r"];
        for (name, bit) in names.into_iter().zip(BITS) {
            assert_eq!(fields.register_flag(rte_mbuf_dynflag::new(name)), Ok(bit));
        }
        assert_eq!(fields.register_flag(rte_mbuf_dynflag::new(c"s")).map_err(i32::from), Err(libc::ENOENT));
    }
}
