//! `#[isolated_test]`: a `#[test]` whose body runs in a process of its own.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Ts;
use quote::quote;
use syn::{Attribute, Error, Ident, ItemFn, ReturnType, Visibility, parse_macro_input, spanned::Spanned};

use crate::paths::traits_path;

pub(super) fn isolated_test_impl(attr: Ts, f: ItemFn) -> syn::Result<Ts> {
    if !attr.is_empty() {
        return Err(Error::new(attr.span(), "#[isolated_test] takes no keys"));
    }
    let sig = &f.sig;
    let mut errors = Vec::new();
    if sig.asyncness.is_some() {
        errors.push(Error::new(
            sig.asyncness.span(),
            "an #[isolated_test] function is not `async`: its body runs as a plain `fn()` in a process of its own",
        ));
    }
    if !sig.inputs.is_empty() {
        errors.push(Error::new(sig.inputs.span(), "an #[isolated_test] function takes no arguments"));
    }
    if !sig.generics.params.is_empty() || sig.generics.where_clause.is_some() {
        errors.push(Error::new(sig.generics.span(), "an #[isolated_test] function is not generic"));
    }
    if let ReturnType::Type(_, t) = &sig.output {
        errors.push(Error::new(
            t.span(),
            "an #[isolated_test] function returns `()`: a failure is a panic, which the isolated process reports",
        ));
    }
    if sig.unsafety.is_some() || sig.constness.is_some() || sig.abi.is_some() {
        errors.push(Error::new(sig.fn_token.span(), "an #[isolated_test] function is a plain `fn`: not `unsafe`, `const` or `extern`"));
    }
    if let Some(mut e) = errors.pop() {
        for other in errors {
            e.combine(other);
        }
        return Err(e);
    }
    let t = traits_path();
    let name = &sig.ident;
    let vis = &f.vis;
    // A lint attribute goes on the body it is about; every other (`#[should_panic]`, `#[ignore]`,
    // a doc comment) on the test.
    let lint = |a: &Attribute| ["allow", "expect", "deny", "warn", "forbid"].iter().any(|l| a.path().is_ident(l));
    let attrs: Vec<_> = f.attrs.iter().filter(|a| !lint(a)).collect();
    let mut body = f.clone();
    body.attrs.retain(lint);
    body.vis = Visibility::Inherited;
    body.sig.ident = Ident::new("__isolated_body", name.span());
    Ok(quote! {
        #[::core::prelude::v1::test]
        #(#attrs)*
        #vis fn #name() {
            #body
            #[#t::__private::linkme::distributed_slice(#t::__private::isolated::TESTS)]
            #[linkme(crate = #t::__private::linkme)]
            static __ISOLATED: #t::__private::isolated::Entry = #t::__private::isolated::entry(
                #t::__private::verb_test_name(::core::concat!(::core::module_path!(), "::", ::core::stringify!(#name))),
                __isolated_body,
            );
            #t::__private::isolated::run(&__ISOLATED);
        }
    })
}

/// The body of `isolated_test`.
pub(crate) fn expand(attr: TokenStream, item: TokenStream) -> TokenStream {
    let f = parse_macro_input!(item as ItemFn);
    isolated_test_impl(attr.into(), f).unwrap_or_else(Error::into_compile_error).into()
}
