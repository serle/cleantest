//! The pieces `#[sut]` is written from: its keys, a step's arm, the hooks, and a world SUT's own items.

use core::hash::{Hash, Hasher};
use std::hash::DefaultHasher;

use proc_macro2::{Group, Span, TokenStream as Ts, TokenTree};
use quote::{ToTokens, format_ident, quote, quote_spanned};
use syn::{
    Error, Expr, ExprArray, ExprLit, Field, FnArg, GenericArgument, GenericParam, Generics, Ident, ImplItem, ImplItemFn, Item, ItemImpl, Lit, LitStr, PatType, Path, PathArguments, Token, Type,
    WherePredicate, meta, parenthesized, parse::Parser, parse_quote, parse2, spanned::Spanned, token::Paren, visit_mut::VisitMut,
};

use crate::{
    composite::Subst,
    errors::{add_error, skip_value},
    paths::traits_path,
    sig,
};

/// The values the attribute's `matchers = [..]` and `capabilities = [..]` name, used in every
/// build: they are read only by the test build's code, and a production build must not find
/// their imports unused. Nothing is evaluated at run time.
pub(crate) fn attr_values(attr: &Ts) -> Ts {
    let mut vals: Vec<Expr> = vec![];
    // A malformed attribute is reported by the full parse of the keys; this pass only gathers
    // the values it can read.
    let _ = meta::parser(|m| {
        if m.input.peek(Token![=]) {
            let v: Expr = m.value()?.parse()?;
            if m.path.is_ident("matchers") || m.path.is_ident("capabilities") {
                match v {
                    Expr::Array(a) => vals.extend(a.elems),
                    v => vals.push(v),
                }
            }
        } else if m.input.peek(Paren) {
            let _c;
            parenthesized!(_c in m.input);
            let _: Ts = _c.parse()?;
        }
        Ok(())
    })
    .parse2(attr.clone());
    if vals.is_empty() {
        return Ts::new();
    }
    quote!(const _: () = ::core::mem::forget((#(&#vals,)*));)
}

/// The tokens of `ts` this macro made (at its call site, inside `__scripted!`), resolved at
/// `user`'s hygiene; the user's own tokens keep theirs, so a `#[track_caller]` location in a
/// method body is still the line it is on.
pub(crate) fn at_user(ts: Ts, user: Span) -> Ts {
    let here = Span::call_site().unwrap();
    let ours = |s: Span| {
        let s = s.unwrap();
        s.line() == here.line() && s.column() == here.column() && s.file() == here.file()
    };
    ts.into_iter()
        .map(|t| match t {
            TokenTree::Group(g) => {
                let mut n = Group::new(g.delimiter(), at_user(g.stream(), user));
                n.set_span(if ours(g.span()) { g.span().resolved_at(user) } else { g.span() });
                TokenTree::Group(n)
            }
            mut t => {
                if ours(t.span()) {
                    t.set_span(t.span().resolved_at(user));
                }
                t
            }
        })
        .collect()
}

/// The `crate = path` of an attribute, or the default path to `cleantest-contract`.
pub(crate) fn krate_of(attr: &Ts) -> syn::Result<Path> {
    let mut krate = None;
    // A malformed attribute is reported by the full parse of the keys; this pass reads only
    // `crate = path`.
    let _ = meta::parser(|m| {
        if m.path.is_ident("crate") {
            krate = Some(m.value()?.parse::<Path>()?);
        } else if m.input.peek(Token![=]) {
            let _: Expr = m.value()?.parse()?;
        } else if m.input.peek(Paren) {
            let _c;
            parenthesized!(_c in m.input);
            let _: Ts = _c.parse()?;
        }
        Ok(())
    })
    .parse2(attr.clone());
    match krate {
        Some(p) => Ok(p),
        None => Ok(traits_path()),
    }
}

/// The item with the `#[sut(..)]` attributes of its methods and fields removed: what is kept
/// when the attribute cannot expand.
pub(crate) fn without_sut_attrs(item: Ts) -> Ts {
    struct Strip;
    impl VisitMut for Strip {
        fn visit_impl_item_fn_mut(&mut self, f: &mut ImplItemFn) {
            f.attrs.retain(|a| !a.path().is_ident("sut"));
            // The attribute's error is reported beside this item; here only the marks go.
            let _ = sig::take_verb_mark(&mut f.attrs);
        }
        fn visit_field_mut(&mut self, f: &mut Field) {
            f.attrs.retain(|a| !a.path().is_ident("sut"));
        }
    }
    match parse2::<Item>(item.clone()) {
        Ok(mut i) => {
            VisitMut::visit_item_mut(&mut Strip, &mut i);
            quote!(#i)
        }
        Err(_) => item,
    }
}

/// What a verb returns, as its step's output sees it.
pub(crate) enum Ret {
    /// `()`: no output.
    Unit,
    /// Any other type: the output.
    Value,
    /// `Result<T, E>`: `T` (none when `ok_unit`), or the refusal `E`.
    Result { ok_unit: bool, err: Box<Type> },
}

/// Whether `t` is `()`.
pub(crate) fn is_unit(t: &Type) -> bool {
    matches!(t, Type::Tuple(t) if t.elems.is_empty())
}

/// One arm of `perform`: call the verb, and make its return value the step's outcome: its output
/// shown through the `Show` probe (a method whose output does not report is no verb, and its arm
/// is never reached), its refusal converted to the type's through `conv` when it is written as
/// another type (`Conv::<E, R>`, never reached unless `E` is `R`). `pre` binds the fresh copies
/// a `&mut` argument is lent.
pub(crate) fn step_arm(sa: &Ts, ret: &Ret, pat: &Ts, pre: &Ts, call: &Ts, conv: Option<&Ts>) -> Ts {
    let show = quote!((&&#sa::Show(&v)).show(__cleantest_out););
    match ret {
        Ret::Unit => quote!(#pat => { #pre #call; ::core::result::Result::Ok(()) }),
        Ret::Value => quote!(#pat => {
            #pre
            let v = #call;
            #show
            ::core::result::Result::Ok(())
        }),
        Ret::Result { ok_unit, .. } => {
            let ok = if *ok_unit { quote!() } else { show };
            let err = match conv {
                Some(c) => quote!((&&#c).conv()),
                None => quote!(e),
            };
            quote!(#pat => { #pre match #call { ::core::result::Result::Ok(v) => { let _ = &v; #ok ::core::result::Result::Ok(()) } ::core::result::Result::Err(e) => ::core::result::Result::Err(#err) } })
        }
    }
}

/// `word` with its first character upper-cased, by character, so a non-ASCII first letter is
/// kept whole (`émis` gives `Émis`).
pub(crate) fn capitalised(word: &str) -> String {
    let mut cs = word.chars();
    cs.next().map(|c| c.to_uppercase().chain(cs).collect()).unwrap_or_default()
}

/// A `snake_case` name in `CamelCase` (`read_all` gives `ReadAll`).
pub(crate) fn snake_to_camel(s: &str) -> String {
    s.split('_').filter(|p| !p.is_empty()).map(capitalised).collect()
}

/// `#[sut(..)]`'s keys, read.
pub(crate) struct Keys {
    /// `crate = path`, or the traits crate `#[sut]` was imported from.
    pub(crate) krate: Path,
    /// `step = Name`: the step enum's name.
    pub(crate) step: Option<Ident>,
    /// `capabilities = expr`.
    pub(crate) caps: Option<Expr>,
    /// `seed = field`: the field a generated scenario's seed is written to.
    pub(crate) seed: Option<Ident>,
    /// `matchers = [..]`: the matcher values the type's scenarios may name.
    pub(crate) matchers: Option<Expr>,
    /// `labels = ["ring.wrapped", ..]`: the coverage labels the type emits (`cover:`).
    pub(crate) labels: Option<Vec<LitStr>>,
    /// `world = field`: the field holding the world, for a type whose `Report` is hand-written.
    pub(crate) world_field: Option<Ident>,
}

/// Reads `#[sut(..)]`'s keys on a block (`composite` false) or a composite struct.
///
/// # Errors
///
/// Every unknown, later or misplaced key is reported, together.
pub(crate) fn keys(attr: Ts, composite: bool, owner: &str) -> syn::Result<Keys> {
    let mut krate: Option<Path> = None;
    let (mut step, mut caps, mut seed, mut matchers, mut labels_given, mut world_field) = (None, None, None, None, None, None);
    let valid = if composite {
        "crate, step, capabilities, matchers, labels"
    } else {
        "crate, step, capabilities, matchers, labels, seed, world = field, state (a typestate's block, first)"
    };
    // A refused key is gathered and its value read past, so every bad key is reported at once.
    let mut err: Option<Error> = None;
    let parser = meta::parser(|m| {
        let id = m.path.get_ident().map(ToString::to_string).unwrap_or_default();
        match id.as_str() {
            "crate" => krate = Some(m.value()?.parse()?),
            "step" => step = Some(m.value()?.parse()?),
            "capabilities" => caps = Some(m.value()?.parse()?),
            "matchers" => {
                // `matchers = [PriceTimeOrdered, OnTick]`: the matcher values themselves.
                let arr: ExprArray = m.value()?.parse()?;
                let elems = arr.elems.iter();
                matchers = Some(parse_quote!([#(&#elems),*]));
            }
            "labels" => labels_given = Some(labels(&m.value()?.parse()?)?),
            // Cleantest applies no normalisers: accepting the key would ignore it, so it is refused.
            "normalise" => {
                add_error(
                    &mut err,
                    m.error("`normalise` is not a key of `#[sut(..)]`: a value is compared as it is reported, so leave the part that varies out of its `Report`, or out of the check (`..`)"),
                );
                skip_value(&m)?;
            }
            // `seed = rng_seed`: the field, by its name.
            "seed" if !composite => {
                let v = m.value()?;
                if v.peek(LitStr) {
                    let l: LitStr = v.parse()?;
                    add_error(&mut err, Error::new(l.span(), format!("`seed` names the field bare: `seed = {}`", l.value())));
                    return Ok(());
                }
                seed = Some(v.parse()?);
            }
            // One SUT form: a SUT that reads time takes its world and reads
            // `w.clock()`; there is no clock-only form.
            "clock" => {
                add_error(
                    &mut err,
                    m.error("`#[sut(clock = …)]` is not a form of cleantest: a SUT that reads time takes its world, `W: World = Host`, and reads `w.clock()`"),
                );
                skip_value(&m)?;
            }
            // The world is found from the parameter bounded by `World`, and the
            // fields that hold it by `#[derive(Report)]`; a type whose `Report` is written by
            // hand names its world field, `world = w`, so a start built in another world is
            // still refused.
            "world" if !composite && m.input.peek(Token![=]) => world_field = Some(m.value()?.parse()?),
            "world" => {
                add_error(&mut err, m.error(
                    "`#[sut(world)]` is not needed: a SUT generic over its world (`impl<W: World> Desk<W>`) is found by that bound, and `#[derive(Report)]` finds the fields that hold it (a type whose `Report` is written by hand names its world field, `#[sut(world = w)]`)",
                ));
                skip_value(&m)?;
            }
            // A typestate's struct keys, written on a block: point the author home.
            "states" | "kinds" | "awaited" | "rename" | "any" if !composite => {
                add_error(
                    &mut err,
                    m.error(format!(
                        "`{id}` goes on the struct (`#[sut(states = [..], ..)]` on `struct {owner}`); each impl block of a typestate that holds a step says `#[sut(state)]`"
                    )),
                );
                skip_value(&m)?;
            }
            "state" | "part" if !composite => {
                add_error(&mut err, m.error("`state` comes first, `#[sut(state)]` (or `#[sut(state, part = n)]`): it marks a typestate's block"));
                skip_value(&m)?;
            }
            _ => {
                add_error(&mut err, m.error(format!("unknown key `{id}`; expected one of {valid}")));
                skip_value(&m)?;
            }
        }
        Ok(())
    });
    parser.parse2(attr)?;
    if let Some(e) = err {
        return Err(e);
    }
    let krate = match krate {
        Some(p) => p,
        None => traits_path(),
    };
    Ok(Keys {
        krate,
        step,
        caps,
        seed,
        matchers,
        labels: labels_given,
        world_field,
    })
}

/// Parses `labels = [..]`: string literals, none empty, spaced or written twice, since `cover:`
/// names each by its exact text.
fn labels(arr: &ExprArray) -> syn::Result<Vec<LitStr>> {
    let mut out: Vec<LitStr> = vec![];
    for e in &arr.elems {
        let Expr::Lit(ExprLit { lit: Lit::Str(l), .. }) = e else {
            return Err(Error::new(e.span(), "`labels` lists the label names as strings: `labels = [\"ring.wrapped\", \"refused.full\"]`"));
        };
        let v = l.value();
        if v.is_empty() || v.chars().any(char::is_whitespace) {
            return Err(Error::new(l.span(), "a label is a name with no spaces (`ring.wrapped`), as `cover:` writes it"));
        }
        if out.iter().any(|o| o.value() == v) {
            return Err(Error::new(l.span(), format!("the label `{v}` is listed twice")));
        }
        out.push(l.clone());
    }
    Ok(out)
}

/// Writes `const LABELS` from `labels = [..]`, when the key is written.
pub(crate) fn labels_const(labels: Option<&[LitStr]>) -> Option<Ts> {
    labels.map(|l| quote!(const LABELS: &'static [&'static str] = &[#(#l),*];))
}

/// The type's invariant table as `Scripted` lifts it: its own `Invariants` impl when it has one.
pub(crate) fn lifted_invariants(k: &Path, self_ty: &Ts) -> Ts {
    quote! {
        const LIFTED_INVARIANTS: &'static [#k::Invariant<Self>] = {
            // One table: the type's own `Invariants` impl when it has one, else none.
            // An inherent const with a bound wins over the trait's when the bound holds.
            struct Probe<T>(::core::marker::PhantomData<T>);
            trait Fallback<T: 'static> { const TABLE: &'static [#k::Invariant<T>] = &[]; }
            impl<T: 'static> Fallback<T> for Probe<T> {}
            #[allow(dead_code, reason = "a check or marker the compiler reads at build time; nothing calls it at run time")]
            impl<T: #k::Invariants> Probe<T> { const TABLE: &'static [#k::Invariant<T>] = T::INVARIANTS; }
            Probe::<#self_ty>::TABLE
        };
    }
}

/// The trait hooks a `#[sut]` block may hold as ordinary methods: `(name, whether the receiver
/// is `&mut self`, the argument count)`.
pub(crate) const HOOKS: &[(&str, bool, usize)] = &[("emitted", true, 2), ("skip", false, 2), ("describe", false, 2)];

/// The name of a block's check of its verbs' types: from the block's place in the source and
/// its self type, so it is the same at every expansion (no state kept between invocations).
pub(crate) fn needs_name(item: &ItemImpl) -> Ident {
    let at = item.impl_token.span.unwrap();
    let mut h = DefaultHasher::new();
    (at.file(), at.line(), at.column(), ToTokens::to_token_stream(&item.self_ty).to_string()).hash(&mut h);
    format_ident!("__cleantest_needs_{:016x}", h.finish())
}

/// A world SUT's own items: its scripted impls are for the test world only,
/// `X<SimWorld>`, and with `in_world` in the block the start is built in the scenario's world.
/// Returns the items written beside the impl, the `__worlds` function and `from_sut`.
pub(crate) fn world_sut(k: &Path, kk: &Keys, wp: &Ident, item: &ItemImpl, generics: &mut Generics, self_ty: &mut Box<Type>) -> syn::Result<(Ts, Ts, Ts)> {
    let mut world_items = Ts::new();
    let mut world_fn = Ts::new();
    let from_sut;
    let ctor = item.items.iter().find_map(|it| match it {
        ImplItem::Fn(f) if f.sig.ident == "in_world" => Some(f.sig.clone()),
        _ => None,
    });
    let sim: Type = parse_quote!(#k::SimWorld);
    let mut sys_ty = self_ty.clone();
    VisitMut::visit_type_mut(
        &mut Subst {
            from: wp.clone(),
            to: parse_quote!(#k::__private::Host),
        },
        &mut sys_ty,
    );
    let mut subst = Subst { from: wp.clone(), to: sim.clone() };
    VisitMut::visit_type_mut(&mut subst, self_ty);
    generics.params = generics.params.iter().filter(|p| !matches!(p, GenericParam::Type(t) if t.ident == *wp)).cloned().collect();
    if let Some(w) = &mut generics.where_clause {
        w.predicates = w
            .predicates
            .iter()
            .filter(|p| !matches!(p, WherePredicate::Type(pt) if matches!(&pt.bounded_ty, Type::Path(tp) if tp.path.is_ident(wp))))
            .cloned()
            .collect();
        VisitMut::visit_where_clause_mut(&mut subst, w);
    }
    // With other parameters, the production-world instance names the test-world one it
    // drives, so `Ring::<Price>::scenario(..)` names no world (the door a typestate's kinds
    // have). Without them, `X::scenario(..)` already infers the test world, and a second
    // door would make it ambiguous.
    if generics.type_params().next().is_some() {
        let (tig, _, twc) = generics.split_for_impl();
        let pred: WherePredicate = parse_quote!(#self_ty: #k::Scripted);
        let twc = match twc {
            Some(w) => {
                let mut w = w.clone();
                w.predicates.push(pred);
                quote!(#w)
            }
            None => quote!(where #pred),
        };
        world_items.extend(quote! {
            #[automatically_derived]
            impl #tig #k::__private::TestWorldOf for #sys_ty #twc { type Sim = #self_ty; }
        });
    }
    // Invariants written for `X<Host>` alone are checked by no scenario, whose SUT is
    // `X<SimWorld>`: refused at compile time. With other parameters the two types are
    // not concrete here: such a SUT lists its kinds as a typestate does, or its
    // invariants are written generic over `W`, which the check below cannot see.
    if generics.params.is_empty() {
        let tn = match &*sys_ty {
            Type::Path(tp) => tp.path.segments.last().map(|s| s.ident.to_string()).unwrap_or_default(),
            _ => String::new(),
        };
        let msg = format!(
            "`{tn}<Host>` has invariants and `{tn}<SimWorld>` has none, so no scenario checks them: write `invariants!(impl<W: World> {tn}<W>: ..)`, with each function generic over `W`, so a test's world checks them too"
        );
        let sp = wp.span();
        world_items.extend(quote_spanned! {sp=>
            const _: () = {
                struct __Probe<T>(::core::marker::PhantomData<T>);
                trait __None { const HAS: bool = false; }
                impl<T> __None for __Probe<T> {}
                #[allow(dead_code, reason = "a check or marker the compiler reads at build time; nothing calls it at run time")]
                impl<T: #k::Invariants> __Probe<T> { const HAS: bool = true; }
                ::core::assert!(!__Probe::<#sys_ty>::HAS || __Probe::<#self_ty>::HAS, #msg);
            };
        });
    }
    if let Some(ctor) = &ctor {
        let args: Vec<&PatType> = ctor.inputs.iter().filter_map(|a| if let FnArg::Typed(t) = a { Some(t) } else { None }).collect();
        if args.len() != ctor.inputs.len() || !(1..=2).contains(&args.len()) {
            return Err(Error::new(
                ctor.span(),
                "`in_world` takes the world, and the configuration if it has one: `fn in_world(w: W)` or `fn in_world(w: W, cfg: Cfg)`",
            ));
        }
        let cfg_ty = args.get(1).map(|a| (*a.ty).clone());
        let unit = cfg_ty.as_ref().is_none_or(is_unit);
        let (read_cfg, call) = if unit {
            let pass = if args.len() == 2 { quote!(w, ()) } else { quote!(w) };
            (quote!(<#k::__private::NoConfig as #k::__private::serde::Deserialize>::deserialize(d)?;), quote!(Self::in_world(#pass)))
        } else {
            let c = cfg_ty.expect("invariant: an `in_world` of two arguments has a config type");
            (quote!(let cfg = <#c as #k::__private::serde::Deserialize>::deserialize(d)?;), quote!(Self::in_world(w, cfg)))
        };
        from_sut = quote! {
            fn from_sut<'de, D: #k::__private::serde::Deserializer<'de>>(d: D) -> ::core::result::Result<Self, D::Error> {
                #read_cfg
                let ::core::option::Option::Some(w) = <#k::SimWorld as #k::__private::RunnerWorld>::building_now() else {
                    return ::core::result::Result::Err(<D::Error as #k::__private::serde::de::Error>::custom(#k::__private::NOT_BUILDING));
                };
                match #k::__private::IntoStart::into_start(#call) {
                    ::core::result::Result::Ok(s) => ::core::result::Result::Ok(s),
                    ::core::result::Result::Err(e) => {
                        <#k::SimWorld as #k::__private::RunnerWorld>::refuse_start(e);
                        ::core::result::Result::Err(<D::Error as #k::__private::serde::de::Error>::custom("`in_world` refused the start"))
                    }
                }
            }
        };
        world_fn.extend(quote!(
            fn __in_world() -> bool {
                true
            }
        ));
    } else {
        let tn = match &*sys_ty {
            Type::Path(tp) => tp.path.segments.last().map(|s| s.ident.to_string()).unwrap_or_default(),
            _ => String::new(),
        };
        let msg = format!(
            "`{tn}` is generic over its world and has no `in_world(w)` or `in_world(w, cfg)`, the constructor `sut:` builds a world SUT through: write one in its `#[sut]` block, or build the start in code and pass it with `.with_sut(start)`"
        );
        from_sut = quote! {
            fn from_sut<'de, D: #k::__private::serde::Deserializer<'de>>(_: D) -> ::core::result::Result<Self, D::Error> {
                ::core::result::Result::Err(<D::Error as #k::__private::serde::de::Error>::custom(#msg))
            }
        };
    }
    // Any SUT generic over its world reads time and files through it: the
    // runner gives it the scenario's world, and refuses a start built in another.
    world_fn.extend(quote!(
        fn __world_sut() -> bool {
            true
        }
    ));
    // The fields that hold the world: named by `world = field`, or found by
    // `#[derive(Report)]`; a type whose `Report` is written by hand and names none is a
    // compile error at its type, so a start from another world is never let through.
    let tie = match &kk.world_field {
        Some(f) => quote_spanned!(f.span()=> #k::__private::WorldTie::__tie(&self.#f)),
        None => quote_spanned!(self_ty.span()=> #k::__private::WorldTie::__tie(self)),
    };
    world_fn.extend(quote! {
        fn __worlds(&self) -> #k::__private::Vec<&dyn ::core::any::Any> {
            #[allow(unused_imports, reason = "autoref dispatch: which of these traits a step resolves to depends on the user's types")]
            use #k::__private::{ViaTie as _, NoTie as _};
            #tie
        }
    });
    Ok((world_items, world_fn, from_sut))
}

/// The name a self type gives its generated items: its last segment and every generic argument
/// the impl fixes, in camel case (`Ring<u64>` is `RingU64`, `Pair<Vec<u8>, 4>` is `PairVecU84`);
/// a parameter of the impl itself (`impl<T> Ring<T>`) adds nothing, so a generic block keeps
/// the type's name.
pub(crate) fn self_type_name(self_ty: &Type, own: &[Ident]) -> Option<Ident> {
    fn walk(t: &Type, own: &[Ident], out: &mut String) {
        match t {
            Type::Path(tp) => {
                if tp.qself.is_none() && tp.path.segments.len() == 1 && own.iter().any(|o| *o == tp.path.segments[0].ident) {
                    return;
                }
                if let Some(seg) = tp.path.segments.last() {
                    out.push_str(&snake_to_camel(&seg.ident.to_string()));
                    args(&seg.arguments, own, out);
                }
            }
            Type::Reference(r) => walk(&r.elem, own, out),
            Type::Array(a) => {
                walk(&a.elem, own, out);
                let len = &a.len;
                out.push_str(&quote!(#len).to_string().chars().filter(char::is_ascii_alphanumeric).collect::<String>());
            }
            Type::Slice(s) => walk(&s.elem, own, out),
            Type::Tuple(t) => t.elems.iter().for_each(|e| walk(e, own, out)),
            Type::Paren(p) => walk(&p.elem, own, out),
            Type::Group(g) => walk(&g.elem, own, out),
            _ => {}
        }
    }
    fn args(a: &PathArguments, own: &[Ident], out: &mut String) {
        if let PathArguments::AngleBracketed(ab) = a {
            for g in &ab.args {
                match g {
                    GenericArgument::Type(t) => walk(t, own, out),
                    GenericArgument::Const(e) => {
                        let s = quote!(#e).to_string();
                        if !own.iter().any(|o| *o == s) {
                            out.push_str(&s.chars().filter(char::is_ascii_alphanumeric).collect::<String>());
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let Type::Path(tp) = self_ty else { return None };
    let seg = tp.path.segments.last()?;
    let mut out = seg.ident.to_string();
    args(&seg.arguments, own, &mut out);
    Some(Ident::new(&out, seg.ident.span()))
}
