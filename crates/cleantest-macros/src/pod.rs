//! `#[derive(PodFields)]`: a plain-old-data type's field layout.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Ts;
use quote::quote;
use syn::{Attribute, Data, DeriveInput, Error, Fields, parenthesized, parse_macro_input, spanned::Spanned, token::Paren};

use crate::{inline::inline_file, report::container};

/// Every word of the type's `#[repr(..)]` attributes, in order: `#[repr(C, align(8))]` gives
/// `C` and `align`. A malformed `repr` is an error at it.
pub(super) fn repr_of(attrs: &[Attribute]) -> syn::Result<Vec<String>> {
    let mut words = vec![];
    for a in attrs.iter().filter(|a| a.path().is_ident("repr")) {
        a.parse_nested_meta(|m| {
            if let Some(i) = m.path.get_ident() {
                words.push(i.to_string());
            }
            // `align(8)` and `packed(2)` carry an argument; it does not change what the
            // derive checks, so it is read and passed over.
            if m.input.peek(Paren) {
                let arg;
                parenthesized!(arg in m.input);
                arg.parse::<Ts>()?;
            }
            Ok(())
        })?;
    }
    Ok(words)
}

pub(super) fn pod_impl(input: &DeriveInput) -> syn::Result<Ts> {
    let c = container(&input.attrs)?;
    let k = &c.krate;
    let name = &input.ident;
    let repr = repr_of(&input.attrs)?;
    let has = |w: &str| repr.iter().any(|r| r == w);
    let layout = match &input.data {
        Data::Struct(s) => {
            if !has("C") {
                return Err(Error::new(name.span(), "PodFields needs #[repr(C)] on a struct"));
            }
            let Fields::Named(n) = &s.fields else {
                return Err(Error::new(name.span(), "PodFields needs named fields"));
            };
            let fs = n.named.iter().map(|f| {
                let id = f.ident.as_ref().expect("invariant: a field of `Fields::Named` has an ident");
                let ty = &f.ty;
                let s = id.to_string();
                let l = if s.starts_with('_') {
                    quote!(#k::PodLayout::Reserved(::core::mem::size_of::<#ty>() as u32))
                } else {
                    quote!(<#ty as #k::PodFields>::POD_LAYOUT)
                };
                quote!(#k::PodField::new(#s, ::core::mem::offset_of!(#name, #id) as u32, #l))
            });
            quote!(#k::PodLayout::Struct(&[#(#fs),*]))
        }
        Data::Enum(e) => {
            let size: u8 = match repr.iter().find_map(|r| match r.as_str() {
                "u8" => Some(1),
                "u16" => Some(2),
                "u32" => Some(4),
                _ => None,
            }) {
                Some(size) => size,
                None => return Err(Error::new(name.span(), "PodFields needs #[repr(u8)], #[repr(u16)] or #[repr(u32)] on an enum")),
            };
            let vs = e.variants.iter().map(|v| {
                let vn = &v.ident;
                let s = vn.to_string();
                quote!((#s, #name::#vn as u64))
            });
            quote!(#k::PodLayout::Enum { size: #size, variants: &[#(#vs),*] })
        }
        Data::Union(u) => return Err(Error::new(u.union_token.span(), "PodFields cannot be derived for a union")),
    };
    Ok(quote! {
        #[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
        impl #k::PodFields for #name { const POD_LAYOUT: #k::PodLayout = #layout; }
        #[automatically_derived]
        #[allow(deprecated, reason = "the generated item names the user's type, which may be deprecated")]
        impl #k::Report for #name {
            fn report(&self, out: #k::Sink<'_>) { out.pod(self) }
        }
    })
}

/// The body of `derive_pod_fields`.
pub(crate) fn expand(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    pod_impl(&input).map(inline_file).unwrap_or_else(Error::into_compile_error).into()
}
