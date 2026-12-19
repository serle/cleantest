//! The door check's reading of the test world's own source: which methods each part's type
//! writes and how (its own answer, a forward to the host part it wraps, a refusal), the types
//! its `World` names for the parts, the real calls its kernel writes or admits, and the cases.
//!
//! Only cleantest's source is read here. What there is to answer is the contract's own table
//! (`methods.rs`).

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use syn::{
    Block, Expr, ExprCall, ExprLit, ExprMethodCall, FieldValue, File, ImplItem, Item, ItemImpl, Lit, Local, Macro, Member, Meta, Pat, Stmt, TraitItem, Type, UnOp,
    visit::{self, Visit},
};

use crate::error::Error;

/// How a type writes one method of a trait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Written {
    /// It forwards to the host part the type wraps.
    pub(crate) forwards: bool,
    /// Its whole body answers `ErrorKind::Unsupported`: written because the trait requires it,
    /// and not served.
    pub(crate) refuses: bool,
}

/// The methods one type writes for a trait, by name.
pub(crate) type Methods = BTreeMap<String, Written>;

/// The type a world names for a part: `type Random = LibcRandom<SimKernel>;`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Named {
    /// The last segment of the type's path (`LibcRandom`).
    pub(crate) name: String,
    /// The type as written, for a report and to find the kernel it runs over.
    pub(crate) text: String,
}

/// Returns the types `impl World for _` in `file` names, by associated type (`Os` -> `SimOs`).
///
/// # Errors
///
/// Returns an error when the file does not read or parse.
pub(crate) fn world_types(file: &Path) -> Result<BTreeMap<String, Named>, Error> {
    let parsed = parse(file)?;
    let mut out = BTreeMap::new();
    for item in all_items(&parsed.items) {
        let Item::Impl(i) = item else { continue };
        if !i.trait_.as_ref().is_some_and(|(_, path, _)| path.segments.last().is_some_and(|s| s.ident == "World")) {
            continue;
        }
        for ii in &i.items {
            if let ImplItem::Type(t) = ii {
                out.insert(
                    t.ident.to_string(),
                    Named {
                        name: type_name(&t.ty),
                        text: t.ty.to_token_stream().to_string().replace(' ', ""),
                    },
                );
            }
        }
    }
    Ok(out)
}

/// Returns the real calls the constant `ADMITTED` in `paths` lists, each by its variant's name
/// (`RawCall::Clone3` -> `Clone3`): the calls the world's kernel lets through on purpose; and
/// `NEVER_REACHED`, the ones it refuses and a part of the world answers before they are made.
///
/// # Errors
///
/// Returns an error when a file does not read or parse.
pub(crate) fn admitted(src: &Path, paths: &[PathBuf]) -> Result<BTreeSet<String>, Error> {
    let mut out = BTreeSet::new();
    for file in paths.iter().flat_map(|p| rust_files(&src.join(p))) {
        let parsed = parse(&file)?;
        for item in all_items(&parsed.items) {
            let Item::Const(c) = item else { continue };
            if c.ident != "ADMITTED" && c.ident != "NEVER_REACHED" {
                continue;
            }
            let Expr::Array(rows) = &*c.expr else { continue };
            out.extend(
                rows.elems
                    .iter()
                    .filter_map(|e| if let Expr::Path(p) = e { p.path.segments.last().map(|s| s.ident.to_string()) } else { None }),
            );
        }
    }
    Ok(out)
}

/// Whether a method's whole body is a refusal: one expression that answers
/// `ErrorKind::Unsupported`, through a helper named `unsupported` or the kind itself.
fn refuses(block: &Block) -> bool {
    let [Stmt::Expr(e, _)] = &block.stmts[..] else { return false };
    let text = e.to_token_stream().to_string();
    text.contains("unsupported ()") || text.contains("ErrorKind :: Unsupported")
}

/// The methods every `impl <trait_name> for _` in `paths` (files or folders) holds, by the
/// implementing type: each with whether it forwards to the wrapped host part, and whether it
/// only refuses. A body forwards
/// when it names a field `inner` (read on any value, or bound by a pattern such as
/// `let Self { inner, .. } = self`; building `Self { inner: .. }` is not a forward), or calls a
/// function of `paths` that does, followed transitively: a method of its own type
/// (`self.m(..)`, `Self::m(..)`, `T::m(..)`), a free function (`f(..)`, `path::f(..)`), or a trait's
/// default method (`self.m(..)` where the type has no `m` of its own; in a default, `self.m(..)`
/// is any type's `m`). `inner.kernel()`, the
/// `SimKernel` the host part runs over, is the model, not a forward. `self` is also a local bound
/// to it (`let me = self;`) and either under parentheses, a dereference or a borrow
/// (`(*self).m()`). A call on another value (`kernel.getpid()`) is not followed: it is not a
/// function of the part. Nor is `self` passed through a value the body does not bind by `let`
/// (a closure's argument, a struct's field, a function returning it): a forward hidden that way
/// is deliberate, which the lane, built to catch a forgotten door, does not chase.
///
/// # Errors
///
/// Returns an error when a file does not read or parse.
pub(crate) fn impl_methods(src: &Path, paths: &[PathBuf], trait_name: &str) -> Result<BTreeMap<String, Methods>, Error> {
    let mut bodies: BTreeMap<String, Body> = BTreeMap::new();
    let mut answers: Vec<(String, String, String, bool)> = Vec::new();
    let mut add = |key: String, ty: Option<String>, block: &Block| {
        let mut v = Body { ty, ..Body::default() };
        v.visit_block(block);
        let body = bodies.entry(key).or_default();
        body.inner |= v.inner;
        body.calls.extend(v.calls);
    };
    let files = paths.iter().flat_map(|p| rust_files(&src.join(p))).collect::<Vec<_>>();
    let mut macros = BTreeMap::new();
    for file in &files {
        macros.extend(item_macros(&parse(file)?.items));
    }
    for file in &files {
        let parsed = parse(file)?;
        for item in all_items(&parsed.items) {
            match item {
                Item::Fn(f) => add(format!("fn::{}", f.sig.ident), None, &f.block),
                Item::Trait(t) => {
                    for ti in &t.items {
                        if let TraitItem::Fn(f) = ti
                            && let Some(block) = &f.default
                        {
                            add(format!("trait::{}", f.sig.ident), None, block);
                        }
                    }
                }
                Item::Impl(i) => {
                    let ty = type_name(&i.self_ty);
                    let t = i.trait_.as_ref().and_then(|(_, path, _)| path.segments.last()).map(|s| s.ident.to_string());
                    for ii in &expanded(&i.items, &macros) {
                        let ImplItem::Fn(f) = ii else { continue };
                        let name = f.sig.ident.to_string();
                        let key = format!("{ty}::{name}");
                        add(key.clone(), Some(ty.clone()), &f.block);
                        if t.as_deref() == Some(trait_name) {
                            answers.push((ty.clone(), name, key, refuses(&f.block)));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    // A body forwards when it names `inner`, or calls one that does: grow the set to its fixed
    // point. A `self.m()` with no `T::m` reaches a trait default of that name.
    let resolve = |c: &str| -> Vec<String> {
        match c.strip_prefix("self::") {
            Some(rest) => {
                let (ty, m) = rest.split_once("::").unwrap_or(("", rest));
                let own = format!("{ty}::{m}");
                if ty.is_empty() {
                    // A trait default's `self`: any type's `m`, or another default.
                    let suffix = format!("::{m}");
                    bodies.keys().filter(|k| k.ends_with(&suffix) && !k.starts_with("fn::")).cloned().collect()
                } else if bodies.contains_key(&own) {
                    vec![own]
                } else {
                    vec![format!("trait::{m}")]
                }
            }
            None => vec![c.to_owned()],
        }
    };
    let mut forwards: BTreeSet<String> = bodies.iter().filter(|(_, b)| b.inner).map(|(n, _)| n.clone()).collect();
    loop {
        let more: Vec<String> = bodies
            .iter()
            .filter(|(n, b)| !forwards.contains(*n) && b.calls.iter().flat_map(|c| resolve(c)).any(|c| forwards.contains(&c)))
            .map(|(n, _)| n.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        forwards.extend(more);
    }
    let mut out: BTreeMap<String, Methods> = BTreeMap::new();
    for (ty, method, key, refuses) in answers {
        out.entry(ty).or_default().insert(
            method,
            Written {
                forwards: forwards.contains(&key),
                refuses,
            },
        );
    }
    Ok(out)
}

/// The item macros `items` define (`macro_rules! name { () => { .. } }`) whose one rule takes
/// nothing, by name, each with the tokens it expands to: the form a part's type uses to write a
/// group of its methods in a file of their own.
fn item_macros(items: &[Item]) -> BTreeMap<String, TokenStream> {
    let mut out = BTreeMap::new();
    for item in all_items(items) {
        let Item::Macro(m) = item else { continue };
        let (Some(name), true) = (&m.ident, m.mac.path.is_ident("macro_rules")) else { continue };
        let tokens: Vec<TokenTree> = m.mac.tokens.clone().into_iter().collect();
        if let [TokenTree::Group(matcher), TokenTree::Punct(eq), TokenTree::Punct(gt), TokenTree::Group(body), ..] = &tokens[..]
            && matcher.stream().is_empty()
            && (eq.as_char(), gt.as_char()) == ('=', '>')
        {
            out.insert(name.to_string(), body.stream());
        }
    }
    out
}

/// `items` with each invocation of one of `macros` (`sharing_calls!();`) replaced by the items
/// it expands to; an invocation of any other macro is kept as it is.
fn expanded(items: &[ImplItem], macros: &BTreeMap<String, TokenStream>) -> Vec<ImplItem> {
    let mut out = Vec::new();
    for ii in items {
        if let ImplItem::Macro(m) = ii
            && let Some(body) = m.mac.path.segments.last().and_then(|s| macros.get(&s.ident.to_string()))
            && let Ok(block) = syn::parse2::<ItemImpl>(quote::quote! { impl Expanded { #body } })
        {
            out.extend(expanded(&block.items, macros));
            continue;
        }
        out.push(ii.clone());
    }
    out
}

/// The last segment of a type's path (`SimOs` for `SimOs`, `crate::sim::SimOs<K>`), or the
/// type's text.
fn type_name(ty: &Type) -> String {
    match ty {
        Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()).unwrap_or_default(),
        other => other.to_token_stream().to_string(),
    }
}

/// What a body does: whether it names the wrapped host part (a field `inner`, read or bound), and
/// the functions of the part it calls, as keys: `self::T::m` for `self.m(..)` and `Self::m(..)`
/// in `impl T` (a trait default when `T` has no `m`), `T::m` for `T::m(..)`, `fn::f` for a free
/// function `f(..)` or `path::f(..)`. A macro's tokens are read as text, since syn does not parse
/// them.
#[derive(Debug, Default)]
struct Body {
    ty: Option<String>,
    inner: bool,
    calls: BTreeSet<String>,
    /// The locals bound to `self` (`let me = self;`), so a call on one is a call on `self`.
    aliases: BTreeSet<String>,
}

impl Body {
    fn self_call(&mut self, m: &str) {
        let ty = self.ty.clone().unwrap_or_default();
        self.calls.insert(format!("self::{ty}::{m}"));
    }
    /// Whether `e` is `self`: the path, a local bound to it, or either under parentheses, a
    /// dereference or a borrow (`(*self)`, `&*me`).
    fn is_self(&self, e: &Expr) -> bool {
        match e {
            Expr::Path(p) => p.path.get_ident().is_some_and(|i| i == "self" || self.aliases.contains(&i.to_string())),
            Expr::Paren(p) => self.is_self(&p.expr),
            Expr::Group(g) => self.is_self(&g.expr),
            Expr::Reference(r) => self.is_self(&r.expr),
            Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => self.is_self(&u.expr),
            _ => false,
        }
    }
}

impl<'a> Visit<'a> for Body {
    fn visit_member(&mut self, m: &'a Member) {
        // Every field access and field pattern (`x.inner`, `Self { inner, .. }`) names a member.
        self.inner |= matches!(m, Member::Named(n) if n == "inner");
    }

    fn visit_local(&mut self, l: &'a Local) {
        // `let me = self;` (or `&*self`): a later `me.m()` is `self.m()`. Bound before the
        // statements after it are visited, which is the order a block runs them in.
        let pat = match &l.pat {
            Pat::Type(t) => &*t.pat,
            p => p,
        };
        if let Pat::Ident(p) = pat {
            let name = p.ident.to_string();
            if l.init.as_ref().is_some_and(|i| self.is_self(&i.expr)) {
                self.aliases.insert(name);
            } else {
                // A shadowing binding names another value from here on.
                self.aliases.remove(&name);
            }
        }
        visit::visit_local(self, l);
    }

    fn visit_field_value(&mut self, f: &'a FieldValue) {
        // `Self { inner: .. }` builds the wrapper; it forwards nothing. Only the value is read.
        self.visit_expr(&f.expr);
    }

    fn visit_expr_method_call(&mut self, e: &'a ExprMethodCall) {
        // `inner.kernel()` hands out the `SimKernel` the host part runs over: the model itself,
        // not a forward to the host part.
        if e.method == "kernel"
            && e.args.is_empty()
            && let Expr::Field(f) = &*e.receiver
            && matches!(&f.member, Member::Named(n) if n == "inner")
        {
            self.visit_expr(&f.base);
            return;
        }
        if self.is_self(&e.receiver) {
            self.self_call(&e.method.to_string());
        }
        visit::visit_expr_method_call(self, e);
    }

    fn visit_expr_call(&mut self, e: &'a ExprCall) {
        if let Expr::Path(p) = &*e.func {
            let segs: Vec<String> = p.path.segments.iter().map(|s| s.ident.to_string()).collect();
            match &segs[..] {
                [f] => {
                    self.calls.insert(format!("fn::{f}"));
                }
                [.., ty, m] if ty == "Self" => self.self_call(m),
                [.., ty, m] => {
                    self.calls.insert(format!("{ty}::{m}"));
                    self.calls.insert(format!("fn::{m}"));
                }
                [] => {}
            }
        }
        visit::visit_expr_call(self, e);
    }

    fn visit_macro(&mut self, m: &'a Macro) {
        let text = m.tokens.to_string().replace("inner . kernel ()", "");
        self.inner |= text.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == "inner");
        // A call in the tokens: `self . m (`, `Self :: m (`, or a free `f (`.
        let words: Vec<&str> = text.split_whitespace().collect();
        for (i, w) in words.windows(2).enumerate() {
            if !(w[1].starts_with('(') && w[0].chars().all(|c| c.is_alphanumeric() || c == '_')) {
                continue;
            }
            match (i.checked_sub(2).map(|j| words[j]), i.checked_sub(1).map(|j| words[j])) {
                (Some("self" | "Self"), Some("." | "::")) => self.self_call(w[0]),
                (_, Some(".")) => {}
                _ => {
                    self.calls.insert(format!("fn::{}", w[0]));
                }
            }
        }
    }
}

/// Door -> its cases: (case name, hardware-gated, file).
pub(crate) type Cases = BTreeMap<String, Vec<(String, bool, String)>>;

/// Every case under `paths`: door -> (case name, hardware-gated, file).
///
/// # Errors
///
/// Returns an error when a file does not read or parse.
pub(crate) fn cases(paths: &[PathBuf]) -> Result<Cases, Error> {
    let mut out = Cases::new();
    for file in paths.iter().flat_map(|p| rust_files(p)) {
        let parsed = parse(&file)?;
        let label = file.display().to_string();
        for item in all_items(&parsed.items) {
            let Item::Fn(f) = item else { continue };
            let mut doors = Vec::new();
            for a in f.attrs.iter().filter(|a| a.path().is_ident("doc")) {
                if let Meta::NameValue(nv) = &a.meta
                    && let Expr::Lit(ExprLit { lit: Lit::Str(s), .. }) = &nv.value
                    && let Some(list) = s.value().trim().strip_prefix("Doors:")
                {
                    doors.extend(names(list));
                }
            }
            if doors.is_empty() {
                continue;
            }
            let hw = f.attrs.iter().any(|a| {
                let text = a.meta.to_token_stream().to_string();
                ((a.path().is_ident("cfg") || a.path().is_ident("cfg_attr")) && text.contains("test_hw"))
                    || ((a.path().is_ident("ignore") || a.path().is_ident("cfg_attr")) && text.contains("ignore") && text.to_lowercase().contains("hardware"))
            });
            let name = format!("{}::{}", file.file_stem().and_then(|s| s.to_str()).unwrap_or_default(), f.sig.ident);
            for d in doors {
                out.entry(d).or_default().push((name.clone(), hw, label.clone()));
            }
        }
    }
    Ok(out)
}

/// Every name a `/// Resources:` line of a function under `paths` gives, with its file: the
/// methods of the world and of what a part hands out that the function checks, which are no
/// doors.
///
/// # Errors
///
/// Returns an error when a file does not read or parse.
pub(crate) fn resource_lines(paths: &[PathBuf]) -> Result<Vec<(String, String)>, Error> {
    let mut out = Vec::new();
    for file in paths.iter().flat_map(|p| rust_files(p)) {
        let parsed = parse(&file)?;
        let label = file.display().to_string();
        for item in all_items(&parsed.items) {
            let Item::Fn(f) = item else { continue };
            for a in f.attrs.iter().filter(|a| a.path().is_ident("doc")) {
                if let Meta::NameValue(nv) = &a.meta
                    && let Expr::Lit(ExprLit { lit: Lit::Str(s), .. }) = &nv.value
                    && let Some(list) = s.value().trim().strip_prefix("Resources:")
                {
                    out.extend(names(list).map(|name| (name, label.clone())));
                }
            }
        }
    }
    Ok(out)
}

/// The names of a `Doors:` or `Resources:` list: comma-separated, each backticked or bare, the
/// trailing period optional.
fn names(list: &str) -> impl Iterator<Item = String> {
    list.trim()
        .trim_end_matches('.')
        .split(',')
        .map(|d| d.trim().trim_matches('`').trim_end_matches('.').to_owned())
        .filter(|d| !d.is_empty())
}

/// Items at every depth of inline modules.
fn all_items(items: &[Item]) -> Vec<&Item> {
    let mut out = Vec::new();
    for i in items {
        if let Item::Mod(m) = i
            && let Some((_, inner)) = &m.content
        {
            out.extend(all_items(inner));
        }
        out.push(i);
    }
    out
}

/// The `.rs` files at `path` (a file, or a folder walked recursively), sorted.
fn rust_files(path: &Path) -> Vec<PathBuf> {
    if path.is_file() {
        return vec![path.to_path_buf()];
    }
    let mut out = Vec::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn parse(file: &Path) -> Result<File, Error> {
    let text = fs::read_to_string(file).map_err(Error::io(file))?;
    syn::parse_file(&text).map_err(Error::parse(file))
}
