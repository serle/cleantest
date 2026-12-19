//! `#[sim_test]`: a `#[test]` that runs an `async fn` on cleantest's `Sim`, its time a `SimClock`.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Ts;
use quote::{format_ident, quote};
use syn::{Error, ItemFn, MetaNameValue, Path, Visibility, parse_macro_input, parse_quote, parse2, spanned::Spanned};

/// The path `#[sim_test]`'s expansion names `cleantest` by: `cleantest` alone re-exports it, so
/// the expansion's crate depends on it (inside `cleantest` too, through its `extern crate self`).
fn cleantest_path() -> Path {
    parse_quote!(::cleantest)
}

pub(super) fn sim_test_impl(attr: Ts, f: ItemFn) -> syn::Result<Ts> {
    let c = cleantest_path();
    let mut start = quote!(#c::SimClock::at_zero());
    if !attr.is_empty() {
        let nv: MetaNameValue = parse2(attr)?;
        if !nv.path.is_ident("at") {
            return Err(Error::new(nv.path.span(), "the one key of #[sim_test] is `at = \"<RFC 3339>\"`"));
        }
        let e = &nv.value;
        start = quote!(#c::SimClock::at(#e));
    }
    if f.sig.asyncness.is_none() {
        return Err(Error::new(f.sig.fn_token.span(), "#[sim_test] runs an `async fn t(sim: Sim)`"));
    }
    if f.sig.inputs.len() != 1 {
        return Err(Error::new(f.sig.inputs.span(), "a #[sim_test] function takes one argument, the executor: `sim: Sim`"));
    }
    let name = &f.sig.ident;
    let vis = &f.vis;
    let attrs = &f.attrs;
    let mut inner = f.clone();
    inner.attrs.clear();
    inner.vis = Visibility::Inherited;
    inner.sig.ident = format_ident!("__sim_body");
    Ok(quote! {
        #[::core::prelude::v1::test]
        #(#attrs)*
        #vis fn #name() {
            #inner
            #c::Sim::run(#start, __sim_body);
        }
    })
}

/// The body of `sim_test`.
pub(crate) fn expand(attr: TokenStream, item: TokenStream) -> TokenStream {
    let f = parse_macro_input!(item as ItemFn);
    sim_test_impl(attr.into(), f).unwrap_or_else(Error::into_compile_error).into()
}
