//! `#[each_file]`: one test per scenario file of a directory, listed at compile time.

pub(crate) mod listing;
pub(crate) mod stamp;

use std::{env, path::Path};

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Ts;
use quote::quote;
use syn::{Attribute, Error, FnArg, ItemFn, LitStr, Pat, ReturnType, parse_macro_input, spanned::Spanned};

use crate::{
    each_file::{
        listing::{REFUSED, SCENARIO, SIDECARS, flat, list},
        stamp::{Stamp, Walk, tests_of},
    },
    sut::parts::is_unit,
};

pub(super) fn each_file_impl(dir: &LitStr, mut f: ItemFn) -> syn::Result<Ts> {
    let root = env::var("CARGO_MANIFEST_DIR").map_err(|_| Error::new(dir.span(), "CARGO_MANIFEST_DIR is not set"))?;
    let rel = dir.value();
    // An executor attribute written above `#[each_file]` has already turned the function into
    // a test, which cannot take the scenario: say where it goes.
    if f.sig.asyncness.is_none()
        && let Some(a) = f.attrs.iter().find(|a| a.path().segments.last().is_some_and(|s| s.ident == "test"))
    {
        return Err(Error::new(
            a.span(),
            "write #[each_file] above the executor's test attribute (`#[each_file(..)]` then `#[tokio::test]`): a test attribute above it makes a test that cannot take the scenario",
        ));
    }
    // The function's form is checked before its directory is read.
    let plain = |a: &Attribute| a.path().is_ident("doc") || a.path().is_ident("allow") || a.path().is_ident("expect");
    if f.sig.asyncness.is_some() && f.attrs.iter().all(plain) {
        return Err(Error::new(
            f.sig.asyncness.span(),
            "an async #[each_file] function needs its executor's test attribute under #[each_file]: `#[tokio::test]` or `#[cleantest::sim_test]`; a stamped test would otherwise never be awaited",
        ));
    }
    // A stamped test drops what the function returns, so a `Result` would pass.
    if let ReturnType::Type(_, t) = &f.sig.output
        && !is_unit(t)
    {
        return Err(Error::new(
            t.span(),
            "an #[each_file] function returns nothing: a returned `Result` would be dropped and the test would pass; call `s.run()`, which fails the test",
        ));
    }
    let abs = Path::new(&root).join(&rel);
    let listing = list(&abs, &rel, dir.span())?;
    let mut all = vec![];
    flat(&listing, "", &mut all);
    all.sort(); // the run-time walk sorts the same way
    if all.is_empty() {
        return Err(Error::new(dir.span(), format!("`{rel}` holds no `*.yaml` scenario: an empty directory would pass silently")));
    }
    let Some(FnArg::Typed(pt)) = f.sig.inputs.first() else {
        return Err(Error::new(
            f.sig.span(),
            "the function takes the loaded scenario: `fn name(s: Scenario<T>)`, or `fn name(s: Scenario)` for steps in code",
        ));
    };
    let is_async = f.sig.asyncness.is_some();
    if f.sig.inputs.len() != 1 && !is_async {
        return Err(Error::new(f.sig.inputs.span(), "the function takes one argument, the scenario"));
    }
    // An async function: the executor's test attribute moves to each stamped test.
    let (attrs, kept): (Vec<_>, Vec<_>) = f.attrs.drain(..).partition(|a| !plain(a));
    f.attrs = kept;
    if !is_async && !attrs.is_empty() {
        f.attrs.extend(attrs.iter().cloned());
    }
    let extra: Vec<FnArg> = f.sig.inputs.iter().skip(1).cloned().collect();
    let mut names = vec![];
    for a in &extra {
        match a {
            FnArg::Typed(pt) => match &*pt.pat {
                Pat::Ident(i) => {
                    let id = &i.ident;
                    names.push(quote!(#id));
                }
                p => return Err(Error::new(p.span(), "an argument after the scenario is a plain name: `sim: Sim`")),
            },
            FnArg::Receiver(r) => return Err(Error::new(r.span(), "an #[each_file] function takes no `self`")),
        }
    }
    let stamp = Stamp {
        attrs: if is_async { attrs } else { vec![] },
        is_async,
        extra,
        names,
    };
    let ty = (*pt.ty).clone();
    let fname = &f.sig.ident;
    let walk = Walk {
        fname,
        ty: &ty,
        span: dir.span(),
        stamp: &stamp,
    };
    let tests = tests_of(&listing, &rel, &abs, 0, &walk)?;
    let built = all.iter().map(String::as_str);
    let abs_s = abs.to_string_lossy().into_owned();
    let (scenario, sidecars, refused) = (SCENARIO, SIDECARS, REFUSED);
    let vis = &f.vis;
    Ok(quote! {
        #f
        #vis mod #fname {
            #[allow(unused_imports, reason = "the stamped tests reach the user's function and types through the enclosing module; a directory of one test may use none of them")]
            use super::*;

            /// Fail when the directory no longer holds exactly the files this binary was built
            /// with, after touching this source file so the next build lists it again.
            #[allow(clippy::disallowed_methods, reason = "touching a source file to force a rebuild is wall time by nature")]
            fn __cleantest_listing() {
                const BUILT: &[&str] = &[#(#built),*];
                fn walk(dir: &::std::path::Path, prefix: &str, out: &mut ::std::vec::Vec<::std::string::String>) {
                    let Ok(rd) = ::std::fs::read_dir(dir) else { return };
                    for e in rd.filter_map(::core::result::Result::ok) {
                        let ::core::result::Result::Ok(n) = e.file_name().into_string() else { continue };
                        if e.path().is_dir() {
                            walk(&e.path(), &::std::format!("{prefix}{n}/"), out);
                        } else if (n.ends_with(#scenario) #(&& !n.ends_with(#sidecars))*) || n.ends_with(#refused) {
                            out.push(::std::format!("{prefix}{n}"));
                        }
                    }
                }
                let dir = ::std::path::Path::new(#abs_s);
                if !dir.is_dir() {
                    return; // an archive run away from its package: loading the file reports it
                }
                let mut now = ::std::vec::Vec::new();
                walk(dir, "", &mut now);
                now.sort();
                if now.iter().map(::std::string::String::as_str).eq(BUILT.iter().copied()) {
                    return;
                }
                let added: ::std::vec::Vec<_> = now.iter().filter(|n| !BUILT.contains(&n.as_str())).collect();
                let removed: ::std::vec::Vec<_> = BUILT.iter().filter(|b| !now.iter().any(|n| n == *b)).collect();
                let src = ::std::path::Path::new(::core::env!("CARGO_MANIFEST_DIR")).ancestors().map(|d| d.join(::core::file!())).find(|p| p.is_file());
                let touched = src.as_ref().is_some_and(|p| {
                    ::std::fs::File::options().append(true).open(p).and_then(|f| f.set_modified(::std::time::SystemTime::now())).is_ok()
                });
                let what = if touched {
                    ::std::format!("{} was touched, so the next `cargo test` rebuilds it: re-run", ::core::file!())
                } else {
                    ::std::format!("touch {} (it holds #[each_file]) and re-run", ::core::file!())
                };
                ::core::panic!("{}: the scenario files changed since this test binary was built (added {added:?}, removed {removed:?}); {what}", #rel);
            }

            #tests
        }
    })
}

/// The body of `each_file`.
pub(crate) fn expand(attr: TokenStream, item: TokenStream) -> TokenStream {
    let dir = parse_macro_input!(attr as LitStr);
    let f = parse_macro_input!(item as ItemFn);
    each_file_impl(&dir, f).unwrap_or_else(Error::into_compile_error).into()
}
