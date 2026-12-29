//! A parenthesized function and Base.invokelatest can both name local
//! Julia methods. Only plain top-level functions with a single signature
//! and a matching positional arity participate.
#[path = "julia_disjoint.rs"]
mod disjoint;
#[path = "julia_index.rs"]
mod index;

use super::super::local_targets::Targets;
use crate::{
    model::Parsed,
    syntax::{Node, View},
};
use std::collections::HashMap;

fn parameters(decl: Node) -> Option<Vec<Node>> {
    let head = decl.child(b"signature")?.child(b"call_expression")?;
    let params = head.child(b"argument_list")?.children();
    (head.child(b"identifier").is_some() && params.iter().all(|n| n.ty() == b"identifier"))
        .then_some(params)
}

fn invocation<'a>(call: Node, src: &'a [u8], base: bool) -> Option<(&'a [u8], usize)> {
    let children = call.children();
    let [head, args] = children.as_slice() else {
        return None;
    };
    if args.ty() != b"argument_list" {
        return None;
    }
    let args = args.children();
    if args
        .iter()
        .any(|n| matches!(n.ty(), b"splat_expression" | b"named_argument" | b"comment"))
    {
        return None;
    }
    if head.ty() == b"parenthesized_expression" {
        let inner = head.children();
        let [id] = inner.as_slice() else { return None };
        return (id.ty() == b"identifier").then_some((id.text(src), args.len()));
    }
    if base && head.text(src) == b"Base.invokelatest" {
        let id = args.first().filter(|n| n.ty() == b"identifier")?;
        return Some((id.text(src), args.len() - 1));
    }
    None
}

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    let src = view.src;
    if view.root.has_error() {
        return;
    }
    disjoint::collect(view, parsed);
    if src.contains(&b'[') && src.windows(8).any(|part| part == b"getindex") {
        index::collect(view, parsed);
    }
    if !src.windows(2).any(|s| s == b")(" || s == b".i") {
        return;
    }
    let mut declarations = Vec::new();
    for form in view.root.children() {
        match form.ty() {
            b"function_definition" => declarations.push(form),
            b"call_expression" | b"line_comment" | b"block_comment" => {}
            _ => return,
        }
    }
    let mut targets = Targets::new(&parsed.entities, &declarations);
    let arities: HashMap<_, _> = declarations
        .iter()
        .filter_map(|decl| Some((decl.start(), parameters(*decl)?.len())))
        .collect();
    for caller in declarations {
        let Some(params) = parameters(caller) else {
            continue;
        };
        let body = caller.children();
        if body.iter().any(|n| {
            !matches!(
                n.ty(),
                b"signature" | b"call_expression" | b"line_comment" | b"block_comment"
            )
        }) {
            continue;
        }
        let base = !params.iter().any(|n| n.text(src) == b"Base");
        for expr in body.into_iter().filter(|n| n.ty() == b"call_expression") {
            let Some((name, arity)) = invocation(expr, src, base) else {
                continue;
            };
            if params.iter().any(|n| n.text(src) == name) {
                continue;
            }
            if let Some(at) = targets
                .get(name)
                .filter(|at| arities.get(at) == Some(&arity))
            {
                targets.record(&mut parsed.component_calls, caller, at, expr);
            }
        }
    }
}

#[test]
fn julia_local_dispatch_requires_single_unshadowed_positional_method() {
    let src = b"function total()
  1
end
function checkout()
  (total)()
end
function dispatch()
  Base.invokelatest(total)
end
function wrong()
  Base.invokelatest(total, 1)
end
function shadow(total)
  (total)()
end
function localfn()
  total = identity
  (total)()
end";
    let parsed = crate::syntax::parse("cart.jl", "Julia", src);
    let sites: Vec<_> = parsed.component_calls.iter().map(|site| site.2).collect();
    assert_eq!(sites, [5, 8]);
}
