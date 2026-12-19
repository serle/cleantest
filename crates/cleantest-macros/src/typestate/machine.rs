//! `#[sut(states ..)]` on the struct: the machine, its states and kinds, and the dispatch over them.

use proc_macro2::{Span, TokenStream as Ts};
use quote::{format_ident, quote, quote_spanned};
use syn::{Attribute, Error, GenericParam, Ident, ItemStruct, Type, TypeParam, WherePredicate, parse_quote, spanned::Spanned, visit_mut::VisitMut};

use crate::{
    inline::inline_file,
    paths::traits_path,
    report::{field_skipped, serde_name, serde_str},
    typestate::{KindSet, MAX_COMBINATIONS, MAX_PARTS, MAX_SUBS, SubstAll, flat, held_outside_phantom, machine_keys, marker_name, respan, shown_without_crate_paths, subst, world_param},
};

/// `#[sut(states = [..])]` (one state parameter, inferred) or `#[sut(states(S = [..], A =
/// [..]), kinds(K = [..]))]`: the struct unchanged, and its machine, with a variant per
/// combination of the state values; its scripted impls are written for each listed kind
/// of the other parameters (the world's is the test world), so every block, invariant and
/// start is found at a concrete type.
#[expect(clippy::too_many_lines, reason = "one expansion, read top to bottom")]
pub(crate) fn machine(attr: Ts, st: ItemStruct) -> syn::Result<Ts> {
    let keys = machine_keys(attr)?;
    let k = match &keys.krate {
        Some(p) => p.clone(),
        None => traits_path(),
    };
    let ts = quote!(#k::__private::typestate);
    let tname = &st.ident;
    let vis = &st.vis;
    for p in &st.generics.params {
        if !matches!(p, GenericParam::Type(_)) {
            return Err(Error::new(
                p.span(),
                "a typestate's parameters are types: its states, its world, and the parameters its `kinds(..)` list",
            ));
        }
    }
    let params: Vec<&TypeParam> = st.generics.type_params().collect();
    let world = world_param(&st.generics);
    if let (Some(f), None) = (&keys.world_field, &world) {
        return Err(Error::new(
            f.span(),
            "`world = field` names the field that holds a world typestate's world, and this struct is generic over no parameter bounded by `World`",
        ));
    }
    let states_span = keys.states_span.unwrap_or_else(Span::call_site);
    // Each state parameter, with its values.
    let arrays: Vec<(Ident, Vec<Type>)> = match keys.named {
        Some(named) => {
            for (i, v) in named.iter().enumerate() {
                if !params.iter().any(|p| p.ident == v.param) {
                    return Err(Error::new(v.param.span(), format!("`{}` is not a type parameter of `{tname}`", v.param)));
                }
                if world.as_ref() == Some(&v.param) {
                    return Err(Error::new(v.param.span(), "the world parameter is never part of the state: it is the same in every state"));
                }
                if named[..i].iter().any(|w| w.param == v.param) {
                    return Err(Error::new(v.param.span(), format!("`{}` is given its values twice", v.param)));
                }
            }
            if let Some(a) = named.iter().flat_map(|v| v.cfgs.iter().flatten()).next() {
                return Err(Error::new(
                    a.span(),
                    "a state takes no `#[cfg]`: the machine has a variant per state in every build, so a script reads the same states everywhere; gate a kind instead, `kinds(K = [.., #[cfg(..)] Device])`",
                ));
            }
            named.into_iter().map(|v| (v.param, v.tys)).collect()
        }
        None => {
            // Inferred: a parameter that appears in the fields only inside `PhantomData` is a
            // state parameter (a marker the value never holds); the world is not; a parameter
            // `kinds(..)` lists is not.
            let inferred: Vec<Ident> = params
                .iter()
                .map(|p| p.ident.clone())
                .filter(|i| world.as_ref() != Some(i) && !held_outside_phantom(&st.fields, i) && !keys.kinds.iter().any(|v| v.param == *i))
                .collect();
            match inferred.as_slice() {
                [one] => vec![(one.clone(), keys.short.clone())],
                [] => {
                    let names: Vec<String> = params.iter().map(|p| p.ident.to_string()).filter(|n| world.as_ref().is_none_or(|w| w != n)).collect();
                    return Err(Error::new(
                        st.generics.span(),
                        format!(
                            "no type parameter of `{tname}` appears only inside `PhantomData`, so none was inferred as its state (held in a field: {}): name it with its values, `states(S = [..])`",
                            if names.is_empty() { "it has no parameter besides its world".to_owned() } else { names.join(", ") }
                        ),
                    ));
                }
                many => {
                    return Err(Error::new(
                        states_span,
                        format!(
                            "`{tname}` has {} state parameters ({}, the parameters that appear only inside `PhantomData`): give each its values, `states({})`",
                            many.len(),
                            quote!(#(#many),*),
                            many.iter().map(|m| format!("{m} = [..]")).collect::<Vec<_>>().join(", ")
                        ),
                    ));
                }
            }
        }
    };
    if arrays.iter().any(|(_, v)| v.is_empty()) {
        return Err(Error::new(
            states_span,
            "a typestate lists each state parameter's values, the first its start: `#[sut(states = [Raw, Calibrated])]`",
        ));
    }
    for vs in arrays.iter().map(|(_, v)| v).chain(keys.kinds.iter().map(|v| &v.tys)) {
        for (i, t) in vs.iter().enumerate() {
            if vs[..i].iter().any(|u| flat(u) == flat(t)) {
                return Err(Error::new(t.span(), "this value is listed twice"));
            }
        }
    }
    let state_ids: Vec<Ident> = arrays.iter().map(|(i, _)| i.clone()).collect();
    // The other parameters: each listed in `kinds(..)`.
    for (i, v) in keys.kinds.iter().enumerate() {
        if !params.iter().any(|p| p.ident == v.param) {
            return Err(Error::new(v.param.span(), format!("`{}` is not a type parameter of `{tname}`", v.param)));
        }
        if world.as_ref() == Some(&v.param) {
            return Err(Error::new(v.param.span(), "the world needs no kinds: a scenario's is the test world"));
        }
        if state_ids.contains(&v.param) {
            return Err(Error::new(v.param.span(), format!("`{}` is a state parameter: its values are in `states(..)`", v.param)));
        }
        if keys.kinds[..i].iter().any(|w| w.param == v.param) {
            return Err(Error::new(v.param.span(), format!("`{}` is given its kinds twice", v.param)));
        }
        if v.tys.is_empty() {
            return Err(Error::new(v.param.span(), format!("`{}` lists no kind: a scenario scripts at least one", v.param)));
        }
    }
    for p in &params {
        if world.as_ref() != Some(&p.ident) && !state_ids.contains(&p.ident) && !keys.kinds.iter().any(|v| v.param == p.ident) {
            let id = &p.ident;
            return Err(Error::new(
                p.ident.span(),
                format!(
                    "`{id}` is neither a state parameter nor the world: list the values a scenario scripts, `kinds({id} = [..])`, so the machine finds each one's blocks, invariants and start at a concrete type"
                ),
            ));
        }
    }
    let count: usize = arrays.iter().map(|(_, v)| v.len()).product();
    if count > MAX_COMBINATIONS {
        return Err(Error::new(
            states_span,
            format!(
                "{count} combinations ({}): a typestate's machine has a variant per combination of its values, and at most {MAX_COMBINATIONS}",
                arrays.iter().map(|(_, v)| v.len().to_string()).collect::<Vec<_>>().join(" × ")
            ),
        ));
    }
    let default_of = |id: &Ident| params.iter().find(|p| p.ident == *id).and_then(|p| p.default.clone());
    let key = |t: &Type| quote!(#t).to_string();
    // A value's part of a state's name: its markers concatenated (`Scaled<Celsius>` is
    // `ScaledCelsius`), or its `rename(..)`.
    let part = |t: &Type| -> String {
        if let Some(r) = keys.renames.iter().find(|r| key(&r.ty) == key(t)) {
            return r.name.to_string();
        }
        let mut n = String::new();
        marker_name(t, &mut n);
        n
    };
    for r in &keys.renames {
        if !arrays.iter().any(|(_, vs)| vs.iter().any(|v| key(v) == key(&r.ty))) {
            return Err(Error::new(r.ty.span(), "`rename` names a value no state parameter lists"));
        }
    }
    // Every combination, the first parameter's values outermost; the start is the first value
    // of each.
    let mut combos: Vec<Vec<usize>> = vec![vec![]];
    for (_, vs) in &arrays {
        combos = combos.into_iter().flat_map(|c| (0..vs.len()).map(move |i| [c.clone(), vec![i]].concat())).collect();
    }
    let mut full: Vec<Type> = vec![];
    let mut vnames: Vec<Ident> = vec![];
    let mut spans: Vec<Span> = vec![];
    for c in &combos {
        let mut args: Vec<Type> = vec![];
        for p in &params {
            match state_ids.iter().position(|s| *s == p.ident) {
                Some(si) => args.push(arrays[si].1[c[si]].clone()),
                None => {
                    let id = &p.ident;
                    args.push(parse_quote!(#id));
                }
            }
        }
        // Named after its values, a value at its parameter's default left out (`(Mapped,
        // Reader)` is `MappedReader`, `(Reserved, Owner)` is `Reserved`).
        let mut name = String::new();
        let mut all = String::new();
        for (si, (id, vs)) in arrays.iter().enumerate() {
            let v = &vs[c[si]];
            let p = part(v);
            all.push_str(&p);
            if default_of(id).is_none_or(|d| key(&d) != key(v)) {
                name.push_str(&p);
            }
        }
        if name.is_empty() {
            name = all;
        }
        // The span of the combination's last value that is not its first: where a rename goes.
        let last = arrays.iter().enumerate().rev().find(|(si, _)| c[*si] != 0).map_or(0, |(si, _)| si);
        let span = arrays[last].1[c[last]].span();
        if name.is_empty() {
            return Err(Error::new(span, "this state's values give it no name: name a value with `rename(Value = Name)`"));
        }
        let name = Ident::new(&name, span);
        if name == "Gone" {
            return Err(Error::new(
                span,
                "`Gone` is how the machine reports a value a verb took: name this value otherwise, `rename(Value = Name)`",
            ));
        }
        if let Some(j) = vnames.iter().position(|v| *v == name) {
            let a = &full[j];
            let b: Type = parse_quote!(#tname<#(#args),*>);
            return Err(Error::new(
                span,
                format!(
                    "two states are named `{name}`: `{}` and `{}` (a state is named after its values, concatenated): name a value with `rename(Value = Name)`",
                    flat(a),
                    flat(&b)
                ),
            ));
        }
        full.push(parse_quote!(#tname<#(#args),*>));
        vnames.push(name);
        spans.push(span);
    }
    // A field that reports as `state` would hide the state in the report: checked by the name
    // the report gives it (serde's rename included), not its Rust name.
    let rename_all = serde_str(&st.attrs, "rename_all");
    for f in &st.fields {
        let Some(id) = &f.ident else { continue };
        if field_skipped(f).unwrap_or(false) {
            continue;
        }
        if serde_name(&f.attrs, &id.to_string(), rename_all.as_deref(), false) == "state" {
            return Err(Error::new(
                f.span(),
                "a typestate reports its state as `state:` beside its fields, and this field reports as `state` too: rename it (or change its `#[serde(rename)]`), or leave it out of the report with `#[report(skip)]`",
            ));
        }
    }
    // The machine's generics: the struct's, without the state parameters.
    let mut mg = st.generics.clone();
    mg.params = mg.params.into_iter().filter(|p| !matches!(p, GenericParam::Type(t) if state_ids.contains(&t.ident))).collect();
    if let Some(w) = &mut mg.where_clause {
        w.predicates = w
            .predicates
            .iter()
            .filter(|p| !matches!(p, WherePredicate::Type(pt) if matches!(&pt.bounded_ty, Type::Path(tp) if tp.path.get_ident().is_some_and(|i| state_ids.contains(i)))))
            .cloned()
            .collect();
    }
    let machine = keys.any.clone().unwrap_or_else(|| format_ident!("Any{}", tname));
    let fixed: Vec<Ident> = mg.type_params().map(|t| t.ident.clone()).collect();
    let mty: Type = parse_quote!(#machine<#(#fixed),*>);
    let (mig, _, mwc) = mg.split_for_impl();
    let vstr: Vec<String> = vnames.iter().map(ToString::to_string).collect();
    let doc = format!("[`{tname}`] in any of its states: the type a scenario of its steps drives.");
    let doc_more = format!(
        "Its states, the start first: {}. Written by `#[sut(states = …)]` in every build; its scripted impls are test-only code (`#[inline]`, or the test world's).",
        vstr.join(", ")
    );
    let idx: Vec<usize> = (0..full.len()).collect();
    // What each block checks at its verbs, with no machine in sight: each state parameter's
    // values and each listed parameter's kinds (`Holds<POS>`, the others left generic); the
    // world anything; and whether the machine is awaited.
    let (sgi, sgt, sgw) = st.generics.split_for_impl();
    let mut holds: Vec<Ts> = vec![];
    for (pos, p) in params.iter().enumerate() {
        let listed: Option<&Vec<Type>> = state_ids
            .iter()
            .position(|s| *s == p.ident)
            .map(|si| &arrays[si].1)
            .or_else(|| keys.kinds.iter().find(|v| v.param == p.ident).map(|v| &v.tys));
        let gates: Option<&Vec<Vec<Attribute>>> = keys.kinds.iter().find(|v| v.param == p.ident).map(|v| &v.cfgs);
        match listed {
            None => holds.push(quote!(#[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")] impl #sgi #ts::Holds<#pos> for #tname #sgt #sgw {})),
            Some(vals) => {
                let mut g = st.generics.clone();
                g.params = g.params.into_iter().filter(|q| !matches!(q, GenericParam::Type(t) if t.ident == p.ident)).collect();
                if let Some(w) = &mut g.where_clause {
                    w.predicates = w
                        .predicates
                        .iter()
                        .filter(|q| !matches!(q, WherePredicate::Type(pt) if matches!(&pt.bounded_ty, Type::Path(tp) if tp.path.is_ident(&p.ident))))
                        .cloned()
                        .collect();
                }
                let (gi, _, gw) = g.split_for_impl();
                for (vi, v) in vals.iter().enumerate() {
                    let gate = gates.and_then(|g| g.get(vi)).cloned().unwrap_or_default();
                    let args = params.iter().map(|q| {
                        if q.ident == p.ident {
                            quote!(#v)
                        } else {
                            let id = &q.ident;
                            quote!(#id)
                        }
                    });
                    holds.push(quote!(#(#gate)* #[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")] impl #gi #ts::Holds<#pos> for #tname<#(#args),*> #gw {}));
                }
            }
        }
    }
    let awaited_impl = if keys.awaited {
        quote!(#[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")] impl #sgi #k::AwaitedMachine for #tname #sgt #sgw {})
    } else {
        quote!()
    };
    // Each listed kind: the parameters it fixes (none for a struct with no other parameter).
    // Each with the `#[cfg]`s of its kinds: what is written for it exists where they hold.
    let mut kind_sets: Vec<KindSet> = vec![(vec![], vec![])];
    for v in &keys.kinds {
        kind_sets = kind_sets
            .into_iter()
            .flat_map(|(i, g)| {
                v.tys
                    .iter()
                    .zip(&v.cfgs)
                    .map(move |(t, c)| ([i.clone(), vec![(v.param.clone(), t.clone())]].concat(), [g.clone(), c.clone()].concat()))
            })
            .collect();
    }

    // ---- always: the enum, `From`, `Declares`; `Report` for each kind.
    let reports = kind_sets.iter().map(|(kset, gate)| {
        let it = subst(&mty, kset);
        let mut g = mg.clone();
        g.params = g
            .params
            .into_iter()
            .filter(|p| !matches!(p, GenericParam::Type(t) if kset.iter().any(|(i, _)| *i == t.ident)))
            .collect();
        if let Some(w) = &mut g.where_clause {
            VisitMut::visit_where_clause_mut(&mut SubstAll(kset.clone()), w);
        }
        let (gi, _, gw) = g.split_for_impl();
        quote! {
            #(#gate)*
            #[automatically_derived]
            #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
            impl #gi #k::Report for #it #gw {
                fn report(&self, out: #k::Sink<'_>) {
                    match self {
                        #( Self::#vnames(v) => #ts::report_flat(out, #vstr, v), )*
                        Self::__Gone(g) => #ts::report_gone(out, g),
                    }
                }
            }
        }
    });
    let base = inline_file(quote! {
        #(#reports)*
        #(#holds)*
        #awaited_impl
        #(
            #[automatically_derived]
            #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
            impl #mig ::core::convert::From<#full> for #mty #mwc {
                fn from(v: #full) -> Self { Self::#vnames(v) }
            }
            #[automatically_derived]
            #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
            impl #mig #ts::Declares<#full> for #mty #mwc {
                const INDEX: usize = #idx;
            }
        )*
    });

    // ---- scripted: the machine's traits, for each kind; for a world typestate, in the
    // test world only.
    let simw: Type = parse_quote!(#k::SimWorld);
    let sysw: Type = parse_quote!(#k::__private::Host);
    let npos = u32::try_from(params.len()).expect("invariant: a typestate has at most MAX_COMBINATIONS combinations, so few parameters");
    let masks: Vec<u32> = (0u32..(1 << npos)).collect();
    let parts: Vec<u32> = (0..MAX_PARTS).collect();
    let mode = if keys.awaited { quote!(#k::Awaited) } else { quote!(#k::Blocking) };
    let use_sel = quote!(#[allow(unused_imports, reason = "autoref dispatch: which of these traits a step resolves to depends on the user's types")] use #ts::{ViaBlock as _, NoBlock as _};);
    let mut scripted_all = Ts::new();
    for (kset, gate) in &kind_sets {
        let mut map = kset.clone();
        if let Some(w) = &world {
            map.push((w.clone(), simw.clone()));
        }
        let smty = subst(&mty, &map);
        let sfull: Vec<Type> = full.iter().map(|t| subst(t, &map)).collect();
        // Every block of every pattern, part and verb group, found through autoref at this
        // concrete state: one a block covers adds its verbs (a block it cannot use for this
        // machine is a compile error at the combination's value); one no block covers adds none.
        let fns_of: Vec<Ts> = sfull
            .iter()
            .zip(&spans)
            .map(|(t, sp)| {
                let picks = masks
                    .iter()
                    .flat_map(|m| parts.iter().flat_map(move |p| (0..MAX_SUBS).map(move |s| (*m, *p, s))))
                    .map(|(m, p, s)| respan(quote!((&&#ts::Pick::<#t, Self, #m, #p, #s>::NEW).sel().fns()), *sp));
                quote!({ #use_sel #k::__private::Vec::from([#(#picks),*]) })
            })
            .collect();
        let fns_fns: Vec<Ident> = (0..sfull.len()).map(|i| format_ident!("__fns_{}", i)).collect();
        let fns_items = fns_fns
            .iter()
            .zip(&fns_of)
            .zip(&sfull)
            .map(|((f, body), t)| quote!(#[doc(hidden)] #[allow(clippy::too_many_lines, reason = "one generated table, as long as the user's block")] fn #f() -> #k::__private::Vec<#ts::Fns<#t, #smty>> { #body }));
        let table_arms = idx.iter().zip(&fns_fns).map(|(i, f)| quote!(#i => Self::#f().iter().flat_map(|x| (x.verbs)()).collect(),));
        let check_arms = idx.iter().zip(&fns_fns).map(|(i, f)| quote!(#i => Self::#f().iter().find_map(|x| (x.check)(verb, arg)),));
        let sync_arms = vnames
            .iter()
            .zip(&fns_fns)
            .map(|(v, f)| quote!(Self::#v(v) => #ts::lift(#ts::run_sync(v, verb, step.arg.clone(), out, &Self::#f()), Self::#v),));
        let async_arms = vnames
            .iter()
            .zip(&fns_fns)
            .map(|(v, f)| quote!(Self::#v(v) => #ts::lift(#ts::run_async(v, verb, step.arg.clone(), out, Self::#f()).await, Self::#v),));
        let inv_names = sfull
            .iter()
            .map(|t| quote!(for (n, _) in (&&#ts::InvOf::<#t>::NEW).table() { if !all.iter().any(|a| a == n) { all.push((*n).into()); } }));
        let inv_arms = vnames
            .iter()
            .zip(&sfull)
            .map(|(v, t)| quote!(Self::#v(v) => ::core::option::Option::Some((&&#ts::InvOf::<#t>::NEW).table().iter().find(|i| i.0 == path).is_none_or(|(_, f)| f(v, why))),));
        // A world typestate is built through `in_world` on its first state's block; its worlds
        // are the fields `#[derive(Report)]` ties.
        // The fields that hold the world: named by `world = field`, or found by
        // `#[derive(Report)]`; a hand `Report` that names none is a compile error at the struct.
        let tie_of = match &keys.world_field {
            Some(f) => quote_spanned!(f.span()=> #k::__private::WorldTie::__tie(&v.#f)),
            None => quote_spanned!(tname.span()=> #k::__private::WorldTie::__tie(v)),
        };
        let world_fns = if world.is_some() {
            quote! {
                fn __in_world() -> bool { true }
                fn __world_sut() -> bool { true }
                fn __worlds(&self) -> #k::__private::Vec<&dyn ::core::any::Any> {
                    match self {
                        #( Self::#vnames(v) => #tie_of, )*
                        Self::__Gone(_) => #k::__private::Vec::new(),
                    }
                }
            }
        } else {
            quote!()
        };
        // Per state and kind: invariants written for the production world
        // alone are checked by no scenario.
        let inv_check = match &world {
            Some(w) => {
                let checks = full.iter().zip(&spans).map(|(t, sp)| {
                    let mut ms = kset.clone();
                    ms.push((w.clone(), sysw.clone()));
                    let sys = subst(t, &ms);
                    let simt = subst(t, &map);
                    let msg = format!(
                        "`{}` has invariants and `{}` has none, so no scenario checks them: write `invariants!(impl<{w}: World> …)`, with each function generic over `{w}`",
                        shown_without_crate_paths(&sys),
                        shown_without_crate_paths(&simt)
                    );
                    quote_spanned! {*sp=>
                        const _: () = {
                            struct __Probe<T>(::core::marker::PhantomData<T>);
                            trait __None { const HAS: bool = false; }
                            impl<T> __None for __Probe<T> {}
                            #[allow(dead_code, reason = "a check or marker the compiler reads at build time; nothing calls it at run time")]
                            impl<T: #k::Invariants> __Probe<T> { const HAS: bool = true; }
                            ::core::assert!(!__Probe::<#sys>::HAS || __Probe::<#simt>::HAS, #msg);
                        };
                    }
                });
                quote!(#(#checks)*)
            }
            None => quote!(),
        };
        let first = &sfull[0];
        let first_v = &vnames[0];
        let mname = flat(&smty).replace("<>", "");
        let scripted = inline_file(quote! {
            #[automatically_derived]
            #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
            impl #smty {
                #(#fns_items)*
            }
            #[automatically_derived]
            #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
            impl #ts::Machine for #smty {
                const NAMES: &'static [&'static str] = &[#(#vstr),*];
                const AWAITED: bool = <<Self as #k::Scripted>::Mode as #k::Mode>::__AWAITED;
                fn type_names() -> #k::__private::Vec<&'static str> {
                    #k::__private::Vec::from([#(::core::any::type_name::<#sfull>()),*])
                }
                fn state(&self) -> ::core::option::Option<usize> {
                    match self { #( Self::#vnames(_) => ::core::option::Option::Some(#idx), )* Self::__Gone(_) => ::core::option::Option::None }
                }
                fn gone(&self) -> ::core::option::Option<(&str, bool)> {
                    match self { Self::__Gone(g) => ::core::option::Option::Some((g.by.as_str(), g.refused)), _ => ::core::option::Option::None }
                }
                fn gone_by(g: #ts::Gone) -> Self { Self::__Gone(g) }
                fn table(i: usize) -> #k::__private::Vec<#ts::VerbInfo> {
                    match i { #(#table_arms)* _ => #k::__private::Vec::new() }
                }
                fn check_in(i: usize, verb: &str, arg: &#ts::Arg) -> ::core::option::Option<::core::result::Result<(), #ts::ArgError>> {
                    match i { #(#check_arms)* _ => ::core::option::Option::None }
                }
            }
            #[automatically_derived]
            #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
            impl #k::Scripted for #smty {
                type Step = #ts::VerbStep<Self>;
                type Refusal = #ts::Refused;
                type Mode = #mode;
                fn from_sut<'de, D: #k::__private::serde::Deserializer<'de>>(d: D) -> ::core::result::Result<Self, D::Error> {
                    #[allow(unused_imports, reason = "autoref dispatch: which of these traits a step resolves to depends on the user's types")]
                    use #ts::{ViaStart as _, NoStart as _};
                    (&&#ts::Start::<#first>::NEW).start(d, #mname).map(Self::#first_v)
                }
                fn perform(&mut self, step: &Self::Step, out: &mut #k::Emit<'_>) -> ::core::result::Result<(), #ts::Refused> {
                    let verb = step.verb.as_str();
                    let cur = ::core::mem::replace(self, Self::__Gone(#ts::Gone { by: verb.into(), refused: false }));
                    let next = match cur {
                        #(#sync_arms)*
                        Self::__Gone(g) => #ts::Next::NotHere(Self::__Gone(g)),
                    };
                    #ts::settle(self, next, verb)
                }
                fn perform_async<'a, 'b: 'a>(&'a mut self, step: &'a Self::Step, out: &'a mut #k::Emit<'b>) -> #k::StepFuture<'a, #ts::Refused> {
                    #k::__private::Box::pin(async move {
                        let verb = step.verb.as_str();
                        let cur = ::core::mem::replace(self, Self::__Gone(#ts::Gone { by: verb.into(), refused: false }));
                        let next = match cur {
                            #(#async_arms)*
                            Self::__Gone(g) => #ts::Next::NotHere(Self::__Gone(g)),
                        };
                        #ts::settle(self, next, verb)
                    })
                }
                const __TYPESTATE: bool = true;
                fn __walk(&self, steps: &[#ts::WalkStep<'_, Self::Step>]) -> ::core::result::Result<(), #ts::WalkError> {
                    #ts::walk(self, steps)
                }
                fn __here(&self, step: &Self::Step) -> ::core::result::Result<(), #ts::WalkError> {
                    #ts::here(self, step)
                }
                fn __drawable(&self, cursor: &mut #ts::WalkCursor<'_, Self::Step>) -> ::core::option::Option<#k::__private::Vec<#k::__private::String>> {
                    ::core::option::Option::Some(#ts::drawable(self, cursor))
                }
                fn verb_names() -> #k::__private::Vec<#k::__private::String> {
                    #ts::verb_names::<Self>()
                }
                fn verb_params(verb: &str) -> ::core::option::Option<&'static [&'static str]> {
                    #ts::verb_params::<Self>(verb)
                }
                fn __not_a_verb(verb: &str) -> ::core::option::Option<#k::__private::String> {
                    #ts::not_a_verb::<Self>(verb)
                }
                fn part_invariants() -> #k::__private::Vec<#k::__private::String> {
                    #[allow(unused_imports, reason = "autoref dispatch: which of these traits a step resolves to depends on the user's types")]
                    use #ts::{ViaInv as _, NoInv as _};
                    let mut all: #k::__private::Vec<#k::__private::String> = #k::__private::Vec::new();
                    #(#inv_names)*
                    all
                }
                fn check_part_invariant(&self, path: &str, why: #k::Detail<'_>) -> ::core::option::Option<bool> {
                    #[allow(unused_imports, reason = "autoref dispatch: which of these traits a step resolves to depends on the user's types")]
                    use #ts::{ViaInv as _, NoInv as _};
                    match self {
                        #(#inv_arms)*
                        Self::__Gone(_) => ::core::option::Option::Some(true),
                    }
                }
                #world_fns
            }
            #inv_check
        });
        // At a listed kind, the production-world instance names the test-world one it drives:
        // `AnyPipe::<Anon>::scenario(..)` needs no placeholder for the world.
        let scripted = match &world {
            Some(w) if !keys.kinds.is_empty() => {
                let mut ms = kset.clone();
                ms.push((w.clone(), sysw.clone()));
                let prod = subst(&mty, &ms);
                quote! {
                    #scripted
                    #[automatically_derived]
                    #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
                    impl #k::__private::TestWorldOf for #prod { type Sim = #smty; }
                }
            }
            _ => scripted,
        };
        let scripted = if world.is_some() { quote!(#k::__sim! { #scripted }) } else { scripted };
        scripted_all.extend(if gate.is_empty() { scripted } else { quote!(#(#gate)* const _: () = { #scripted };) });
    }
    Ok(quote! {
        #st

        #[doc = #doc]
        #[doc = ""]
        #[doc = #doc_more]
        #vis enum #machine #mg {
            #( #[doc = concat!("In state `", #vstr, "`.")] #vnames(#full), )*
            #[doc(hidden)]
            __Gone(#ts::Gone),
        }

        #base

        #scripted_all
    })
}
