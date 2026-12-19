//! `invariants!`: a type's checks as its `Invariants` table.

use proc_macro::TokenStream;
use proc_macro2::Span;
use quote::quote;
use syn::{
    Error, Generics, Path, Token, Type,
    parse::{Parse, ParseStream},
    parse_macro_input, parse_quote,
    punctuated::Punctuated,
    spanned::Spanned,
};

use crate::{errors::add_error, paths::traits_path};

/// `invariants!(Bank: range_is_ordered, checks::ordered)` or, for a generic type,
/// `invariants!(impl<W: World, const N: usize> Pool<W, N>: bounded)`: writes the
/// type's `Invariants` table, each check named after its function's last path segment.
pub(super) struct InvariantsInput {
    pub(super) generics: Generics,
    pub(super) ty: Type,
    pub(super) checks: Vec<Path>,
}

impl Parse for InvariantsInput {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let generics = if input.peek(Token![impl]) {
            input.parse::<Token![impl]>()?;
            input.parse::<Generics>()?
        } else {
            Generics::default()
        };
        let ty: Type = input.parse()?;
        input
            .parse::<Token![:]>()
            .map_err(|e| Error::new(e.span(), "expected `:` after the type: `invariants!(Type: check, …)` or `invariants!(impl<…> Type<…>: check, …)`"))?;
        let checks = Punctuated::<Path, Token![,]>::parse_terminated(input)?;
        if checks.is_empty() {
            return Err(Error::new(Span::call_site(), "name at least one check: `invariants!(Type: check, …)`"));
        }
        Ok(Self {
            generics,
            ty,
            checks: checks.into_iter().collect(),
        })
    }
}

/// The body of `invariants`.
pub(crate) fn expand(input: TokenStream) -> TokenStream {
    let InvariantsInput { generics, ty, checks } = parse_macro_input!(input as InvariantsInput);
    let krate = traits_path();
    let mut names: Vec<String> = Vec::new();
    let mut err: Option<Error> = None;
    for c in &checks {
        let n = c.segments.last().map(|s| s.ident.to_string()).unwrap_or_default();
        if names.contains(&n) {
            add_error(
                &mut err,
                Error::new(c.span(), format!("two checks are named `{n}`: an invariant's name is its function's name, so each must be different")),
            );
        }
        names.push(n);
    }
    if let Some(e) = err {
        return e.to_compile_error().into();
    }
    // A table is `'static`, so its type is: each type parameter gets `'static` here, and the
    // author writes only the bounds the checks need (`impl<T: Ord> Bag<T>`).
    let mut generics = generics;
    for p in generics.type_params_mut() {
        p.bounds.push(parse_quote!('static));
    }
    let (ig, _, wc) = generics.split_for_impl();
    quote! {
        impl #ig #krate::Invariants for #ty #wc {
            const INVARIANTS: &'static [#krate::Invariant<Self>] = &[#((#names, #checks)),*];
        }
    }
    .into()
}
