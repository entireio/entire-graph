//! Byte ranges excluded from call scans, collected while the declaration
//! parser still owns the syntax tree. Never change declaration text or IDs.
use super::*;
use std::ops::Range;

pub(super) fn c_exclusions(root: Node) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut todo = vec![root];
    while let Some(node) = todo.pop() {
        match node.ty() {
            // A definition's parameter types are needed for receiver and
            // field resolution. Only a prototype should be excluded.
            b"function_definition" => todo.extend(node.field(b"body")),
            b"function_declarator" => {
                ranges.push(node.start()..node.end());
            }
            b"compound_statement" => {
                // Only a direct return terminates this block. A label can be
                // reached by a jump even if it follows that return.
                let mut dead = false;
                for child in node.children() {
                    if matches!(child.ty(), b"labeled_statement" | b"case_statement")
                        || child.ty().starts_with(b"preproc_")
                    {
                        dead = false;
                    }
                    if dead {
                        ranges.push(child.start()..child.end());
                    } else {
                        todo.push(child);
                        dead = child.ty() == b"return_statement";
                    }
                }
            }
            b"return_statement" | b"expression_statement" | b"initializer_list" => (),
            _ => todo.extend(node.children()),
        }
    }
    ranges
}

static IMPORT: std::sync::LazyLock<regex::bytes::Regex> =
    std::sync::LazyLock::new(|| regex::bytes::Regex::new(r"\b(?:require|import)\s*\(").unwrap());

pub(super) fn collect(root: Node, src: &[u8], lang: Language) -> Vec<Range<usize>> {
    match lang {
        Language::Clojure => (),
        Language::TypeScript if IMPORT.is_match(src) => (),
        Language::Kotlin if src.windows(2).any(|s| s == b"->") => (),
        Language::Php if src.windows(3).any(|s| s == b"...") => (),
        _ => return Vec::new(),
    }
    let mut ranges = Vec::new();
    let mut todo = vec![root];
    // Depth-first order keeps a parameter active through nested lambdas,
    // and expires it before scanning the next sibling.
    let mut params = Vec::<(&[u8], usize)>::new();
    while let Some(n) = todo.pop() {
        let children = n.children();
        let exclude = match (lang, n.ty()) {
            (
                Language::Clojure,
                b"quoting_lit" | b"syn_quoting_lit" | b"dis_expr" | b"comment" | b"str_lit"
                | b"regex_lit",
            ) => true,
            (Language::Clojure, b"list_lit") => children
                .iter()
                .find(|c| !matches!(c.ty(), b"comment" | b"dis_expr"))
                .is_some_and(|c| {
                    matches!(
                        c.text(src),
                        b"comment" | b"quote" | b"clojure.core/comment" | b"clojure.core/quote"
                    )
                }),
            (Language::TypeScript, b"comment" | b"string_fragment") => IMPORT.is_match(n.text(src)),
            (Language::Php, b"arguments") => {
                children.iter().any(|c| c.ty() == b"variadic_placeholder")
            }
            (Language::Kotlin, b"lambda_literal") => {
                if let Some(list) = children.iter().find(|c| c.ty() == b"lambda_parameters") {
                    for param in list.children() {
                        for id in param
                            .children()
                            .into_iter()
                            .filter(|c| c.ty() == b"simple_identifier")
                        {
                            params.push((id.text(src), n.end()));
                        }
                    }
                }
                false
            }
            (Language::Kotlin, b"simple_identifier") => {
                while params.last().is_some_and(|(_, end)| *end <= n.start()) {
                    params.pop();
                }
                params.iter().any(|&(name, _)| name == n.text(src))
                    && src[..n.start()]
                        .iter()
                        .rev()
                        .find(|b| !b.is_ascii_whitespace())
                        != Some(&b'.')
            }
            _ => false,
        };
        if exclude {
            ranges.push(n.start()..n.end())
        } else {
            todo.extend(children.into_iter().rev())
        }
    }
    ranges
}

// The host's cached symbols do not carry transient call-site metadata.
pub(crate) fn restore(f: &mut File, full: bool) {
    f.call_exclusions = match f.language.as_str() {
        "C" if full => c_family::parse(f).call_exclusions,
        "TypeScript" if IMPORT.is_match(&f.content) => crate::parse(f).call_exclusions,
        "PHP" if f.content.windows(3).any(|s| s == b"...") => crate::parse(f).call_exclusions,
        "Kotlin" if f.content.windows(2).any(|s| s == b"->") => crate::parse(f).call_exclusions,
        "Clojure" | "ClojureScript" => crate::parse(f).call_exclusions,
        _ => return,
    }
}

pub(crate) fn filtered(f: &File, source: &str) -> Option<String> {
    if f.language == "SQL" {
        return Some(super::sql::calls(source));
    }
    if f.call_exclusions.is_empty() || source.len() != f.content.len() {
        return None;
    }
    let mut code = source.as_bytes().to_vec();
    for range in &f.call_exclusions {
        for b in &mut code[range.clone()] {
            if !matches!(*b, b'\n' | b'\r') {
                *b = b' ';
            }
        }
    }
    String::from_utf8(code).ok()
}
