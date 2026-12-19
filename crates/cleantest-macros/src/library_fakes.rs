//! `library_fakes! { .. }`: the block that says what a crate simulates. Its grammar is `key: value`,
//! with `{}` for a map and `[]` for a list; `///` and `#[cfg(..)]` may stand before a file, a part of
//! a file and any row.
//!
//! ```text
//!  name: PROVIDERS,            the one public item the block leaves, a `static` of `Providers`
//!  "libtoy.so.1": { .. },      a library file: keys, check, needs, fakes, exports, thread_locals
//!  calls:  [toy::CALLS],       the tables of `library_calls!` its fakes answer
//!  probes: { toy: has_toy },   what `requires: [toy]` asks
//! ```
use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, quote_spanned};
use syn::{
    Attribute, Error, Expr, Ident, LitBool, LitStr, Path, Result, Token, Type, braced, bracketed,
    ext::IdentExt,
    parse::{Parse, ParseStream},
    spanned::Spanned,
};

struct Errors(Option<Error>);
impl Errors {
    fn push(&mut self, e: Error) {
        match &mut self.0 {
            Some(all) => all.combine(e),
            None => self.0 = Some(e),
        }
    }
    fn end(self) -> Result<()> {
        match self.0 {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}
/// What may stand before a file, a part and a row: doc comments and `#[cfg(..)]`.
fn attrs(input: ParseStream, errors: &mut Errors) -> Result<(Vec<Attribute>, Vec<Attribute>)> {
    let (mut docs, mut cfgs) = (Vec::new(), Vec::new());
    for a in input.call(Attribute::parse_outer)? {
        if a.path().is_ident("doc") {
            docs.push(a)
        } else if a.path().is_ident("cfg") {
            cfgs.push(a)
        } else {
            errors.push(Error::new_spanned(&a, "only `///` and `#[cfg(..)]` may stand here"))
        }
    }
    Ok((docs, cfgs))
}
fn key(input: ParseStream) -> Result<Ident> {
    let k = input.call(Ident::parse_any)?;
    input.parse::<Token![:]>()?;
    Ok(k)
}
fn comma(input: ParseStream) -> Result<()> {
    if !input.is_empty() {
        input.parse::<Token![,]>()?;
    }
    Ok(())
}

pub struct Block {
    docs: Vec<Attribute>,
    name: Ident,
    files: Vec<File>,
    calls: Option<Vec<(Vec<Attribute>, Path)>>,
    cards: Vec<(Vec<Attribute>, Type)>,
    probes: Vec<(Vec<Attribute>, Ident, Path)>,
}
struct File {
    cfgs: Vec<Attribute>,
    file: LitStr,
    keys: Vec<(Vec<Attribute>, Type)>,
    check: Vec<(Vec<Attribute>, Path)>,
    needs: Vec<(Vec<Attribute>, LitStr)>,
    fakes: Vec<Fake>,
    exports: Vec<Datum>,
    thread_locals: Vec<Datum>,
}
struct Fake {
    cfgs: Vec<Attribute>,
    at: Span,
    symbol: Ident,
    node: Option<LitStr>,
    default: bool,
    function: Path,
}
const ORDER: &str = "the top level has one order: `name:`, the files, `calls:`, `cards:`, `probes:`";
struct Datum {
    cfgs: Vec<Attribute>,
    symbol: Ident,
    ty: Type,
    value: Expr,
    node: Option<LitStr>,
}

impl Parse for Block {
    fn parse(input: ParseStream) -> Result<Self> {
        let mut errors = Errors(None);
        let (docs, cfgs) = attrs(input, &mut errors)?;
        if let Some(c) = cfgs.first() {
            errors.push(Error::new_spanned(c, "the block's item is not behind a `#[cfg]`: put the block in a module that is"))
        }
        let first = input.fork().call(Ident::parse_any).ok();
        if first.as_ref().is_none_or(|k| k != "name") {
            return Err(Error::new(input.span(), "a block opens with the item it leaves: `name: PROVIDERS,`"));
        }
        key(input)?;
        let name: Ident = input.parse()?;
        comma(input)?;
        let (mut files, mut calls, mut cards, mut probes) = (Vec::<File>::new(), None, None, None);
        while !input.is_empty() {
            let (docs, cfgs) = attrs(input, &mut errors)?;
            let _ = docs;
            if input.peek(LitStr) {
                let file: LitStr = input.parse()?;
                if calls.is_some() || cards.is_some() || probes.is_some() {
                    errors.push(Error::new_spanned(&file, ORDER))
                }
                if cfgs.is_empty() && files.iter().any(|f| f.cfgs.is_empty() && f.file.value() == file.value()) {
                    errors.push(Error::new_spanned(&file, format!("`{}` is written twice in this block", file.value())))
                }
                input.parse::<Token![:]>()?;
                files.push(File::parse(cfgs, file, input, &mut errors)?);
            } else {
                let k = key(input)?;
                match k.to_string().as_str() {
                    "calls" => {
                        if calls.is_some() {
                            errors.push(Error::new_spanned(&k, "`calls` is written twice"))
                        }
                        if cards.is_some() || probes.is_some() {
                            errors.push(Error::new_spanned(&k, ORDER))
                        }
                        if let Some(c) = cfgs.first() {
                            errors.push(Error::new_spanned(c, "a top-level part is not behind a `#[cfg]`: put the `#[cfg]` before its rows"))
                        }
                        let list;
                        bracketed!(list in input);
                        let mut rows = Vec::new();
                        while !list.is_empty() {
                            let (_, c) = attrs(&list, &mut errors)?;
                            rows.push((c, list.parse()?));
                            comma(&list)?;
                        }
                        calls = Some(rows);
                    }
                    "cards" => {
                        if cards.is_some() {
                            errors.push(Error::new_spanned(&k, "`cards` is written twice"))
                        }
                        if probes.is_some() {
                            errors.push(Error::new_spanned(&k, ORDER))
                        }
                        if let Some(c) = cfgs.first() {
                            errors.push(Error::new_spanned(c, "a top-level part is not behind a `#[cfg]`: put the `#[cfg]` before its rows"))
                        }
                        let list;
                        bracketed!(list in input);
                        let mut rows = Vec::new();
                        while !list.is_empty() {
                            let (_, mut c) = attrs(&list, &mut errors)?;
                            let mut all = cfgs.clone();
                            all.append(&mut c);
                            rows.push((all, list.parse()?));
                            comma(&list)?;
                        }
                        cards = Some(rows);
                    }
                    "probes" => {
                        if probes.is_some() {
                            errors.push(Error::new_spanned(&k, "`probes` is written twice"))
                        }
                        if let Some(c) = cfgs.first() {
                            errors.push(Error::new_spanned(c, "a top-level part is not behind a `#[cfg]`: put the `#[cfg]` before its rows"))
                        }
                        let map;
                        braced!(map in input);
                        let mut rows = Vec::new();
                        while !map.is_empty() {
                            let (_, mut c) = attrs(&map, &mut errors)?;
                            let mut all = cfgs.clone();
                            all.append(&mut c);
                            let n = key(&map)?;
                            rows.push((all, n, map.parse()?));
                            comma(&map)?;
                        }
                        probes = Some(rows);
                    }
                    "name" => return Err(Error::new_spanned(&k, "`name` is written twice")),
                    other => {
                        return Err(Error::new_spanned(
                            &k,
                            format!("unknown key `{other}`; after `name:` a block has library files (each a string), then `calls`, then `cards`, then `probes`"),
                        ));
                    }
                }
            }
            comma(input)?;
        }
        errors.end()?;
        Ok(Block {
            docs,
            name,
            files,
            calls,
            cards: cards.unwrap_or_default(),
            probes: probes.unwrap_or_default(),
        })
    }
}
const PARTS: &str = "`keys`, `check`, `needs`, `fakes`, `exports`, `thread_locals`";
impl File {
    fn parse(cfgs: Vec<Attribute>, file: LitStr, input: ParseStream, errors: &mut Errors) -> Result<Self> {
        let body;
        braced!(body in input);
        let mut f = File {
            cfgs,
            file,
            keys: Vec::new(),
            check: Vec::new(),
            needs: Vec::new(),
            fakes: Vec::new(),
            exports: Vec::new(),
            thread_locals: Vec::new(),
        };
        let mut seen: Vec<String> = Vec::new();
        while !body.is_empty() {
            let (_, part_cfgs) = attrs(&body, errors)?;
            let k = key(&body)?;
            let word = k.to_string();
            // A part behind a `#[cfg]` may be written again behind another: the macro cannot tell whether both stand.
            if part_cfgs.is_empty() && seen.contains(&word) {
                errors.push(Error::new_spanned(&k, format!("`{word}` is written twice in this file")))
            }
            if part_cfgs.is_empty() {
                seen.push(word.clone())
            }
            match word.as_str() {
                "keys" => f.keys.push((part_cfgs, body.parse()?)),
                "check" => f.check.push((part_cfgs, body.parse()?)),
                "needs" => {
                    let list;
                    bracketed!(list in body);
                    while !list.is_empty() {
                        let (_, mut c) = attrs(&list, errors)?;
                        let mut all = part_cfgs.clone();
                        all.append(&mut c);
                        let need: LitStr = list.parse()?;
                        if need.value() == f.file.value() {
                            errors.push(Error::new_spanned(&need, "a file does not need itself"))
                        }
                        if f.needs.iter().any(|(_, n)| n.value() == need.value()) {
                            errors.push(Error::new_spanned(&need, format!("`{}` is written twice in this list", need.value())))
                        }
                        f.needs.push((all, need));
                        comma(&list)?;
                    }
                }
                "fakes" => {
                    let list;
                    bracketed!(list in body);
                    while !list.is_empty() {
                        f.fakes.push(Fake::parse(&part_cfgs, &list, errors)?);
                        comma(&list)?;
                    }
                }
                "exports" | "thread_locals" => {
                    let map;
                    braced!(map in body);
                    while !map.is_empty() {
                        let d = Datum::parse(&part_cfgs, &map, errors)?;
                        if word == "exports" {
                            f.exports.push(d)
                        } else {
                            f.thread_locals.push(d)
                        }
                        comma(&map)?;
                    }
                }
                other => {
                    errors.push(Error::new_spanned(&k, format!("unknown key `{other}`; a file has {PARTS}")));
                    let _: proc_macro2::TokenTree = body.parse()?; // skip one value, so that the next key is still read
                }
            }
            comma(&body)?;
        }
        if let (Some((_, check)), true) = (f.check.first(), f.keys.is_empty()) {
            errors.push(Error::new_spanned(check, "`check:` judges the file's keys, and this file has no `keys:`"))
        }
        for row in &f.fakes {
            if row.default && row.node.is_none() {
                errors.push(Error::new(
                    row.at,
                    format!("`{}` is `default: true` and has no `node:`: a default is one of a symbol's versions", row.symbol),
                ))
            }
        }
        // What the macro can judge of rows that stand in every build.
        let plain: Vec<&Fake> = f.fakes.iter().filter(|r| r.cfgs.is_empty()).collect();
        for (i, row) in plain.iter().enumerate() {
            for earlier in &plain[..i] {
                if earlier.symbol != row.symbol {
                    continue;
                }
                if earlier.node.is_none() != row.node.is_none() {
                    errors.push(Error::new(
                        row.at,
                        format!(
                            "`{}` has a row without a node and a row with one: a symbol is unversioned, or every row of it names its node",
                            row.symbol
                        ),
                    ));
                } else if earlier.node.as_ref().map(LitStr::value) == row.node.as_ref().map(LitStr::value) {
                    errors.push(Error::new(
                        row.at,
                        match &row.node {
                            Some(n) => format!("`{}` at node `{}` is written twice", row.symbol, n.value()),
                            None => format!("`{}` is written twice", row.symbol),
                        },
                    ));
                } else if earlier.default && row.default {
                    errors.push(Error::new(row.at, format!("`{}` has two rows with `default: true`: a lookup without a node finds one", row.symbol)));
                }
            }
        }
        for rows in [&f.exports, &f.thread_locals] {
            let plain: Vec<&Datum> = rows.iter().filter(|r| r.cfgs.is_empty()).collect();
            for (i, row) in plain.iter().enumerate() {
                if plain[..i].iter().any(|e| e.symbol == row.symbol) {
                    errors.push(Error::new_spanned(&row.symbol, format!("`{}` is written twice", row.symbol)))
                }
            }
        }
        Ok(f)
    }
}
impl Fake {
    fn parse(part: &[Attribute], input: ParseStream, errors: &mut Errors) -> Result<Self> {
        let (_, mut cfgs) = attrs(input, errors)?;
        let mut all = part.to_vec();
        all.append(&mut cfgs);
        if !input.peek(syn::token::Brace) {
            let function: Path = input.parse()?;
            let Some(last) = function.segments.last() else {
                return Err(Error::new_spanned(&function, "a fake's row names a function"));
            };
            let symbol = last.ident.clone();
            return Ok(Fake {
                cfgs: all,
                at: function.span(),
                symbol,
                node: None,
                default: false,
                function,
            });
        }
        let map;
        let brace = braced!(map in input);
        let (mut symbol, mut node, mut default, mut function) = (None::<Ident>, None, None::<LitBool>, None::<Path>);
        while !map.is_empty() {
            let k = key(&map)?;
            let twice = |errors: &mut Errors, was: bool| {
                if was {
                    errors.push(Error::new_spanned(&k, format!("`{k}` is written twice in this row")))
                }
            };
            match k.to_string().as_str() {
                "symbol" => {
                    twice(errors, symbol.is_some());
                    symbol = Some(map.parse()?)
                }
                "node" => {
                    twice(errors, node.is_some());
                    node = Some(map.parse()?)
                }
                "default" => {
                    twice(errors, default.is_some());
                    default = Some(map.parse()?)
                }
                "function" => {
                    twice(errors, function.is_some());
                    function = Some(map.parse()?)
                }
                other => {
                    errors.push(Error::new_spanned(&k, format!("unknown key `{other}`; a fake's row has `symbol`, `node`, `default`, `function`")));
                    let _: Expr = map.parse()?;
                }
            }
            comma(&map)?;
        }
        let at = brace.span.join();
        let Some(symbol) = symbol else {
            return Err(Error::new(at, "a row written as a map names its `symbol:`"));
        };
        let function = function.unwrap_or_else(|| Path::from(symbol.clone()));
        Ok(Fake {
            cfgs: all,
            at,
            symbol,
            node,
            default: default.is_some_and(|d| d.value),
            function,
        })
    }
}
impl Datum {
    fn parse(part: &[Attribute], input: ParseStream, errors: &mut Errors) -> Result<Self> {
        let (_, mut cfgs) = attrs(input, errors)?;
        let mut all = part.to_vec();
        all.append(&mut cfgs);
        let symbol = key(input)?;
        let map;
        let brace = braced!(map in input);
        let (mut ty, mut value, mut node) = (None, None, None);
        while !map.is_empty() {
            let k = key(&map)?;
            match k.to_string().as_str() {
                "type" => {
                    if ty.replace(map.parse()?).is_some() {
                        errors.push(Error::new_spanned(&k, "`type` is written twice in this row"))
                    }
                }
                "value" => {
                    if value.replace(map.parse()?).is_some() {
                        errors.push(Error::new_spanned(&k, "`value` is written twice in this row"))
                    }
                }
                "node" => {
                    if node.replace(map.parse()?).is_some() {
                        errors.push(Error::new_spanned(&k, "`node` is written twice in this row"))
                    }
                }
                other => {
                    errors.push(Error::new_spanned(&k, format!("unknown key `{other}`; a data row has `type`, `value`, `node`")));
                    let _: Expr = map.parse()?;
                }
            }
            comma(&map)?;
        }
        let (Some(ty), Some(value)) = (ty, value) else {
            return Err(Error::new(brace.span.join(), format!("`{symbol}` needs its `type:` and its first `value:`")));
        };
        Ok(Datum { cfgs: all, symbol, ty, value, node })
    }
}
fn node(n: &Option<LitStr>) -> TokenStream {
    match n {
        Some(n) => quote! { ::core::option::Option::Some(#n) },
        None => quote! { ::core::option::Option::None },
    }
}
impl Block {
    pub fn expand(self) -> TokenStream {
        let rows = quote! { ::cleantest_sim::__private::rows };
        let Block {
            docs,
            name,
            files,
            calls,
            cards,
            probes,
        } = self;
        let mut items = Vec::new();
        let mut libraries = Vec::new();
        for (i, f) in files.iter().enumerate() {
            let (fakes_name, exports_name, locals_name) = (format_ident!("__CT_FAKES_{i}"), format_ident!("__CT_EXPORTS_{i}"), format_ident!("__CT_THREAD_LOCALS_{i}"));
            let fakes = f.fakes.iter().map(|r| {
                let (cfgs, symbol, node, default, function) = (&r.cfgs, r.symbol.unraw().to_string(), node(&r.node), r.default, &r.function);
                // the address is read where the row names the function, so a wrong name is an error at the row
                let address = quote_spanned! { function.span() => #rows::Address::__of(#rows::__function(#function) as *const ()) };
                quote! { #(#cfgs)* #rows::FakeRow::__new(#symbol, #node, #default, #address) }
            });
            // what a row's function is: a safe one is the `extern "C"` function of its own signature, or the build stops at the row
            for r in &f.fakes {
                let (cfgs, function) = (&r.cfgs, &r.function);
                let check = quote_spanned! { function.span() => #rows::__same_abi((&#rows::__Probe(#function, ::core::marker::PhantomData)).__ct_abi(), #function) };
                items.push(quote! { #(#cfgs)* const _: fn() = || { #[allow(unused_imports)] use #rows::{__AnyRow as _, __SafeRow as _}; #check }; });
            }
            let data = |list: &[Datum]| -> Vec<TokenStream> {
                list.iter()
                    .map(|d| {
                        let (cfgs, symbol, ty, value, node) = (&d.cfgs, d.symbol.unraw().to_string(), &d.ty, &d.value, node(&d.node));
                        let first = quote_spanned! { value.span() => const __CT_FIRST: #ty = #value; };
                        quote! { #(#cfgs)* { #first #rows::DataRow::__of::<#ty>(#symbol, #node, &#rows::First::<#ty>(|| __CT_FIRST)) } }
                    })
                    .collect()
            };
            let (exports, locals) = (data(&f.exports), data(&f.thread_locals));
            items.push(quote! {
                const #fakes_name: &[#rows::FakeRow] = &[#(#fakes),*];
                const _: () = #rows::__check_fakes(#fakes_name);
                const #exports_name: &[#rows::DataRow] = &[#(#exports),*];
                const #locals_name: &[#rows::DataRow] = &[#(#locals),*];
            });
            // what only the build after `#[cfg]` can judge: a `check:` that stands where no `keys:` does
            for (cc, check) in &f.check {
                let has: Vec<TokenStream> = f.keys.iter().map(|(kc, _)| quote! { #(#kc)* let has_keys = true; }).collect();
                items.push(quote_spanned! { check.span() => #(#cc)* const _: () = { #[allow(unused_variables)] let has_keys = false; #(#has)* ::core::assert!(has_keys, "library_fakes!: `check:` stands in this build and `keys:` does not") }; });
            }
            let needs = f.needs.iter().map(|(c, n)| quote! { #(#c)* #n });
            let mut stmts = vec![quote! { let keys = #rows::KeysRow::__none(); }];
            for (kc, ty) in &f.keys {
                stmts.push(quote! { #(#kc)* let keys = { const __CT_KEYS: &#rows::Keys<#ty> = &#rows::Keys::__new(::core::option::Option::None); #rows::KeysRow::__of::<#ty>(__CT_KEYS) }; });
                for (cc, check) in &f.check {
                    let check = quote_spanned! { check.span() => #check };
                    stmts.push(quote! { #(#kc)* #(#cc)* let keys = { const __CT_KEYS: &#rows::Keys<#ty> = &#rows::Keys::__new(::core::option::Option::Some(#check)); #rows::KeysRow::__of::<#ty>(__CT_KEYS) }; });
                }
            }
            let keys = quote! { { #(#stmts)* keys } };
            let (cfgs, file) = (&f.cfgs, &f.file);
            libraries.push(quote! { #(#cfgs)* #rows::LibraryRows::__new(#file, #keys, &[#(#needs),*], #fakes_name, #exports_name, #locals_name) });
        }
        let calls = match &calls {
            Some(list) => {
                let tables = list.iter().map(|(cfgs, table)| quote_spanned! { table.span() => #(#cfgs)* #table });
                quote! { ::core::option::Option::Some(const { &[#(#tables),*] }) }
            }
            None => quote! { ::core::option::Option::None },
        };
        let cards = cards.iter().map(|(cfgs, ty)| quote_spanned! { ty.span() => #(#cfgs)* ::cleantest_sim::device::CardRow::__of::<#ty>() });
        let probes = probes.iter().map(|(cfgs, n, f)| {
            let n = n.unraw().to_string();
            quote! { #(#cfgs)* #rows::ProbeRow::__new(#n, #f) }
        });
        quote! {
            #(#docs)*
            pub static #name: ::cleantest_sim::provider::Providers = {
                #(#items)*
                const __CT_LIBRARIES: &[#rows::LibraryRows] = &[#(#libraries),*];
                const __CT_CARDS: &[::cleantest_sim::device::CardRow] = &[#(#cards),*];
                const __CT_PROBES: &[#rows::ProbeRow] = &[#(#probes),*];
                ::cleantest_sim::provider::Providers::__new(::core::env!("CARGO_PKG_NAME"), __CT_LIBRARIES, #calls, __CT_CARDS, __CT_PROBES)
            };
            ::cleantest_sim::__link_providers!(#name);
        }
    }
}
