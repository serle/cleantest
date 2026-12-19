//! What a state's block is written from: its keys, a step's kind, the groups of its verbs, their impls, and a world typestate's start.

use std::collections::HashMap;

use proc_macro2::TokenStream as Ts;
use quote::quote;
use syn::{
    Attribute, Error, FnArg, GenericParam, Generics, Ident, LitInt, PatType, Path, Signature, Token, Type, TypeImplTrait, WhereClause, WherePredicate, meta, parse::Parser, parse_quote,
    spanned::Spanned, token::Paren, visit::Visit, visit_mut::VisitMut,
};

use crate::{
    composite::Subst,
    inline::{inline_all, inline_file},
    sut::parts::is_unit,
    typestate::MAX_PARTS,
};

#[derive(Clone)]
pub(super) enum Kind {
    /// `&mut self`, or `&self`: the value stays in its state.
    InPlace { by_mut: bool, ret: RetKind },
    /// `fn(self) -> Probe<Next>`.
    To(Type),
    /// `fn(self) -> Result<Probe<Next>, E>`.
    TryTo(Type, Type),
    /// `fn(self) -> T`, `T` not a state: the value is gone, `T` is the output.
    End(Option<Type>),
    /// `fn(self) -> Result<T, E>`, `T` not a state.
    TryEnd(Type, Type),
}
#[derive(Clone)]
#[expect(clippy::large_enum_variant, reason = "built once per verb at expansion time")]
pub(super) enum RetKind {
    Unit,
    Value(Type),
    /// `Result<T, E>`: `T` when it is not `()`, and `E`.
    Result(Option<Type>, Type),
}

/// The `#[cfg]` attributes of an item: carried onto everything written for it.
pub(crate) fn cfgs(attrs: &[Attribute]) -> Vec<Attribute> {
    attrs.iter().filter(|a| a.path().is_ident("cfg")).cloned().collect()
}

/// Whether `t` is `impl Trait` anywhere.
pub(crate) fn has_impl_trait(t: &Type) -> bool {
    struct Find(bool);
    impl<'ast> Visit<'ast> for Find {
        fn visit_type_impl_trait(&mut self, _: &'ast TypeImplTrait) {
            self.0 = true;
        }
    }
    let mut f = Find(false);
    Visit::visit_type(&mut f, t);
    f.0
}

/// Whether a method's generics are more than lifetimes.
pub(crate) fn is_generic(g: &Generics) -> bool {
    g.params.iter().any(|p| !matches!(p, GenericParam::Lifetime(_)))
}

/// The keys of a state block: the bare marker `state`, and `part = n` for the second and later
/// blocks of one pattern.
pub(super) fn block_keys(attr: Ts) -> syn::Result<(Option<Path>, u32)> {
    let mut krate: Option<Path> = None;
    let mut part: u32 = 1;
    meta::parser(|m| {
        let id = m.path.get_ident().map(ToString::to_string).unwrap_or_default();
        match id.as_str() {
            "state" if m.input.peek(Token![=]) || m.input.peek(Paren) => {
                Err(m.error("`#[sut(state)]` takes no state: the block's self type says which states it covers, and the states are declared once, on the struct"))
            }
            "state" => Ok(()),
            "crate" => {
                krate = Some(m.value()?.parse()?);
                Ok(())
            }
            "part" => {
                let n: LitInt = m.value()?.parse()?;
                let v: u32 = n.base10_parse()?;
                if !(1..=MAX_PARTS).contains(&v) {
                    return Err(Error::new(
                        n.span(),
                        format!("`part` is 1 to {MAX_PARTS}: the place of this block among the `#[sut(state)]` blocks of its self type"),
                    ));
                }
                part = v;
                Ok(())
            }
            "world" => Err(m.error("a typestate's world is its struct's: the machine finds the parameter bounded by `World`, so `#[sut(state)]` needs no `world`")),
            _ => Err(m.error(format!(
                "unknown key `{id}`; `#[sut(state)]` marks a state's block, whose self type says which states it covers (its only key is `part = n`, for a second block of one self type)"
            ))),
        }
    })
    .parse2(attr)?;
    Ok((krate, part - 1))
}

/// One verb's code, for the block (or its `where` group) that holds it.
#[derive(Default)]
pub(super) struct Group {
    pub(super) infos: Vec<Ts>,
    pub(super) check_arms: Vec<Ts>,
    pub(super) sync_arms: Vec<Ts>,
    pub(super) async_arms: Vec<Ts>,
    pub(super) declares: Vec<Type>,
    pub(super) any_async: bool,
    /// The conditions on the kind the group's verbs share: its verbs are written where these
    /// hold, so each listed kind decides them (group 0 has none).
    pub(super) wc: Option<WhereClause>,
    /// The conditions, as text: verbs with the same conditions share a group.
    pub(super) key: Option<String>,
    /// Each verb's own number of conditions, so a verb merged past the last group is told the
    /// conditions it shares.
    pub(super) own: HashMap<String, usize>,
    /// What the group's verbs need of their types at each kind (`Deserialize`, `Report`): bounds
    /// of its code alone, never of its presence, so a kind that has the block and lacks one of
    /// these is a compile error there, not a verb that is missing.
    pub(super) code: Vec<WherePredicate>,
}

/// The impls each group of a state's block writes: `VerbBlock` at the block's mask, part and
/// sub-block, and `StateBlock` with the group's verbs, checks and arms.
pub(super) fn group_impls(groups: &[Group], generics: &Generics, self_ty: &Type, k: &Path, mask: u32, part: u32) -> Ts {
    let ts = quote!(#k::__private::typestate);
    let sa = quote!(#k::__private::step_args);
    let mut out = Ts::new();
    for (sub, g) in groups.iter().enumerate() {
        let sub = u32::try_from(sub).expect("invariant: a block has at most MAX_SUBS groups");
        let mut decl: Vec<String> = vec![];
        let mut bg = generics.clone();
        if let Some(w) = &g.wc {
            let wc = bg.make_where_clause();
            wc.predicates.extend(w.predicates.iter().cloned());
        }
        let (hgi, _, hgw) = bg.split_for_impl();
        out.extend(quote! {
            #[automatically_derived]
            #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
            impl #hgi #ts::VerbBlock<#mask, #part, #sub> for #self_ty #hgw {}
        });
        if !g.code.is_empty() {
            bg.make_where_clause().predicates.extend(g.code.iter().cloned());
        }
        bg.params.push(parse_quote!(__CleantestM));
        {
            let wc = bg.make_where_clause();
            for t in &g.declares {
                let s = quote!(#t).to_string();
                if !decl.contains(&s) {
                    decl.push(s);
                    wc.predicates.push(parse_quote!(__CleantestM: #ts::Declares<#t>));
                }
            }
            wc.predicates.push(parse_quote!(__CleantestM: 'static));
            wc.predicates.push(parse_quote!(#self_ty: 'static));
        }
        let (ig, _, wc) = bg.split_for_impl();
        let mode = if g.any_async { quote!(#k::Awaited) } else { quote!(#k::Blocking) };
        let (infos, check_arms, sync_arms, async_arms) = (&g.infos, &g.check_arms, &g.sync_arms, &g.async_arms);
        out.extend(inline_file(quote! {
            #[automatically_derived]
            #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
            impl #ig #ts::StateBlock<__CleantestM, #mask, #part, #sub> for #self_ty #wc {
                type Mode = #mode;
                fn verbs() -> #k::__private::Vec<#ts::VerbInfo> {
                    #[allow(unused_imports, reason = "autoref dispatch: which of these traits a step resolves to depends on the user's types")]
                    use #sa::{AskDe as _, NoDe as _, AskReport as _, NoReport as _};
                    #[allow(unused_imports, reason = "autoref dispatch: which of these traits a step resolves to depends on the user's types")]
                    use #ts::{ViaGiveBack as _, ViaConsumed as _, NoRefusal as _, HandsBackHere as _, GiveBackElsewhere as _, NotElsewhere as _};
                    #[allow(unused_mut, reason = "written for every verb; whether the binding is mutated depends on the verb's signature")]
                    let mut v = #k::__private::Vec::new();
                    #(#infos)*
                    v
                }
                #[allow(unused_variables, reason = "written for every verb; whether an argument is read depends on the verb's signature")]
                fn check(__cleantest_verb: &str, __cleantest_arg: &#ts::Arg) -> ::core::option::Option<::core::result::Result<(), #ts::ArgError>> {
                    #[allow(unused_variables, reason = "written for every verb; whether an argument is read depends on the verb's signature")]
                    let __cleantest_arg = ::core::clone::Clone::clone(__cleantest_arg);
                    match __cleantest_verb { #(#check_arms)* _ => ::core::option::Option::None }
                }
                #[allow(unused_variables, unreachable_code, reason = "written for every verb; whether an argument is read depends on the verb's signature; a verb that returns `!` makes what follows it unreachable")]
                fn perform(self, __cleantest_verb: &str, __cleantest_arg: #ts::Arg, __cleantest_out: &mut #k::Emit<'_>) -> #ts::Next<__CleantestM, Self> {
                    match __cleantest_verb {
                        #(#sync_arms)*
                        _ => #ts::Next::NotHere(self),
                    }
                }
                #[allow(unused_variables, reason = "written for every verb; whether an argument is read depends on the verb's signature")]
                fn perform_async<'__cleantest_a>(self, __cleantest_verb: &'__cleantest_a str, __cleantest_arg: #ts::Arg, __cleantest_out: &'__cleantest_a mut #k::Emit<'_>) -> #ts::NextFuture<'__cleantest_a, __CleantestM, Self> {
                    match __cleantest_verb {
                        #(#async_arms)*
                        _ => #k::__private::Box::pin(::core::future::ready(#ts::Next::NotHere(self))),
                    }
                }
            }
        }));
    }
    out
}

/// A world typestate's start: `in_world(w, cfg)` on the first state's block builds it from `sut:`
/// in the scenario's world, as an ordinary world SUT's `from_sut` does; in the test world only.
pub(super) fn world_start(k: &Path, generics: &Generics, self_ty: &Type, wp: &Ident, ctor: &Signature) -> syn::Result<Ts> {
    let args: Vec<&PatType> = ctor.inputs.iter().filter_map(|a| if let FnArg::Typed(t) = a { Some(t) } else { None }).collect();
    if args.len() != ctor.inputs.len() || !(1..=2).contains(&args.len()) {
        return Err(Error::new(
            ctor.span(),
            "`in_world` takes the world, and the configuration if it has one: `fn in_world(w: W)` or `fn in_world(w: W, cfg: Cfg)`",
        ));
    }
    let mut subst = Subst {
        from: wp.clone(),
        to: parse_quote!(#k::SimWorld),
    };
    let mut st = self_ty.clone();
    VisitMut::visit_type_mut(&mut subst, &mut st);
    let mut g = generics.clone();
    g.params = g.params.iter().filter(|p| !matches!(p, GenericParam::Type(t) if t.ident == *wp)).cloned().collect();
    if let Some(w) = &mut g.where_clause {
        w.predicates = w
            .predicates
            .iter()
            .filter(|p| !matches!(p, WherePredicate::Type(pt) if matches!(&pt.bounded_ty, Type::Path(tp) if tp.path.is_ident(wp))))
            .cloned()
            .collect();
        VisitMut::visit_where_clause_mut(&mut subst, w);
    }
    g.params.insert(0, parse_quote!('de));
    let (dig, _, dwc) = g.split_for_impl();
    let cfg_ty = args.get(1).map(|a| (*a.ty).clone());
    let unit = cfg_ty.as_ref().is_none_or(is_unit);
    let (read_cfg, call) = if unit {
        let pass = if args.len() == 2 { quote!(w, ()) } else { quote!(w) };
        (quote!(<#k::__private::NoConfig as #k::__private::serde::Deserialize>::deserialize(d)?;), quote!(<#st>::in_world(#pass)))
    } else {
        let c = cfg_ty.expect("invariant: an `in_world` of two arguments has a config type");
        (quote!(let cfg = <#c as #k::__private::serde::Deserialize>::deserialize(d)?;), quote!(<#st>::in_world(w, cfg)))
    };
    Ok(inline_all(quote! {
        #k::__sim! {
            #[automatically_derived]
            #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
            impl #dig #k::__private::serde::Deserialize<'de> for #st #dwc {
                fn deserialize<D: #k::__private::serde::Deserializer<'de>>(d: D) -> ::core::result::Result<Self, D::Error> {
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
            }
        }
    }))
}
