//! The tests `#[each_file]` stamps: one per scenario file, a module per subdirectory.

use std::{collections::BTreeMap, path::Path};

use proc_macro2::{Span, TokenStream as Ts};
use quote::quote;
use syn::{Attribute, Error, FnArg, Ident, Type};

use crate::each_file::listing::{Listing, ident_of};

/// How each stamped test is written: `#[test] fn t()` for a plain function; for an `async fn`,
/// the executor attributes written under `#[each_file]` (`#[tokio::test]`,
/// `#[cleantest::sim_test]`), the function's arguments after the scenario passed through, and
/// the call awaited.
pub(super) struct Stamp {
    pub(super) attrs: Vec<Attribute>,
    pub(super) is_async: bool,
    pub(super) extra: Vec<FnArg>,
    pub(super) names: Vec<Ts>,
}

/// What every level of the walk shares: the function each test calls, its scenario type, the
/// span errors point at, and how a test is written.
pub(super) struct Walk<'a> {
    pub(super) fname: &'a Ident,
    pub(super) ty: &'a Type,
    pub(super) span: Span,
    pub(super) stamp: &'a Stamp,
}

/// The tests for listing `l` (the directory `rel`, at `abs`), `depth` modules below the
/// function's own.
///
/// # Errors
///
/// A file or directory name that is no test name, and two that make the same name, are errors
/// at the walk's span.
pub(super) fn tests_of(l: &Listing, rel: &str, abs: &Path, depth: usize, w: &Walk<'_>) -> syn::Result<Ts> {
    let Walk { fname, ty, span, stamp: st } = *w;
    let mut seen = BTreeMap::new();
    let mut items = vec![];
    let ups: Ts = (0..=depth).map(|_| quote!(super::)).collect();
    for file in &l.files {
        let stem = file.trim_end_matches(".yaml");
        let id = ident_of(stem, span)?;
        if let Some(prev) = seen.insert(id.clone(), file.clone()) {
            return Err(Error::new(span, format!("`{rel}/{prev}` and `{rel}/{file}` both make the test name `{id}`; rename one")));
        }
        let tid = Ident::new(&id, span);
        let path = format!("{rel}/{file}");
        let full = abs.join(file).to_string_lossy().into_owned();
        let check: Ts = (0..depth).map(|_| quote!(super::)).collect();
        let Stamp { attrs, extra, names, .. } = st;
        items.push(if st.is_async {
            quote! {
                #(#attrs)*
                async fn #tid(#(#extra),*) {
                    // Rebuild when this file changes; its text is read again at run time.
                    const _: &str = ::core::include_str!(#full);
                    #check __cleantest_listing();
                    #ups #fname(<#ty>::__each_file(#path) #(, #names)*).await;
                }
            }
        } else {
            quote! {
                #[::core::prelude::v1::test]
                fn #tid() {
                    // Rebuild when this file changes; its text is read again at run time.
                    const _: &str = ::core::include_str!(#full);
                    #check __cleantest_listing();
                    #ups #fname(<#ty>::__each_file(#path));
                }
            }
        });
    }
    for (d, sub) in &l.dirs {
        if sub.files.is_empty() && sub.dirs.is_empty() {
            continue;
        }
        let id = ident_of(d, span)?;
        if let Some(prev) = seen.insert(id.clone(), d.clone()) {
            return Err(Error::new(span, format!("`{rel}/{prev}` and the directory `{rel}/{d}` both make the name `{id}`; rename one")));
        }
        let mid = Ident::new(&id, span);
        let inner = tests_of(sub, &format!("{rel}/{d}"), &abs.join(d), depth + 1, w)?;
        items.push(quote! {
            pub mod #mid {
                #[allow(unused_imports, reason = "the stamped tests reach the user's function and types through the enclosing module; a directory of one test may use none of them")]
                use super::*;
                #inner
            }
        });
    }
    Ok(quote!(#(#items)*))
}
