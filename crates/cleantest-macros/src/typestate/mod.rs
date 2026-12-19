//! Typestates as data: `#[sut(states = [..])]` (or `states(S = [..], A = [..])`, one array of
//! values per state parameter) on the struct writes the machine (`AnyProbe`), an enum of the
//! value in each combination of the values; `#[sut]` on each impl block writes that block's verbs
//! as a `StateBlock` impl. Neither sees the other's item: they meet through traits of
//! `cleantest_contract::typestate`, keyed by the block's pattern (`MASK`: a bit for each of the self
//! type's arguments the block leaves generic). Dispatch uses no registration.

pub(crate) mod block;
pub(crate) mod machine;

use proc_macro2::{Group, Span, TokenStream as Ts, TokenTree};
use quote::{ToTokens, quote};
use syn::{
    Attribute, Error, Fields, GenericArgument, Generics, Ident, Path, PathArguments, Token, Type, TypeParamBound, TypePath, WherePredicate, bracketed, meta, parenthesized,
    parse::{Parse, ParseStream, Parser},
    punctuated::Punctuated,
    spanned::Spanned,
    visit::{self, Visit},
    visit_mut::{self, VisitMut},
};

/// One parameter's values: `S = [Raw, Calibrated]`, or `K = [Anon, #[cfg(feature = "cuda")]
/// cuda::Device]`.
struct Values {
    param: Ident,
    tys: Vec<Type>,
    /// Each value's `#[cfg(..)]` (a kind's only): carried onto everything written for it.
    cfgs: Vec<Vec<Attribute>>,
}
impl Parse for Values {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let param: Ident = input.parse()?;
        input.parse::<Token![=]>()?;
        let (tys, cfgs) = gated_values(input)?;
        Ok(Self { param, tys, cfgs })
    }
}
/// `[A, #[cfg(..)] B, …]`: a kind's values, each with its own `#[cfg]` (a feature-gated device
/// kind is listed once, and exists only in the builds that have it).
fn gated_values(input: ParseStream<'_>) -> syn::Result<(Vec<Type>, Vec<Vec<Attribute>>)> {
    struct Gated(Vec<Attribute>, Type);
    impl Parse for Gated {
        fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
            let attrs = input.call(Attribute::parse_outer)?;
            for a in &attrs {
                if !a.path().is_ident("cfg") {
                    return Err(Error::new(a.span(), "a listed kind takes `#[cfg(..)]` only: the builds it exists in"));
                }
            }
            Ok(Self(attrs, input.parse()?))
        }
    }
    let c;
    bracketed!(c in input);
    let mut tys = vec![];
    let mut cfgs = vec![];
    for Gated(a, t) in Punctuated::<Gated, Token![,]>::parse_terminated(&c)? {
        if let Type::Tuple(tt) = &t {
            return Err(Error::new(tt.span(), "a kind is one type: give each parameter its own array, `kinds(K = [..], L = [..])`"));
        }
        tys.push(t);
        cfgs.push(a);
    }
    Ok((tys, cfgs))
}
/// `[A, B, …]`: one parameter's values, each a type (no tuples: one array per parameter).
fn values(input: ParseStream<'_>) -> syn::Result<Vec<Type>> {
    let c;
    bracketed!(c in input);
    let tys: Vec<Type> = Punctuated::<Type, Token![,]>::parse_terminated(&c)?.into_iter().collect();
    for t in &tys {
        if let Type::Tuple(tt) = t {
            return Err(Error::new(
                tt.span(),
                "a value is one type: for several state parameters give each its own array, `states(S = [..], A = [..])`, and the states are their combinations",
            ));
        }
    }
    Ok(tys)
}
/// `rename(Scaled<Raw> = Warm)`: the name a value gives the states it is part of.
struct Rename {
    ty: Type,
    name: Ident,
}
impl Parse for Rename {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let ty: Type = input.parse()?;
        input.parse::<Token![=]>()?;
        Ok(Self { ty, name: input.parse()? })
    }
}

fn is_world_bound(b: &TypeParamBound) -> bool {
    matches!(b, TypeParamBound::Trait(t) if t.path.segments.last().is_some_and(|s| s.ident == "World"))
}

/// The type parameter bounded by `World`, inline or in the `where` clause.
pub(crate) fn world_param(g: &Generics) -> Option<Ident> {
    for tp in g.type_params() {
        if tp.bounds.iter().any(is_world_bound) {
            return Some(tp.ident.clone());
        }
    }
    g.where_clause.as_ref().and_then(|w| {
        w.predicates.iter().find_map(|p| match p {
            WherePredicate::Type(pt) if pt.bounds.iter().any(is_world_bound) => match &pt.bounded_ty {
                Type::Path(tp) => tp.path.get_ident().cloned(),
                _ => None,
            },
            _ => None,
        })
    })
}

/// The marker names in `t`, concatenated: `Scaled<Celsius>` gives `ScaledCelsius`.
fn marker_name(t: &Type, out: &mut String) {
    match t {
        Type::Path(p) => {
            if let Some(seg) = p.path.segments.last() {
                out.push_str(&seg.ident.to_string());
                if let PathArguments::AngleBracketed(a) = &seg.arguments {
                    for g in &a.args {
                        if let GenericArgument::Type(t) = g {
                            marker_name(t, out);
                        }
                    }
                }
            }
        }
        Type::Tuple(tt) => tt.elems.iter().for_each(|t| marker_name(t, out)),
        Type::Paren(p) => marker_name(&p.elem, out),
        Type::Group(g) => marker_name(&g.elem, out),
        _ => {}
    }
}

/// Whether a field holds `id` outside `PhantomData` (so `id` is data the value has, not a state).
fn held_outside_phantom(fields: &Fields, id: &Ident) -> bool {
    struct Find<'a> {
        id: &'a Ident,
        found: bool,
    }
    impl<'ast> Visit<'ast> for Find<'_> {
        fn visit_type_path(&mut self, p: &'ast TypePath) {
            if p.qself.is_none() && p.path.segments.last().is_some_and(|s| s.ident == "PhantomData") {
                return;
            }
            if p.path.is_ident(self.id) || p.path.segments.first().is_some_and(|s| s.ident == *self.id && p.path.segments.len() > 1) {
                self.found = true;
            }
            visit::visit_type_path(self, p);
        }
    }
    let mut f = Find { id, found: false };
    for field in fields {
        Visit::visit_type(&mut f, &field.ty);
    }
    f.found
}

/// Whether `t` names any of `ids`.
pub(crate) fn mentions(t: &Type, ids: &[Ident]) -> bool {
    struct Find<'a> {
        ids: &'a [Ident],
        found: bool,
    }
    impl<'ast> Visit<'ast> for Find<'_> {
        fn visit_path(&mut self, p: &'ast Path) {
            if p.segments.first().is_some_and(|s| self.ids.contains(&s.ident)) {
                self.found = true;
            }
            visit::visit_path(self, p);
        }
    }
    let mut f = Find { ids, found: false };
    Visit::visit_type(&mut f, t);
    f.found
}

fn last_ident(t: &Type) -> Option<Ident> {
    if let Type::Path(p) = t { p.path.segments.last().map(|s| s.ident.clone()) } else { None }
}

/// Every token at `span`: an obligation the machine states on a declared state is reported at
/// that state's entry in the list, whatever tokens build the type.
fn respan(ts: Ts, span: Span) -> Ts {
    ts.into_iter()
        .map(|mut tt| {
            if let TokenTree::Group(g) = &tt {
                let mut n = Group::new(g.delimiter(), respan(g.stream(), span));
                n.set_span(span);
                tt = TokenTree::Group(n);
            } else {
                tt.set_span(span);
            }
            tt
        })
        .collect()
}

struct MachineKeys {
    krate: Option<Path>,
    /// `states(S = [..], A = [..])`: each state parameter, named, with its values.
    named: Option<Vec<Values>>,
    /// `states = [..]`: the values of the one state parameter, inferred.
    short: Vec<Type>,
    states_span: Option<Span>,
    /// `kinds(K = [..])`: the values a scenario scripts of each parameter that is neither a
    /// state nor the world.
    kinds: Vec<Values>,
    renames: Vec<Rename>,
    any: Option<Ident>,
    awaited: bool,
    /// `world = field`: the field that holds the world, for a struct whose `Report` is
    /// written by hand.
    world_field: Option<Ident>,
}

fn machine_keys(attr: Ts) -> syn::Result<MachineKeys> {
    let mut k = MachineKeys {
        krate: None,
        named: None,
        short: vec![],
        states_span: None,
        kinds: vec![],
        renames: vec![],
        any: None,
        awaited: false,
        world_field: None,
    };
    meta::parser(|m| {
        let id = m.path.get_ident().map(ToString::to_string).unwrap_or_default();
        match id.as_str() {
            "crate" => k.krate = Some(m.value()?.parse()?),
            "states" => {
                k.states_span = Some(m.path.span());
                if m.input.peek(Token![=]) {
                    k.short = values(m.value()?)?;
                } else {
                    let c;
                    parenthesized!(c in m.input);
                    k.named = Some(Punctuated::<Values, Token![,]>::parse_terminated(&c)?.into_iter().collect());
                }
            }
            "kinds" => {
                let c;
                parenthesized!(c in m.input);
                k.kinds.extend(Punctuated::<Values, Token![,]>::parse_terminated(&c)?);
            }
            "rename" => {
                let c;
                parenthesized!(c in m.input);
                k.renames.extend(Punctuated::<Rename, Token![,]>::parse_terminated(&c)?);
            }
            "awaited" => k.awaited = true,
            "any" => k.any = Some(m.value()?.parse()?),
            "state" => return Err(m.error("a typestate names its state parameters in `states(S = [..], A = [..])`, one array of values each")),
            "step" => return Err(m.error("a typestate's steps are its states' verbs, read by the machine (`AnyProbe`): it has no step enum to rename")),
            "world" if m.input.peek(Token![=]) => k.world_field = Some(m.value()?.parse()?),
            "world" => return Err(m.error("a typestate's world is the parameter bounded by `World`; `world = field` names the field that holds it when the struct's `Report` is written by hand")),
            _ => return Err(m.error(format!("unknown key `{id}`; a typestate's keys are states, kinds, rename, awaited, any, world = field, crate"))),
        }
        Ok(())
    })
    .parse2(attr)?;
    Ok(k)
}

/// The most combinations a typestate may have: each is a variant of its machine, and its
/// expansion grows with their number.
const MAX_COMBINATIONS: usize = 64;
/// The most `#[sut(state)]` blocks of one pattern (`part = 1..=MAX_PARTS`).
pub(crate) const MAX_PARTS: u32 = 8;
/// One combination of kinds: each kind parameter with its value, and the `#[cfg]`s that gate it.
type KindSet = (Vec<(Ident, Type)>, Vec<Attribute>);
/// A verb a kind may not meet: its name, its `#[cfg]`s, what it needs, and the groups it is in.
type Fallback = (String, Vec<Attribute>, Vec<String>, Vec<usize>);

/// The most verb groups of one block: group 0 needs nothing of the kind, each other group one
/// set of conditions on it (decided at each listed kind).
pub(crate) const MAX_SUBS: u32 = 8;

/// Replaces several type parameters at once.
struct SubstAll(Vec<(Ident, Type)>);
impl VisitMut for SubstAll {
    fn visit_type_mut(&mut self, t: &mut Type) {
        if let Type::Path(p) = t
            && p.qself.is_none()
            && let Some(id) = p.path.get_ident()
            && let Some((_, to)) = self.0.iter().find(|(f, _)| f == id)
        {
            *t = to.clone();
            return;
        }
        visit_mut::visit_type_mut(self, t);
    }
}
fn subst(t: &Type, map: &[(Ident, Type)]) -> Type {
    let mut t = t.clone();
    VisitMut::visit_type_mut(&mut SubstAll(map.to_vec()), &mut t);
    t
}
fn flat(t: &impl ToTokens) -> String {
    quote!(#t).to_string().replace(' ', "")
}

/// A type as a message shows it: the traits' paths dropped (`Probe<Anon, Raw, Host>`).
pub(crate) fn shown_without_crate_paths(t: &impl ToTokens) -> String {
    let f = flat(t);
    // The production world is named through the kit's hidden path; it reads as `Host`.
    let f = f
        .replace("::cleantest_contract::", "")
        .replace("cleantest_contract::", "")
        .replace("::cleantest::", "")
        .replace("__private::", "");
    f.replace(',', ", ")
}
