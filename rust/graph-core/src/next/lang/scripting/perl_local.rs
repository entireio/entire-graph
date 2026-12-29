//! A bare statement after an in-scope sub declaration invokes the sub.
//! The explicit ampersand form is also an invocation without parentheses.
//! The grammar distinguishes built-in operators and code references.
use super::super::local_targets::Targets;
use crate::{
    model::Parsed,
    syntax::{Node, View},
};
use regex::bytes::Regex;
use std::sync::LazyLock;

fn invoked<'a>(statement: Node, src: &'a [u8]) -> Option<&'a [u8]> {
    let [expr] = *statement.children().as_slice() else {
        return None;
    };
    match expr.ty() {
        b"bareword" => Some(expr.text(src)),
        b"function_call_expression" if expr.child(b"function")?.text(src) == expr.text(src) => {
            expr.text(src).strip_prefix(b"&")
        }
        _ => None,
    }
}

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    static BARE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)(?:^|[;{])[ \t]*&?[A-Za-z_]\w*\s*;").expect("literal statement pattern")
    });
    static SHADOW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:(?:my|state|our)\s+sub\b|local\s+\*)|\*\w+\s*=")
            .expect("subroutine binding pattern")
    });
    if view.root.has_error() || !BARE.is_match(view.src) {
        return;
    }
    let forms = view.root.children();
    // A package switch changes the namespace. A localized typeglob or a
    // lexical sub can replace a binding independently of declaration order.
    if forms.iter().any(|n| n.ty() == b"package_statement") || SHADOW.is_match(view.src) {
        return;
    }
    let subs: Vec<_> = forms
        .into_iter()
        .filter(|n| n.ty() == b"subroutine_declaration_statement" && n.field(b"body").is_some())
        .collect();
    let mut targets = Targets::new(&parsed.entities, &subs);
    for sub in subs {
        let Some(body) = sub.field(b"body") else {
            continue;
        };
        for statement in body
            .children()
            .into_iter()
            .filter(|n| n.ty() == b"expression_statement")
        {
            let Some(name) = invoked(statement, view.src) else {
                continue;
            };
            if let Some(at) = targets.get(name).filter(|&at| at < statement.start()) {
                targets.record(&mut parsed.component_calls, sub, at, statement);
            }
        }
    }
}

#[test]
fn perl_bare_sub_statements_require_visible_declarations() {
    let src = br"sub charge {}
sub invoice {}
sub time {}
sub receipt {
    &charge;
    invoice;
    \&receipt;
    time;
    unknown;
}
sub unknown {}";
    let parsed = crate::syntax::parse("cart.pl", "Perl", src);
    let lines: Vec<_> = parsed.component_calls.iter().map(|s| s.2).collect();
    assert_eq!(lines, [5, 6]);
    let parsed = crate::syntax::parse(
        "cart.pl",
        "Perl",
        b"package A; sub charge {} package B; sub receipt { &charge; }",
    );
    assert!(parsed.component_calls.is_empty());
}
