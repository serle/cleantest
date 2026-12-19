//! The source scan and the provider rule: what clippy cannot see.
//!
//! Over a SUT crate's production code (its library and binaries, every module the target
//! compiles, `cfg(test)` left out):
//!
//! - an `extern` block that declares a C library symbol the deny-list denies, by its name or by
//!   `#[link_name = ".."]` (`extern "C" { fn open(..); }` is `libc::open` without the path);
//! - an `extern` block, or a `#[link]`, outside the crate's `ffi` module (non-device C
//!   code sits there, wrapped behind a port or an `Os` call; a device library is reached through
//!   devlib tables only);
//! - an `asm!`, `global_asm!` or `naked_asm!` whose text makes a system call (`syscall`,
//!   `sysenter`, `int 0x80`, `svc`) or reads the cycle counter (`rdtsc`, `rdtscp`, `cntvct_el0`).
//!
//! Over a provider's simulated-library module (`sim`), no state outside the world: every
//! `static` is a `OnceLock` used only as `e.state`'s key (never `get`, `get_or_init`, `set`, ...)
//! or an immutable record; no `static` holds an `Engine`, an `Arc<Engine>` or a `&'static`
//! reference; a `thread_local!` holds only a library's code word, a `Cell<c_int>`.

use std::{
    collections::BTreeSet,
    fs, mem,
    path::{Path, PathBuf},
};

use quote::ToTokens;
use syn::{
    Attribute, Expr, ExprMethodCall, ForeignItem, Item, ItemForeignMod, ItemMod, ItemStatic, LitStr, Macro, StaticMutability, Type,
    visit::{self, Visit},
};

use super::cfg::Target;
use crate::error::Error;

/// One finding of the scan.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Finding {
    pub(crate) file: PathBuf,
    pub(crate) line: usize,
    pub(crate) what: String,
}

/// What the scan looks for.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rules {
    /// The C symbols the deny-list denies (`open`, `syscall`, `clock_gettime`, ...).
    pub(crate) libc_symbols: BTreeSet<String>,
    /// The provider's simulated-library module, when the crate is a provider (`sim`).
    pub(crate) provider_module: Option<String>,
}

/// Scans a crate's production code: `src/lib.rs`, `src/main.rs` and `src/bin/*.rs`, and every
/// module they reach.
///
/// # Errors
///
/// Returns an error when a source file does not read or parse.
pub(crate) fn scan_crate(dir: &Path, rules: &Rules) -> Result<Vec<Finding>, Error> {
    let src = dir.join("src");
    let mut roots: Vec<PathBuf> = ["lib.rs", "main.rs"].iter().map(|f| src.join(f)).filter(|p| p.is_file()).collect();
    if let Ok(bins) = fs::read_dir(src.join("bin")) {
        let mut bins: Vec<PathBuf> = bins.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "rs")).collect();
        bins.sort();
        roots.extend(bins);
    }
    let mut out = Vec::new();
    for root in roots {
        scan_file(&root, &[], rules, &mut out)?;
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// Scans one source text as module `module` (the plants call it directly).
pub(crate) fn scan_text(label: &Path, text: &str, module: &[String], rules: &Rules) -> Result<Vec<Finding>, Error> {
    let file = syn::parse_file(text).map_err(Error::parse(label))?;
    let mut v = Scanner {
        rules,
        file: label.to_path_buf(),
        text,
        module: module.to_vec(),
        base: module.len(),
        out: Vec::new(),
        cells: Vec::new(),
        calls: Vec::new(),
        children: Vec::new(),
    };
    v.visit_file(&file);
    v.finish();
    Ok(v.out)
}

fn scan_file(path: &Path, module: &[String], rules: &Rules, out: &mut Vec<Finding>) -> Result<(), Error> {
    let text = fs::read_to_string(path).map_err(Error::io(path))?;
    let file = syn::parse_file(&text).map_err(Error::parse(path))?;
    let mut v = Scanner {
        rules,
        file: path.to_path_buf(),
        text: &text,
        module: module.to_vec(),
        base: module.len(),
        out: Vec::new(),
        cells: Vec::new(),
        calls: Vec::new(),
        children: Vec::new(),
    };
    v.visit_file(&file);
    v.finish();
    out.append(&mut v.out);
    let dir = child_dir(path);
    for (name, mod_path, attrs_path) in v.children {
        let file = match attrs_path {
            Some(p) => path.parent().unwrap_or(Path::new(".")).join(p),
            None => {
                let base = mod_path.iter().fold(dir.clone(), |d, seg| d.join(seg));
                let flat = base.with_extension("rs");
                if flat.is_file() { flat } else { base.join("mod.rs") }
            }
        };
        if file.is_file() {
            let mut child = module.to_vec();
            child.extend(mod_path.iter().cloned());
            debug_assert!(child.last() == Some(&name), "invariant: the child's path ends with its name");
            scan_file(&file, &child, rules, out)?;
        }
    }
    Ok(())
}

fn child_dir(file: &Path) -> PathBuf {
    let dir = file.parent().unwrap_or(Path::new(".")).to_path_buf();
    match file.file_stem().and_then(|s| s.to_str()) {
        Some("mod" | "lib" | "main") | None => dir,
        Some(stem) if file.parent().is_some_and(|p| p.ends_with("bin")) => dir.join(stem),
        Some(stem) => dir.join(stem),
    }
}

struct Scanner<'a> {
    rules: &'a Rules,
    file: PathBuf,
    text: &'a str,
    /// The module path inside the crate.
    module: Vec<String>,
    /// How much of `module` the file's own path holds (the rest is inline `mod x { .. }`).
    base: usize,
    out: Vec<Finding>,
    /// The provider module's `OnceLock` statics: name and line.
    cells: Vec<(String, usize)>,
    /// Method calls whose receiver is a bare name: receiver, method.
    calls: Vec<(String, String)>,
    /// `mod x;` items to follow: name, path below this file's folder, `#[path]`.
    children: Vec<(String, Vec<String>, Option<String>)>,
}

impl Scanner<'_> {
    fn find(&mut self, needle: &str, what: String) {
        let line = self.text.find(needle).map_or(0, |at| self.text[..at].lines().count().max(1));
        self.out.push(Finding { file: self.file.clone(), line, what });
    }

    fn in_ffi(&self) -> bool {
        self.module.iter().any(|m| m == "ffi")
    }

    fn in_provider(&self) -> bool {
        self.rules.provider_module.as_ref().is_some_and(|p| self.module.iter().any(|m| m == p))
    }

    fn finish(&mut self) {
        let cells = mem::take(&mut self.cells);
        for (name, _) in &cells {
            for (recv, method) in self.calls.clone() {
                if &recv == name
                    && matches!(
                        method.as_str(),
                        "get" | "get_or_init" | "get_or_try_init" | "set" | "get_mut" | "take" | "into_inner" | "wait" | "try_insert"
                    )
                {
                    self.find(
                        &format!("{name}.{method}"),
                        format!("`{name}.{method}(..)` reads or sets a state cell itself: a `static` in a provider's simulated library is only `e.state`'s key"),
                    );
                }
            }
        }
    }
}

/// `link_name` from `#[link_name = ".."]` or `#[unsafe(link_name = "..")]`.
fn link_name(attrs: &[Attribute]) -> Option<String> {
    for a in attrs {
        let text = quote_attr(a);
        if let Some(at) = text.find("link_name") {
            let rest = &text[at..];
            let start = rest.find('"')? + 1;
            let end = rest[start..].find('"')? + start;
            return Some(rest[start..end].to_owned());
        }
    }
    None
}

fn quote_attr(a: &Attribute) -> String {
    a.meta.to_token_stream().to_string()
}

/// The instructions a system call or a cycle-counter read is made with, on x86-64 and aarch64.
const INSTRUCTIONS: [&str; 7] = ["syscall", "sysenter", "int 0x80", "int $0x80", "svc", "rdtsc", "cntvct_el0"];

fn asm_instruction(tokens: &str) -> Option<&'static str> {
    let lower = tokens.to_lowercase();
    INSTRUCTIONS.iter().copied().find(|ins| {
        lower.match_indices(ins).any(|(at, _)| {
            let before = lower[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric() && c != '_');
            let after = lower[at + ins.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_' || ins == &"rdtsc");
            before && after
        })
    })
}

impl<'ast> Visit<'ast> for Scanner<'_> {
    fn visit_item(&mut self, item: &'ast Item) {
        let attrs: &[Attribute] = match item {
            Item::Const(i) => &i.attrs,
            Item::Enum(i) => &i.attrs,
            Item::ExternCrate(i) => &i.attrs,
            Item::Fn(i) => &i.attrs,
            Item::ForeignMod(i) => &i.attrs,
            Item::Impl(i) => &i.attrs,
            Item::Macro(i) => &i.attrs,
            Item::Mod(i) => &i.attrs,
            Item::Static(i) => &i.attrs,
            Item::Struct(i) => &i.attrs,
            Item::Trait(i) => &i.attrs,
            Item::Type(i) => &i.attrs,
            Item::Union(i) => &i.attrs,
            Item::Use(i) => &i.attrs,
            _ => &[],
        };
        if !Target::default().keeps(attrs) {
            return;
        }
        visit::visit_item(self, item);
    }

    fn visit_item_mod(&mut self, m: &'ast ItemMod) {
        let name = m.ident.to_string();
        match &m.content {
            Some((_, items)) => {
                self.module.push(name);
                for i in items {
                    self.visit_item(i);
                }
                self.module.pop();
            }
            None => {
                let path = Target::default().module_path(&m.attrs);
                let mut rel: Vec<String> = self.module[self.base..].to_vec();
                rel.push(name.clone());
                self.children.push((name, rel, path));
            }
        }
    }

    fn visit_item_foreign_mod(&mut self, m: &'ast ItemForeignMod) {
        let has_link = m.attrs.iter().any(|a| a.path().is_ident("link"));
        if !self.in_ffi() {
            let abi = m.abi.name.as_ref().map_or_else(|| "C".to_owned(), LitStr::value);
            self.find("extern", format!("an `extern \"{abi}\"` block outside the crate's `ffi` module: non-device C code sits in `ffi`, wrapped behind a port or an `Os` call; a device library is reached through devlib tables"));
        }
        if has_link && !self.in_ffi() {
            self.find(
                "#[link",
                "a `#[link]` outside the crate's `ffi` module: a library linked at build time cannot be replaced in a test world; reach a device library through devlib tables".to_owned(),
            );
        }
        for fi in &m.items {
            let (ident, attrs) = match fi {
                ForeignItem::Fn(f) => (f.sig.ident.to_string(), &f.attrs),
                ForeignItem::Static(s) => (s.ident.to_string(), &s.attrs),
                _ => continue,
            };
            let symbol = link_name(attrs).unwrap_or_else(|| ident.clone());
            if self.rules.libc_symbols.contains(&symbol) {
                let how = if symbol == ident { String::new() } else { format!(" (as `{ident}`, by `#[link_name]`)") };
                self.find(
                    &symbol,
                    format!("declares the C library's `{symbol}`{how}: it is `libc::{symbol}` without the path, a system call outside the world; call it through `w.os()`, `w.fs()`, ..."),
                );
            }
        }
        visit::visit_item_foreign_mod(self, m);
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        let name = mac.path.segments.last().map(|s| s.ident.to_string()).unwrap_or_default();
        if matches!(name.as_str(), "asm" | "global_asm" | "naked_asm" | "llvm_asm")
            && let Some(ins) = asm_instruction(&mac.tokens.to_string())
        {
            let why = if ins.starts_with("rdtsc") || ins == "cntvct_el0" {
                "reads the cycle counter: `w.clock().ticks()`"
            } else {
                "makes a system call outside the world: `w.os()`"
            };
            self.find(&format!("{name}!"), format!("`{name}!` with `{ins}` {why}"));
        }
        if name == "thread_local" && self.in_provider() {
            let body = mac.tokens.to_string().replace(' ', "");
            if !(body.contains("Cell<c_int>") || body.contains("Cell<core::ffi::c_int>") || body.contains("Cell<i32>")) {
                self.find(
                    "thread_local!",
                    "a `thread_local!` in a provider's simulated library holds state outside the world: the only one allowed is a library's code word, a `Cell<c_int>`".to_owned(),
                );
            }
        }
        visit::visit_macro(self, mac);
    }

    fn visit_item_static(&mut self, s: &'ast ItemStatic) {
        if self.in_provider() {
            let name = s.ident.to_string();
            let ty = type_text(&s.ty);
            let needle = format!("static {name}");
            if matches!(s.mutability, StaticMutability::Mut(_)) {
                self.find(
                    &format!("static mut {name}"),
                    format!("`static mut {name}` in a provider's simulated library is state outside the world"),
                );
            } else if ty.contains("Engine") {
                self.find(&needle, format!("`static {name}: {ty}` holds the world's engine: a fake reaches it through `e.engine()`, per call"));
            } else if ty.contains("&'static") {
                self.find(
                    &needle,
                    format!("`static {name}: {ty}` stashes a `&'static` reference (what `e.state` returns): one value for every world in the process"),
                );
            } else if ty.starts_with("OnceLock<") || ty.starts_with("std::sync::OnceLock<") {
                self.cells.push((name, 0));
            } else if ["Atomic", "Mutex", "RwLock", "Cell<", "RefCell", "OnceCell", "LazyLock", "Lazy<", "UnsafeCell"]
                .iter()
                .any(|m| ty.contains(m))
            {
                self.find(
                    &needle,
                    format!("`static {name}: {ty}` is state outside the world: one value for every world in the process; keep it in `e.state`"),
                );
            }
        }
        visit::visit_item_static(self, s);
    }

    fn visit_expr_method_call(&mut self, c: &'ast ExprMethodCall) {
        if let Expr::Path(p) = &*c.receiver
            && let Some(id) = p.path.get_ident()
        {
            self.calls.push((id.to_string(), c.method.to_string()));
        }
        visit::visit_expr_method_call(self, c);
    }
}

/// A type as written, without spaces between its tokens (`OnceLock<Arc<Engine>>`).
fn type_text(ty: &Type) -> String {
    ty.to_token_stream().to_string().replace(' ', "").replace("&'static", "&'static ")
}
