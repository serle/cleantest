//! `#[fake(entry = .., refused = .., on = .., convention = ..)]`: writes the C function a program calls
//! from a function whose first parameter is its handle on the world, `e: &Provider<'_>`.
use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, quote_spanned};
use syn::{
    Error, FnArg, GenericArgument, Ident, ItemFn, Pat, Path, PathArguments, Result, ReturnType, Token, Type,
    parse::{Parse, ParseStream},
    spanned::Spanned,
};

const KEYS: &str = "`entry`, `refused`, `on`, `convention`";
#[derive(Default)]
struct Args {
    entry: Option<Type>,
    refused: Option<Path>,
    on: Option<Ident>,
    convention: Option<Path>,
}
impl Parse for Args {
    fn parse(input: ParseStream) -> Result<Self> {
        let mut a = Args::default();
        let mut errors: Option<Error> = None;
        let mut push = |e: Error| match &mut errors {
            Some(all) => all.combine(e),
            None => errors = Some(e),
        };
        while !input.is_empty() {
            let key: Ident = input.parse()?;
            input.parse::<Token![=]>()?;
            let twice = |k: &Ident| Error::new_spanned(k, format!("`{k}` is written twice"));
            match key.to_string().as_str() {
                "entry" => {
                    let v = input.parse()?;
                    if a.entry.replace(v).is_some() {
                        push(twice(&key))
                    }
                }
                "refused" => {
                    let v = input.parse()?;
                    if a.refused.replace(v).is_some() {
                        push(twice(&key))
                    }
                }
                "on" => {
                    let v = input.parse()?;
                    if a.on.replace(v).is_some() {
                        push(twice(&key))
                    }
                }
                "convention" => {
                    let v = input.parse()?;
                    if a.convention.replace(v).is_some() {
                        push(twice(&key))
                    }
                }
                other => {
                    push(Error::new_spanned(&key, format!("unknown key `{other}`; a fake has {KEYS}")));
                    let _: syn::Expr = input.parse()?;
                }
            }
            if input.is_empty() {
                break;
            }
            input.parse::<Token![,]>()?;
        }
        if a.entry.is_none() {
            push(Error::new(Span::call_site(), "a fake names the entry it simulates: `#[fake(entry = toy::open)]`"))
        }
        match errors {
            Some(e) => Err(e),
            None => Ok(a),
        }
    }
}
/// `Some(first argument)` when the type's last path segment is spelt `Result`.
fn result_ok(ty: &Type) -> Option<Type> {
    let Type::Path(p) = ty else { return None };
    let last = p.path.segments.last()?;
    if last.ident != "Result" {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &last.arguments else { return None };
    match args.args.first()? {
        GenericArgument::Type(t) => Some(t.clone()),
        _ => None,
    }
}
fn is_provider_ref(ty: &Type) -> bool {
    matches!(ty, Type::Reference(r) if r.mutability.is_none() && matches!(&*r.elem, Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Provider")))
}
/// The part of a C parameter's type that assumes something of a pointer the C caller chose: a reference, a `Box`, a
/// `NonNull`, a function pointer that is not inside an `Option`. Read as spelt: an alias is not seen through.
fn assumes(ty: &Type) -> Option<(Span, &'static str)> {
    match ty {
        Type::Reference(r) => Some((r.and_token.span, "a reference")),
        Type::BareFn(f) => Some((f.fn_token.span, "a function pointer outside an `Option`")),
        Type::Paren(p) => assumes(&p.elem),
        Type::Group(g) => assumes(&g.elem),
        Type::Array(a) => assumes(&a.elem),
        Type::Tuple(t) => t.elems.iter().find_map(assumes),
        Type::Path(p) => {
            let last = p.path.segments.last()?;
            if last.ident == "Box" {
                return Some((last.ident.span(), "a `Box`"));
            }
            if last.ident == "NonNull" {
                return Some((last.ident.span(), "a `NonNull` outside an `Option`"));
            }
            let PathArguments::AngleBracketed(args) = &last.arguments else { return None };
            args.args.iter().find_map(|a| match a {
                GenericArgument::Type(Type::BareFn(_)) if last.ident == "Option" => None,
                GenericArgument::Type(Type::Path(inner)) if last.ident == "Option" && inner.path.segments.last().is_some_and(|s| s.ident == "NonNull") => None,
                GenericArgument::Type(t) => assumes(t),
                _ => None,
            })
        }
        _ => None,
    }
}
pub fn expand(args: TokenStream, item: TokenStream) -> Result<TokenStream> {
    let args: Args = syn::parse2(args)?;
    let f: ItemFn = syn::parse2(item)?;
    let sig = &f.sig;
    if !sig.abi.as_ref().is_some_and(|a| a.name.as_ref().is_some_and(|n| n.value() == "C")) {
        return Err(Error::new_spanned(sig.fn_token, "a fake is the C function the program calls: write `extern \"C\" fn`"));
    }
    if !sig.generics.params.is_empty() || sig.asyncness.is_some() || sig.variadic.is_some() {
        return Err(Error::new_spanned(&sig.generics, "a fake is one C function: no parameters of its own, not `async`, not variadic"));
    }
    let mut inputs = sig.inputs.iter();
    let first_wrong = |at: Span| {
        Error::new(
            at,
            "the first parameter of a fake is its handle on the world, `e: &Provider<'_>`; `#[fake]` writes the C function without it",
        )
    };
    let Some(FnArg::Typed(first)) = inputs.next() else {
        return Err(first_wrong(sig.paren_token.span.join()));
    };
    if !is_provider_ref(&first.ty) {
        return Err(first_wrong(first.ty.span()));
    }
    let (e_pat, e_ty) = (&first.pat, &first.ty);
    let (mut c_params, mut names) = (Vec::new(), Vec::new());
    let mut lets = Vec::new();
    for (i, arg) in inputs.enumerate() {
        let FnArg::Typed(arg) = arg else {
            return Err(Error::new_spanned(arg, "a C function has no `self`"));
        };
        let ty = &arg.ty;
        if sig.unsafety.is_none()
            && let Some((at, what)) = assumes(ty)
        {
            return Err(Error::new(
                at,
                format!(
                    "a safe fake's C parameter is {what}: the C caller chooses the value, and a safe function cannot ask it for a valid one. Take a raw pointer, and write the fake `unsafe extern \"C\" fn` with a `# Safety` section if it reads through it"
                ),
            ));
        }
        match &*arg.pat {
            Pat::Ident(p) if p.by_ref.is_none() && p.subpat.is_none() => {
                let name = &p.ident;
                if p.mutability.is_some() {
                    lets.push(quote! { let mut #name = #name; })
                }
                c_params.push(quote! { #name: #ty });
                names.push(name.clone());
            }
            Pat::Wild(_) => {
                let name = format_ident!("__fake_arg_{i}");
                c_params.push(quote! { #name: #ty });
                names.push(name)
            }
            other => return Err(Error::new_spanned(other, "a fake's parameter is a name, as in C")),
        }
    }
    let handle = match &args.on {
        None => quote_spanned! { args.entry.span() => () },
        Some(on) if names.contains(on) => quote! { #on },
        Some(on) => {
            return Err(Error::new_spanned(
                on,
                format!(
                    "`{on}` is no parameter of `{}`; it has {}",
                    sig.ident,
                    names.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", ")
                ),
            ));
        }
    };
    let (c_ret, body_ret, run) = match &sig.output {
        ReturnType::Default => (quote! {}, quote! { () }, format_ident!("run_plain")),
        ReturnType::Type(_, ty) => match result_ok(ty) {
            Some(ok) => (quote! { -> #ok }, quote! { #ty }, Ident::new("run", ty.span())),
            None => (quote! { -> #ty }, quote! { #ty }, format_ident!("run_plain")),
        },
    };
    let Some(entry) = args.entry.as_ref() else {
        return Err(Error::new(Span::call_site(), "a fake names its entry: `#[fake(entry = path::to::Entry)]`"));
    };
    let convention = args.convention.as_ref().map(|c| quote! { .convention_with(#c) });
    // an `unsafe` fake hands its parameters on under its own contract; a safe one can name only a safe `refused`
    let refused = args.refused.as_ref().map(|r| {
        if sig.unsafety.is_some() {
            quote! { .refused(|| { #[allow(unused_unsafe)] unsafe { #r(#(#names),*) } }) }
        } else {
            quote! { .refused(|| #r(#(#names),*)) }
        }
    });
    let (attrs, vis, unsafety, name, body) = (&f.attrs, &f.vis, &sig.unsafety, &sig.ident, &f.block);
    Ok(quote! {
        #(#attrs)* #[deny(improper_ctypes_definitions)] #vis #unsafety extern "C" fn #name(#(#c_params),*) #c_ret {
            ::cleantest_sim::provider::answer::<#entry>(#handle)
                #convention
                #refused
                // The handle's type is the one the function wrote, so the name it imported is used.
                .#run(|#e_pat: #e_ty| -> #body_ret { #(#lets)* #body })
        }
    })
}
