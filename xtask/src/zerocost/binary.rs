//! What a release binary holds, read through `nm`, `objdump` and `readelf`: its functions' names
//! and sizes, their instructions, any symbol the marks generate, and the constructors the loader
//! runs before `main`.

use std::{
    collections::BTreeMap,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    process::Command,
};

use crate::error::Error;

/// Words in a symbol that only the marks' expansions write.
const GENERATED: [&str; 17] = [
    "typestate",
    "AnyBlock",
    "AnyProbe",
    "StateBlock",
    "HasBlock",
    "Machine",
    "VerbStep",
    "Scripted",
    "__private",
    "__cleantest",
    "SimWorld",
    "Step>",
    "SITE_TABLES",
    "linkme",
    "__calls",
    "worldports::world::site::At<",
    "worldports::world::site::Site<",
];

/// One binary's functions and generated symbols.
#[derive(Debug)]
pub(crate) struct Binary {
    pub(crate) functions: usize,
    /// The sorted text symbols, each with its size.
    pub(crate) names_hash: u64,
    /// Each function's instructions, addresses removed, functions sorted by name.
    pub(crate) code_hash: u64,
    pub(crate) generated: Vec<String>,
    /// The functions `.init_array` names, which the loader calls before `main`.
    pub(crate) constructors: Vec<String>,
}

impl Binary {
    /// Reads the binary at `path`.
    pub(crate) fn read(path: &Path) -> Result<Self, Error> {
        let sized = tool("nm", &["-C", "-S", "--defined-only"], path)?;
        // `address size kind name`: the text symbols, by size and name.
        let mut functions: Vec<String> = sized
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.splitn(4, ' ').collect();
                (f.len() == 4 && matches!(f[2], "t" | "T")).then(|| format!("{} {}", f[1], f[3]))
            })
            .collect();
        functions.sort_unstable();
        let all = tool("nm", &["-C"], path)?;
        let generated = all.lines().filter(|l| GENERATED.iter().any(|g| l.contains(g))).map(str::to_owned).collect();
        let code = normalised(&tool("objdump", &["-d", "--no-show-raw-insn", "-C"], path)?);
        let image = fs::read(path).map_err(Error::io(path))?;
        let slots = init_array(&tool("readelf", &["-SW"], path)?, &tool("readelf", &["-rW"], path)?, &image);
        // `address kind name`: every text symbol, sized or not (`frame_dummy` has no size).
        let by_address: BTreeMap<u64, &str> = all
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.splitn(3, ' ').collect();
                (f.len() == 3 && matches!(f[1], "t" | "T")).then(|| Some((u64::from_str_radix(f[0], 16).ok()?, f[2])))?
            })
            .collect();
        let constructors = slots.iter().map(|a| by_address.get(a).map_or_else(|| format!("{a:#x}"), |n| (*n).to_owned())).collect();
        Ok(Self {
            functions: functions.len(),
            names_hash: hash(&functions),
            code_hash: hash(&code),
            generated,
            constructors,
        })
    }
}

/// The addresses `.init_array` holds: each slot's word in the file, or, in a position-independent
/// binary, the addend of the relative relocation the loader applies to it.
pub(crate) fn init_array(sections: &str, relocations: &str, image: &[u8]) -> Vec<u64> {
    let hex = |s: &str| u64::from_str_radix(s, 16).ok();
    // `[Nr] Name Type Address Off Size ...`: the fields after the bracket.
    let Some((address, offset, size)) = sections.lines().find_map(|l| {
        let f: Vec<&str> = l.split_once(']')?.1.split_whitespace().collect();
        (f.first() == Some(&".init_array")).then(|| Some((hex(f.get(2)?)?, usize::try_from(hex(f.get(3)?)?).ok()?, usize::try_from(hex(f.get(4)?)?).ok()?)))?
    }) else {
        return Vec::new();
    };
    // `Offset Info Type Sym.Value Addend` for `R_X86_64_RELATIVE`: the slot, then its value.
    let relative: BTreeMap<u64, u64> = relocations
        .lines()
        .filter(|l| l.contains("R_X86_64_RELATIVE"))
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            Some((hex(f.first()?)?, hex(f.last()?)?))
        })
        .collect();
    let words = image.get(offset..offset + size).unwrap_or_default();
    words
        .as_chunks::<8>()
        .0
        .iter()
        .zip((address..).step_by(8))
        .map(|(word, slot)| relative.get(&slot).copied().unwrap_or_else(|| u64::from_le_bytes(*word)))
        .filter(|&a| a != 0 && a != u64::MAX)
        .collect()
}

/// Normalises each function's instructions, with addresses, numeric jump targets, `%rip` offsets and
/// padding removed, functions sorted by name, so link order does not count.
pub(crate) fn normalised(objdump: &str) -> BTreeMap<String, Vec<String>> {
    let mut funcs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut cur: Option<String> = None;
    for line in objdump.lines() {
        if let Some(name) = line
            .split_once(" <")
            .and_then(|(addr, rest)| (addr.chars().all(|c| c.is_ascii_hexdigit()) && !addr.is_empty()).then_some(rest))
            .and_then(|r| r.strip_suffix(">:"))
        {
            cur = Some(name.to_owned());
            funcs.entry(name.to_owned()).or_default();
            continue;
        }
        let (Some(f), Some((addr, ins))) = (&cur, line.split_once(":\t")) else { continue };
        if !addr.trim().chars().all(|c| c.is_ascii_hexdigit()) || addr.trim().is_empty() {
            continue;
        }
        let ins = instruction(ins);
        if !ins.is_empty() && ins != "int3" && !["nop", "data16", "cs nop", "xchg %ax,%ax"].iter().any(|p| ins.starts_with(p)) {
            funcs.entry(f.clone()).or_default().push(ins);
        }
    }
    funcs
}

/// One instruction with its comment, its numeric target before `<sym>`, and `%rip` offsets
/// removed.
fn instruction(ins: &str) -> String {
    let ins = ins.split('#').next().unwrap_or_default().trim();
    let words: Vec<String> = ins
        .split_whitespace()
        .map(|w| {
            if let Some(off) = w.find("(%rip)") {
                let start = w[..off].rfind(|c: char| !(c.is_ascii_hexdigit() || c == 'x')).map_or(0, |i| i + 1);
                format!("{}RIP{}", &w[..start], &w[off + "(%rip)".len()..])
            } else {
                w.to_owned()
            }
        })
        .collect();
    // A numeric target followed by its symbol (`1234 <f+0x10>`): drop the number.
    let mut out: Vec<&str> = Vec::new();
    for (i, w) in words.iter().enumerate() {
        let next_is_sym = words.get(i + 1).is_some_and(|n| n.starts_with('<'));
        if next_is_sym && w.len() >= 4 && w.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        out.push(w);
    }
    out.join(" ").trim().to_owned()
}

fn hash(v: &impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

fn tool(program: &'static str, args: &[&str], path: &Path) -> Result<String, Error> {
    let out = Command::new(program).args(args).arg(path).output().map_err(|source| Error::Spawn { program, source })?;
    if !out.status.success() {
        return Err(Error::LaneFailed { lane: "zerocost", status: out.status });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
