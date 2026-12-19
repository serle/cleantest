//! The deny-list's universe: every public function and method a crate exports on the target, read
//! from its source with a `syn` walk (stable; rustdoc's JSON is nightly-only).
//!
//! The walk follows `mod` items and `cfg_if!` branches for the target (`cfg.rs`), records each
//! module's definitions, `use` items and inherent `impl` blocks, then resolves what each module
//! exports (its `pub` items, its `pub use` names and globs) and names every exported function,
//! method and trait method by its shortest public path (`libc::open`, `std::fs::File::open`,
//! `std::os::unix::fs::FileExt::read_at`).

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use proc_macro2::TokenStream;
use syn::{File, ForeignItem, ImplItem, Item, ItemMacro, ItemMod, TraitItem, Type, UseTree, Visibility};

use super::cfg::{Target, cfg_if_branches};
use crate::error::Error;

/// What an exported name is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    /// A function declared in an `extern` block: a symbol of the C library.
    Extern,
    /// A function with a Rust body (libc's inline `f!` helpers, every rustix, nix and std one).
    Fn,
    /// An inherent method or a trait's method.
    Method,
}

/// One exported function or method, by its shortest public path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Export {
    pub(crate) path: String,
    pub(crate) kind: Kind,
}

type ModId = usize;

#[derive(Debug, Clone)]
enum Def {
    Fn(Kind),
    Type,
    Trait(Vec<String>),
    Mod(ModId),
}

/// How far a name is visible: the module, the crate, everyone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Vis {
    Private,
    Crate,
    Public,
}

impl Vis {
    const fn of(v: &Visibility) -> Self {
        match v {
            Visibility::Public(_) => Self::Public,
            Visibility::Restricted(_) => Self::Crate,
            Visibility::Inherited => Self::Private,
        }
    }
}

#[derive(Debug, Clone)]
struct UseItem {
    vis: Vis,
    path: Vec<String>,
    /// `Some((name, alias))` for a named import, `None` for a glob.
    name: Option<(String, String)>,
}

#[derive(Debug, Default)]
struct Module {
    parent: Option<ModId>,
    /// Definitions: name, visibility, what. A name may repeat under exclusive cfgs.
    defs: Vec<(String, Vis, Def)>,
    uses: Vec<UseItem>,
    /// Inherent impls: the self type's name and its `pub` methods.
    impls: Vec<(String, Vec<String>)>,
}

/// A crate's module tree, as walked for the target.
#[derive(Debug, Default)]
pub(crate) struct Tree {
    target: Target,
    mods: Vec<Module>,
    /// Modules whose file could not be found (a backend behind an undecided cfg).
    pub(crate) missing: usize,
    /// Module files that did not parse: the walk fails on any, since it would miss their items.
    pub(crate) unparsed: Vec<String>,
}

impl Tree {
    /// Walks a crate from its root file (`src/lib.rs`).
    ///
    /// # Errors
    ///
    /// Returns an error when the root does not read or parse.
    pub(crate) fn walk_crate(root: &Path, target: Target) -> Result<Self, Error> {
        let mut tree = Self { target, ..Self::default() };
        let file = parse(root)?;
        let id = tree.new_mod(None);
        let dir = root.parent().unwrap_or(Path::new(".")).to_path_buf();
        tree.items(id, &file.items, &dir);
        Ok(tree)
    }

    /// Walks a set of a library's modules as the children of one synthetic root (std: `fs`
    /// from `fs.rs`, `os::unix` from `os/unix/mod.rs`, ...), each public.
    ///
    /// # Errors
    ///
    /// Returns an error when a module's file does not read or parse.
    pub(crate) fn walk_modules(src: &Path, modules: &[(String, String)], target: Target) -> Result<Self, Error> {
        let mut tree = Self { target, ..Self::default() };
        let root = tree.new_mod(None);
        for (path, file) in modules {
            let mut at = root;
            for seg in path.split("::") {
                at = match tree.mods[at].defs.iter().find_map(|(n, _, d)| match d {
                    Def::Mod(id) if n == seg => Some(*id),
                    _ => None,
                }) {
                    Some(id) => id,
                    None => {
                        let id = tree.new_mod(Some(at));
                        tree.mods[at].defs.push((seg.to_owned(), Vis::Public, Def::Mod(id)));
                        id
                    }
                };
            }
            let full = src.join(file);
            let parsed = parse(&full)?;
            tree.items(at, &parsed.items, &child_dir(&full));
        }
        Ok(tree)
    }

    fn new_mod(&mut self, parent: Option<ModId>) -> ModId {
        self.mods.push(Module { parent, ..Module::default() });
        self.mods.len() - 1
    }

    /// Records `items` into module `id`; `dir` is where its `mod x;` children live.
    fn items(&mut self, id: ModId, items: &[Item], dir: &Path) {
        for item in items {
            self.item(id, item, dir);
        }
    }

    fn item(&mut self, id: ModId, item: &Item, dir: &Path) {
        let attrs = match item {
            Item::Fn(i) => &i.attrs,
            Item::ForeignMod(i) => &i.attrs,
            Item::Struct(i) => &i.attrs,
            Item::Enum(i) => &i.attrs,
            Item::Union(i) => &i.attrs,
            Item::Type(i) => &i.attrs,
            Item::Trait(i) => &i.attrs,
            Item::Impl(i) => &i.attrs,
            Item::Mod(i) => &i.attrs,
            Item::Use(i) => &i.attrs,
            Item::Macro(i) => &i.attrs,
            _ => return,
        };
        if !self.target.keeps(attrs) {
            return;
        }
        match item {
            Item::Fn(f) => self.def(id, f.sig.ident.to_string(), &f.vis, Def::Fn(Kind::Fn)),
            Item::ForeignMod(m) => {
                for fi in &m.items {
                    if let ForeignItem::Fn(f) = fi
                        && self.target.keeps(&f.attrs)
                    {
                        self.def(id, f.sig.ident.to_string(), &f.vis, Def::Fn(Kind::Extern));
                    }
                }
            }
            Item::Struct(s) => self.def(id, s.ident.to_string(), &s.vis, Def::Type),
            Item::Enum(e) => self.def(id, e.ident.to_string(), &e.vis, Def::Type),
            Item::Union(u) => self.def(id, u.ident.to_string(), &u.vis, Def::Type),
            Item::Type(t) => self.def(id, t.ident.to_string(), &t.vis, Def::Type),
            Item::Trait(t) => {
                let methods = t
                    .items
                    .iter()
                    .filter_map(|ti| match ti {
                        TraitItem::Fn(f) if self.target.keeps(&f.attrs) => Some(f.sig.ident.to_string()),
                        _ => None,
                    })
                    .collect();
                self.def(id, t.ident.to_string(), &t.vis, Def::Trait(methods));
            }
            Item::Impl(i) if i.trait_.is_none() => {
                let Type::Path(tp) = &*i.self_ty else { return };
                let Some(last) = tp.path.segments.last() else { return };
                let methods = i
                    .items
                    .iter()
                    .filter_map(|ii| match ii {
                        ImplItem::Fn(f) if matches!(f.vis, Visibility::Public(_)) && self.target.keeps(&f.attrs) => Some(f.sig.ident.to_string()),
                        _ => None,
                    })
                    .collect();
                self.mods[id].impls.push((last.ident.to_string(), methods));
            }
            Item::Mod(m) => self.module(id, m, dir),
            Item::Use(u) => {
                let vis = Vis::of(&u.vis);
                let mut out = Vec::new();
                flatten_use(&u.tree, &mut Vec::new(), &mut out);
                for (path, name) in out {
                    self.mods[id].uses.push(UseItem { vis, path, name });
                }
            }
            Item::Macro(m) => self.macro_items(id, m, dir),
            _ => {}
        }
    }

    fn def(&mut self, id: ModId, name: String, vis: &Visibility, def: Def) {
        self.mods[id].defs.push((name, Vis::of(vis), def));
    }

    fn module(&mut self, id: ModId, m: &ItemMod, dir: &Path) {
        let name = m.ident.to_string();
        let child = self.new_mod(Some(id));
        self.def(id, name.clone(), &m.vis, Def::Mod(child));
        if let Some((_, items)) = &m.content {
            self.items(child, items, &dir.join(&name));
            return;
        }
        let file = match self.target.module_path(&m.attrs) {
            Some(p) => dir.join(p),
            None => {
                let flat = dir.join(format!("{name}.rs"));
                if flat.is_file() { flat } else { dir.join(&name).join("mod.rs") }
            }
        };
        if !file.is_file() {
            // A module behind a cfg the walk cannot decide, whose file is elsewhere.
            self.missing += 1;
            return;
        }
        match parse(&file) {
            Ok(parsed) => self.items(child, &parsed.items, &child_dir(&file)),
            Err(e) => self.unparsed.push(e.to_string()),
        }
    }

    /// `cfg_if!` takes the target's branches; libc's `f!`, `safe_f!` and `const_fn!` hold
    /// inline functions; tokio's `cfg_fs!`-style gates hold items (every feature is on).
    fn macro_items(&mut self, id: ModId, m: &ItemMacro, dir: &Path) {
        let Some(name) = m.mac.path.segments.last().map(|s| s.ident.to_string()) else { return };
        let bodies: Vec<TokenStream> = if name == "cfg_if" {
            cfg_if_branches(&self.target, m.mac.tokens.clone())
        } else if name.starts_with("cfg_") || name == "feature" || matches!(name.as_str(), "f" | "safe_f" | "const_fn" | "s" | "s_no_extra_traits" | "s_paren" | "e" | "extern_ty") {
            vec![m.mac.tokens.clone()]
        } else {
            return;
        };
        for body in bodies {
            if let Ok(file) = syn::parse2::<File>(body.clone()) {
                self.items(id, &file.items, dir);
            } else {
                // A body with `{const}` markers or other macro syntax: take its `pub fn NAME`s.
                let text = body.to_string();
                let words: Vec<&str> = text.split_whitespace().collect();
                for (i, w) in words.iter().enumerate() {
                    if *w == "fn"
                        && words[..i].iter().rev().take(4).any(|p| *p == "pub")
                        && let Some(n) = words.get(i + 1)
                    {
                        let n: String = n.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                        self.mods[id].defs.push((n, Vis::Public, Def::Fn(Kind::Fn)));
                    }
                }
            }
        }
    }

    /// Returns every exported function and method, each by its shortest public path under `crate_name`.
    pub(crate) fn exports(&self, crate_name: &str) -> Vec<Export> {
        // Each definition's public paths, keyed by (module, index of the def).
        let mut paths: BTreeMap<(ModId, usize), Vec<String>> = BTreeMap::new();
        let mut stack = vec![(0, crate_name.to_owned(), 0)];
        let mut seen = BTreeSet::new();
        let mut memo = Memo::default();
        while let Some((m, prefix, depth)) = stack.pop() {
            if depth > 12 || !seen.insert((m, prefix.clone())) {
                continue;
            }
            for (name, (dm, di)) in self.names(m, Vis::Public, &mut memo, &mut BTreeSet::new()) {
                let path = format!("{prefix}::{name}");
                if let Def::Mod(child) = &self.mods[dm].defs[di].2 {
                    stack.push((*child, path, depth + 1));
                } else {
                    paths.entry((dm, di)).or_default().push(path);
                }
            }
        }
        // The shortest path; a prelude's re-export only when nothing else names it.
        let shortest = |v: &Vec<String>| v.iter().min_by_key(|p| (p.contains("::prelude::"), p.matches("::").count(), (*p).clone())).cloned();
        let mut out = BTreeSet::new();
        for ((m, i), ps) in &paths {
            let Some(path) = shortest(ps) else { continue };
            let (name, _, def) = &self.mods[*m].defs[*i];
            match def {
                Def::Fn(kind) => {
                    out.insert(Export { path, kind: *kind });
                }
                Def::Trait(methods) => out.extend(methods.iter().map(|f| Export {
                    path: format!("{path}::{f}"),
                    kind: Kind::Method,
                })),
                Def::Type => {
                    for (im, imod) in self.mods.iter().enumerate() {
                        for (ty, methods) in &imod.impls {
                            if ty == name && self.type_in_scope(im, name, &mut memo) == Some((*m, *i)) {
                                out.extend(methods.iter().map(|f| Export {
                                    path: format!("{path}::{f}"),
                                    kind: Kind::Method,
                                }));
                            }
                        }
                    }
                }
                Def::Mod(_) => {}
            }
        }
        out.into_iter().collect()
    }

    /// The type named `name` as module `m` sees it: its own definition, an import, or the one
    /// type of that name in the crate.
    fn type_in_scope(&self, m: ModId, name: &str, memo: &mut Memo) -> Option<(ModId, usize)> {
        let is_type = |d: &Def| matches!(d, Def::Type);
        if let Some((_, found)) = self
            .names(m, Vis::Private, memo, &mut BTreeSet::new())
            .into_iter()
            .find(|(n, d)| n == name && is_type(&self.mods[d.0].defs[d.1].2))
        {
            return Some(found);
        }
        let all: Vec<(ModId, usize)> = self
            .mods
            .iter()
            .enumerate()
            .flat_map(|(mi, md)| md.defs.iter().enumerate().filter(|(_, (n, _, d))| n == name && is_type(d)).map(move |(i, _)| (mi, i)))
            .collect();
        if all.len() == 1 { all.first().copied() } else { None }
    }

    /// The names module `m` holds at visibility `level` or wider: its definitions and its
    /// imports (a glob brings in what the target holds at least crate-wide).
    fn names(&self, m: ModId, level: Vis, memo: &mut Memo, guard: &mut BTreeSet<(ModId, Vis)>) -> Vec<(String, (ModId, usize))> {
        if let Some(hit) = memo.get(&(m, level)) {
            return hit.clone();
        }
        if !guard.insert((m, level)) {
            return Vec::new();
        }
        let mut out: Vec<(String, (ModId, usize))> = self.mods[m]
            .defs
            .iter()
            .enumerate()
            .filter(|(_, (_, vis, _))| *vis >= level)
            .map(|(i, (n, _, _))| (n.clone(), (m, i)))
            .collect();
        for u in self.mods[m].uses.iter().filter(|u| u.vis >= level) {
            match &u.name {
                Some((orig, alias)) => {
                    if let Some(found) = self.resolve(m, &u.path, orig, memo, guard) {
                        out.push((alias.clone(), found));
                    }
                }
                None => {
                    if let Some(target) = self.module_at(m, &u.path, memo, guard) {
                        out.extend(self.names(target, level.max(Vis::Crate), memo, guard));
                    }
                }
            }
        }
        guard.remove(&(m, level));
        if guard.is_empty() {
            memo.insert((m, level), out.clone());
        }
        out
    }

    /// The module that `path` names from module `m` (`self::x`, `super::x`, `crate::x`, `x`).
    fn module_at(&self, m: ModId, path: &[String], memo: &mut Memo, guard: &mut BTreeSet<(ModId, Vis)>) -> Option<ModId> {
        let mut at = m;
        for (k, seg) in path.iter().enumerate() {
            at = match seg.as_str() {
                "self" if k == 0 => m,
                "super" => self.mods[at].parent?,
                "crate" if k == 0 => 0,
                _ => {
                    let (dm, di) = self.lookup(at, seg, memo, guard)?;
                    match self.mods[dm].defs[di].2 {
                        Def::Mod(c) => c,
                        _ => return None,
                    }
                }
            };
        }
        Some(at)
    }

    /// The definition named `name` in module `m`'s scope: its own first, then its imports.
    fn lookup(&self, m: ModId, name: &str, memo: &mut Memo, guard: &mut BTreeSet<(ModId, Vis)>) -> Option<(ModId, usize)> {
        if let Some(i) = self.mods[m].defs.iter().position(|(n, _, _)| n == name) {
            return Some((m, i));
        }
        self.names(m, Vis::Private, memo, guard).into_iter().find(|(n, _)| n == name).map(|(_, d)| d)
    }

    /// The definition `path::name` names from module `m`.
    fn resolve(&self, m: ModId, path: &[String], name: &str, memo: &mut Memo, guard: &mut BTreeSet<(ModId, Vis)>) -> Option<(ModId, usize)> {
        let at = self.module_at(m, path, memo, guard)?;
        if name == "self" {
            let parent = self.mods[at].parent?;
            let i = self.mods[parent].defs.iter().position(|(_, _, d)| matches!(d, Def::Mod(c) if *c == at))?;
            return Some((parent, i));
        }
        self.lookup(at, name, memo, guard)
    }
}

/// The names each (module, visibility) holds, once computed.
type Memo = BTreeMap<(ModId, Vis), Vec<(String, (ModId, usize))>>;

/// One flattened import: its module path, and `Some((name, alias))` or `None` for a glob.
type Flat = (Vec<String>, Option<(String, String)>);

/// Flattens a `use` tree into (module path, Some((name, alias)) | None for a glob).
fn flatten_use(tree: &UseTree, prefix: &mut Vec<String>, out: &mut Vec<Flat>) {
    match tree {
        UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            flatten_use(&p.tree, prefix, out);
            prefix.pop();
        }
        UseTree::Name(n) => out.push((prefix.clone(), Some((n.ident.to_string(), n.ident.to_string())))),
        UseTree::Rename(r) => out.push((prefix.clone(), Some((r.ident.to_string(), r.rename.to_string())))),
        UseTree::Glob(_) => out.push((prefix.clone(), None)),
        UseTree::Group(g) => {
            for t in &g.items {
                flatten_use(t, prefix, out);
            }
        }
    }
}

/// Where a file's `mod x;` children live: beside a `mod.rs`/`lib.rs`, else in a folder named for
/// the file.
fn child_dir(file: &Path) -> PathBuf {
    let dir = file.parent().unwrap_or(Path::new(".")).to_path_buf();
    match file.file_stem().and_then(|s| s.to_str()) {
        Some("mod" | "lib" | "main") | None => dir,
        Some(stem) => dir.join(stem),
    }
}

fn parse(file: &Path) -> Result<File, Error> {
    let text = fs::read_to_string(file).map_err(Error::io(file))?;
    // std's unstable const-trait syntax, which syn does not read; the walk needs only the names.
    let text = text
        .replace("[const] ", "")
        .replace("~const ", "")
        .replace("const impl", "impl")
        .replace("impl const ", "impl ")
        .replace("impl(self) trait", "trait")
        .replace("impl(crate) trait", "trait")
        .replace("impl(super) trait", "trait");
    syn::parse_file(&text).map_err(Error::parse(file))
}
