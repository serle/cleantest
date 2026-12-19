//! `#[derive(Report)]`: a type's report, its world tie, and the serde names it follows.

use std::mem;

use proc_macro::TokenStream;
use proc_macro2::{TokenStream as Ts, TokenTree};
use quote::{format_ident, quote};
use syn::{
    Attribute, Data, DeriveInput, Error, Field, Fields, GenericParam, Ident, Index, LitStr, Member, Meta, Path, Type, TypeParamBound, WherePredicate, parse_macro_input, parse_quote, parse_str,
    spanned::Spanned, visit_mut::VisitMut,
};

use crate::{
    composite::Subst,
    errors::{add_error, skip_value},
    inline::inline_file,
    paths::traits_path,
    sut::parts::capitalised,
    typestate::{self, block::parts::cfgs},
};

/// For a struct generic over its world, `WorldTie` in the test world: each field of type `W`,
/// and each field whose type is generic over `W` and holds worlds itself, so a start built in
/// another world than the scenario's is refused. Test-only (`__sim!`).
pub(super) fn world_tie(input: &DeriveInput) -> Ts {
    let Some(w) = typestate::world_param(&input.generics) else { return Ts::new() };
    let Data::Struct(st) = &input.data else { return Ts::new() };
    let Ok(c) = container(&input.attrs) else { return Ts::new() };
    let k = &c.krate;
    let name = &input.ident;
    let sim: Type = parse_quote!(#k::SimWorld);
    let ws = [w.clone()];
    let mut parts = vec![];
    let mut reads = vec![];
    for (i, f) in st.fields.iter().enumerate() {
        let m: Member = f.ident.clone().map_or_else(|| Member::Unnamed(Index::from(i)), Member::Named);
        if matches!(&f.ty, Type::Path(tp) if tp.qself.is_none() && tp.path.is_ident(&w)) {
            reads.push(quote!(let _ = &self.#m;));
            parts.push(quote!(v.push(&self.#m as &dyn ::core::any::Any);));
        } else if typestate::mentions(&f.ty, &ws) {
            parts.push(quote!(v.extend((&&#k::__private::Tie(&self.#m)).worlds());));
        }
    }
    if parts.is_empty() {
        return Ts::new();
    }
    let mut g = input.generics.clone();
    g.params = g.params.into_iter().filter(|p| !matches!(p, GenericParam::Type(t) if t.ident == w)).collect();
    let mut sub = Subst { from: w.clone(), to: sim };
    if let Some(wc) = &mut g.where_clause {
        VisitMut::visit_where_clause_mut(&mut sub, wc);
    }
    for tp in g.type_params_mut() {
        for b in &mut tp.bounds {
            VisitMut::visit_type_param_bound_mut(&mut sub, b);
        }
    }
    let args = input.generics.params.iter().map(|p| match p {
        GenericParam::Type(t) if t.ident == w => quote!(#k::SimWorld),
        GenericParam::Type(t) => {
            let i = &t.ident;
            quote!(#i)
        }
        GenericParam::Lifetime(l) => {
            let l = &l.lifetime;
            quote!(#l)
        }
        GenericParam::Const(c) => {
            let i = &c.ident;
            quote!(#i)
        }
    });
    let (ig, _, wc) = g.split_for_impl();
    // A production build reads the world field only where the SUT does; a SUT that reads its
    // world only at its start would warn that the field is never read, so it is read once here,
    // in every build (an allowed-dead function is a root of rustc's liveness).
    let (oi, ot, ow) = input.generics.split_for_impl();
    quote! {
        #[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
        impl #oi #name #ot #ow {
            #[doc(hidden)]
            #[allow(dead_code, reason = "a check or marker the compiler reads at build time; nothing calls it at run time")]
            #[inline]
            fn __cleantest_world_field(&self) {
                #(#reads)*
            }
        }
        #k::__sim! {
            #[automatically_derived]
            #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
            impl #ig #k::__private::WorldTie for #name<#(#args),*> #wc {
                #[inline]
                fn __tie(&self) -> #k::__private::Vec<&dyn ::core::any::Any> {
                    #[allow(unused_imports, reason = "autoref dispatch: which of these traits a step resolves to depends on the user's types")]
                    use #k::__private::{ViaTie as _, NoTie as _};
                    let mut v: #k::__private::Vec<&dyn ::core::any::Any> = #k::__private::Vec::new();
                    #(#parts)*
                    v
                }
            }
        }
    }
}

/// A field whose type is the struct's world parameter (`w: W` where `W: World`) is the SUT's
/// door to the outside, not its state: it reports nothing, as if `#[report(skip)]`.
pub(super) fn skip_world_fields(input: &mut DeriveInput) {
    let is_world = |b: &TypeParamBound| matches!(b, TypeParamBound::Trait(t) if t.path.segments.last().is_some_and(|s| s.ident == "World"));
    let mut worlds: Vec<Ident> = input.generics.type_params().filter(|tp| tp.bounds.iter().any(is_world)).map(|tp| tp.ident.clone()).collect();
    if let Some(w) = &input.generics.where_clause {
        for p in &w.predicates {
            if let WherePredicate::Type(pt) = p
                && pt.bounds.iter().any(is_world)
                && let Type::Path(tp) = &pt.bounded_ty
                && let Some(id) = tp.path.get_ident()
            {
                worlds.push(id.clone());
            }
        }
    }
    let Data::Struct(st) = &mut input.data else { return };
    // A `PhantomData` field (a typestate's marker) holds no value: it reports nothing.
    for f in &mut st.fields {
        if let Type::Path(tp) = &f.ty
            && tp.path.segments.last().is_some_and(|s| s.ident == "PhantomData")
            && !field_skipped(f).unwrap_or(false)
        {
            f.attrs.push(parse_quote!(#[report(skip)]));
        }
    }
    if worlds.is_empty() {
        return;
    }
    for f in &mut st.fields {
        if let Type::Path(tp) = &f.ty
            && tp.qself.is_none()
            && tp.path.get_ident().is_some_and(|i| worlds.contains(i))
            && !field_skipped(f).unwrap_or(false)
        {
            f.attrs.push(parse_quote!(#[report(skip)]));
        }
    }
}

/// A type's `#[report(..)]` keys: the traits crate's path and whether it reports through serde.
pub(super) struct Container {
    pub(super) krate: Path,
    pub(super) serde: bool,
}

pub(super) fn container(attrs: &[Attribute]) -> syn::Result<Container> {
    let mut krate: Option<Path> = None;
    let mut serde = false;
    // A refused key is gathered and its value read past, so every bad key is reported at once.
    let mut err: Option<Error> = None;
    for a in attrs.iter().filter(|a| a.path().is_ident("report")) {
        a.parse_nested_meta(|m| {
            let id = m.path.get_ident().map(ToString::to_string).unwrap_or_default();
            if m.path.is_ident("serde") {
                serde = true;
            } else if m.path.is_ident("crate") {
                krate = Some(m.value()?.parse()?);
            } else {
                let msg = later_report_key(&id).unwrap_or_else(|| format!("unknown key `{id}`; expected one of serde, crate"));
                add_error(&mut err, m.error(msg));
                skip_value(&m)?;
            }
            Ok(())
        })?;
    }
    if let Some(e) = err {
        return Err(e);
    }
    let krate = match krate {
        Some(p) => p,
        None => traits_path(),
    };
    Ok(Container { krate, serde })
}

/// The `#[report(..)]` keys that a hand-written `impl Report` does the work of: refused, never
/// ignored.
const LATER_KEYS: &[&str] = &["text", "hex", "source"];

/// Returns the refusal of a key of [`LATER_KEYS`], naming the `impl Report` that does its work.
pub(super) fn later_report_key(id: &str) -> Option<String> {
    LATER_KEYS.contains(&id).then(|| {
        let key = if id == "source" { "source = T" } else { id };
        format!("`{key}` is not a key of `#[report(..)]`: write the value in a hand `impl Report` (`out.text(format_args!(\"{{self}}\"))` writes its `Display` text)")
    })
}

pub(super) fn field_skipped(f: &Field) -> syn::Result<bool> {
    let mut skip = false;
    let mut err: Option<Error> = None;
    for a in f.attrs.iter().filter(|a| a.path().is_ident("report")) {
        a.parse_nested_meta(|m| {
            let id = m.path.get_ident().map(ToString::to_string).unwrap_or_default();
            if m.path.is_ident("skip") {
                skip = true;
            } else {
                let msg = later_report_key(&id).unwrap_or_else(|| format!("unknown key `{id}`; expected skip"));
                add_error(&mut err, m.error(msg));
                skip_value(&m)?;
            }
            Ok(())
        })?;
    }
    err.map_or(Ok(skip), Err)
}

/// A `#[serde(...)]` key's string value (`rename_all`, `rename`), read without parsing the rest
/// of serde's grammar: the derive reports a value under the names serde reads it by.
pub(super) fn serde_str(attrs: &[Attribute], key: &str) -> Option<String> {
    for a in attrs.iter().filter(|a| a.path().is_ident("serde")) {
        let Meta::List(l) = &a.meta else { continue };
        let toks: Vec<TokenTree> = l.tokens.clone().into_iter().collect();
        for w in toks.windows(3) {
            if let (TokenTree::Ident(i), TokenTree::Punct(p), TokenTree::Literal(lit)) = (&w[0], &w[1], &w[2])
                && i == key
                && p.as_char() == '='
                && let Ok(ls) = parse_str::<LitStr>(&lit.to_string())
            {
                return Some(ls.value());
            }
        }
    }
    None
}

/// serde's `rename_all` rules, applied to a Rust name (`PascalCase` variant, `snake_case` field).
pub(super) fn rename_case(name: &str, rule: &str, is_variant: bool) -> String {
    let words: Vec<String> = if is_variant {
        let mut w = vec![];
        let mut cur = String::new();
        for ch in name.chars() {
            if ch.is_uppercase() && !cur.is_empty() {
                w.push(mem::take(&mut cur));
            }
            cur.push(ch);
        }
        if !cur.is_empty() {
            w.push(cur);
        }
        w.into_iter().map(|x| x.to_lowercase()).collect()
    } else {
        name.split('_').filter(|x| !x.is_empty()).map(str::to_lowercase).collect()
    };
    let cap = |x: &String| capitalised(x);
    match rule {
        "lowercase" => words.concat(),
        "UPPERCASE" => words.concat().to_uppercase(),
        "PascalCase" => words.iter().map(cap).collect(),
        "camelCase" => words.iter().enumerate().map(|(i, x)| if i == 0 { x.clone() } else { cap(x) }).collect(),
        "snake_case" => words.join("_"),
        "SCREAMING_SNAKE_CASE" => words.join("_").to_uppercase(),
        "kebab-case" => words.join("-"),
        "SCREAMING-KEBAB-CASE" => words.join("-").to_uppercase(),
        _ => name.to_owned(),
    }
}

/// The name serde reads this variant or field by.
pub(super) fn serde_name(attrs: &[Attribute], rust: &str, rename_all: Option<&str>, is_variant: bool) -> String {
    let rust = rust.strip_prefix("r#").unwrap_or(rust);
    serde_str(attrs, "rename").unwrap_or_else(|| rename_all.map_or_else(|| rust.to_owned(), |r| rename_case(rust, r, is_variant)))
}

pub(super) fn report_impl(input: &DeriveInput) -> syn::Result<Ts> {
    let rename_all = serde_str(&input.attrs, "rename_all");
    let c = container(&input.attrs)?;
    let k = &c.krate;
    let name = &input.ident;
    // Bound each reported field's type (as `#[derive(Debug)]` would bound the parameters, but
    // without demanding `Report` of a parameter only a skipped or phantom field holds).
    let mut generics = input.generics.clone();
    if !generics.params.is_empty() && !c.serde {
        let wc = generics.make_where_clause();
        let mut tys: Vec<&Type> = vec![];
        match &input.data {
            Data::Struct(s) => tys.extend(s.fields.iter().filter(|f| !field_skipped(f).unwrap_or(false)).map(|f| &f.ty)),
            Data::Enum(e) => tys.extend(e.variants.iter().flat_map(|v| v.fields.iter()).filter(|f| !field_skipped(f).unwrap_or(false)).map(|f| &f.ty)),
            Data::Union(_) => {}
        }
        for t in tys {
            wc.predicates.push(parse_quote!(#t: #k::Report));
        }
    } else if c.serde {
        let wc = generics.make_where_clause();
        wc.predicates.push(parse_quote!(Self: ::serde::Serialize));
    }
    let (ig, tg, wc) = generics.split_for_impl();
    let body = if c.serde {
        quote!(out.serde(self))
    } else {
        match &input.data {
            // A unit struct reports as its name, as a unit variant does: `expect_error: Gone`.
            Data::Struct(s) if matches!(s.fields, Fields::Unit) => {
                let word = serde_name(&input.attrs, &name.to_string(), None, true);
                quote!(out.word(#word))
            }
            Data::Struct(s) => fields_body(k, &s.fields, &quote!(self.), None, rename_all.as_deref())?,
            Data::Enum(e) => {
                let arms = e
                    .variants
                    .iter()
                    .map(|v| {
                        let vn = &v.ident;
                        let vs = serde_name(&v.attrs, &vn.to_string(), rename_all.as_deref(), true);
                        let (pat, binds) = bind_pattern(&v.fields)?;
                        let cfg = cfgs(&v.attrs);
                        let inner = match &v.fields {
                            Fields::Unit => quote!(out.word(#vs)),
                            f => {
                                let b = fields_body(k, f, &quote!(), Some(&binds), None)?;
                                quote!(out.map(|m| { m.entry_with(#vs, |out: #k::Sink<'_>| { #b }); }))
                            }
                        };
                        Ok(quote!(#(#cfg)* Self::#vn #pat => { #inner }))
                    })
                    .collect::<syn::Result<Vec<_>>>()?;
                if arms.is_empty() { quote!(match *self {}) } else { quote!(match self { #(#arms)* }) }
            }
            Data::Union(u) => return Err(Error::new(u.union_token.span(), "Report cannot be derived for a union; implement it by hand")),
        }
    };
    Ok(quote! {
        #[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
        impl #ig #k::Report for #name #tg #wc {
            fn report(&self, out: #k::Sink<'_>) { #body }
        }
    })
}

/// A variant's pattern and the names it binds, one per field; a skipped field is matched by `_`
/// and binds no name.
pub(super) fn bind_pattern(fields: &Fields) -> syn::Result<(Ts, Vec<Ident>)> {
    Ok(match fields {
        Fields::Unit => (quote!(), vec![]),
        Fields::Named(n) => {
            let mut pats = vec![];
            let mut ids = vec![];
            for f in &n.named {
                let id = f.ident.clone().expect("invariant: a field of `Fields::Named` has an ident");
                let cfg = cfgs(&f.attrs);
                pats.push(if field_skipped(f)? { quote!(#(#cfg)* #id: _) } else { quote!(#(#cfg)* #id) });
                ids.push(id);
            }
            (quote!({ #(#pats),* }), ids)
        }
        Fields::Unnamed(u) => {
            let mut pats = vec![];
            let mut ids = vec![];
            for (i, f) in u.unnamed.iter().enumerate() {
                let id = format_ident!("f{i}");
                pats.push(if field_skipped(f)? { quote!(_) } else { quote!(#id) });
                ids.push(id);
            }
            (quote!(( #(#pats),* )), ids)
        }
    })
}

/// The body that writes `fields`: through `prefix.field` (a struct) or through bound names.
/// Skipped fields are left out; a tuple with one reported field reports as that field, and one
/// with none as `null`.
pub(super) fn fields_body(k: &Path, fields: &Fields, prefix: &Ts, binds: Option<&[Ident]>, rename_all: Option<&str>) -> syn::Result<Ts> {
    let access = |i: usize, f: &Field| -> Ts {
        match binds {
            Some(b) => {
                let id = &b[i];
                quote!(#id)
            }
            None => match &f.ident {
                Some(id) => quote!(&#prefix #id),
                None => {
                    let ix = Index::from(i);
                    quote!(&#prefix #ix)
                }
            },
        }
    };
    Ok(match fields {
        Fields::Unit => quote!(out.null()),
        Fields::Named(n) => {
            let mut entries = vec![];
            for (i, f) in n.named.iter().enumerate() {
                if field_skipped(f)? {
                    continue;
                }
                let key = serde_name(&f.attrs, &f.ident.as_ref().expect("invariant: a field of `Fields::Named` has an ident").to_string(), rename_all, false);
                let a = access(i, f);
                let cfg = cfgs(&f.attrs);
                entries.push(quote!(#(#cfg)* m.entry(#key, #a);));
            }
            quote!(out.map(|m| { #(#entries)* }))
        }
        Fields::Unnamed(u) => {
            let mut kept = vec![];
            for (i, f) in u.unnamed.iter().enumerate() {
                if !field_skipped(f)? {
                    kept.push(access(i, f));
                }
            }
            match kept.as_slice() {
                [] => quote!(out.null()),
                [a] if u.unnamed.len() == 1 => quote!(#k::Report::report(#a, out)),
                items => quote!(out.list(|l| { #(l.item(#items);)* })),
            }
        }
    })
}

/// The body of `derive_report`.
pub(crate) fn expand(input: TokenStream) -> TokenStream {
    let mut input = parse_macro_input!(input as DeriveInput);
    let tie = world_tie(&input);
    skip_world_fields(&mut input);
    match report_impl(&input) {
        Ok(r) => {
            let r = inline_file(r);
            quote!(#r #tie).into()
        }
        Err(e) => e.into_compile_error().into(),
    }
}
