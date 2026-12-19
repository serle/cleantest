//! One method of a `#[sut(state)]` block: whether it is a verb, and the group its step joins.

use core::slice;

use proc_macro2::{Span, TokenStream as Ts};
use quote::{format_ident, quote, quote_spanned};
use syn::{Error, FnArg, GenericArgument, Ident, ImplItemFn, Pat, Path, PathArguments, ReturnType, Signature, Type, WherePredicate, ext::IdentExt, parse_quote, parse2, spanned::Spanned};

use crate::{
    sig,
    sut::parts::{HOOKS, is_unit},
    typestate::{
        Fallback, MAX_SUBS,
        block::parts::{Group, Kind, RetKind, cfgs, has_impl_trait, is_generic},
        mentions, respan,
    },
};

/// What every method of one `#[sut(state)]` block reads: the block's names, types and probes.
pub(super) struct MethodCx<'a> {
    pub(super) k: &'a Path,
    pub(super) ts: &'a Ts,
    pub(super) sa: &'a Ts,
    pub(super) tname: &'a Ident,
    pub(super) world: Option<&'a Ident>,
    pub(super) is_family: &'a dyn Fn(&Type) -> bool,
    pub(super) holds_family: &'a dyn Fn(&Type) -> bool,
    pub(super) fix: &'a dyn Fn(&Type) -> Type,
    pub(super) kind_params: &'a [Ident],
    pub(super) scope: &'a sig::Scope<'a>,
    pub(super) probe: &'a dyn Fn(&Type) -> Type,
    pub(super) flat_ty: &'a dyn Fn(&Type) -> String,
    pub(super) self_ty: &'a Type,
}

/// What the methods of one `#[sut(state)]` block add up to: the verb groups, the start, and the errors.
pub(super) struct MethodAcc {
    pub(super) groups: Vec<Group>,
    pub(super) first_async: Option<Span>,
    pub(super) ctor: Option<Signature>,
    pub(super) any_marked: bool,
    pub(super) fallbacks: Vec<Fallback>,
    pub(super) errs: Vec<Error>,
    pub(super) type_needs: Vec<Ts>,
}

impl Default for MethodAcc {
    fn default() -> Self {
        Self {
            groups: vec![Group::default()],
            first_async: None,
            ctor: None,
            any_marked: false,
            fallbacks: vec![],
            errs: vec![],
            type_needs: vec![],
        }
    }
}

/// Reads one method of the block into `acc`: the start (`in_world`), an unmarked method, or a verb in its group.
pub(super) fn method(cx: &MethodCx<'_>, acc: &mut MethodAcc, f: &mut ImplItemFn) -> syn::Result<()> {
    let MethodCx {
        k,
        ts,
        sa,
        tname,
        world,
        is_family,
        holds_family,
        fix,
        kind_params,
        scope,
        probe,
        flat_ty,
        self_ty,
    } = *cx;
    let MethodAcc {
        groups,
        first_async,
        ctor,
        any_marked,
        fallbacks,
        errs,
        type_needs,
    } = acc;
    // A method is a step only when marked `#[verb]`; every other method is
    // left as written, and the walk knows nothing of it.
    let (marked, step_cfg) = match sig::take_verb_mark(&mut f.attrs) {
        Ok(m) => (m.is_some(), m.unwrap_or_default()),
        Err(e) => {
            errs.push(e);
            return Ok(());
        }
    };
    if f.sig.ident == "in_world" {
        *ctor = Some(f.sig.clone());
    }
    if !marked {
        return Ok(());
    }
    *any_marked = true;
    let mut cfg = cfgs(&f.attrs);
    cfg.extend(step_cfg);
    let verb = IdentExt::unraw(&f.sig.ident).to_string();
    // A marked method that cannot be a step: an error at its name, saying why.
    let vspan = f.sig.ident.span();
    let mut not_verb = |why: String| {
        errs.push(Error::new(vspan, why));
        Ts::new()
    };
    let lead = format!("`#[verb]` `{verb}` cannot be a step of `{tname}`:");
    let tail = "; change the signature, or remove `#[verb]` and leave the method unscripted";
    let Some(FnArg::Receiver(r)) = f.sig.inputs.first() else {
        groups[0].infos.push(not_verb(format!(
            "`#[verb]` `{verb}` has no `self`: a function of `{tname}`, not a step (a scenario's start is `sut:`, or `.with_sut(..)`); remove `#[verb]`"
        )));
        return Ok(());
    };
    if HOOKS.iter().any(|(hook, ..)| *hook == verb) {
        groups[0].infos.push(not_verb(format!("{lead} `{verb}` is a hook of `Sut`, which a typestate does not have{tail}")));
        return Ok(());
    }
    if let Some((_, what)) = sig::STEP_WORDS.iter().find(|(w, _)| *w == verb) {
        groups[0].infos.push(not_verb(sig::step_word_refusal(&lead, &verb, what)));
        return Ok(());
    }
    let (by_value, by_mut) = match sig::receiver(r) {
        sig::Recv::Shared => (false, false),
        sig::Recv::Mut => (false, true),
        sig::Recv::Value => (true, false),
        sig::Recv::Typed(t) => {
            groups[0].infos.push(not_verb(format!(
                "{lead} its receiver is `{t}`, which a step cannot lend (a step calls a verb on `&self`, `&mut self` or `self`){tail}"
            )));
            return Ok(());
        }
    };
    if f.sig.unsafety.is_some() {
        groups[0]
            .infos
            .push(not_verb(format!("{lead} an `unsafe fn` needs its caller's proof, which a script cannot give{tail}")));
        return Ok(());
    }
    if is_generic(&f.sig.generics) {
        groups[0].infos.push(not_verb(format!("{lead} it is generic, and a step stores each argument by its type{tail}")));
        return Ok(());
    }
    let is_async = f.sig.asyncness.is_some();
    let fname = f.sig.ident.clone();
    let typed = sig::typed_args(&f.sig.inputs);
    let mut names = vec![];
    let mut shown_names: Vec<String> = vec![];
    let mut stored: Vec<Type> = vec![];
    let mut passed = vec![];
    let mut bad: Option<String> = None;
    for (i, pt) in typed.iter().enumerate() {
        let (id, shown_name) = match &*pt.pat {
            Pat::Ident(pi) => (pi.ident.clone(), IdentExt::unraw(&pi.ident).to_string()),
            Pat::Wild(_) if typed.len() == 1 => (format_ident!("__cleantest_a0"), "_".to_owned()),
            p if typed.len() == 1 => (format_ident!("__cleantest_a0"), sig::shown(p)),
            _ => {
                bad = Some(format!(
                    "{lead} its argument {} has no name, and a step of several arguments names each (`{{ a: 1, b: 2 }}`){tail}",
                    i + 1
                ));
                break;
            }
        };
        let ty = sig::subst_self(&pt.ty, self_ty);
        match sig::arg_kind(&shown_name, &ty, scope) {
            Ok(sig::ArgKind::Shared { inner, owned }) => {
                stored.push(owned);
                passed.push(quote!(::core::borrow::Borrow::<#inner>::borrow(&#id)));
            }
            Ok(sig::ArgKind::Mut { inner, owned }) => {
                // Read afresh for each call, so the verb may change it.
                stored.push(owned);
                passed.push(quote!(::core::borrow::BorrowMut::<#inner>::borrow_mut(&mut #id)));
            }
            Ok(sig::ArgKind::Value(t)) => {
                stored.push(t);
                passed.push(quote!(#id));
            }
            Err(why) => {
                bad = Some(format!("{lead} {why}{tail}"));
                break;
            }
        }
        names.push(id);
        shown_names.push(shown_name);
    }
    if let Some(why) = bad {
        groups[0].infos.push(not_verb(why));
        return Ok(());
    }
    let out_written = match &f.sig.output {
        ReturnType::Type(_, t) => Some((**t).clone()),
        ReturnType::Default => None,
    };
    if let Some(t) = &out_written {
        if matches!(t, Type::Never(_)) {
            groups[0].infos.push(not_verb(format!("{lead} it never returns, so a step has no outcome to show{tail}")));
            return Ok(());
        }
        if let Some(w) = &world
            && !is_family(t)
            && sig::full_result(t).is_none_or(|(ok, _)| !is_family(&ok))
            && mentions(t, slice::from_ref(w))
        {
            groups[0].infos.push(not_verb(format!(
                "{lead} its output names the world `{w}`, which is the SUT's door to the outside and never a step's value{tail}"
            )));
            return Ok(());
        }
    }
    // Where the value goes.
    let kind = if by_value {
        match &f.sig.output {
            ReturnType::Default => Kind::End(None),
            ReturnType::Type(_, rt) if is_unit(rt) => Kind::End(None),
            ReturnType::Type(_, rt) if has_impl_trait(rt) => {
                groups[0].infos.push(not_verb(format!("{lead} it returns an `impl Trait`, which no report can show{tail}")));
                return Ok(());
            }
            ReturnType::Type(_, rt) if is_family(rt) => Kind::To(fix(rt)),
            ReturnType::Type(_, rt) => match &**rt {
                Type::Path(p)
                    if let Some(last) = p.path.segments.last()
                        && last.ident == "Result"
                        && let PathArguments::AngleBracketed(a) = &last.arguments
                        && let (Some(GenericArgument::Type(ok)), Some(GenericArgument::Type(err))) = (a.args.first(), a.args.get(1)) =>
                {
                    let mut err = sig::subst_self(err, self_ty);
                    if let Type::Tuple(t) = &mut err
                        && t.elems.len() == 2
                        && is_family(&t.elems[0])
                    {
                        let back = fix(&t.elems[0]);
                        groups[0].declares.push(back.clone());
                        t.elems[0] = back;
                    }
                    if is_family(ok) {
                        Kind::TryTo(fix(ok), err)
                    } else if holds_family(ok) {
                        groups[0].infos.push(not_verb(format!(
                            "{lead} it returns `{}`, a state of `{tname}` inside another type, so the walk cannot tell where the value goes: return the state, or `Result<State, E>`{tail}",
                            flat_ty(rt)
                        )));
                        return Ok(());
                    } else {
                        Kind::TryEnd(ok.clone(), err)
                    }
                }
                Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Result") => {
                    groups[0]
                        .infos
                        .push(not_verb(format!("{lead} its `Result` is an alias, which hides the refusal type: write `Result<T, E>` in full{tail}")));
                    return Ok(());
                }
                t if holds_family(t) => {
                    groups[0].infos.push(not_verb(format!(
                        "{lead} it returns `{}`, a state of `{tname}` inside another type (an `Option`, a `Box`, a tuple), so the walk cannot tell where the value goes: return the state, or `Result<State, E>` with the refusal{tail}",
                        flat_ty(t)
                    )));
                    return Ok(());
                }
                t => Kind::End(Some(t.clone())),
            },
        }
    } else {
        let ret = match &f.sig.output {
            ReturnType::Default => RetKind::Unit,
            ReturnType::Type(_, t) if is_unit(t) => RetKind::Unit,
            ReturnType::Type(_, t) if has_impl_trait(t) => {
                groups[0].infos.push(not_verb(format!("{lead} it returns an `impl Trait`, which no report can show{tail}")));
                return Ok(());
            }
            ReturnType::Type(_, t) => match &**t {
                Type::Path(p)
                    if let Some(last) = p.path.segments.last()
                        && last.ident == "Result"
                        && let PathArguments::AngleBracketed(a) = &last.arguments
                        && let (Some(GenericArgument::Type(ok)), Some(GenericArgument::Type(err))) = (a.args.first(), a.args.get(1)) =>
                {
                    RetKind::Result((!is_unit(ok)).then(|| ok.clone()), sig::subst_self(err, self_ty))
                }
                Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Result") => {
                    groups[0]
                        .infos
                        .push(not_verb(format!("{lead} its `Result` is an alias, which hides the refusal type: write `Result<T, E>` in full{tail}")));
                    return Ok(());
                }
                t => RetKind::Value(t.clone()),
            },
        };
        Kind::InPlace { by_mut, ret }
    };
    if let Some(a) = &f.sig.asyncness
        && first_async.is_none()
    {
        *first_async = Some(a.span);
    }
    // What makes it a verb, asked of its types: where a type names none of the block's kind
    // parameters, by autoref here (`conds`); where it names one, as a bound of the group the
    // verb is written in (`needs`), so each listed kind decides.
    let mut conds: Vec<(Ts, String)> = vec![];
    let mut needs: Vec<(WherePredicate, String)> = vec![];
    let names_kind = |t: &Type| mentions(t, kind_params);
    for t in &stored {
        let sp = t.span();
        if names_kind(t) {
            needs.push((parse2(respan(quote!(#t: #k::__private::serde::de::DeserializeOwned), sp))?, String::new()));
        } else {
            type_needs.push(quote_spanned!(sp=> #sa::need_arg::<#t>();));
        }
    }
    let mut out_cond = |t: &Type, needs: &mut Vec<(WherePredicate, String)>| {
        let st = sig::subst_self(t, self_ty);
        let sp = t.span();
        if names_kind(&st) {
            let b = sig::report_bound(&st, k);
            needs.push((parse2(respan(quote!(#b), sp)).unwrap_or(b), String::new()));
        } else {
            let p = probe(t);
            type_needs.push(quote_spanned!(sp=> #sa::need_show::<#p>();));
        }
    };
    // A transition's refusal whose type names a kind parameter: one group where it hands the
    // value back (`GiveBack`, in the state the verb is called on), one where it reports.
    let mut back_split: Option<Type> = None;
    match &kind {
        Kind::InPlace { ret: RetKind::Value(t), .. } | Kind::End(Some(t)) => out_cond(t, &mut needs),
        Kind::InPlace { ret: RetKind::Result(ok, e), .. } => {
            if let Some(t) = ok {
                out_cond(t, &mut needs);
            }
            out_cond(e, &mut needs);
            if names_kind(e) {
                needs.push((parse_quote!(#e: 'static), format!("`{}: 'static` (its refusal)", flat_ty(e))));
            }
        }
        Kind::TryEnd(t, e) | Kind::TryTo(t, e) => {
            if let Kind::TryEnd(..) = &kind {
                out_cond(t, &mut needs);
            }
            if names_kind(e) {
                back_split = Some(e.clone());
            } else {
                conds.push((
                    quote!((&&&#ts::Back::<#e, __CleantestM>::NEW).back_here()),
                    format!(
                        "{lead} its refusal `{}` hands a value back (`GiveBack`), but not as `{}`, the state `{verb}` is called on: a refusal hands the value back in the state its transition was called on{tail}",
                        flat_ty(e),
                        flat_ty(self_ty)
                    ),
                ));
                conds.push((
                    quote!((&&&#ts::Back::<#e, __CleantestM>::NEW).refuses()),
                    format!("{lead} its refusal `{}` neither reports nor hands the value back (`GiveBack`){tail}", flat_ty(e)),
                ));
            }
        }
        _ => {}
    }
    let why = conds.iter().rev().fold(
        quote!(::core::option::Option::<&'static str>::None),
        |acc, (c, m)| quote!(if !#c { ::core::option::Option::Some(#m) } else { #acc }),
    );
    let read = match names.len() {
        0 => quote!(match __cleantest_arg {
            #ts::Arg::Null => ::core::result::Result::Ok(()),
            a => ::core::result::Result::Err(#ts::no_argument(#verb, &a)),
        }),
        1 => {
            let t = &stored[0];
            let n = &names[0];
            quote!((&&#sa::ReadAs::<#t>::NEW).read(__cleantest_arg).map(|#n| (#n,)))
        }
        _ => {
            let ns: Vec<&String> = shown_names.iter().collect();
            let ix: Vec<usize> = (0..names.len()).collect();
            quote!(#ts::fields(__cleantest_arg, &[#(#ns),*]).and_then(|mut v| {
                let mut v = v.drain(..);
                let _ = &mut v;
                ::core::result::Result::Ok((#({ let _ = #ix; (&&#sa::ReadAs::<#stored>::NEW).read(v.next().unwrap_or(#ts::Arg::Null))? },)*))
            }))
        }
    };
    let uses = quote! {
        #[allow(unused_imports, reason = "autoref dispatch: which of these traits a step resolves to depends on the user's types")]
        use #sa::{AskDe as _, NoDe as _, AskReport as _, NoReport as _, ViaDe as _, NoRead as _, ViaShow as _, NoShow as _, ViaOwn as _, NoOwn as _};
        #[allow(unused_imports, reason = "autoref dispatch: which of these traits a step resolves to depends on the user's types")]
        use #ts::{ViaGiveBack as _, ViaConsumed as _, NoRefusal as _, HandsBackHere as _, GiveBackElsewhere as _, NotElsewhere as _};
    };
    let bind = if names.is_empty() { quote!(()) } else { quote!((#(mut #names,)*)) };
    let take = quote! {
        #[allow(unused_variables, unused_parens, unused_mut, reason = "written for every verb; whether an argument is read depends on the verb's signature; a verb of one argument binds it inside parentheses; written for every verb; whether the binding is mutated depends on the verb's signature")]
        let #bind = match #read {
            ::core::result::Result::Ok(a) => a,
            ::core::result::Result::Err(e) => ::core::panic!("`{}`: {}", #verb, e),
        };
    };
    let check_arm = quote!(#(#cfg)* #verb => { #uses if (#why).is_some() { ::core::option::Option::None } else { ::core::option::Option::Some((#read).map(|_| ())) } });
    let aw = if is_async { quote!(.await) } else { quote!() };
    let call = |recv: Ts| quote!(Self::#fname(#recv #(, #passed)*) #aw);
    let refuse = |e: &Type| quote!((&&&#ts::Back::<#e, __CleantestM>::NEW).refuse(e));
    let mut declares: Vec<Type> = vec![];
    let (info_ok, info_err, info_out, body) = match &kind {
        Kind::InPlace { by_mut, ret } => {
            let c = call(if *by_mut { quote!(&mut __cleantest_this) } else { quote!(&__cleantest_this) });
            let r = match ret {
                RetKind::Unit => quote!({ #c; ::core::result::Result::Ok(()) }),
                RetKind::Value(_) => quote!({ let v = #c; (&&#sa::Show(&v)).show(__cleantest_out); ::core::result::Result::Ok(()) }),
                RetKind::Result(ok, _) => {
                    let shown = if ok.is_some() { quote!((&&#sa::Show(&v)).show(__cleantest_out);) } else { quote!() };
                    quote!(match #c {
                        ::core::result::Result::Ok(v) => { let _ = &v; #shown ::core::result::Result::Ok(()) }
                        ::core::result::Result::Err(e) => ::core::result::Result::Err((&&#sa::Own(::core::cell::Cell::new(::core::option::Option::Some(e)))).own()),
                    })
                }
            };
            let err = if matches!(ret, RetKind::Result(..)) {
                quote!(#ts::ErrShape::Stays)
            } else {
                quote!(#ts::ErrShape::Never)
            };
            (
                quote!(#ts::OkShape::Stays),
                err,
                quote!(::core::option::Option::None),
                quote! {
                    #[allow(unused_mut, reason = "written for every verb; whether the binding is mutated depends on the verb's signature")]
                    let mut __cleantest_this = self;
                    // The output is compared while it borrows the value.
                    let r: ::core::result::Result<(), #k::__private::Box<dyn #k::Report>> = #r;
                    match r {
                        ::core::result::Result::Ok(()) => #ts::Next::Moved(__CleantestM::from(__cleantest_this)),
                        ::core::result::Result::Err(e) => #ts::Next::Refused(__CleantestM::from(__cleantest_this), e),
                    }
                },
            )
        }
        Kind::To(n) => {
            declares.push(n.clone());
            let c = call(quote!(self));
            (
                quote!(#ts::OkShape::To(<__CleantestM as #ts::Declares<#n>>::INDEX)),
                quote!(#ts::ErrShape::Never),
                quote!(::core::option::Option::None),
                quote!(#ts::Next::Moved(__CleantestM::from(#c))),
            )
        }
        Kind::TryTo(n, e) => {
            declares.push(n.clone());
            let c = call(quote!(self));
            let rf = refuse(e);
            (
                quote!(#ts::OkShape::To(<__CleantestM as #ts::Declares<#n>>::INDEX)),
                quote!((&&&#ts::Back::<#e, __CleantestM>::NEW).err_to()),
                quote!(::core::option::Option::None),
                quote!(match #c {
                    ::core::result::Result::Ok(n) => #ts::Next::Moved(__CleantestM::from(n)),
                    ::core::result::Result::Err(e) => #rf,
                }),
            )
        }
        Kind::End(t) => {
            let c = call(quote!(self));
            match t {
                None => (
                    quote!(#ts::OkShape::Gone),
                    quote!(#ts::ErrShape::Never),
                    quote!(::core::option::Option::None),
                    quote!({ #c; #ts::Next::Ended }),
                ),
                Some(t) => {
                    let p = probe(t);
                    (
                        quote!(#ts::OkShape::Gone),
                        quote!(#ts::ErrShape::Never),
                        quote!(::core::option::Option::Some(::core::any::type_name::<#p>())),
                        quote!({ let v = #c; (&&#sa::Show(&v)).show(__cleantest_out); #ts::Next::Ended }),
                    )
                }
            }
        }
        Kind::TryEnd(t, e) => {
            let c = call(quote!(self));
            let rf = refuse(e);
            let p = probe(t);
            (
                quote!(#ts::OkShape::Gone),
                quote!((&&&#ts::Back::<#e, __CleantestM>::NEW).err_to()),
                quote!(::core::option::Option::Some(::core::any::type_name::<#p>())),
                quote!(match #c {
                    ::core::result::Result::Ok(v) => { (&&#sa::Show(&v)).show(__cleantest_out); #ts::Next::Ended }
                    ::core::result::Result::Err(e) => #rf,
                }),
            )
        }
    };
    let ps: Vec<&String> = shown_names.iter().collect();
    let info = quote!(#(#cfg)* v.push(#ts::VerbInfo {
        name: #verb,
        params: &[#(#ps),*],
        ok: #info_ok,
        err: #info_err,
        is_async: #is_async,
        why: #why,
        output: #info_out,
        fallback: false,
    }););
    let sync_arm = if is_async {
        let m = format!("verb `{verb}` is an `async fn`: this scenario is awaited, `.run().await`");
        quote!(#(#cfg)* #verb => ::core::panic!(#m),)
    } else {
        quote!(#(#cfg)* #verb => { #uses #take #body })
    };
    let async_arm = quote!(#(#cfg)* #verb => {
        #uses
        #take
        #k::__private::Box::pin(async move { #body })
    });
    // The method's own `where` clause is a condition of its group too.
    let preds: Vec<WherePredicate> = f.sig.generics.where_clause.iter().flat_map(|w| w.predicates.iter().cloned()).collect();
    // The sets of conditions the verb is written under: one, or two for a refusal that may
    // hand the value back or report.
    let sets: Vec<Vec<WherePredicate>> = match &back_split {
        None => vec![preds.clone()],
        Some(e) => {
            let st = &self_ty;
            let mut gb = preds.clone();
            gb.push(parse_quote!(#e: #k::GiveBack<Value = #st>));
            let mut rep = preds.clone();
            rep.push(sig::report_bound(e, k));
            rep.push(parse_quote!(#e: 'static));
            vec![gb, rep]
        }
    };
    let mut needs_text: Vec<String> = vec![];
    if let Some(w) = &f.sig.generics.where_clause {
        let ps: Vec<String> = w.predicates.iter().map(sig::shown).collect();
        needs_text.push(format!("`{}` (its `where` clause)", ps.join(", ")));
    }
    needs_text.extend(needs.iter().map(|(_, s)| s.clone()).filter(|s| !s.is_empty()));
    if let Some(e) = &back_split {
        needs_text.push(format!("`{}` to hand the value back as `{}` (`GiveBack`) or to report (its refusal)", flat_ty(e), flat_ty(self_ty)));
    }
    let mut placed: Vec<usize> = vec![];
    for set in sets {
        let set_len = set.len();
        let gi = if set.is_empty() {
            0
        } else {
            let key: String = set.iter().map(|p| quote!(#p).to_string()).collect::<Vec<_>>().join(",");
            match groups.iter().position(|g| g.key.as_deref() == Some(key.as_str())) {
                Some(i) => i,
                None if groups.len() < MAX_SUBS as usize => {
                    let mut g = Group { key: Some(key), ..Group::default() };
                    g.wc = Some(parse_quote!(where #(#set),*));
                    g.declares.push(self_ty.clone());
                    groups.push(g);
                    groups.len() - 1
                }
                // Past the last group, a verb's conditions join that group's: they are
                // decided together at each kind.
                None => {
                    let last = groups.len() - 1;
                    let g = &mut groups[last];
                    if let Some(wc) = &mut g.wc {
                        for p in set {
                            if !wc.predicates.iter().any(|q| quote!(#q).to_string() == quote!(#p).to_string()) {
                                wc.predicates.push(p);
                            }
                        }
                    }
                    let wc = &g.wc;
                    g.key = Some(quote!(#wc).to_string());
                    last
                }
            }
        };
        placed.push(gi);
        for (p, _) in &needs {
            if !groups[gi].code.iter().any(|q| quote!(#q).to_string() == quote!(#p).to_string()) {
                groups[gi].code.push(p.clone());
            }
        }
        groups[gi].own.insert(verb.clone(), set_len);
        let g = &mut groups[gi];
        g.any_async |= is_async;
        g.declares.extend(declares.iter().cloned());
        g.infos.push(info.clone());
        g.check_arms.push(check_arm.clone());
        g.sync_arms.push(sync_arm.clone());
        g.async_arms.push(async_arm.clone());
    }
    // Where the verb's group is not at a kind, what it needs is the reason a script naming
    // it there is told.
    if !needs_text.is_empty() {
        fallbacks.push((verb.clone(), cfg.clone(), needs_text, placed));
    }
    Ok(())
}
