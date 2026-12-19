//! `#[sut]`'s front: the attribute a production build expands, and the analysis a test build
//! runs through `__sut_expand!`.

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as Ts, TokenTree};
use quote::{quote, quote_spanned};
use syn::{Error, Ident, ItemImpl, ItemStruct, parse2};

use crate::{
    composite::composite,
    inline::inline_file,
    paths::{Via, reached_via, via},
    sut::{
        parts::{at_user, attr_values, krate_of, without_sut_attrs},
        sut_impl,
    },
    typestate::{block::state_block, machine::machine},
};

/// The marker token of a `#[sut]` reached through `cleantest-contract`.
const HERE: &str = "__cleantest_here";
/// The marker token of a `#[sut]` reached through `cleantest`.
const HERE_VIA_CLEANTEST: &str = "__cleantest_here_via_cleantest";

/// The body of `sut`.
pub(crate) fn expand(attr: TokenStream, item: TokenStream) -> TokenStream {
    // Everything `#[sut]` writes is for tests. This front does no analysis: it
    // hands the item as written (its `#[verb]` marks removed) and the item as given to
    // `__scripted!`, whose production arm keeps the first and whose test arm (`sim`) calls
    // `__sut_expand!` on the second. A production build pays one parse of the item.
    let attr = Ts::from(attr);
    let item = Ts::from(item);
    let kept = without_sut_attrs(item.clone());
    let k = match krate_of(&attr) {
        Ok(k) => k,
        Err(e) => return e.into_compile_error().into(),
    };
    // A token made here, so the expansion's own context (where `#[sut]`'s output always
    // resolved) reaches `__sut_expand!` through the `macro_rules!`; its name carries the crate
    // `#[sut]` was reached through, which `__sut_expand!`, always reached through
    // `cleantest-contract`, cannot know.
    let here = Ident::new(if reached_via() == Via::Cleantest { HERE_VIA_CLEANTEST } else { HERE }, Span::call_site());
    let used = attr_values(&attr);
    quote_spanned!(Span::call_site()=> #k::__scripted! { [#kept] [#attr] [#here #item] } #used).into()
}

/// The body of `__sut_expand`.
pub(crate) fn expand_body(input: TokenStream) -> TokenStream {
    let mut it = Ts::from(input).into_iter();
    let Some(TokenTree::Group(g)) = it.next() else {
        return Error::new(Span::call_site(), "`__sut_expand!`: expected `[attr] item`").into_compile_error().into();
    };
    let attr = g.stream();
    // `__scripted!` is a `macro_rules!`, so this macro's call site carries cleantest-contract'
    // hygiene: what it writes resolves where `#[sut]`'s own output did, at the token `#[sut]`
    // made.
    let (user, reached) = match it.next() {
        Some(TokenTree::Ident(i)) if i == HERE => (i.span(), Via::Contract),
        Some(TokenTree::Ident(i)) if i == HERE_VIA_CLEANTEST => (i.span(), Via::Cleantest),
        _ => return Error::new(Span::call_site(), "`__sut_expand!`: expected `[attr] __cleantest_here item`").into_compile_error().into(),
    };
    via(reached, || expand_given(attr, user, it.collect()))
}

/// `__sut_expand!`'s expansion of `item`, under the attribute `attr`, for the user's token at `user`.
fn expand_given(attr: Ts, user: Span, item: Ts) -> TokenStream {
    let words: Vec<String> = attr.clone().into_iter().filter_map(|t| if let TokenTree::Ident(i) = t { Some(i.to_string()) } else { None }).collect();
    let out = if let Ok(i) = parse2::<ItemImpl>(item.clone()) {
        // A typestate's block says so, `#[sut(state)]`; plain `#[sut]` is an
        // ordinary SUT's, whatever its self type (`impl Ring<u64>`).
        if words.first().is_some_and(|w| w == "state") { state_block(attr, i) } else { sut_impl(attr, i) }
    } else if let Ok(st) = parse2::<ItemStruct>(item.clone()) {
        if words.iter().any(|w| w == "states") {
            machine(attr, st)
        } else {
            composite(attr, st).map(inline_file)
        }
    } else {
        Err(Error::new(
            Span::call_site(),
            "#[sut] goes on a type's own impl block, or on a struct whose fields are SUTs (a composite)",
        ))
    };
    let out = match out {
        Ok(out) => out,
        Err(e) => {
            let kept = without_sut_attrs(item);
            let e = e.into_compile_error();
            quote!(#kept #e)
        }
    };
    at_user(out, user).into()
}
