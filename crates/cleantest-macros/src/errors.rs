//! Gathering a macro's errors, so one compile reports every one, not only the first.

use proc_macro2::TokenStream as Ts;
use syn::{Error, Expr, Token, meta::ParseNestedMeta, parenthesized, token::Paren};

/// Adds `new` to the errors gathered so far.
pub(crate) fn add_error(err: &mut Option<Error>, new: Error) {
    match err {
        Some(e) => e.combine(new),
        None => *err = Some(new),
    }
}

/// Reads past a refused key's value (`= expr` or `(..)`), so the keys after it are still read.
///
/// # Errors
///
/// Returns the syntax error of a value that does not parse.
pub(crate) fn skip_value(m: &ParseNestedMeta<'_>) -> syn::Result<()> {
    if m.input.peek(Token![=]) {
        m.value()?.parse::<Expr>()?;
    } else if m.input.peek(Paren) {
        let inner;
        parenthesized!(inner in m.input);
        inner.parse::<Ts>()?;
    }
    Ok(())
}
