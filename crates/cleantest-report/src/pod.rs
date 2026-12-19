//! `PodFields`: a plain-old-data type's field layout.

/// How the bytes of a Pod value read, field by field.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum PodLayout {
    /// An unsigned native-endian integer of this many bytes (every supported host is little-endian).
    Uint(u8),
    /// A signed native-endian integer of this many bytes.
    Int(u8),
    /// An `f32`.
    F32,
    /// An `f64`.
    F64,
    /// A `bool` (0 or 1; anything else is refused).
    Bool,
    /// Bytes shown as one hex number: a digest, a fingerprint.
    Hex(u32),
    /// A stored slot of the named chart: a `u32` ordinal written `Chart#n`.
    Slot(&'static str),
    /// A `#[repr(uN)]` enum: its width and its variants by name.
    Enum {
        /// Its width in bytes.
        size: u8,
        /// `(name, discriminant)`.
        variants: &'static [(&'static str, u64)],
    },
    /// An array of one layout.
    Array(&'static PodLayout, u32),
    /// A `#[repr(C)]` struct: its fields.
    Struct(&'static [PodField]),
    /// Reserved bytes: must be zero, never named in a scenario.
    Reserved(u32),
}

/// One field of a Pod struct.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct PodField {
    /// As declared.
    pub name: &'static str,
    /// Its byte offset.
    pub offset: u32,
    /// How its bytes read.
    pub layout: PodLayout,
}
impl PodField {
    /// Creates a field, as `#[derive(PodFields)]` and hand tables write it.
    #[must_use]
    pub const fn new(name: &'static str, offset: u32, layout: PodLayout) -> Self {
        Self { name, offset, layout }
    }
}

/// A Pod type's layout: built from named fields, and compared field by field over its bytes.
/// `#[derive(PodFields)]` writes it, and its `Report`.
pub trait PodFields {
    /// The layout.
    const POD_LAYOUT: PodLayout;
}

macro_rules! pod_scalar {
    ($($t:ty => $l:expr),*) => { $(impl PodFields for $t { const POD_LAYOUT: PodLayout = $l; })* };
}
pod_scalar!(u8 => PodLayout::Uint(1), u16 => PodLayout::Uint(2), u32 => PodLayout::Uint(4), u64 => PodLayout::Uint(8),
        i8 => PodLayout::Int(1), i16 => PodLayout::Int(2), i32 => PodLayout::Int(4), i64 => PodLayout::Int(8),
        f32 => PodLayout::F32, f64 => PodLayout::F64, bool => PodLayout::Bool);
impl<T: PodFields, const N: usize> PodFields for [T; N] {
    #[expect(clippy::cast_possible_truncation, reason = "asserted at most `u32::MAX` just above")]
    const POD_LAYOUT: PodLayout = PodLayout::Array(&T::POD_LAYOUT, {
        assert!(N <= u32::MAX as usize, "an array of more than u32::MAX elements has no Pod layout");
        N as u32
    });
}
