//! A BPF object file: the programs and the maps it declares. Its ELF symbols name the programs,
//! and its BTF (the types clang and rustc write beside the code) describes the maps.

use devlib_bpf::abi::bpf_map_type;

/// A map as an object declares it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MapSpec {
    pub(crate) name: String,
    pub(crate) kind: u32,
    pub(crate) key: u32,
    pub(crate) value: u32,
    pub(crate) entries: u32,
    pub(crate) flags: u32,
}

impl MapSpec {
    /// Sets the length; a ring buffer's is a number of pages that is a power of two, so
    /// libbpf raises it to one.
    pub(crate) fn set_entries(&mut self, entries: u32) {
        let ring = self.kind == bpf_map_type::RINGBUF.0 && entries != 0;
        self.entries = if ring { entries.max(4096).checked_next_power_of_two().unwrap_or(entries) } else { entries };
    }
}

/// A program of an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProgramSpec {
    pub(crate) name: String,
    /// Its section names it an XDP program.
    pub(crate) xdp: bool,
}

/// What an object file holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct File {
    pub(crate) programs: Vec<ProgramSpec>,
    pub(crate) maps: Vec<MapSpec>,
}

/// Why bytes are no object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unread {
    /// They are no BPF object, or one cut short.
    Format,
    /// They are one of the other byte order.
    Endian,
}

fn number<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..)?.first_chunk().copied()
}
fn u16_at(bytes: &[u8], at: usize) -> Option<usize> {
    number(bytes, at).map(|b| usize::from(u16::from_le_bytes(b)))
}
fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    number(bytes, at).map(u32::from_le_bytes)
}
fn size_at(bytes: &[u8], at: usize) -> Option<usize> {
    u32_at(bytes, at).map(|n| n as usize)
}
fn offset_at(bytes: &[u8], at: usize) -> Option<usize> {
    number(bytes, at).and_then(|b| usize::try_from(u64::from_le_bytes(b)).ok())
}
fn name_at(strings: &[u8], at: usize) -> Option<&str> {
    let rest = strings.get(at..)?;
    str::from_utf8(&rest[..rest.iter().position(|b| *b == 0)?]).ok()
}

/// One section of the file.
struct Section<'a> {
    name: &'a str,
    kind: u32,
    executable: bool,
    link: usize,
    bytes: &'a [u8],
}

const SYMBOLS: u32 = 2;
const NO_BITS: u32 = 8;
/// `EM_BPF`.
const BPF: usize = 247;

impl File {
    pub(crate) fn read(bytes: &[u8]) -> Result<Self, Unread> {
        if bytes.get(..5) != Some(b"\x7fELF\x02") {
            return Err(Unread::Format);
        }
        match bytes.get(5) {
            Some(1) => Self::parse(bytes).ok_or(Unread::Format),
            Some(2) => Err(Unread::Endian),
            _ => Err(Unread::Format),
        }
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        if u16_at(bytes, 18)? != BPF {
            return None;
        }
        let sections = sections(bytes)?;
        let maps = sections.iter().find(|s| s.name == ".BTF").map_or_else(|| Some(Vec::new()), |s| Btf::read(s.bytes)?.maps())?;
        Some(Self { programs: programs(&sections)?, maps })
    }
}

fn sections(bytes: &[u8]) -> Option<Vec<Section<'_>>> {
    let (table, size, count, names) = (offset_at(bytes, 40)?, u16_at(bytes, 58)?, u16_at(bytes, 60)?, u16_at(bytes, 62)?);
    let header = |n: usize| bytes.get(table.checked_add(n * size)?..).filter(|h| h.len() >= 64 && size >= 64);
    let content = |h: &[u8]| {
        let from = offset_at(h, 24)?;
        bytes.get(from..from.checked_add(offset_at(h, 32)?)?)
    };
    let names = content(header(names)?)?;
    (0..count)
        .map(|n| {
            let h = header(n)?;
            let kind = u32_at(h, 4)?;
            Some(Section {
                name: name_at(names, size_at(h, 0)?)?,
                kind,
                executable: offset_at(h, 8)? & 4 != 0,
                link: size_at(h, 40)?,
                bytes: if kind == NO_BITS { &[] } else { content(h)? },
            })
        })
        .collect()
}

/// The functions that start a program: those of every code section but `.text`, which holds what
/// programs call.
fn programs(sections: &[Section<'_>]) -> Option<Vec<ProgramSpec>> {
    let table = sections.iter().find(|s| s.kind == SYMBOLS)?;
    let names = sections.get(table.link)?.bytes;
    let mut found = Vec::new();
    for symbol in table.bytes.as_chunks::<24>().0 {
        let function = symbol[4] & 0xf == 2;
        let Some(section) = sections.get(u16_at(symbol, 6)?).filter(|s| function && s.executable && s.name != ".text") else {
            continue;
        };
        found.push(ProgramSpec {
            name: name_at(names, size_at(symbol, 0)?)?.to_owned(),
            xdp: section.name.split(['.', '/']).next() == Some("xdp"),
        });
    }
    Some(found)
}

mod kind {
    pub(super) const POINTER: u32 = 2;
    pub(super) const ARRAY: u32 = 3;
    pub(super) const STRUCT: u32 = 4;
    pub(super) const TYPEDEF: u32 = 8;
    pub(super) const RESTRICT: u32 = 11;
    pub(super) const VAR: u32 = 14;
    pub(super) const SECTION: u32 = 15;
    pub(super) const TYPE_TAG: u32 = 18;
}

/// One BTF type.
#[derive(Clone, Copy)]
struct Type<'a> {
    name: usize,
    kind: u32,
    /// Its size, or the type it is of.
    of: u32,
    /// What follows it: an array's facts, or its members.
    rest: &'a [u8],
}

struct Btf<'a> {
    /// By number, from 1.
    types: Vec<Type<'a>>,
    strings: &'a [u8],
}

impl<'a> Btf<'a> {
    fn read(bytes: &'a [u8]) -> Option<Self> {
        if u16_at(bytes, 0)? != 0xeb9f {
            return None;
        }
        let body = bytes.get(size_at(bytes, 4)?..)?;
        let part = |at: usize| {
            let from = size_at(bytes, at)?;
            body.get(from..from.checked_add(size_at(bytes, at + 4)?)?)
        };
        let (mut left, strings) = (part(8)?, part(16)?);
        let mut types = Vec::new();
        while !left.is_empty() {
            let info = u32_at(left, 4)?;
            let (kind, members) = (info >> 24 & 0x1f, (info & 0xffff) as usize);
            let more = match kind {
                1 | kind::VAR | 17 => 4,
                kind::ARRAY => 12,
                kind::STRUCT | 5 | kind::SECTION | 19 => members * 12,
                6 | 13 => members * 8,
                0..=18 => 0,
                _ => return None,
            };
            types.push(Type {
                name: size_at(left, 0)?,
                kind,
                of: u32_at(left, 8)?,
                rest: left.get(12..12 + more)?,
            });
            left = &left[12 + more..];
        }
        Some(Self { types, strings })
    }

    /// Type `n`, past its names and qualifiers. The bound is on a chain that a damaged file
    /// makes a circle of.
    fn plain(&self, mut n: u32) -> Option<Type<'a>> {
        for _ in 0..32 {
            let t = *self.types.get((n as usize).checked_sub(1)?)?;
            if !matches!(t.kind, kind::TYPEDEF..=kind::RESTRICT | kind::TYPE_TAG) {
                return Some(t);
            }
            n = t.of;
        }
        None
    }

    fn size(&self, n: u32, depth: u32) -> Option<u32> {
        let t = self.plain(n)?;
        match t.kind {
            kind::POINTER => Some(8),
            kind::ARRAY if depth < 32 => self.size(u32_at(t.rest, 0)?, depth + 1)?.checked_mul(u32_at(t.rest, 8)?),
            kind::ARRAY => None,
            _ => Some(t.of),
        }
    }

    /// What a member that is a pointer points at: `int (*type)[17]` says 17, `__u32 *key` a size.
    fn pointee(&self, member: u32) -> Option<u32> {
        self.plain(member).filter(|t| t.kind == kind::POINTER).map(|t| t.of)
    }

    fn maps(&self) -> Option<Vec<MapSpec>> {
        let section = self.types.iter().find(|t| t.kind == kind::SECTION && name_at(self.strings, t.name) == Some(".maps"));
        let Some(section) = section else { return Some(Vec::new()) };
        section.rest.as_chunks::<12>().0.iter().map(|var| self.map(u32_at(var, 0)?)).collect()
    }

    fn map(&self, var: u32) -> Option<MapSpec> {
        let var = self.plain(var)?;
        let body = self.plain(var.of).filter(|t| t.kind == kind::STRUCT)?;
        let mut map = MapSpec {
            name: name_at(self.strings, var.name)?.to_owned(),
            ..MapSpec::default()
        };
        let mut entries = 0;
        for member in body.rest.as_chunks::<12>().0 {
            let of = self.pointee(u32_at(member, 4)?)?;
            let said = || u32_at(self.plain(of).filter(|t| t.kind == kind::ARRAY)?.rest, 8);
            match name_at(self.strings, size_at(member, 0)?)? {
                "type" => map.kind = said()?,
                "max_entries" => entries = said()?,
                "map_flags" => map.flags = said()?,
                "key_size" => map.key = said()?,
                "value_size" => map.value = said()?,
                "key" => map.key = self.size(of, 0)?,
                "value" => map.value = self.size(of, 0)?,
                _ => {}
            }
        }
        map.set_entries(entries);
        Some(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OBJECT: &[u8] = include_bytes!("conformance/programs.bpf.o");

    #[test]
    fn an_object_that_is_cut_short_anywhere_is_refused_and_never_read_past_its_end() {
        assert!(File::read(OBJECT).is_ok_and(|f| f.maps.len() == 6 && f.programs.len() == 3));
        for len in 0..OBJECT.len() {
            // The section table is last, so no shorter file is whole.
            assert_eq!(File::read(&OBJECT[..len]), Err(Unread::Format), "{len} bytes");
        }
    }

    #[test]
    fn a_damaged_object_is_read_or_refused_and_the_reader_goes_on() {
        let mut bytes = OBJECT.to_vec();
        for at in 0..bytes.len() {
            let was = bytes[at];
            for put in [0, 0xff, was ^ 1] {
                bytes[at] = put;
                let _ = File::read(&bytes);
            }
            bytes[at] = was;
        }
    }

    #[test]
    fn a_ring_buffer_s_length_is_raised_to_one_the_kernel_takes() {
        let mut ring = MapSpec {
            kind: bpf_map_type::RINGBUF.0,
            ..MapSpec::default()
        };
        for (asked, set) in [(0, 0), (1, 4096), (4096, 4096), (4097, 8192), (12288, 16384)] {
            ring.set_entries(asked);
            assert_eq!(ring.entries, set);
        }
    }
}
