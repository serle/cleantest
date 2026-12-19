//! `#[sut]` on a struct of parts: a composite SUT.

use proc_macro2::TokenStream as Ts;
use quote::{format_ident, quote, quote_spanned};
use syn::{
    Error, Fields, Ident, ItemStruct, Type,
    spanned::Spanned,
    visit_mut::{self, VisitMut},
};

use crate::sut::parts::{keys, labels_const, lifted_invariants, snake_to_camel};

/// Replaces the world parameter by the test world in a type or a where clause.
pub(super) struct Subst {
    pub(super) from: Ident,
    pub(super) to: Type,
}
impl VisitMut for Subst {
    fn visit_type_mut(&mut self, t: &mut Type) {
        if let Type::Path(p) = t
            && p.qself.is_none()
            && p.path.is_ident(&self.from)
        {
            *t = self.to.clone();
            return;
        }
        visit_mut::visit_type_mut(self, t);
    }
}

/// The names a composite's part may not take: the steps under each (`service.restart:`) are a
/// reserved family's, each with what they act on.
pub(super) const RESERVED_PARTS: &[(&str, &str)] = &[
    ("child", "the world's children"),
    ("clock", "the scenario's clock, as `clock.advance:` is"),
    ("device", "the machine's cards"),
    ("disk", "the machine's disks"),
    ("link", "the links between a cluster's machines"),
    ("machine", "the world's machine"),
    ("network", "the world's simulated network"),
    ("port", "the world's simulated network"),
    ("process", "the machine's processes"),
    ("program", "the programs of a cluster"),
    ("service", "the world's services"),
    ("thread", "a process's threads"),
];

/// `#[sut]` on a struct whose every field is a SUT: the composite. Its `sut:` is a map of part
/// to the part's own `sut:`; a step is `part.verb`; it reports as a map of parts; a part's
/// refusal is reported as the part reports it; it skips when any part skips.
pub(super) fn composite(attr: Ts, st: ItemStruct) -> syn::Result<Ts> {
    let kk = keys(attr, true, &st.ident.to_string())?;
    let k = &kk.krate;
    if !st.generics.params.is_empty() {
        return Err(Error::new(st.generics.span(), "a composite #[sut] needs a concrete struct"));
    }
    let Fields::Named(fields) = &st.fields else {
        return Err(Error::new(st.ident.span(), "a composite #[sut] names its parts: a struct with named fields, each a SUT"));
    };
    if fields.named.is_empty() {
        return Err(Error::new(st.ident.span(), "a composite #[sut] needs at least one part"));
    }
    if let Some((f, id, what)) = fields.named.iter().find_map(|f| {
        let id = f.ident.as_ref()?.to_string();
        RESERVED_PARTS.iter().find(|(n, _)| *n == id).map(|(id, what)| (f, *id, *what))
    }) {
        return Err(Error::new(
            f.span(),
            format!("a part may not be named `{id}`: the name is reserved, and the `{id}.` steps are for {what}; rename the part"),
        ));
    }
    let name = &st.ident;
    let step = kk.step.clone().unwrap_or_else(|| format_ident!("{}Step", name));
    let refusal = format_ident!("{}Refusal", name);
    let parts: Vec<(Ident, String, Ident, Type)> = fields
        .named
        .iter()
        .map(|f| {
            let id = f.ident.clone().expect("invariant: a composite's fields are named");
            let s = id.to_string();
            let v = Ident::new(&snake_to_camel(&s), id.span());
            (id, s, v, f.ty.clone())
        })
        .collect();
    let step_vs = parts.iter().map(|(_, s, v, t)| {
        let d = format!("A step of the part `{s}`.");
        quote!(#[doc = #d] #v(<#t as #k::Scripted>::Step))
    });
    let sa = quote!(#k::__private::step_args);
    let step_de_arms = parts
        .iter()
        .map(|(_, s, v, t)| quote!(#s => <<#t as #k::Scripted>::Step as #k::__private::serde::Deserialize>::deserialize(arg).map(Self::#v),));
    let part_strs: Vec<String> = parts.iter().map(|(_, s, _, _)| s.clone()).collect();
    let field_reads = parts
        .iter()
        .enumerate()
        .map(|(i, (id, s, _, t))| quote!(#id: #sa::part::<#t>(v[#i].take(), #s).map_err(<D::Error as #k::__private::serde::de::Error>::custom)?));
    // A typestate cannot be a composite's part: the composite would perform a step its state
    // has no verb for without the walk, so it is refused here, at the field.
    let no_typestate = parts.iter().map(|(_, s, _, t)| {
        let msg = format!(
            "the part `{s}` is a typestate (`#[sut(states = ..)]`), and a typestate cannot be a composite's part: the walk that checks each step against its state runs for a scenario's SUT only. Script the typestate as the scenario's SUT"
        );
        quote_spanned!(t.span()=> const _: () = ::core::assert!(!<#t as #k::Scripted>::__TYPESTATE, #msg);)
    });
    let what = format!("struct {name}");
    let ref_vs = parts.iter().map(|(_, s, v, t)| {
        let d = format!("A refusal of `{s}`.");
        quote!(#[doc = #d] #v(<#t as #k::Scripted>::Refusal))
    });
    let ref_arms = parts.iter().map(|(_, _, v, _)| quote!(Self::#v(r) => #k::Report::report(r, out),));
    let perform_arms = parts
        .iter()
        .map(|(id, _, v, _)| quote!(#step::#v(s) => #k::Scripted::perform(&mut self.#id, s, out).map_err(#refusal::#v),));
    let report_entries = parts.iter().map(|(id, s, _, _)| quote!(m.entry(#s, &self.#id);));
    let async_arms = parts
        .iter()
        .map(|(id, _, v, _)| quote!(#step::#v(s) => #k::Scripted::perform_async(&mut self.#id, s, out).await.map_err(#refusal::#v),));
    // `Awaited` when any part is: fold the parts' modes from the right.
    let cmode = parts.iter().rev().fold(None::<Ts>, |acc, (_, _, _, t)| {
        Some(match acc {
            None => quote!(<#t as #k::Scripted>::Mode),
            Some(rest) => quote!(<<#t as #k::Scripted>::Mode as #k::JoinMode<#rest>>::Out),
        })
    });
    let shared_arms = parts.iter().map(|(id, _, v, _)| {
        quote!(#step::#v(s) => #k::Scripted::perform_shared(&self.#id, s, out).map(|f| -> #k::StepFuture<'a, #refusal> {
            #k::__private::Box::pin(async move { f.await.map_err(#refusal::#v) })
        }),)
    });
    let shares_arms = parts.iter().map(|(_, _, v, t)| quote!(#step::#v(s) => <#t as #k::Scripted>::shares_sut(s),));
    let skips = parts.iter().map(|(id, _, _, _)| quote!(#k::Scripted::skip(&self.#id, &mut *why)));
    let describes = parts.iter().map(|(id, _, _, _)| quote!(#k::Scripted::describe(&self.#id, &mut *out);));
    let lifted = lifted_invariants(k, &quote!(#name));
    let part_ids: Vec<_> = parts.iter().map(|(id, _, _, _)| id.clone()).collect();
    let part_tys: Vec<_> = parts.iter().map(|(_, _, _, t)| t.clone()).collect();
    let part_names: Vec<String> = parts.iter().map(|(_, s, _, _)| s.clone()).collect();
    let vp_arms = parts.iter().map(|(_, s, _, t)| quote!(::core::option::Option::Some((#s, v)) => <#t as #k::Scripted>::verb_params(v),));
    let nv_parts = parts.iter().map(|(_, s, _, t)| quote!(::core::option::Option::Some((#s, v)) => <#t as #k::Scripted>::__not_a_verb(v),));
    let vn_parts = parts
        .iter()
        .map(|(_, s, _, t)| quote!(for v in <#t as #k::Scripted>::verb_names() { out.push(#k::__private::format!("{}.{}", #s, v)); }));
    // A part's invariants are the composite's too, named by the part's path.
    let pi_parts = parts.iter().map(|(_, s, _, t)| {
        quote! {
            for (n, _) in <#t as #k::Scripted>::LIFTED_INVARIANTS { out.push(#k::__private::format!("{}.{}", #s, n)); }
            for n in <#t as #k::Scripted>::part_invariants() { out.push(#k::__private::format!("{}.{}", #s, n)); }
        }
    });
    let cpi_arms = parts.iter().map(|(id, s, _, t)| {
        quote! {
            #s => match <#t as #k::Scripted>::LIFTED_INVARIANTS.iter().find(|(n, _)| *n == rest) {
                ::core::option::Option::Some((_, check)) => ::core::option::Option::Some(check(&self.#id, why)),
                ::core::option::Option::None => #k::Scripted::check_part_invariant(&self.#id, rest, why),
            },
        }
    });
    let caps = kk.caps.as_ref().map(|e| quote!(const CAPABILITIES: &'static [#k::Capability] = &#e;));
    let matchers = kk.matchers.as_ref().map(|e| quote!(const MATCHERS: &'static [&'static dyn #k::Matcher] = &#e;));
    let labels = labels_const(kk.labels.as_deref());
    let sd = format!("The steps of [`{name}`]: `part.verb`, written by `#[sut]`.");
    let rd = format!("A refusal of a part of [`{name}`], reported as the part reports it.");
    // Read without a serde derive: generic and `#[inline]`, so a release rlib keeps none of it.
    Ok(quote! {
        #st

        #(#no_typestate)*

        #[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
        impl #k::Report for #name {
            fn report(&self, out: #k::Sink<'_>) { out.map(|m| { #(#report_entries)* }); }
        }

        #[doc = #sd]
        // A verb's argument types are the author's, at the visibility they chose: the enum
        // carries them without making them part of any interface a caller sees.
        #[allow(private_interfaces, private_bounds, reason = "the generated impl names the user's types, which may be private")]
        #[allow(clippy::enum_variant_names, reason = "each variant is named after a verb the user wrote")]
        pub enum #step { #(#step_vs),* }

        #[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
        impl<'de> #k::__private::serde::Deserialize<'de> for #step {
            #[inline]
            fn deserialize<D: #k::__private::serde::Deserializer<'de>>(d: D) -> ::core::result::Result<Self, D::Error> {
                let (part, arg) = #sa::verb_and_arg(d)?;
                let r: ::core::result::Result<Self, #sa::ArgError> = match part.as_str() {
                    #(#step_de_arms)*
                    other => ::core::result::Result::Err(#sa::unknown_verb(other, &[#(#part_strs),*])),
                };
                r.map_err(<D::Error as #k::__private::serde::de::Error>::custom)
            }
        }

        #[doc = #rd]
        // A verb's argument types are the author's, at the visibility they chose: the enum
        // carries them without making them part of any interface a caller sees.
        #[allow(private_interfaces, private_bounds, reason = "the generated impl names the user's types, which may be private")]
        pub enum #refusal { #(#ref_vs),* }

        #[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
        impl #k::Report for #refusal {
            fn report(&self, out: #k::Sink<'_>) { match self { #(#ref_arms)* } }
        }

        #[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
        impl #k::Scripted for #name {
            type Step = #step;
            type Refusal = #refusal;
            type Mode = #cmode;
            /// Each part from its slot of `sut:`, through the part's own `from_sut`.
            #[inline]
            fn from_sut<'de, D: #k::__private::serde::Deserializer<'de>>(d: D) -> ::core::result::Result<Self, D::Error> {
                let arg = <#sa::Arg as #k::__private::serde::Deserialize>::deserialize(d)?;
                let mut v = #sa::named(arg, &[#(#part_strs),*], #what).map_err(<D::Error as #k::__private::serde::de::Error>::custom)?;
                ::core::result::Result::Ok(Self { #(#field_reads),* })
            }
            fn perform(&mut self, step: &#step, out: &mut #k::Emit<'_>) -> ::core::result::Result<(), #refusal> {
                match step { #(#perform_arms)* }
            }
            fn perform_async<'a, 'b: 'a>(&'a mut self, step: &'a #step, out: &'a mut #k::Emit<'b>) -> #k::StepFuture<'a, #refusal> {
                #k::__private::Box::pin(async move { match step { #(#async_arms)* } })
            }
            fn perform_shared<'a, 'b: 'a>(&'a self, step: &'a #step, out: &'a mut #k::Emit<'b>) -> ::core::option::Option<#k::StepFuture<'a, #refusal>> {
                match step {
                    #(#shared_arms)*
                }
            }
            fn shares_sut(step: &#step) -> bool {
                match step { #(#shares_arms)* }
            }
            fn skip(&self, why: #k::Detail<'_>) -> bool { false #(|| #skips)* }
            fn describe(&self, out: #k::Detail<'_>) { #(#describes)* }
            /// A world part makes the composite a world SUT: the runner builds the world first.
            fn __in_world() -> bool { false #(|| <#part_tys as #k::Scripted>::__in_world())* }
            fn __world_sut() -> bool { false #(|| <#part_tys as #k::Scripted>::__world_sut())* }
            fn __worlds(&self) -> #k::__private::Vec<&dyn ::core::any::Any> {
                let mut all = #k::__private::Vec::new();
                #(all.extend(#k::Scripted::__worlds(&self.#part_ids));)*
                all
            }
            fn verb_params(verb: &str) -> ::core::option::Option<&'static [&'static str]> {
                match verb.split_once('.') { #(#vp_arms)* _ => ::core::option::Option::None }
            }
            fn verb_names() -> #k::__private::Vec<#k::__private::String> {
                let mut out = #k::__private::Vec::new();
                #(#vn_parts)*
                out
            }
            fn __not_a_verb(verb: &str) -> ::core::option::Option<#k::__private::String> {
                match verb.split_once('.') { #(#nv_parts)* _ => ::core::option::Option::None }
            }
            fn parts() -> &'static [&'static str] {
                &[#(#part_names),*]
            }
            fn part_invariants() -> #k::__private::Vec<#k::__private::String> {
                let mut out = #k::__private::Vec::new();
                #(#pi_parts)*
                out
            }
            fn check_part_invariant(&self, path: &str, why: #k::Detail<'_>) -> ::core::option::Option<bool> {
                let (part, rest) = path.split_once('.')?;
                match part {
                    #(#cpi_arms)*
                    _ => ::core::option::Option::None,
                }
            }
            #caps
            #matchers
            #labels
            #lifted
        }
    })
}
