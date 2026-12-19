//! One method of a `#[sut]` impl block: whether it is a verb, and what its step writes.

use core::slice;

use proc_macro2::TokenStream as Ts;
use quote::{format_ident, quote, quote_spanned};
use syn::{Attribute, Error, FnArg, Ident, ImplItemFn, Lifetime, Pat, Path, ReturnType, Type, WherePredicate, ext::IdentExt, spanned::Spanned};

use crate::{
    sig,
    sut::parts::{HOOKS, Ret, is_unit, snake_to_camel, step_arm},
    typestate::{
        self,
        block::parts::{cfgs, has_impl_trait, is_generic},
    },
};

/// What every method of one `#[sut]` block reads: the block's names and types.
pub(super) struct VerbCx<'a> {
    pub(super) k: &'a Path,
    pub(super) tname: &'a Ident,
    pub(super) sa: &'a Ts,
    pub(super) world: Option<&'a Ident>,
    pub(super) written_self: &'a Type,
    pub(super) scope: &'a sig::Scope<'a>,
    pub(super) own: &'a [Ident],
    pub(super) probe_ty: &'a dyn Fn(&Type) -> Type,
    pub(super) step: &'a Ident,
    pub(super) uses: &'a Ts,
}

/// What the methods of one `#[sut]` block add up to: the step enum's variants and arms, and the errors.
#[derive(Default)]
pub(super) struct VerbAcc {
    pub(super) errs: Vec<Error>,
    pub(super) hooks: Vec<(&'static str, Ts)>,
    pub(super) unmarked: Vec<String>,
    pub(super) needs: Vec<Ts>,
    pub(super) needs_const: Vec<Ts>,
    pub(super) extra_where: Vec<WherePredicate>,
    pub(super) refusal: Option<(Type, String)>,
    pub(super) de_arms: Vec<Ts>,
    pub(super) variants: Vec<Ts>,
    pub(super) verb_table: Vec<(String, Vec<String>, Vec<Attribute>)>,
    pub(super) any_async: bool,
    pub(super) arms: Vec<Ts>,
    pub(super) arms_async: Vec<Ts>,
    pub(super) arms_shared: Vec<Ts>,
    pub(super) shared_pats: Vec<Ts>,
}

/// Reads one method of the block into `acc`: a hook, an unmarked method, or a verb and its step.
pub(super) fn verb(cx: &VerbCx<'_>, acc: &mut VerbAcc, f: &mut ImplItemFn) {
    let VerbCx {
        k,
        tname,
        sa,
        world,
        written_self,
        scope,
        own,
        probe_ty,
        step,
        uses,
    } = *cx;
    let VerbAcc {
        errs,
        hooks,
        unmarked,
        needs,
        needs_const,
        extra_where,
        refusal,
        de_arms,
        variants,
        verb_table,
        any_async,
        arms,
        arms_async,
        arms_shared,
        shared_pats,
    } = acc;
    // A method is a step only when marked `#[verb]`; every other method is
    // left as written, and nothing is generated for it.
    let (marked, step_cfg) = match sig::take_verb_mark(&mut f.attrs) {
        Ok(m) => (m.is_some(), m.unwrap_or_default()),
        Err(e) => {
            errs.push(e);
            return;
        }
    };
    let mut cfg = cfgs(&f.attrs);
    cfg.extend(step_cfg);
    let fname = f.sig.ident.clone();
    let verb = IdentExt::unraw(&fname).to_string();
    // A hook of `Sut` written as a method of the block: forwarded, never a verb.
    if let Some(&(_, mutable, n)) = HOOKS.iter().find(|h| h.0 == verb)
        && let Some(FnArg::Receiver(r)) = f.sig.inputs.first()
        && r.mutability.is_some() == mutable
        && f.sig.inputs.len() == n
    {
        let (name, forward) = match verb.as_str() {
            "emitted" => ("emitted", quote!(#(#cfg)* fn emitted(&mut self, out: &mut #k::Emit<'_>) { Self::emitted(self, out) })),
            "skip" => ("skip", quote!(#(#cfg)* fn skip(&self, why: #k::Detail<'_>) -> bool { Self::skip(self, why) })),
            _ => ("describe", quote!(#(#cfg)* fn describe(&self, out: #k::Detail<'_>) { Self::describe(self, out) })),
        };
        hooks.push((name, forward));
        return;
    }
    if !marked {
        // Named in the unknown-step message, so a forgotten mark is told what to write.
        if matches!(f.sig.inputs.first(), Some(FnArg::Receiver(_))) {
            unmarked.push(verb);
        }
        return;
    }
    let lead = format!("`#[verb]` `{verb}` cannot be a step of `{tname}`:");
    let tail = "; change the signature, or remove `#[verb]` and leave the method unscripted";
    let vspan = f.sig.ident.span();
    let mut nv = |why: String| errs.push(Error::new(vspan, why));
    let Some(FnArg::Receiver(r)) = f.sig.inputs.first() else {
        nv(format!(
            "`#[verb]` `{verb}` has no `self`: a function of `{tname}`, not a step (a scenario's start is `sut:`, or `.with_sut(..)`); remove `#[verb]`"
        ));
        return;
    };
    if let Some((_, what)) = sig::STEP_WORDS.iter().find(|(w, _)| *w == verb) {
        nv(sig::step_word_refusal(&lead, &verb, what));
        return;
    }
    let by_ref = match sig::receiver(r) {
        sig::Recv::Shared => true,
        sig::Recv::Mut => false,
        sig::Recv::Value => {
            nv(format!(
                "{lead} it takes `self`, and an ordinary SUT's value lives through its scenario; a step that consumes the value or moves it to another type is a typestate's (`#[sut(states = ..)]`){tail}"
            ));
            return;
        }
        sig::Recv::Typed(t) => {
            nv(format!("{lead} its receiver is `{t}`, which a step cannot lend (a step calls a verb on `&self` or `&mut self`){tail}"));
            return;
        }
    };
    if f.sig.unsafety.is_some() {
        nv(format!("{lead} an `unsafe fn` needs its caller's proof, which a script cannot give{tail}"));
        return;
    }
    if is_generic(&f.sig.generics) {
        nv(format!("{lead} it is generic, and a step stores each argument by its type{tail}"));
        return;
    }
    let is_async = f.sig.asyncness.is_some();
    // `&mut self`: a verb. `async fn(&self)`: a verb that shares the SUT, so it can run
    // beside later steps (in flight). A plain `fn(&self)` is a verb too: its output is the
    // step's `out:`.
    let shared = by_ref && is_async;
    let vname = Ident::new(&snake_to_camel(&verb), fname.span());
    let typed = sig::typed_args(&f.sig.inputs);
    let mut names: Vec<Ident> = vec![];
    let mut shown_names: Vec<String> = vec![];
    let mut stored: Vec<Type> = vec![];
    let mut pre: Vec<Ts> = vec![];
    let mut passed = vec![];
    let mut bad: Option<String> = None;
    for (i, pt) in typed.iter().enumerate() {
        // One argument has no key (`- set: 3`), so any pattern binds it; several are a map
        // of their names.
        let (id, shown_name) = match &*pt.pat {
            Pat::Ident(pi) => (pi.ident.clone(), IdentExt::unraw(&pi.ident).to_string()),
            _ if typed.len() == 1 => (format_ident!("__cleantest_arg"), sig::shown(&*pt.pat)),
            _ => {
                bad = Some(format!(
                    "{lead} its argument {} has no name, and a step of several arguments names each (`{{ a: 1, b: 2 }}`){tail}",
                    i + 1
                ));
                break;
            }
        };
        let shown_name = if matches!(&*pt.pat, Pat::Wild(_)) { "_".to_owned() } else { shown_name };
        let ty = sig::subst_self(&pt.ty, written_self);
        let kind = match sig::arg_kind(&shown_name, &ty, scope) {
            Ok(a) => a,
            Err(why) => {
                bad = Some(format!("{lead} {why}{tail}"));
                break;
            }
        };
        let tmp = format_ident!("__cleantest_tmp{}", i);
        match kind {
            sig::ArgKind::Shared { inner, owned } => {
                passed.push(quote!(::core::borrow::Borrow::<#inner>::borrow(#id)));
                stored.push(owned);
            }
            sig::ArgKind::Mut { inner, owned } => {
                // The verb may change it: it is lent a fresh copy of the step's value.
                pre.push(
                    quote!(#[allow(unused_mut, reason = "written for every verb; whether the binding is mutated depends on the verb's signature")] let mut #tmp: #owned = (&&#sa::Dup(#id)).dup();),
                );
                passed.push(quote!(::core::borrow::BorrowMut::<#inner>::borrow_mut(&mut #tmp)));
                let sp = pt.ty.span();
                needs.push(quote_spanned!(sp=> #sa::need_lent::<#owned>();));
                stored.push(owned);
            }
            sig::ArgKind::Value(t) => {
                passed.push(quote!((&&#sa::Dup(#id)).dup()));
                let sp = pt.ty.span();
                needs.push(quote_spanned!(sp=> #sa::need_lent::<#t>();));
                stored.push(t);
            }
        }
        names.push(id);
        shown_names.push(shown_name);
    }
    if let Some(why) = bad {
        nv(why);
        return;
    }
    // The output.
    let out_ty: Option<Type> = match &f.sig.output {
        ReturnType::Type(_, t) if !is_unit(t) => Some((**t).clone()),
        _ => None,
    };
    let mut ret = Ret::Unit;
    if let Some(t) = &out_ty {
        if matches!(t, Type::Never(_)) {
            nv(format!("{lead} it never returns, so a step has no outcome to show{tail}"));
            return;
        }
        if has_impl_trait(t) {
            nv(format!("{lead} it returns an `impl Trait`, which no report can show{tail}"));
            return;
        }
        if let Some(w) = &world
            && typestate::mentions(t, slice::from_ref(w))
        {
            nv(format!(
                "{lead} its output names the world `{w}`, which is the SUT's door to the outside and never a step's value{tail}"
            ));
            return;
        }
        if sig::alias_result(t) {
            nv(format!("{lead} its `Result` is an alias, which hides the refusal type: write `Result<T, E>` in full{tail}"));
            return;
        }
        ret = match sig::full_result(t) {
            Some((ok, err)) => {
                let err = sig::subst_self(&err, written_self);
                if let Some(w) = &world
                    && typestate::mentions(&err, slice::from_ref(w))
                {
                    nv(format!(
                        "{lead} its refusal names the world `{w}`, which is the SUT's door to the outside and never a step's value{tail}"
                    ));
                    return;
                }
                if sig::has_borrow(&err) {
                    nv(format!(
                        "{lead} its refusal `{}` holds a borrow, and a refusal outlives its step (it is reported){tail}",
                        sig::shown(&err)
                    ));
                    return;
                }
                Ret::Result {
                    ok_unit: is_unit(&ok),
                    err: Box::new(err),
                }
            }
            None => Ret::Value,
        };
    }
    // The argument types read from a step (asked of the types: a type with no
    // `Deserialize` makes the method no verb, named at load).
    for (t, pt) in stored.iter().zip(&typed) {
        let sp = pt.ty.span();
        needs.push(quote_spanned!(sp=> #sa::need_arg::<#t>();));
    }
    // The output, shown when it reports: asked of the type where it is concrete; where it
    // names the impl's parameters, a bound of the scripted impl.
    let shown_out: Option<Type> = match (&ret, &out_ty) {
        (Ret::Value, Some(t)) => Some(t.clone()),
        (Ret::Result { ok_unit: false, .. }, Some(t)) => sig::full_result(t).map(|(ok, _)| ok),
        _ => None,
    };
    if let Some(t) = &shown_out {
        let with_self = sig::subst_self(t, written_self);
        if typestate::mentions(&with_self, own) {
            extra_where.push(sig::report_bound(&with_self, k));
        } else {
            let p = probe_ty(t);
            let sp = t.span();
            needs.push(quote_spanned!(sp=> #sa::need_show::<#p>();));
            if matches!(ret, Ret::Value) {
                let msg = format!(
                    "{lead} its output `{}` is a `Result` under another name, which hides the refusal type: write `Result<T, E>` in full{tail}",
                    sig::shown(t)
                );
                let q = sig::erase_lifetimes(&with_self, &Lifetime::new("'static", sp));
                needs_const.push(quote_spanned!(sp=> const _: () = { #[allow(unused_imports, reason = "autoref dispatch: which of these traits a step resolves to depends on the user's types")] use #sa::ProbeFallback as _; ::core::assert!(!#sa::ResultProbe::<#q>::YES, #msg) };));
            }
        }
    }
    // The refusal: the type's is the first verb's that returns `Result`; a verb that refuses
    // with another type is no verb (asked of the types; by the types as written where either
    // names the impl's parameters), and its arm is never reached.
    let mut conv: Option<Ts> = None;
    if let Ret::Result { err, .. } = &ret {
        match &*refusal {
            None => {
                if typestate::mentions(err, own) {
                    extra_where.push(sig::report_bound(err, k));
                }
                *refusal = Some(((**err).clone(), verb.clone()));
            }
            Some((prev, first)) => {
                if typestate::mentions(prev, own) || typestate::mentions(err, own) {
                    if sig::shown(prev) != sig::shown(&**err) {
                        nv(format!(
                            "{lead} it refuses with `{}`, and `{tname}`'s refusal is `{}` (the refusal of `{first}`, its first verb that returns `Result`): a SUT refuses with one type{tail}",
                            sig::shown(&**err),
                            sig::shown(prev)
                        ));
                        return;
                    }
                } else {
                    conv = Some(quote!(#sa::Conv::<#err, #prev>::new(e)));
                    let sp = err.span();
                    needs.push(quote_spanned!(sp=> #sa::need_same::<#err, #prev>();));
                }
            }
        }
    }
    let vdoc = format!("`- {verb}`: the step that calls `{verb}`.");
    let fdocs: Vec<String> = shown_names.iter().map(|n| format!("`{verb}`'s argument `{n}`.")).collect();
    let (variant, pat) = match names.len() {
        0 => {
            de_arms.push(quote!(#(#cfg)* #verb => { #uses #sa::unit(&arg).map(|()| Self::#vname) }));
            (quote!(#(#cfg)* #[doc = #vdoc] #vname), quote!(#step::#vname))
        }
        1 => {
            let t = &stored[0];
            let n = &names[0];
            de_arms.push(quote!(#(#cfg)* #verb => { #uses (&&#sa::ReadAs::<#t>::NEW).read(arg).map(Self::#vname) }));
            (quote!(#(#cfg)* #[doc = #vdoc] #vname(#t)), quote!(#step::#vname(#n)))
        }
        _ => {
            let ns: Vec<String> = names.iter().map(ToString::to_string).collect();
            let what = format!("struct variant {step}::{vname}");
            let ix: Vec<usize> = (0..names.len()).collect();
            de_arms.push(quote!(#(#cfg)* #verb => { #uses #sa::named(arg, &[#(#ns),*], #what).and_then(|mut v| {
                ::core::result::Result::Ok(Self::#vname { #( #names: (&&#sa::ReadAs::<#stored>::NEW).field(v[#ix].take(), #ns)? ),* })
            }) }));
            (quote!(#(#cfg)* #[doc = #vdoc] #vname { #(#[doc = #fdocs] #names: #stored),* }), quote!(#step::#vname { #(#names),* }))
        }
    };
    variants.push(variant);
    verb_table.push((verb.clone(), names.iter().map(ToString::to_string).collect(), cfg.clone()));
    *any_async |= is_async;
    let direct = quote!(Self::#fname(self, #(#passed),*));
    let pre = quote!(#(#pre)*);
    let mk = |call: &Ts| {
        let a = step_arm(sa, &ret, &pat, &pre, call, conv.as_ref());
        quote!(#(#cfg)* #a)
    };
    if shared {
        let wild = match names.len() {
            0 => quote!(#step::#vname),
            1 => quote!(#step::#vname(_)),
            _ => quote!(#step::#vname { .. }),
        };
        let arm = step_arm(sa, &ret, &pat, &pre, &quote!(#direct.await), conv.as_ref());
        shared_pats.push(quote!(#(#cfg)* #wild => true,));
        arms_shared.push(quote! {
            #(#cfg)*
            #wild => #k::__private::Box::pin(async move {
                #uses
                #[allow(unreachable_patterns, reason = "the catch-all arm is unreachable when the user's steps cover every case")]
                match step { #arm _ => ::core::unreachable!() }
            }),
        });
    }
    if is_async {
        // `perform` of an `Awaited` type: never called by the runner, which awaits
        // `perform_async`; a hand caller learns why.
        let m = format!("verb `{verb}` is an `async fn`: this scenario is awaited, `.run().await`");
        arms.push(quote!(#(#cfg)* #pat => ::core::panic!(#m),));
    } else {
        arms.push(mk(&direct));
    }
    // A sync verb of an `Awaited` type runs inside the step's poll.
    let async_call = if is_async { quote!(#direct.await) } else { quote!(#direct) };
    arms_async.push(mk(&async_call));
}
