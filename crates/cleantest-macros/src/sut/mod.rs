//! `#[sut]` on an impl block: the step enum, its dispatch and the scripted impls.

pub(crate) mod parts;
pub(crate) mod verb;

use proc_macro2::{Span, TokenStream as Ts};
use quote::{format_ident, quote, quote_spanned};
use syn::{Error, GenericParam, Ident, ImplItem, ItemImpl, Lifetime, Type, parse_quote, spanned::Spanned, visit_mut::VisitMut};

use self::verb::{VerbAcc, VerbCx, verb};
use crate::{
    composite::Subst,
    inline::{inline_all, inline_file},
    sig,
    sut::parts::{keys, labels_const, lifted_invariants, needs_name, self_type_name, world_sut},
    typestate,
};

pub(super) fn sut_impl(attr: Ts, mut item: ItemImpl) -> syn::Result<Ts> {
    let owner = match &*item.self_ty {
        Type::Path(tp) => tp.path.segments.last().map(|s| format!("{}<..>", s.ident)).unwrap_or_default(),
        _ => String::new(),
    };
    let kk = keys(attr, false, &owner)?;
    let k = &kk.krate;
    let consts = [
        kk.caps.as_ref().map(|e| quote!(const CAPABILITIES: &'static [#k::Capability] = &#e;)),
        kk.seed.as_ref().map(|e| {
            let name = e.to_string();
            quote!(const SEED: ::core::option::Option<&'static str> = ::core::option::Option::Some(#name);)
        }),
        kk.matchers.as_ref().map(|e| quote!(const MATCHERS: &'static [&'static dyn #k::Matcher] = &#e;)),
        labels_const(kk.labels.as_deref()),
    ];
    let consts = consts.iter().flatten();
    if item.trait_.is_some() {
        return Err(Error::new(item.span(), "#[sut] goes on the type's own impl block, not a trait impl"));
    }
    // Other parameters stay generic; the step enum is not generic, so a verb's arguments name
    // no parameter.
    let mut generics = item.generics.clone();
    // A type with lifetimes (`View<'a>`) is scripted as `View<'static>`: a SUT lives through its
    // scenario, so `Sut: 'static`.
    let impl_lifetimes: Vec<Lifetime> = generics.lifetimes().map(|l| l.lifetime.clone()).collect();
    let mut self_ty = item.self_ty.clone();
    if !impl_lifetimes.is_empty() {
        generics.params = generics.params.iter().filter(|p| !matches!(p, GenericParam::Lifetime(_))).cloned().collect();
        sig::static_lifetimes(&mut generics, &impl_lifetimes);
        sig::static_lifetimes(&mut *self_ty, &impl_lifetimes);
    }
    // The self type as written (lifetimes `'static`), for `Self` in a method's types.
    let written_self: Type = (*self_ty).clone();
    let mut world_items = Ts::new();
    let mut world_fn = Ts::new();
    let mut sim_gate = false;
    // A world SUT is found by its parameter bounded by `World`: its scripted
    // impls are for the test world only, `X<SimWorld>` (so `X::scenario(..)` infers the world),
    // written inside `__sim!`, which keeps them out of a production build. With `in_world` in
    // the block, `sut:` is its configuration and the start is built in the scenario's world;
    // the worlds it holds are the fields `#[derive(Report)]` ties.
    let world = typestate::world_param(&generics);
    let mut from_sut = Ts::new();
    if let (Some(f), None) = (&kk.world_field, &world) {
        return Err(Error::new(
            f.span(),
            "`world = field` names the field that holds a world SUT's world, and this impl is generic over no parameter bounded by `World`",
        ));
    }
    if let Some(wp) = &world {
        (world_items, world_fn, from_sut) = world_sut(k, &kk, wp, &item, &mut generics, &mut self_ty)?;
        sim_gate = true;
    }
    // `sut:` builds the start through the type's own `Deserialize` when it has one: asked of the
    // concrete type, so a type without one compiles and `sut:` is refused naming `.with_sut`;
    // a generic impl cannot ask, and builds through `Deserialize`, which it then needs.
    if world.is_none() {
        let concrete = generics.params.iter().all(|p| matches!(p, GenericParam::Lifetime(_)));
        let name = quote!(#self_ty).to_string().replace(' ', "");
        from_sut = if concrete {
            quote! {
                fn from_sut<'de, D: #k::__private::serde::Deserializer<'de>>(d: D) -> ::core::result::Result<Self, D::Error> {
                    #[allow(unused_imports, reason = "autoref dispatch: which of these traits a step resolves to depends on the user's types")]
                    use #k::__private::typestate::{ViaStart as _, NoStart as _};
                    (&&#k::__private::typestate::Start::<Self>::NEW).start(d, #name)
                }
            }
        } else {
            generics.make_where_clause().predicates.push(parse_quote!(#self_ty: #k::__private::serde::de::DeserializeOwned));
            quote! {
                fn from_sut<'de, D: #k::__private::serde::Deserializer<'de>>(d: D) -> ::core::result::Result<Self, D::Error> {
                    <Self as #k::__private::serde::Deserialize>::deserialize(d)
                }
            }
        };
    }
    let Type::Path(tp) = &*self_ty else {
        return Err(Error::new(self_ty.span(), "#[sut] needs a named type"));
    };
    // The whole self type names what the block writes, its fixed generic arguments included
    // (`Ring<u64>` writes `RingU64Step`), so two instances of one generic type are two names.
    let own_params: Vec<Ident> = item
        .generics
        .params
        .iter()
        .filter_map(|p| match p {
            GenericParam::Type(t) => Some(t.ident.clone()),
            GenericParam::Const(c) => Some(c.ident.clone()),
            GenericParam::Lifetime(_) => None,
        })
        .collect();
    let stem = self_type_name(&item.self_ty, &own_params).ok_or_else(|| Error::new(item.self_ty.span(), "#[sut] needs a named type"))?;
    let tname = tp.path.segments.last().expect("invariant: a type path has at least one segment").ident.clone();
    let step = kk.step.clone().unwrap_or_else(|| format_ident!("{}Step", stem));
    // An ordinary SUT's verbs are in one `#[sut]` block: a hidden associated constant of this
    // name, so a second block of the same type (in any module) is E0592 on it, which states the
    // rule, while two types of one name, or two instances of one generic type, each with its own
    // step enum, are not refused.
    let one_block = format_ident!("{}_has_one_sut_block__put_every_verb_in_it", stem, span = item.self_ty.span());
    // The impl's own type parameters: a step names none of them (its enum is not generic), and
    // what a verb's output or refusal needs of them is asked of the instance a test names, as a
    // bound of the scripted impl (a method is a verb by its types; the types an
    // impl leaves generic are decided where they are concrete).
    let own: Vec<Ident> = generics.type_params().map(|t| t.ident.clone()).collect();
    // `Self` in a method's types, as code outside the impl names it: the self type as written,
    // its world (if any) the probe world, since the step's reading code is in every build and
    // the production face names no world implementation.
    let probe_self: Type = match &world {
        Some(wp) => {
            let mut t = written_self.clone();
            VisitMut::visit_type_mut(
                &mut Subst {
                    from: wp.clone(),
                    to: parse_quote!(#k::__private::ProbeWorld),
                },
                &mut t,
            );
            t
        }
        None => written_self.clone(),
    };
    let anon = Lifetime::new("'_", Span::call_site());
    // A type a probe asks: `Self` named, lifetimes inferred.
    let probe_ty = |t: &Type| sig::erase_lifetimes(&sig::subst_self(t, &probe_self), &anon);
    let scope = sig::Scope {
        k,
        own: &own,
        world: world.as_ref(),
        impl_lifetimes: &impl_lifetimes,
    };

    let sa = quote!(#k::__private::step_args);
    let uses = quote! {
        #[allow(unused_imports, reason = "autoref dispatch: which of these traits a step resolves to depends on the user's types")]
        use #sa::{AskDe as _, NoDe as _, AskReport as _, NoReport as _, AskClone as _, NoClone as _, AskResult as _, NoResult as _, ViaDe as _, NoRead as _, ViaShow as _, NoShow as _, ViaDup as _, NoDup as _, AskSame as _, NoSameAs as _, ViaSame as _, NoSame as _};
    };
    let cx = VerbCx {
        k,
        tname: &tname,
        sa: &sa,
        world: world.as_ref(),
        written_self: &written_self,
        scope: &scope,
        own: &own,
        probe_ty: &probe_ty,
        step: &step,
        uses: &uses,
    };
    let mut acc = VerbAcc::default();
    for it in &mut item.items {
        if let ImplItem::Fn(f) = it {
            verb(&cx, &mut acc, f);
        }
    }
    let VerbAcc {
        errs,
        hooks,
        unmarked,
        needs,
        needs_const,
        mut extra_where,
        refusal,
        de_arms,
        variants,
        verb_table,
        any_async,
        mut arms,
        mut arms_async,
        arms_shared,
        shared_pats,
    } = acc;
    // An impl with no verb is a case type: a scenario builds it from `sut:` and checks
    // `expect:`, and its step enum is empty (a `steps:` key is a load error).
    if variants.is_empty() {
        arms.push(quote!(_ => match *step {},));
        arms_async.push(quote!(_ => match *step {},));
    }
    // The refusal type, spanned where it is written: a refusal that does not report is the
    // one requirement a verb puts on its type (`Sut::Refusal: Report`), named at its `Result`.
    let refusal = refusal.map_or_else(|| quote!(::core::convert::Infallible), |(t, _)| quote_spanned!(t.span()=> #t));
    // A SUT lives through its scenario (`Sut: 'static`), so each parameter the impl leaves
    // generic is `'static` in the scripted impl.
    for t in &own {
        extra_where.push(parse_quote!(#t: 'static));
    }
    if !extra_where.is_empty() {
        generics.make_where_clause().predicates.extend(extra_where);
    }
    let doc = format!("The steps of [`{tname}`], one per verb: written by `#[sut]`.");
    let lifted = lifted_invariants(k, &quote!(#self_ty));
    let (ig, _, wc) = generics.split_for_impl();
    // The verbs and their parameter names: a step of several arguments may be a list in
    // parameter order, and an unknown step is named with the verbs there are.
    let vp_arms = verb_table.iter().map(|(v, ps, cfg)| quote!(#(#cfg)* #v => ::core::option::Option::Some(&[#(#ps),*]),));
    let vn_push = verb_table.iter().map(|(v, _, cfg)| quote!(#(#cfg)* v.push(#v);));
    let tn = tname.to_string();
    let not_a_verb = (!unmarked.is_empty()).then(|| {
        quote! {
            fn __not_a_verb(verb: &str) -> ::core::option::Option<#k::__private::String> {
                match verb {
                    #(#unmarked)|* => {
                        let steps = <#step>::__verbs();
                        ::core::option::Option::Some(if steps.is_empty() {
                            #k::__private::format!("`{verb}` is a method of `{}` but not a step: `{}`'s `#[sut]` block marks no method `#[verb]`; mark `{verb}` `#[verb]` to script it", #tn, #tn)
                        } else {
                            #k::__private::format!("`{verb}` is a method of `{}` but not a step: mark it `#[verb]` to script it ({}'s steps: {})", #tn, #tn, steps.join(", "))
                        })
                    }
                    _ => ::core::option::Option::None,
                }
            }
        }
    });
    let verb_fns = quote! {
        fn verb_params(verb: &str) -> ::core::option::Option<&'static [&'static str]> {
            #uses
            match verb { #(#vp_arms)* _ => ::core::option::Option::None }
        }
        fn verb_names() -> #k::__private::Vec<#k::__private::String> {
            <#step>::__verbs().into_iter().map(#k::__private::String::from).collect()
        }
        #not_a_verb
    };
    if let Some(e) = errs.into_iter().reduce(|mut a, b| {
        a.combine(b);
        a
    }) {
        return Err(e);
    }
    // What each marked verb's types must be, asked of the types as written where they name no
    // parameter of the impl (a spanned error at the type in a test build).
    // In an impl of the type, so `Self` and the impl's lifetimes are in scope; named per block,
    // since a type may have several.
    let (cgi, _, cgw) = item.generics.split_for_impl();
    let needs_ty = &item.self_ty;
    let needs_fn = needs_name(&item);
    let needs = quote! {
        #[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
        impl #cgi #needs_ty #cgw {
            #[doc(hidden)]
            #[allow(dead_code, deprecated, clippy::extra_unused_type_parameters, reason = "a check or marker the compiler reads at build time; nothing calls it at run time; the generated item names the user's type, which may be deprecated; the type parameters only select the impl being checked")]
            fn #needs_fn() { #(#needs)* }
        }
        #(#needs_const)*
    };
    let head = quote! {
        #item

        #needs

        #[doc = #doc]
        #[non_exhaustive]
        // A verb's argument types are the author's, at the visibility they chose: the enum
        // carries them without making them part of any interface a caller sees.
        #[allow(private_interfaces, private_bounds, reason = "the generated impl names the user's types, which may be private")]
        #[allow(clippy::enum_variant_names, reason = "each variant is named after a verb the user wrote")]
        pub enum #step { #(#variants),* }

        #[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
        impl #step {
            #[doc(hidden)]
            #[inline]
            fn __verbs() -> #k::__private::Vec<&'static str> {
                #uses
                #[allow(unused_mut, reason = "written for every verb; whether the binding is mutated depends on the verb's signature")]
                let mut v: #k::__private::Vec<&'static str> = #k::__private::Vec::new();
                #(#vn_push)*
                v
            }
        }

        // Read without a serde derive: generic and `#[inline]`, so a release rlib of the SUT
        // keeps none of it.
        #[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
        impl<'de> #k::__private::serde::Deserialize<'de> for #step {
            #[inline]
            fn deserialize<D: #k::__private::serde::Deserializer<'de>>(d: D) -> ::core::result::Result<Self, D::Error> {
                let (verb, arg) = #sa::verb_and_arg(d)?;
                #[allow(unused_variables, reason = "written for every verb; whether an argument is read depends on the verb's signature")]
                let arg = arg;
                let r: ::core::result::Result<Self, #sa::ArgError> = match verb.as_str() {
                    #(#de_arms)*
                    other => ::core::result::Result::Err(#sa::unknown_in(other, &Self::__verbs())),
                };
                r.map_err(<D::Error as #k::__private::serde::de::Error>::custom)
            }
        }
    };
    // With the step enum's default name, two blocks in one module also both write `TallyStep`,
    // which rustc reports first (E0428): a marker of the same name, defined beside it, makes
    // that first error the rule's.
    let marker = kk.step.is_none().then(|| {
        quote! {
            #[doc(hidden)]
            #[allow(non_camel_case_types, dead_code, reason = "the marker is named after the user's block; a check or marker the compiler reads at build time; nothing calls it at run time")]
            struct #one_block;
        }
    });
    let head = quote! {
        #marker
        #[doc(hidden)]
        #[allow(non_upper_case_globals, dead_code, reason = "the marker constant is named after the user's block; a check or marker the compiler reads at build time; nothing calls it at run time")]
        impl #cgi #needs_ty #cgw {
            const #one_block: () = ();
        }
        #head
    };
    // The scripted impls of a world SUT name the test world; every function in them is
    // `#[inline]`, so a release build of the SUT's crate instantiates none of them: they are
    // compiled only into the test that runs the scenario.
    // Every other scripted impl is `#[inline]` too: no SUT's release rlib keeps any function
    // `#[sut]` writes.
    let hook_fns: Vec<&Ts> = hooks.iter().map(|(_, forward)| forward).collect();
    let gate = |t: Ts| if sim_gate { inline_all(quote!(#k::__sim! { #t })) } else { inline_file(t) };
    if !any_async {
        let imp = gate(quote! {
            #[automatically_derived]
            #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
            impl #ig #k::Sut for #self_ty #wc {
                type Step = #step;
                type Refusal = #refusal;
                fn apply(&mut self, step: &#step) -> ::core::result::Result<(), #refusal> {
                    #k::Sut::perform(self, step, &mut #k::Emit::new(&mut |_| {}))
                }
                fn perform(&mut self, step: &#step, __cleantest_out: &mut #k::Emit<'_>) -> ::core::result::Result<(), #refusal> {
                    #uses
                    let r = match step { #(#arms)* };
                    #k::Sut::emitted(self, __cleantest_out);
                    r
                }
                #from_sut
                #(#consts)*
                #world_fn
                #(#hook_fns)*
                #lifted
                #verb_fns
            }

            #world_items
        });
        return Ok(quote! {
            #head

            #imp
        });
    }
    // An `async fn` verb: the type is `Scripted` with `Mode = Awaited`, and its scenario's
    // `run()` is awaited. Hooks (`emitted`, `skip`, `describe`) are inherent methods here.
    let hook = |name: &str| hooks.iter().find(|(n, _)| *n == name).map(|(_, forward)| forward.clone());
    let emitted = if hook("emitted").is_some() { quote!(Self::emitted(self, __cleantest_out);) } else { quote!() };
    let skip_hook = hook("skip");
    let describe_hook = hook("describe");
    let shares_fn = (!shared_pats.is_empty()).then(|| {
        quote! {
            fn shares_sut(step: &#step) -> bool {
                #[allow(unreachable_patterns, reason = "the catch-all arm is unreachable when the user's steps cover every case")]
                match step { #(#shared_pats)* _ => false }
            }
        }
    });
    let shared_fn = (!arms_shared.is_empty()).then(|| {
        quote! {
            #[allow(unreachable_patterns, reason = "the catch-all arm is unreachable when the user's steps cover every case")]
            fn perform_shared<'a, 'b: 'a>(&'a self, step: &'a #step, __cleantest_out: &'a mut #k::Emit<'b>) -> ::core::option::Option<#k::StepFuture<'a, #refusal>> {
                ::core::option::Option::Some(match step {
                    #(#arms_shared)*
                    _ => return ::core::option::Option::None,
                })
            }
        }
    });
    let imp = gate(quote! {
        #[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
        impl #ig #k::Scripted for #self_ty #wc {
            type Step = #step;
            type Refusal = #refusal;
            type Mode = #k::Awaited;
            #[allow(unreachable_code, reason = "a verb that returns `!` makes what follows it unreachable")]
            fn perform(&mut self, step: &#step, __cleantest_out: &mut #k::Emit<'_>) -> ::core::result::Result<(), #refusal> {
                #uses
                let r = match step { #(#arms)* };
                #emitted
                r
            }
            #from_sut
            fn perform_async<'a, 'b: 'a>(&'a mut self, step: &'a #step, __cleantest_out: &'a mut #k::Emit<'b>) -> #k::StepFuture<'a, #refusal> {
                #k::__private::Box::pin(async move {
                    #uses
                    let r = match step { #(#arms_async)* };
                    #emitted
                    r
                })
            }
            #shared_fn
            #shares_fn
            #(#consts)*
            #world_fn
            #skip_hook
            #describe_hook
            #lifted
            #verb_fns
        }

        #world_items
    });
    Ok(quote! {
        #head

        #imp
    })
}
