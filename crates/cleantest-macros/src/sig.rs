//! What a method's signature says before any type is asked: the shapes a script can never call
//! (a receiver a step cannot lend, an argument no script can write, an output that never
//! returns), told by syntax alone, and the rewriting every type the attributes emit needs
//! (`Self` named, lifetimes erased) so that a block which compiles without the attribute
//! compiles with it.

use core::slice;

use proc_macro2::Span;
use quote::ToTokens;
use syn::{
    Attribute, Error, FnArg, GenericArgument, Generics, Ident, Lifetime, Meta, PatType, Path, PathArguments, Receiver, Token, Type, TypeBareFn, TypeImplTrait, TypePtr, TypeReference, TypeTraitObject,
    WhereClause, WherePredicate, parse_quote, parse_quote_spanned,
    punctuated::Punctuated,
    spanned::Spanned,
    token::Comma,
    visit::{self, Visit},
    visit_mut::{self, VisitMut},
};
use thiserror::Error;

use crate::{errors::add_error, typestate::mentions};

/// A type as a message shows it.
pub(crate) fn shown(t: &impl ToTokens) -> String {
    let s = t.to_token_stream().to_string();
    let s = s
        .replace(" < ", "<")
        .replace("< ", "<")
        .replace(" >", ">")
        .replace(" ,", ",")
        .replace("& ", "&")
        .replace(" :: ", "::")
        .replace(":: ", "::");
    let s = s
        .replace("& '", "&'")
        .replace("' ", "'")
        .replace("( ", "(")
        .replace(" )", ")")
        .replace("* const", "*const")
        .replace("* mut", "*mut");
    let s = s.replace(" : ", ": ").replace(" ;", ";");
    // A space before `(` goes only after a name or a `>` (`fn(u32)`, `Pin<..>(`), never after
    // `=`, `,` or `->`.
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == ' ' && chars.peek() == Some(&'(') && out.chars().last().is_some_and(|p| p.is_alphanumeric() || p == '_' || p == '>') {
            continue;
        }
        out.push(c);
    }
    out
}

/// How a method takes its value.
pub(crate) enum Recv {
    /// `&self` (or `self: &Self`).
    Shared,
    /// `&mut self` (or `self: &mut Self`).
    Mut,
    /// `self` (or `self: Self`).
    Value,
    /// `self: Pin<&mut Self>`, `self: Box<Self>`, `self: Arc<Self>`: shown as written.
    Typed(String),
}

/// The receiver's kind.
pub(crate) fn receiver(r: &Receiver) -> Recv {
    if r.colon_token.is_none() {
        return match (&r.reference, r.mutability) {
            (Some(_), Some(_)) => Recv::Mut,
            (Some(_), None) => Recv::Shared,
            (None, _) => Recv::Value,
        };
    }
    match &*r.ty {
        Type::Reference(rr) if is_self(&rr.elem) => {
            if rr.mutability.is_some() {
                Recv::Mut
            } else {
                Recv::Shared
            }
        }
        t if is_self(t) => Recv::Value,
        t => Recv::Typed(format!("self: {}", shown(t))),
    }
}

fn is_self(t: &Type) -> bool {
    matches!(t, Type::Path(p) if p.qself.is_none() && p.path.is_ident("Self"))
}

/// Replaces `Self` by the impl's self type: in a type the attribute emits outside the type's own
/// impl, `Self` would name the step enum or nothing.
pub(crate) fn subst_self(t: &Type, self_ty: &Type) -> Type {
    struct S<'a>(&'a Type);
    impl VisitMut for S<'_> {
        fn visit_type_mut(&mut self, t: &mut Type) {
            if let Type::Path(p) = t
                && p.qself.is_none()
                && p.path.segments.first().is_some_and(|s| s.ident == "Self")
            {
                let st = self.0;
                if p.path.segments.len() == 1 {
                    *t = st.clone();
                    return;
                }
                let rest: Vec<_> = p.path.segments.iter().skip(1).collect();
                *t = parse_quote!(<#st>::#(#rest)::*);
                return;
            }
            visit_mut::visit_type_mut(self, t);
        }
    }
    let mut t = t.clone();
    S(self_ty).visit_type_mut(&mut t);
    t
}

/// Replaces every lifetime but `'static` by `to`, and gives every elided reference `to`.
pub(crate) fn erase_lifetimes(t: &Type, to: &Lifetime) -> Type {
    struct E<'a>(&'a Lifetime);
    impl VisitMut for E<'_> {
        fn visit_lifetime_mut(&mut self, l: &mut Lifetime) {
            if l.ident != "static" {
                *l = self.0.clone();
            }
        }
        fn visit_type_reference_mut(&mut self, r: &mut TypeReference) {
            if r.lifetime.is_none() {
                r.lifetime = Some(self.0.clone());
            }
            visit_mut::visit_type_reference_mut(self, r);
        }
        fn visit_type_trait_object_mut(&mut self, _: &mut TypeTraitObject) {
            // A trait object's own elided lifetimes (`dyn Fn(&T)`) are higher-ranked: left as written.
        }
        fn visit_type_bare_fn_mut(&mut self, _: &mut TypeBareFn) {}
    }
    let mut t = t.clone();
    E(to).visit_type_mut(&mut t);
    t
}

/// Replaces each of `from` by `'static` in `t` (an item's own lifetimes, for its `'static` impl).
pub(crate) fn static_lifetimes(t: &mut impl SubstituteLifetimes, from: &[Lifetime]) {
    struct L<'a>(&'a [Lifetime]);
    impl VisitMut for L<'_> {
        fn visit_lifetime_mut(&mut self, l: &mut Lifetime) {
            if self.0.iter().any(|f| f.ident == l.ident) {
                *l = Lifetime::new("'static", l.span());
            }
        }
    }
    t.substitute(&mut L(from));
}

/// An item whose lifetimes [`static_lifetimes`] rewrites.
pub(crate) trait SubstituteLifetimes {
    /// Runs `v` over the item.
    fn substitute(&mut self, v: &mut impl VisitMut);
}
impl SubstituteLifetimes for Type {
    fn substitute(&mut self, v: &mut impl VisitMut) {
        v.visit_type_mut(self);
    }
}
impl SubstituteLifetimes for WhereClause {
    fn substitute(&mut self, v: &mut impl VisitMut) {
        v.visit_where_clause_mut(self);
    }
}
impl SubstituteLifetimes for Generics {
    fn substitute(&mut self, v: &mut impl VisitMut) {
        v.visit_generics_mut(self);
    }
}

struct Has {
    reference: bool,
    lifetime: bool,
    trait_object: bool,
    bare_fn: bool,
    ptr: bool,
    impl_trait: bool,
    lifetimes: Vec<Lifetime>,
}
impl<'ast> Visit<'ast> for Has {
    fn visit_type_reference(&mut self, r: &'ast TypeReference) {
        self.reference = true;
        visit::visit_type_reference(self, r);
    }
    fn visit_lifetime(&mut self, l: &'ast Lifetime) {
        if l.ident != "static" {
            self.lifetime = true;
            self.lifetimes.push(l.clone());
        }
    }
    fn visit_type_trait_object(&mut self, t: &'ast TypeTraitObject) {
        self.trait_object = true;
        visit::visit_type_trait_object(self, t);
    }
    fn visit_type_bare_fn(&mut self, t: &'ast TypeBareFn) {
        self.bare_fn = true;
        visit::visit_type_bare_fn(self, t);
    }
    fn visit_type_ptr(&mut self, t: &'ast TypePtr) {
        self.ptr = true;
        visit::visit_type_ptr(self, t);
    }
    fn visit_type_impl_trait(&mut self, t: &'ast TypeImplTrait) {
        self.impl_trait = true;
        visit::visit_type_impl_trait(self, t);
    }
}
fn has(t: &Type) -> Has {
    let mut h = Has {
        reference: false,
        lifetime: false,
        trait_object: false,
        bare_fn: false,
        ptr: false,
        impl_trait: false,
        lifetimes: vec![],
    };
    h.visit_type(t);
    h
}

/// Whether `t` holds a reference or a lifetime other than `'static`.
pub(crate) fn has_borrow(t: &Type) -> bool {
    let h = has(t);
    h.reference || h.lifetime
}

/// A step's argument: what the step stores, and how the verb is given it.
pub(crate) enum ArgKind {
    /// `&T`: the step holds the owned form (`String` for `&str`), lent shared.
    Shared { inner: Type, owned: Type },
    /// `&mut T`: the verb is lent a fresh copy of the step's value.
    Mut { inner: Type, owned: Type },
    /// By value: the verb is given a copy of the step's value (or, in a typestate, the value
    /// read for this call).
    Value(Type),
}

/// The owned form a borrowed argument is stored as.
fn owned_of(inner: &Type, k: &Path) -> Type {
    match inner {
        Type::Path(p) if p.path.is_ident("str") => parse_quote!(#k::__private::String),
        Type::Slice(sl) => {
            let e = &sl.elem;
            parse_quote!(#k::__private::Vec<#e>)
        }
        Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Path") && p.path.segments.len() <= 3 => {
            parse_quote!(::std::path::PathBuf)
        }
        t => t.clone(),
    }
}

/// Where a method's types may name things a step cannot hold.
pub(crate) struct Scope<'a> {
    /// The traits path.
    pub(crate) k: &'a Path,
    /// The impl's own type parameters, which a non-generic step cannot name; empty where the
    /// step is read per call (a typestate's block).
    pub(crate) own: &'a [Ident],
    /// The world parameter, if the impl is generic over one.
    pub(crate) world: Option<&'a Ident>,
    /// The impl's own lifetime parameters.
    pub(crate) impl_lifetimes: &'a [Lifetime],
}

/// Why no step can pass an argument; its text completes the sentence "`verb` is no step: …".
#[derive(Debug, Error)]
pub(crate) enum Unscriptable {
    /// The argument is an `impl Trait`.
    #[error("its argument `{name}` is an `impl Trait`, which has no type a step can store (a function is not data: perform the step in code)")]
    ImplTrait { name: String },
    /// The argument is a trait object.
    #[error("its argument `{name}` is `{ty}`, a trait object, which no script can write (perform the step in code)")]
    TraitObject { name: String, ty: String },
    /// The argument is a function.
    #[error("its argument `{name}` is `{ty}`, a function, which no script can write (perform the step in code)")]
    Function { name: String, ty: String },
    /// The argument is a raw pointer.
    #[error("its argument `{name}` is `{ty}`, a pointer, which no script can write")]
    Pointer { name: String, ty: String },
    /// The argument names the impl's world parameter.
    #[error("its argument `{name}` names the world `{world}`, which is the SUT's door to the outside and never a step's value")]
    NamesWorld { name: String, world: String },
    /// The argument names another parameter of the impl.
    #[error("its argument `{name}` names a parameter of the impl, and the step enum `#[sut]` writes is not generic over it")]
    NamesImplParam { name: String },
    /// The argument borrows for one of the type's own lifetimes.
    #[error("its argument `{name}` borrows for `{lifetime}`, the type's own lifetime, which no step's value lives for")]
    OwnLifetime { name: String, lifetime: String },
    /// The argument is a `'static` borrow.
    #[error("its argument `{name}` is `{ty}`, a borrow that must outlive the step, and a step lends its argument for the call only: take `{lent}`")]
    StaticBorrow { name: String, ty: String, lent: String },
    /// The argument is a borrow of a type that itself borrows.
    #[error("its argument `{name}` is `{ty}`, which holds a borrow inside a borrow, so a step cannot own it")]
    BorrowInBorrow { name: String, ty: String },
    /// The argument's type holds a borrow.
    #[error("its argument `{name}` is `{ty}`, which holds a borrow, so a step cannot own it")]
    HoldsBorrow { name: String, ty: String },
}

/// Returns an argument's kind.
///
/// # Errors
///
/// Returns why no step can pass the argument.
pub(crate) fn arg_kind(name: &str, ty: &Type, sc: &Scope<'_>) -> Result<ArgKind, Unscriptable> {
    let h = has(ty);
    let t = shown(ty);
    let name = name.to_owned();
    if h.impl_trait {
        return Err(Unscriptable::ImplTrait { name });
    }
    if h.trait_object {
        return Err(Unscriptable::TraitObject { name, ty: t });
    }
    if h.bare_fn {
        return Err(Unscriptable::Function { name, ty: t });
    }
    if h.ptr {
        return Err(Unscriptable::Pointer { name, ty: t });
    }
    if let Some(w) = sc.world
        && mentions(ty, slice::from_ref(w))
    {
        return Err(Unscriptable::NamesWorld { name, world: w.to_string() });
    }
    if mentions(ty, sc.own) {
        return Err(Unscriptable::NamesImplParam { name });
    }
    if let Some(l) = h.lifetimes.iter().find(|l| sc.impl_lifetimes.iter().any(|i| i.ident == l.ident)) {
        return Err(Unscriptable::OwnLifetime { name, lifetime: l.to_string() });
    }
    match ty {
        Type::Reference(r) => {
            if r.lifetime.as_ref().is_some_and(|l| l.ident == "static") {
                let mut lent = r.clone();
                lent.lifetime = None;
                return Err(Unscriptable::StaticBorrow {
                    name,
                    ty: t,
                    lent: shown(&Type::Reference(lent)),
                });
            }
            if has_borrow(&r.elem) {
                return Err(Unscriptable::BorrowInBorrow { name, ty: t });
            }
            let inner = (*r.elem).clone();
            let owned = owned_of(&inner, sc.k);
            if r.mutability.is_some() {
                Ok(ArgKind::Mut { inner, owned })
            } else {
                Ok(ArgKind::Shared { inner, owned })
            }
        }
        t if h.reference => Err(Unscriptable::HoldsBorrow { name, ty: shown(t) }),
        t => Ok(ArgKind::Value(erase_lifetimes(t, &Lifetime::new("'static", Span::call_site())))),
    }
}

/// The refusal of a verb named by a word of the scenario language: `lead` says which method,
/// `what` what the word means.
pub(crate) fn step_word_refusal(lead: &str, verb: &str, what: &str) -> String {
    format!(
        "{lead} `{verb}` is a word of the scenario language ({what}), so a step naming it is read as that word, never as this method. A step's name is its method's name (no key renames a step), so remove `#[verb]` and make this call from a step in code"
    )
}

/// The words of the scenario language a step reads in a verb's place, each with what it is.
pub(crate) const STEP_WORDS: &[(&str, &str)] = &[
    ("expect", "`- expect:` is a checkpoint"),
    ("await", "`- await:` waits for a step in flight"),
    ("out", "`out:` is a step's output"),
    ("as", "`as:` names a step"),
    ("expect_error", "`expect_error:` is a step's refusal"),
    ("eventually", "`eventually:` is a checkpoint's window"),
    ("consistently", "`consistently:` is a checkpoint's window"),
    ("allocs", "`allocs:` is reserved for the world's allocation count"),
];

/// Whether `t` is `Result<T, E>` written in full: its `T` and `E`.
pub(crate) fn full_result(t: &Type) -> Option<(Type, Type)> {
    let Type::Path(p) = t else { return None };
    let last = p.path.segments.last()?;
    if last.ident != "Result" {
        return None;
    }
    let PathArguments::AngleBracketed(a) = &last.arguments else { return None };
    match (a.args.first(), a.args.get(1), a.args.len()) {
        (Some(GenericArgument::Type(ok)), Some(GenericArgument::Type(err)), 2) => Some((ok.clone(), err.clone())),
        _ => None,
    }
}

/// Whether `t` is a path ending in `Result` that is not written in full (`io::Result<T>`).
pub(crate) fn alias_result(t: &Type) -> bool {
    matches!(t, Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Result")) && full_result(t).is_none()
}

/// The predicate "`t` reports", for a `where` clause: references peeled (a reference reports as
/// its referent), and any lifetime left made higher-ranked.
pub(crate) fn report_bound(t: &Type, k: &Path) -> WherePredicate {
    let mut t = t;
    while let Type::Reference(r) = t {
        t = &r.elem;
    }
    if has_borrow(t) {
        let l = Lifetime::new("'__cleantest_l", Span::call_site());
        let e = erase_lifetimes(t, &l);
        parse_quote!(for<'__cleantest_l> #e: #k::Report)
    } else {
        parse_quote!(#t: #k::Report)
    }
}

/// A method's typed arguments, past its receiver.
pub(crate) fn typed_args(inputs: &Punctuated<FnArg, Comma>) -> Vec<&PatType> {
    inputs.iter().filter_map(|a| if let FnArg::Typed(t) = a { Some(t) } else { None }).collect()
}

/// Whether a path names the mark: `verb`, or any path ending in it (`cleantest_contract::verb`).
fn is_mark(p: &Path) -> bool {
    p.segments.last().is_some_and(|s| s.ident == "verb")
}

/// Reads a method's `#[verb]` mark: `None` when unmarked, else the `#[cfg]` its step takes (a
/// mark written `#[cfg_attr(pred, verb)]` makes a step under `pred` of a method that is always
/// there). The mark stays on the method, rewritten `#[verb(__in_sut)]` at the path the author
/// wrote, so the attribute resolves (its import is used) and returns the method unchanged.
/// `#[verb(..)]` with arguments, and a `#[sut(..)]` on a method, are errors at the attribute.
pub(crate) fn take_verb_mark(attrs: &mut Vec<Attribute>) -> syn::Result<Option<Vec<Attribute>>> {
    let mut marked = None::<Vec<Attribute>>;
    let mut err: Option<Error> = None;
    let mut out = Vec::with_capacity(attrs.len());
    for a in attrs.drain(..) {
        if is_mark(a.path()) {
            match &a.meta {
                Meta::Path(_) => {}
                Meta::List(l) if l.tokens.to_string() == "__in_sut" => {}
                _ => add_error(&mut err, Error::new_spanned(&a, "`#[verb]` takes no arguments: it marks a method of a `#[sut]` block as a step")),
            }
            let p = a.path().clone();
            marked.get_or_insert_with(Vec::new);
            out.push(parse_quote_spanned!(a.span()=> #[#p(__in_sut)]));
        } else if a.path().is_ident("sut") {
            add_error(
                &mut err,
                Error::new_spanned(
                    &a,
                    "`#[sut(..)]` goes on the impl block or the struct, never on a method: a method is a step when marked `#[verb]`, and an unmarked method is left as written",
                ),
            );
        } else if a.path().is_ident("cfg_attr")
            && let Meta::List(l) = &a.meta
            && let Ok(items) = l.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            && items.iter().skip(1).any(|m| is_mark(m.path()))
        {
            let mut it = items.into_iter();
            let pred = it.next().expect("invariant: a `cfg_attr` holding a mark has a predicate before it");
            let (marks, rest): (Vec<Meta>, Vec<Meta>) = it.partition(|m| is_mark(m.path()));
            if !rest.is_empty() {
                out.push(parse_quote_spanned!(a.span()=> #[cfg_attr(#pred, #(#rest),*)]));
            }
            let p = marks[0].path().clone();
            out.push(parse_quote_spanned!(a.span()=> #[#p(__in_sut)]));
            marked.get_or_insert_with(Vec::new).push(parse_quote!(#[cfg(#pred)]));
        } else {
            out.push(a);
        }
    }
    *attrs = out;
    match err {
        Some(e) => Err(e),
        None => Ok(marked),
    }
}
