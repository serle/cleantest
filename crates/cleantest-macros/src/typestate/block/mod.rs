//! `#[sut(state)]` on an impl block: a state's verbs, each checked and written into its group.

pub(crate) mod method;
pub(crate) mod parts;

use proc_macro2::{Span, TokenStream as Ts};
use quote::{quote, quote_spanned};
use syn::{
    Error, GenericArgument, Ident, ImplItem, ItemImpl, Lifetime, PathArguments, PathSegment, Type,
    spanned::Spanned,
    visit::{self, Visit},
};

use self::method::{MethodAcc, MethodCx, method};
use crate::{
    paths::traits_path,
    sig,
    typestate::{
        MAX_SUBS,
        block::parts::{block_keys, group_impls, world_start},
        last_ident, mentions, respan, world_param,
    },
};

/// `#[sut(state)]` on one of the struct's impl blocks: its verbs, for every declared state its
/// self type covers. A method is a verb when its arguments read from a step and its output
/// reports (decided by trait resolution at the method's types); any other method is left as it
/// is, and a script that names it is refused at load, saying why.
#[expect(clippy::too_many_lines, reason = "one expansion, read top to bottom")]
pub(crate) fn state_block(attr: Ts, mut item: ItemImpl) -> syn::Result<Ts> {
    let (krate, part) = block_keys(attr)?;
    let k = match krate {
        Some(p) => p,
        None => traits_path(),
    };
    let ts = quote!(#k::__private::typestate);
    let sa = quote!(#k::__private::step_args);
    if item.trait_.is_some() {
        return Err(Error::new(item.span(), "#[sut(state)] goes on the type's own impl block"));
    }
    let self_ty = (*item.self_ty).clone();
    let Type::Path(stp) = &self_ty else {
        return Err(Error::new(self_ty.span(), "#[sut(state)] needs a named type: `impl Probe<Raw>`"));
    };
    let seg = stp.path.segments.last().expect("invariant: a type path has at least one segment");
    let tname = seg.ident.clone();
    let own: Vec<Ident> = item.generics.type_params().map(|t| t.ident.clone()).collect();
    // The pattern: a bit per argument the block leaves generic.
    let mut mask: u32 = 0;
    if let PathArguments::AngleBracketed(a) = &seg.arguments {
        let mut p = 0u32;
        for g in &a.args {
            if let GenericArgument::Type(t) = g {
                if let Type::Path(tp) = t
                    && tp.path.get_ident().is_some_and(|i| own.contains(i))
                {
                    mask |= 1 << p;
                }
                p += 1;
            }
        }
    }
    let world = world_param(&item.generics);
    let is_family = |t: &Type| last_ident(t).is_some_and(|i| i == tname || i == "Self");
    let holds_family = |t: &Type| {
        struct Find<'a>(&'a Ident, bool);
        impl<'ast> Visit<'ast> for Find<'_> {
            fn visit_path_segment(&mut self, s: &'ast PathSegment) {
                if s.ident == *self.0 || s.ident == "Self" {
                    self.1 = true;
                }
                visit::visit_path_segment(self, s);
            }
        }
        let mut f = Find(&tname, false);
        Visit::visit_type(&mut f, t);
        f.1
    };
    let fix = |t: &Type| if last_ident(t).is_some_and(|i| i == "Self") { self_ty.clone() } else { t.clone() };
    // The block's parameters a verb's types may need something of: decided at each kind the
    // struct lists, as a bound of a group of the block's verbs (`SUB` 1..), never at the block's
    // own bounds. The world is not one: a verb never takes or shows it.
    let kind_params: Vec<Ident> = own.iter().filter(|i| world.as_ref() != Some(*i)).cloned().collect();
    let impl_lifetimes: Vec<Lifetime> = item.generics.lifetimes().map(|l| l.lifetime.clone()).collect();
    let scope = sig::Scope {
        k: &k,
        own: &[],
        world: world.as_ref(),
        impl_lifetimes: &impl_lifetimes,
    };
    let anon = Lifetime::new("'_", Span::call_site());
    let probe = |t: &Type| sig::erase_lifetimes(&sig::subst_self(t, &self_ty), &anon);
    // Group 0: the verbs whose types need nothing of the kind, and every method that is no
    // verb by its signature. Groups 1..: one per set of conditions on the kind.
    let flat_ty = |t: &Type| sig::shown(t);
    let cx = MethodCx {
        k: &k,
        ts: &ts,
        sa: &sa,
        tname: &tname,
        world: world.as_ref(),
        is_family: &is_family,
        holds_family: &holds_family,
        fix: &fix,
        kind_params: &kind_params,
        scope: &scope,
        probe: &probe,
        flat_ty: &flat_ty,
        self_ty: &self_ty,
    };
    let mut acc = MethodAcc::default();
    acc.groups[0].declares.push(self_ty.clone());
    for it in &mut item.items {
        if let ImplItem::Fn(f) = it {
            method(&cx, &mut acc, f)?;
        }
    }
    let MethodAcc {
        mut groups,
        first_async,
        ctor,
        any_marked,
        fallbacks,
        errs,
        type_needs,
    } = acc;
    // A verb past the block's last group shares that group's conditions: its reason names them
    // all, so a kind that refuses it is told what it lacks.
    for (verb, cfg, mut needs_text, placed) in fallbacks {
        let own_n: usize = placed.iter().map(|&g| groups[g].own.get(&verb).copied().unwrap_or(0)).sum();
        let shared: Vec<String> = placed.iter().filter_map(|&g| groups[g].wc.as_ref()).flat_map(|w| w.predicates.iter().map(sig::shown)).collect();
        if shared.len() > own_n {
            needs_text.push(format!(
                "and, written with other verbs past the block's {MAX_SUBS} groups of conditions, `{}`: split the block to decide them apart",
                shared.join(", ")
            ));
        }
        let why = format!("`{verb}` is not a verb at this kind: it needs {}, which this kind does not meet", needs_text.join(", "));
        groups[0].infos.push(quote!(#(#cfg)* v.push(#ts::VerbInfo { name: #verb, params: &[], ok: #ts::OkShape::Stays, err: #ts::ErrShape::Never, is_async: false, why: ::core::option::Option::Some(#why), output: ::core::option::Option::None, fallback: true });));
    }
    // At the verbs, with no machine in sight: each state a verb moves the value to, and the
    // block's own self type, is a combination of the declared values (each argument that names
    // none of the block's own parameters is one its position lists); an `async fn` needs an
    // awaited machine.
    let (bgi, _, bgw) = item.generics.split_for_impl();
    let mut checks: Vec<Ts> = vec![];
    let mut seen: Vec<String> = vec![];
    for t in groups.iter().flat_map(|g| g.declares.iter()) {
        let s = quote!(#t).to_string();
        if seen.contains(&s) {
            continue;
        }
        seen.push(s);
        let Type::Path(tp) = t else { continue };
        let Some(seg) = tp.path.segments.last() else { continue };
        let PathArguments::AngleBracketed(a) = &seg.arguments else { continue };
        for (pos, arg) in a.args.iter().filter_map(|g| if let GenericArgument::Type(t) = g { Some(t) } else { None }).enumerate() {
            if mentions(arg, &own) {
                continue;
            }
            checks.push(quote_spanned!(arg.span()=> __cleantest_holds::<#t, #pos>();));
        }
    }
    if let Some(sp) = first_async {
        checks.push(respan(quote!(__cleantest_awaited::<#self_ty>();), sp));
    }
    checks.extend(type_needs);
    if let Some(e) = errs.into_iter().reduce(|mut a, b| {
        a.combine(b);
        a
    }) {
        return Err(e);
    }
    let checks = if checks.is_empty() {
        quote!()
    } else {
        quote! {
            const _: () = {
                #[allow(dead_code, reason = "a check or marker the compiler reads at build time; nothing calls it at run time")]
                const fn __cleantest_holds<__CleantestT: ?::core::marker::Sized + #ts::Holds<__CLEANTEST_POS>, const __CLEANTEST_POS: usize>() {}
                #[allow(dead_code, reason = "a check or marker the compiler reads at build time; nothing calls it at run time")]
                const fn __cleantest_awaited<__CleantestT: ?::core::marker::Sized + #k::AwaitedMachine>() {}
                #[allow(dead_code, clippy::extra_unused_type_parameters, reason = "a check or marker the compiler reads at build time; nothing calls it at run time; the type parameters only select the impl being checked")]
                fn __cleantest_check #bgi () #bgw { #(#checks)* }
            };
        }
    };
    let out = group_impls(&groups, &item.generics, &self_ty, &k, mask, part);

    // A block that marks no verb and holds no `in_world` adds nothing to the machine, so it
    // takes no attribute, and a `part` number counts only the blocks that do.
    if !any_marked && ctor.is_none() {
        return Err(Error::new(
            self_ty.span(),
            format!(
                "this `#[sut(state)]` block marks no method `#[verb]` and holds no `in_world`, so it adds nothing to `{tname}`'s machine: remove `#[sut(state)]` (a block with no step takes no attribute)"
            ),
        ));
    }
    // A world typestate's start: `in_world` in this block builds the first state in the scenario's
    // world, in the test world only.
    let world_start = match (&world, &ctor) {
        (Some(wp), Some(sig)) => world_start(&k, &item.generics, &self_ty, wp, sig)?,
        _ => Ts::new(),
    };
    Ok(quote! {
        #item

        #checks

        #out

        #world_start
    })
}
