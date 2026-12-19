//! The machine's identities: `boot_id` per boot and the machine id, derived from the seed.

/// Returns the next value of a `splitmix64` stream, a fixed, well-mixed hash of `x`.
const fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Returns a version-4 UUID text derived from `seed` and the boot `generation`.
pub(super) fn boot_id(seed: u64, generation: u64) -> String {
    let hi = splitmix64(seed ^ splitmix64(generation));
    let lo = splitmix64(hi ^ 0x0062_6f6f_745f_6964);
    let hi = (hi & 0xffff_ffff_ffff_0fff) | 0x0000_0000_0000_4000;
    let lo = (lo & 0x3fff_ffff_ffff_ffff) | 0x8000_0000_0000_0000;
    format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", hi >> 32, (hi >> 16) & 0xffff, hi & 0xffff, lo >> 48, lo & 0xffff_ffff_ffff)
}

/// Returns a machine id (32 hex digits, as `/etc/machine-id` holds) derived from `seed`.
pub(super) fn machine_id(seed: u64) -> String {
    let a = splitmix64(seed ^ 0x6d61_6368_696e_6569);
    let b = splitmix64(a);
    format!("{a:016x}{b:016x}")
}
