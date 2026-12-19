//! `#[cfg(..)]` predicates, read for one target with three answers: a predicate the walk cannot
//! decide (a build script's cfg, a feature) is *maybe*, and an item under it is walked, so the
//! walk over-reads rather than misses; the oracle (`clippy::oracle`, in `clippy.rs`) drops what does
//! not resolve.

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::{Attribute, Expr, ExprLit, Lit, Meta};

/// A predicate's answer for the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    True,
    False,
    Maybe,
}

impl Answer {
    const fn not(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Maybe => Self::Maybe,
        }
    }
}

/// The target the walk reads for: `x86_64-unknown-linux-gnu`, every feature on.
#[derive(Debug, Clone, Default)]
pub(crate) struct Target {
    /// Bare cfgs a build script sets that hold on the target (`linux_raw`, `linux_kernel`).
    pub(crate) set: Vec<String>,
}

impl Target {
    fn name(&self, name: &str) -> Answer {
        match name {
            "unix" => Answer::True,
            "windows" | "test" | "doc" | "doctest" | "miri" | "rustfmt" => Answer::False,
            n if self.set.iter().any(|s| s == n) => Answer::True,
            _ => Answer::Maybe,
        }
    }

    fn key(name: &str, value: &str) -> Answer {
        let want = match name {
            "target_os" => "linux",
            "target_family" => "unix",
            "target_env" => "gnu",
            "target_arch" => "x86_64",
            "target_pointer_width" => "64",
            "target_endian" => "little",
            "target_vendor" => "unknown",
            "panic" => "unwind",
            "target_feature" if matches!(value, "sse" | "sse2" | "fxsr") => return Answer::True,
            _ => return Answer::Maybe,
        };
        if value == want { Answer::True } else { Answer::False }
    }

    /// Reads one predicate (`any(..)`, `all(..)`, `not(..)`, `name`, `name = "value"`).
    pub(crate) fn eval(&self, tokens: TokenStream) -> Answer {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        self.eval_trees(&trees)
    }

    fn eval_trees(&self, trees: &[TokenTree]) -> Answer {
        let Some(TokenTree::Ident(head)) = trees.first() else { return Answer::Maybe };
        let head = head.to_string();
        match (trees.get(1), trees.get(2)) {
            (Some(TokenTree::Group(g)), _) if g.delimiter() == Delimiter::Parenthesis => {
                let args = split_commas(g.stream());
                match head.as_str() {
                    "not" => args.first().map_or(Answer::Maybe, |a| self.eval_trees(a).not()),
                    "all" => args.iter().fold(Answer::True, |acc, a| match (acc, self.eval_trees(a)) {
                        (Answer::False, _) | (_, Answer::False) => Answer::False,
                        (Answer::True, Answer::True) => Answer::True,
                        _ => Answer::Maybe,
                    }),
                    "any" => args.iter().fold(Answer::False, |acc, a| match (acc, self.eval_trees(a)) {
                        (Answer::True, _) | (_, Answer::True) => Answer::True,
                        (Answer::False, Answer::False) => Answer::False,
                        _ => Answer::Maybe,
                    }),
                    _ => Answer::Maybe,
                }
            }
            (Some(TokenTree::Punct(p)), Some(TokenTree::Literal(lit))) if p.as_char() == '=' => {
                let value = lit.to_string();
                let value = value.trim_matches('"');
                if head == "feature" { Answer::Maybe } else { Self::key(&head, value) }
            }
            _ => self.name(&head),
        }
    }

    /// Returns whether an item carrying `attrs` is walked: every `#[cfg]` on it is not false.
    pub(crate) fn keeps(&self, attrs: &[Attribute]) -> bool {
        attrs.iter().filter(|a| a.path().is_ident("cfg")).all(|a| match &a.meta {
            Meta::List(list) => self.eval(list.tokens.clone()) != Answer::False,
            _ => true,
        })
    }

    /// Returns the path of a `#[path = ".."]` or a `#[cfg_attr(<not false>, path = "..")]` on a module.
    pub(crate) fn module_path(&self, attrs: &[Attribute]) -> Option<String> {
        for a in attrs {
            if a.path().is_ident("path")
                && let Meta::NameValue(nv) = &a.meta
                && let Expr::Lit(ExprLit { lit: Lit::Str(s), .. }) = &nv.value
            {
                return Some(s.value());
            }
            if a.path().is_ident("cfg_attr")
                && let Meta::List(list) = &a.meta
            {
                let parts = split_commas(list.tokens.clone());
                let [pred, rest @ ..] = parts.as_slice() else { continue };
                if self.eval_trees(pred) == Answer::False {
                    continue;
                }
                for r in rest {
                    if let [TokenTree::Ident(i), TokenTree::Punct(p), TokenTree::Literal(l)] = r.as_slice()
                        && i == "path"
                        && p.as_char() == '='
                    {
                        return Some(l.to_string().trim_matches('"').to_owned());
                    }
                }
            }
        }
        None
    }
}

/// Splits a token stream at its top-level commas.
pub(crate) fn split_commas(tokens: TokenStream) -> Vec<Vec<TokenTree>> {
    let mut out = vec![Vec::new()];
    for t in tokens {
        match &t {
            TokenTree::Punct(p) if p.as_char() == ',' => out.push(Vec::new()),
            _ => out.last_mut().expect("invariant: never empty").push(t),
        }
    }
    out.retain(|v| !v.is_empty());
    out
}

/// Returns the branches of a `cfg_if! { if #[cfg(p)] { .. } else if #[cfg(q)] { .. } else { .. } }` the
/// target takes: each branch whose predicate is not false, up to the first that is true.
pub(crate) fn cfg_if_branches(target: &Target, tokens: TokenStream) -> Vec<TokenStream> {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < trees.len() {
        // `if #[cfg(..)] { .. }`, `else if #[cfg(..)] { .. }` or `else { .. }`.
        match &trees[i] {
            TokenTree::Ident(id) if id == "if" => {
                let (Some(TokenTree::Group(attr)), Some(TokenTree::Group(body))) = (trees.get(i + 2), trees.get(i + 3)) else {
                    break;
                };
                let answer = cfg_of_attr(target, attr.stream());
                if answer != Answer::False {
                    out.push(body.stream());
                }
                if answer == Answer::True {
                    return out;
                }
                i += 4;
            }
            TokenTree::Ident(id) if id == "else" => match trees.get(i + 1) {
                Some(TokenTree::Group(body)) if body.delimiter() == Delimiter::Brace => {
                    out.push(body.stream());
                    return out;
                }
                _ => i += 1,
            },
            _ => i += 1,
        }
    }
    out
}

/// The answer of the `cfg(..)` inside an attribute's brackets.
fn cfg_of_attr(target: &Target, inner: TokenStream) -> Answer {
    let trees: Vec<TokenTree> = inner.into_iter().collect();
    match trees.as_slice() {
        [TokenTree::Ident(id), TokenTree::Group(g)] if id == "cfg" => target.eval(g.stream()),
        _ => Answer::Maybe,
    }
}
