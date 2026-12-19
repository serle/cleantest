//! `#[inline]` on every function a macro writes, so a SUT's release rlib keeps none of them.

use proc_macro2::TokenStream as Ts;
use quote::quote;
use syn::{
    File, ImplItemFn, ItemFn, ItemMacro, parse_quote, parse2,
    visit_mut::{self, VisitMut},
};

/// Marks every function of the items inside `__sim! { … }` `#[inline]`: a release build
/// instantiates an `#[inline]` function only where it is called, so the SUT's own crate holds
/// none of the test world's code, whatever features a workspace build unifies.
pub(super) fn inline_all(ts: Ts) -> Ts {
    let Ok(mac) = parse2::<ItemMacro>(ts.clone()) else { return ts };
    let inner = inline_file(mac.mac.tokens.clone());
    let path = &mac.mac.path;
    quote!(#path! { #inner })
}

/// Marks every function of generated items `#[inline]` (never the user's own items): a release
/// build instantiates an `#[inline]` function only where it is called, so a SUT's rlib keeps no
/// function a cleantest attribute or derive writes.
pub(super) fn inline_file(ts: Ts) -> Ts {
    struct Inline;
    impl VisitMut for Inline {
        fn visit_impl_item_fn_mut(&mut self, f: &mut ImplItemFn) {
            if !f.attrs.iter().any(|a| a.path().is_ident("inline")) {
                f.attrs.push(parse_quote!(#[inline]));
            }
            visit_mut::visit_impl_item_fn_mut(self, f);
        }
        fn visit_item_fn_mut(&mut self, f: &mut ItemFn) {
            if !f.attrs.iter().any(|a| a.path().is_ident("inline")) {
                f.attrs.push(parse_quote!(#[inline]));
            }
            visit_mut::visit_item_fn_mut(self, f);
        }
    }
    let Ok(mut file) = parse2::<File>(ts.clone()) else { return ts };
    VisitMut::visit_file_mut(&mut Inline, &mut file);
    quote!(#file)
}
