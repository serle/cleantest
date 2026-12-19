//! The one grammar of sizes: a whole number, alone (bytes) or with one unit and no space. The
//! units are powers of 1024: `k`, `m`, `g`, `t`, or the same spelled out, `KiB`, `MiB`, `GiB`,
//! `TiB` (`4k` and `4KiB`). Every other unit is refused: `kB`, `MB` and `GB` mean powers of 1000
//! elsewhere.

/// Each unit's two spellings and the power of two it stands for.
const UNITS: [(&str, &str, u32); 4] = [("k", "KiB", 10), ("m", "MiB", 20), ("g", "GiB", 30), ("t", "TiB", 40)];

/// Reads a size in bytes: `512`, `4k`, `8GiB`. `None` when the text is no size, or one past
/// `u64::MAX`.
pub(crate) fn parse(s: &str) -> Option<u64> {
    let s = s.trim();
    let (number, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let shift = if unit.is_empty() {
        0
    } else {
        UNITS.iter().find(|(short, long, _)| [*short, *long].contains(&unit))?.2
    };
    number.parse::<u64>().ok()?.checked_mul(1 << shift)
}
