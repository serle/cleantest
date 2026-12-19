//! `catalogue!`: a catalogue of calls, one `key: value` row per call, each documented error
//! condition classified as environmental, misuse or excluded.
//!
//! The rows are the test half: they compile only through the gate the invocation names
//! (`gate: crate::__sim`), so a production build holds none of them.

use std::{env, fs, path::Path as FsPath};

use proc_macro::TokenStream;
use proc_macro2::Span;
use quote::{quote, quote_spanned};
use syn::{
    Error, Ident, LitInt, LitStr, Path, Token, Visibility, braced, bracketed,
    ext::IdentExt as _,
    parse::{Parse, ParseStream},
    parse_macro_input,
    token::Bracket,
};

use crate::{errors::add_error, paths::traits_path};

/// The arguments a condition's errno needs: what `needs:` may say.
const NEEDS: &[(&str, &str)] = &[("nonblocking", "Nonblocking"), ("waiting", "Waiting")];

/// A condition: `EIO`, or `EINVAL/2`, the second condition the page documents for `EINVAL`.
struct Code {
    errno: Ident,
    nth: Option<u32>,
}

impl Code {
    fn text(&self) -> String {
        match self.nth {
            Some(n) => format!("{}/{n}", self.errno),
            None => self.errno.to_string(),
        }
    }
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let errno: Ident = input.parse()?;
        let name = errno.to_string();
        if !(name.len() > 1 && name.starts_with('E') && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())) {
            return Err(Error::new(errno.span(), format!("`{name}` is not an errno: a condition is `ENAME` or `ENAME/n` (`EIO`, `EINVAL/2`)")));
        }
        let nth = if input.peek(Token![/]) {
            input.parse::<Token![/]>()?;
            let n: LitInt = input.parse()?;
            let v: u32 = n.base10_parse()?;
            if v == 0 {
                return Err(Error::new(n.span(), "conditions count from 1 (`EINVAL/1` is the first)"));
            }
            Some(v)
        } else {
            None
        };
        Ok(Self { errno, nth })
    }
}

/// A classified condition of a row.
enum Class {
    Environmental,
    Misuse(Option<LitStr>),
    Excluded(Option<LitStr>, LitStr),
    /// An error no installed page documents: its class (environmental or not), its source, and
    /// what it means.
    Beyond {
        environmental: bool,
        source: LitStr,
        what: LitStr,
    },
}

/// One row: `fs.read_link: { environmental: [..], misuse: { .. }, excluded: { .. }, needs: { .. } }`.
struct Row {
    entry: String,
    span: Span,
    sources: Vec<LitStr>,
    conds: Vec<(Code, Class)>,
    needs: Vec<(Ident, Ident)>,
    /// `rest: "why"`: every condition the row does not name is excluded, for this reason.
    rest: Option<LitStr>,
    /// `side_effect: { EIO: "the descriptor is closed" }`: an error whose call still had an effect.
    side_effects: Vec<(Ident, LitStr)>,
    /// The row's errors of meaning, reported with every other row's.
    errors: Option<Error>,
}

/// The whole invocation.
struct Catalogue {
    gate: Path,
    vis: Visibility,
    name: Ident,
    rows: Vec<Row>,
}

/// `key:` where `key` is one of `keys`.
fn key(input: ParseStream<'_>, keys: &[&str]) -> syn::Result<Ident> {
    let k = input.call(Ident::parse_any)?;
    if !keys.contains(&k.to_string().as_str()) {
        return Err(Error::new(k.span(), format!("`{k}:` is not a key here; expected one of {}", keys.join(", "))));
    }
    input.parse::<Token![:]>()?;
    Ok(k)
}

/// The comma after an item, unless the group ends.
fn comma(input: ParseStream<'_>) -> syn::Result<()> {
    if !input.is_empty() {
        input.parse::<Token![,]>()?;
    }
    Ok(())
}

impl Parse for Row {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let first = input.call(Ident::parse_any)?;
        let span = first.span();
        let mut entry = first.to_string();
        while input.peek(Token![.]) {
            input.parse::<Token![.]>()?;
            entry.push('.');
            entry.push_str(&input.call(Ident::parse_any)?.to_string());
        }
        if !entry.contains('.') {
            return Err(Error::new(span, "a row is named `<part>.<call>` (`fs.sync_all`), as a fault's point names it"));
        }
        input.parse::<Token![:]>()?;
        let body;
        braced!(body in input);
        let mut row = Self {
            entry,
            span,
            sources: vec![],
            conds: vec![],
            needs: vec![],
            rest: None,
            side_effects: vec![],
            errors: None,
        };
        let mut seen: Vec<String> = vec![];
        // Errors of meaning are gathered, so one compile reports them all; a syntax error ends
        // the row at once (`?`), since what follows it cannot be read.
        let mut err: Option<Error> = None;
        while !body.is_empty() {
            let k = key(&body, &["sources", "environmental", "misuse", "excluded", "rest", "beyond", "side_effect", "needs", "classify"])?;
            let name = k.to_string();
            if seen.contains(&name) {
                add_error(&mut err, Error::new(k.span(), format!("`{name}:` is given twice")));
            }
            seen.push(name.clone());
            match name.as_str() {
                "sources" => {
                    let l;
                    bracketed!(l in body);
                    while !l.is_empty() {
                        row.sources.push(l.parse()?);
                        comma(&l)?;
                    }
                }
                "environmental" => {
                    let l;
                    bracketed!(l in body);
                    while !l.is_empty() {
                        row.conds.push((Code::parse(&l)?, Class::Environmental));
                        comma(&l)?;
                    }
                }
                "misuse" => {
                    // `[EBADF, EINVAL/1]`, or `{ EINVAL/1: "the page's words" }`.
                    if body.peek(Bracket) {
                        let l;
                        bracketed!(l in body);
                        while !l.is_empty() {
                            row.conds.push((Code::parse(&l)?, Class::Misuse(None)));
                            comma(&l)?;
                        }
                    } else {
                        let m;
                        braced!(m in body);
                        while !m.is_empty() {
                            let c = Code::parse(&m)?;
                            m.parse::<Token![:]>()?;
                            row.conds.push((c, Class::Misuse(Some(m.parse()?))));
                            comma(&m)?;
                        }
                    }
                }
                "excluded" => {
                    // `{ EINTR/1: "why" }`, or `{ EINTR/1: { what: "..", why: ".." } }`.
                    let m;
                    braced!(m in body);
                    while !m.is_empty() {
                        let c = Code::parse(&m)?;
                        m.parse::<Token![:]>()?;
                        if m.peek(LitStr) {
                            row.conds.push((c, Class::Excluded(None, m.parse()?)));
                        } else {
                            let e;
                            braced!(e in m);
                            key(&e, &["what"])?;
                            let what: LitStr = e.parse()?;
                            comma(&e)?;
                            key(&e, &["why"])?;
                            let why: LitStr = e.parse()?;
                            comma(&e)?;
                            row.conds.push((c, Class::Excluded(Some(what), why)));
                        }
                        comma(&m)?;
                    }
                }
                "rest" => row.rest = Some(body.parse()?),
                "beyond" => {
                    // `{ EPERM: { class: misuse, source: "..", what: ".." } }`
                    let m;
                    braced!(m in body);
                    while !m.is_empty() {
                        let c = Code::parse(&m)?;
                        if c.nth.is_some() {
                            return Err(Error::new(c.errno.span(), "a `beyond:` error is no page's condition, so it has no `/n`"));
                        }
                        m.parse::<Token![:]>()?;
                        let e;
                        braced!(e in m);
                        key(&e, &["class"])?;
                        let class: Ident = e.parse()?;
                        let environmental = match class.to_string().as_str() {
                            "environmental" => true,
                            "misuse" => false,
                            other => return Err(Error::new(class.span(), format!("`{other}` is not a class of a `beyond:` error; expected environmental or misuse"))),
                        };
                        comma(&e)?;
                        key(&e, &["source"])?;
                        let source: LitStr = e.parse()?;
                        comma(&e)?;
                        key(&e, &["what"])?;
                        let what: LitStr = e.parse()?;
                        comma(&e)?;
                        row.conds.push((c, Class::Beyond { environmental, source, what }));
                        comma(&m)?;
                    }
                }
                "side_effect" => {
                    let m;
                    braced!(m in body);
                    while !m.is_empty() {
                        let errno: Ident = m.parse()?;
                        m.parse::<Token![:]>()?;
                        row.side_effects.push((errno, m.parse()?));
                        comma(&m)?;
                    }
                }
                "classify" => {
                    return Err(Error::new(
                        k.span(),
                        format!(
                            "`{}` has unclassified conditions: move each of `classify:` to `environmental:`, `misuse:` or `excluded:` (or `rest:`), as docs/guide/21-catalogues.md says",
                            row.entry
                        ),
                    ));
                }
                "needs" => {
                    let m;
                    braced!(m in body);
                    while !m.is_empty() {
                        let errno: Ident = m.parse()?;
                        m.parse::<Token![:]>()?;
                        let need: Ident = m.parse()?;
                        if !NEEDS.iter().any(|(n, _)| need == n) {
                            let names: Vec<&str> = NEEDS.iter().map(|(n, _)| *n).collect();
                            add_error(&mut err, Error::new(need.span(), format!("`{need}` is not a need; expected one of {}", names.join(", "))));
                        }
                        row.needs.push((errno, need));
                        comma(&m)?;
                    }
                }
                _ => unreachable!("invariant: `key` admits only the keys listed above"),
            }
            comma(&body)?;
        }
        if row.sources.is_empty() && !row.entry.starts_with("shm.") && !row.entry.starts_with("fs.") {
            add_error(
                &mut err,
                Error::new(span, "an OS row names the pages its errors come from, `sources: [\"mmap.2\"]` (`\"-\"` for a call with no page)"),
            );
        }
        if !seen.iter().any(|s| s == "environmental") {
            add_error(
                &mut err,
                Error::new(span, "a row lists its environmental conditions, `environmental: [..]` (empty when a correct program meets none)"),
            );
        }
        if let Err(e) = row.check() {
            add_error(&mut err, e);
        }
        row.errors = err;
        Ok(row)
    }
}

impl Row {
    /// No condition in two lists, and each `needs:` errno an environmental one of the row: every
    /// breach is reported.
    fn check(&self) -> syn::Result<()> {
        let mut err: Option<Error> = None;
        for (i, (c, _)) in self.conds.iter().enumerate() {
            let text = c.text();
            let beyond = |k: &Class| matches!(k, Class::Beyond { .. });
            let kind = &self.conds[i].1;
            let clash = self.conds[..i]
                .iter()
                .find(|(d, dk)| beyond(dk) == beyond(kind) && d.errno == c.errno && (d.nth.is_none() || c.nth.is_none() || d.nth == c.nth));
            if let Some((d, _)) = clash {
                add_error(
                    &mut err,
                    Error::new(
                        c.errno.span(),
                        format!(
                            "`{text}` is classified twice in `{}` (beside `{}`): a condition is environmental, misuse or excluded, never two",
                            self.entry,
                            d.text()
                        ),
                    ),
                );
            }
        }
        for (errno, _) in &self.needs {
            if !self.conds.iter().any(|(c, k)| matches!(k, Class::Environmental) && c.errno == *errno) {
                add_error(
                    &mut err,
                    Error::new(errno.span(), format!("`{errno}` is no environmental condition of `{}`, so nothing needs its arguments", self.entry)),
                );
            }
        }
        err.map_or(Ok(()), Err)
    }
}

impl Parse for Catalogue {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        key(input, &["gate"])?;
        let gate: Path = input.parse()?;
        input.parse::<Token![,]>()?;
        key(input, &["rows"])?;
        let vis: Visibility = input.parse()?;
        let name: Ident = input.parse()?;
        input.parse::<Token![,]>()?;
        let mut rows: Vec<Row> = vec![];
        let mut err: Option<Error> = None;
        while !input.is_empty() {
            let mut row: Row = input.parse()?;
            if let Some(e) = row.errors.take() {
                add_error(&mut err, e);
            }
            if rows.iter().any(|r| r.entry == row.entry) {
                add_error(&mut err, Error::new(row.span, format!("`{}` has two rows: one row per call", row.entry)));
            }
            rows.push(row);
            comma(input)?;
        }
        match err {
            Some(e) => Err(e),
            None => Ok(Self { gate, vis, name, rows }),
        }
    }
}

/// The rows as a `const` slice of `Row`s, inside the gate.
pub(crate) fn expand(input: TokenStream) -> TokenStream {
    let Catalogue { gate, vis, name, rows } = parse_macro_input!(input as Catalogue);
    let krate = traits_path();
    let cat = quote!(#krate::__private::catalogue);
    let out: Vec<_> = rows
        .iter()
        .map(|r| {
            let entry = &r.entry;
            let sources = &r.sources;
            let (page, track) = page_text(entry);
            let conds = r.conds.iter().map(|(c, k)| {
                let code = c.text();
                let e = &c.errno;
                let value = quote_spanned!(e.span()=> #cat::errno::#e);
                // A condition with no words of its own reads its page's (the snapshot's text).
                // When the page has none either, the row must give them: an empty text would compile
                // and say nothing.
                let words = |w: &Option<LitStr>| {
                    w.as_ref().map_or_else(
                        || {
                            let t = page_words(&page, &code);
                            if t.is_empty() {
                                let msg = format!("`{code}` of `{entry}` has no words of its own and none in a page snapshot (`catalogue/manpages/{entry}.errors`): give the words in the row");
                                quote_spanned!(e.span()=> { ::core::compile_error!(#msg); "" })
                            } else {
                                quote!(#t)
                            }
                        },
                        |w| quote!(#w),
                    )
                };
                match k {
                    Class::Environmental => quote!(#cat::Cond::environmental(#code, #value)),
                    Class::Misuse(what) => {
                        let what = words(what);
                        quote!(#cat::Cond::misuse(#code, #value, #what))
                    }
                    Class::Excluded(what, why) => {
                        let what = words(what);
                        quote!(#cat::Cond::excluded(#code, #value, #what, #why))
                    }
                    Class::Beyond { environmental, source, what } => quote!(#cat::Cond::beyond(#code, #value, #environmental, #source, #what)),
                }
            });
            let needs = r.needs.iter().map(|(e, n)| {
                let variant = Ident::new(NEEDS.iter().find(|(k, _)| n == k).map_or("Waiting", |(_, v)| *v), n.span());
                quote_spanned!(e.span()=> (#cat::errno::#e, #cat::Need::#variant))
            });
            let rest = r.rest.as_ref().map_or_else(|| quote!(::core::option::Option::None), |w| quote!(::core::option::Option::Some(#w)));
            let effects = r.side_effects.iter().map(|(e, w)| quote_spanned!(e.span()=> (#cat::errno::#e, #w)));
            let row = quote!(#cat::Row::new(#entry, &[#(#sources),*], &[#(#conds),*], &[#(#needs),*]).with(#rest, &[#(#effects),*]));
            // The snapshot is read at expansion: naming it makes Cargo rebuild when it changes.
            match track {
                Some(path) => quote!({ const _: &[u8] = ::core::include_bytes!(#path); #row }),
                None => row,
            }
        })
        .collect();
    let doc = format!("The catalogue's {} rows (a test build only).", rows.len());
    quote! {
        #gate! {
            #[doc = #doc]
            #vis const #name: &[#cat::Row] = &[#(#out),*];
        }
    }
    .into()
}

/// The conditions of `entry`'s snapshot (`catalogue/manpages/<entry>.errors` beside the crate
/// the rows are in), as `(ERRNO/n, text)`, and the snapshot's path when there is one.
fn page_text(entry: &str) -> (Vec<(String, String)>, Option<String>) {
    let Some(dir) = env::var_os("CARGO_MANIFEST_DIR") else { return (Vec::new(), None) };
    let path = FsPath::new(&dir).join("catalogue/manpages").join(format!("{entry}.errors"));
    let Ok(text) = fs::read_to_string(&path) else { return (Vec::new(), None) };
    let conds = text
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let mut f = l.splitn(3, '\t');
            let code = f.next()?;
            let _page = f.next()?;
            Some((code.to_owned(), f.next()?.to_owned()))
        })
        .collect();
    (conds, Some(path.display().to_string()))
}

/// A condition's words from its page: its own text for `ERRNO/n`, every text of the errno for a
/// bare `ERRNO`, shortened to a clause.
fn page_words(page: &[(String, String)], code: &str) -> String {
    let texts: Vec<&str> = page
        .iter()
        .filter(|(c, _)| c == code || (!code.contains('/') && c.split('/').next() == Some(code)))
        .map(|(_, t)| t.as_str())
        .collect();
    let joined = texts.iter().map(|t| t.trim_end_matches('.')).collect::<Vec<_>>().join("; ");
    let mut short: String = joined.chars().take(140).collect();
    if joined.chars().count() > 140 {
        short.push('…');
    }
    short
}
