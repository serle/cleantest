//! `#[verb]`: the mark `#[sut]` reads on a method; on a free function taking a child's world, a
//! child's entry; an error anywhere else.

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as Ts};
use quote::{format_ident, quote};
use syn::{Error, FnArg, ImplItemFn, ItemFn, ReturnType, Type, parse2};

use crate::paths::traits_path;

/// What a method outside a `#[sut]` block, or any other item, is told.
const NOT_IN_SUT: &str = "`#[verb]` belongs on a method of a `#[sut]` or `#[sut(state)]` impl block, written `verb` (or a path ending in `verb`): `#[sut]` reads the mark by that name, so a renamed import is not read. Put `#[sut]` on the impl block, write the mark `#[verb]`, or remove it (a free function is never a step)";
/// What a free function of the wrong shape is told.
const SHAPE: &str = "a free `#[verb]` is a child's entry: it takes the child's world and returns what the child reports, `fn name(w: SimWorld) -> R` with `R: Report`, neither `async`, `unsafe` nor generic (a free function is never a step)";

/// The body of `verb`.
pub(crate) fn expand(attr: TokenStream, item: TokenStream) -> TokenStream {
    if attr.to_string() == "__in_sut" {
        return item;
    }
    let item = Ts::from(item);
    let out = match parse2::<ItemFn>(item.clone()) {
        Ok(f) if !f.sig.inputs.iter().any(|a| matches!(a, FnArg::Receiver(_))) => {
            if attr.is_empty() {
                entry(&f)
            } else {
                Err(Error::new(
                    Ts::from(attr).into_iter().next().map_or_else(Span::call_site, |t| t.span()),
                    "`#[verb]` on a free function takes no argument",
                ))
            }
        }
        Ok(f) => Err(Error::new(f.sig.ident.span(), NOT_IN_SUT)),
        Err(_) => Err(Error::new(parse2::<ImplItemFn>(item.clone()).map_or_else(|_| Span::call_site(), |f| f.sig.ident.span()), NOT_IN_SUT)),
    };
    out.unwrap_or_else(|e| {
        let e = e.into_compile_error();
        quote!(#item #e)
    })
    .into()
}

/// A free `fn name(w: SimWorld) -> R`: in a test build, a unit struct `name` implementing `Verb`
/// (callable as the function through `Deref`) and the hidden, ignored test entry `__verb_name` a
/// child runs; in a production build, the function as written.
fn entry(f: &ItemFn) -> syn::Result<Ts> {
    let sig = &f.sig;
    let world = match (sig.inputs.len(), sig.inputs.first()) {
        (1, Some(FnArg::Typed(t))) if is_sim_world(&t.ty) => &t.ty,
        _ => return Err(Error::new(sig.ident.span(), SHAPE)),
    };
    if sig.asyncness.is_some() || !sig.generics.params.is_empty() || sig.unsafety.is_some() {
        return Err(Error::new(sig.ident.span(), SHAPE));
    }
    let t = traits_path();
    let name = &sig.ident;
    let vis = &f.vis;
    let attrs = &f.attrs;
    let body = &f.block;
    let args = &sig.inputs;
    let ret = match &sig.output {
        ReturnType::Default => quote!(()),
        ReturnType::Type(_, ty) => quote!(#ty),
    };
    let inner = format_ident!("__verb_fn_{}", name);
    let test = format_ident!("__verb_{}", name);
    let test_name = test.to_string();
    let doc = format!("The verb `{name}`: a child's entry (`w.child(..).spawn({name})`), callable as the function.");
    Ok(quote! {
        #t::__verb_gate! {
            [ #f ]
            [
                #(#attrs)*
                #[doc(hidden)]
                #vis fn #inner(#args) -> #ret #body

                #[doc = #doc]
                #[expect(non_camel_case_types, reason = "a verb's struct is named as its function, so `spawn(create)` reads as the call")]
                #[derive(Clone, Copy, Debug)]
                #vis struct #name;

                impl ::core::ops::Deref for #name {
                    type Target = fn(#world) -> #ret;
                    fn deref(&self) -> &Self::Target {
                        const F: fn(#world) -> #ret = #inner;
                        &F
                    }
                }

                impl #t::Verb for #name {
                    const ENTRY: &'static str = #t::__private::verb_test_name(::core::concat!(::core::module_path!(), "::", #test_name));
                    type Out = #ret;
                    fn run(world: #t::SimWorld) -> #ret {
                        #inner(world)
                    }
                }

                #[doc(hidden)]
                #[test]
                #[ignore = "a child's verb entry: `spawn` runs it in a child process"]
                fn #test() {
                    #t::__private::verb_entry::<#name>();
                }
            ]
        }
    })
}

/// Whether `ty` names the test world: a path ending in `SimWorld`.
fn is_sim_world(ty: &Type) -> bool {
    matches!(ty, Type::Path(p) if p.qself.is_none() && p.path.segments.last().is_some_and(|s| s.ident == "SimWorld" && s.arguments.is_empty()))
}
