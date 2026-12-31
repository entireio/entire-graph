//! Recover simple local calls through parentheses and the default-environment
//! form of do.call. Restrict these to plain function definitions and straight
//! line bodies without assignments or replacement environments.
use super::super::local_targets::Targets;
use crate::{
    model::Parsed,
    syntax::{Node, View},
};

fn callee<'a>(call: Node, src: &'a [u8], builtin: bool) -> Option<&'a [u8]> {
    let func = call.field(b"function")?;
    if func.ty() == b"parenthesized_expression" {
        return func
            .field(b"body")
            .filter(|n| n.ty() == b"identifier")
            .map(|n| n.text(src));
    }
    if !builtin || func.text(src) != b"do.call" {
        return None;
    }
    let args = call.field(b"arguments")?.children();
    let [a, comma, b] = args.as_slice() else {
        return None;
    };
    if comma.ty() != b"comma" {
        return None;
    }
    // Named arguments are matched before positional arguments in R.
    // Never infer through a partial match, quote or envir override.
    let label = |n: &Node| n.field(b"name").map(|n| n.text(src));
    let family = crate::next::use_family("R");
    if !family && (label(a).is_some() || label(b).is_some()) {
        return None;
    }
    let what = match (label(a), label(b)) {
        (None | Some(b"what"), None | Some(b"args")) => a,
        (Some(b"args"), None | Some(b"what")) | (None, Some(b"what")) => b,
        _ => return None,
    };
    let value = what.field(b"value")?;
    if family && value.ty() == b"identifier" {
        return Some(value.text(src));
    }
    let literal = (value.ty() == b"string").then(|| value.text(src))?;
    let q = *literal.first().filter(|q| matches!(q, b'\'' | b'"'))?;
    if !family && q != b'"' {
        return None;
    }
    let name = literal.strip_prefix(&[q])?.strip_suffix(&[q])?;
    if name.contains(&b'\\') {
        return None;
    }
    Some(name)
}

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    let src = view.src;
    if !crate::next::use_family("R") || view.root.has_error() {
        return;
    }
    nested_calls(view, parsed);
    if !src.windows(2).any(|s| s == b")(" || s == b"do") {
        return;
    }
    let mut declarations = Vec::new();
    for form in view.root.children() {
        match form.ty() {
            b"binary_operator"
                if form
                    .field(b"operator")
                    .is_some_and(|op| matches!(op.text(src), b"<-" | b"="))
                    && form.field(b"lhs").is_some_and(|n| n.ty() == b"identifier")
                    && form
                        .field(b"rhs")
                        .is_some_and(|n| n.ty() == b"function_definition") =>
            {
                declarations.push(form)
            }
            b"comment" | b"call" => {}
            _ => return,
        }
    }
    // A nested function assigned inside a different caller is not a
    // competing global. Within the current body we stop at any assignment.
    let mut targets = Targets::new(parsed.entities.iter().filter(|e| !e.local), &declarations);
    for decl in declarations {
        let Some(func) = decl.field(b"rhs") else {
            continue;
        };
        let Some(body) = func.field(b"body").filter(|n| {
            n.ty() == b"braced_expression" || n.ty() == b"call" && crate::next::use_family("R")
        }) else {
            continue;
        };
        let params: Vec<_> = func
            .field(b"parameters")
            .into_iter()
            .flat_map(|n| n.children())
            .filter_map(|n| n.field(b"name"))
            .map(|n| n.text(src))
            .collect();
        let builtin = targets.get(b"do.call").is_none() && !params.contains(&b"do.call".as_slice());
        let expressions = if body.ty() == b"call" {
            vec![body]
        } else {
            body.children()
        };
        for expr in expressions {
            if expr.ty() == b"comment" {
                continue;
            }
            if expr.ty() != b"call"
                || expr
                    .text(src)
                    .windows(2)
                    .any(|s| matches!(s, b"<-" | b"->"))
                || expr.field(b"function").is_some_and(|n| {
                    matches!(n.text(src), b"assign" | b"eval" | b"source" | b"load")
                })
            {
                break;
            }
            let Some(name) = callee(expr, src, builtin) else {
                continue;
            };
            if let Some(at) = targets.get(name).filter(|_| !params.contains(&name)) {
                targets.record(&mut parsed.component_calls, decl, at, expr);
            }
        }
    }
}

#[test]
fn r_local_dispatch_rejects_arguments_rebinding_and_other_environments() {
    let src = br#"charge <- function() { 1 }
receipt <- function() { do.call("charge", list()) }
total <- function() { (charge)() }
shadow <- function(charge) { (charge)() }
other <- function(env) { do.call("charge", list(), envir=env) }
alias <- function() { charge <- function() { 2 }; (charge)() }
"#;
    let parsed = crate::syntax::parse("cart.R", "R", src);
    let lines: Vec<_> = parsed.component_calls.iter().map(|s| s.2).collect();
    assert_eq!(lines, [2, 3]);
}

// A braced body evaluates its statements in order. A direct assignment to
// a function literal installs that closure in the current environment. Do
// not descend into promises, nested functions or quoted expressions.
fn nested_calls(view: &View, parsed: &mut Parsed) {
    use std::collections::HashMap;
    let src = view.src;
    if !parsed
        .entities
        .iter()
        .any(|e| e.local && e.kind == "function")
    {
        return;
    }
    let assignment = |node: Node| {
        if node.ty() != b"binary_operator"
            || !matches!(node.field(b"operator")?.text(src), b"<-" | b"=")
        {
            return None;
        }
        Some((node.field(b"lhs")?.text(src), node.field(b"rhs")?))
    };
    for owner in view.root.children() {
        let Some((_, function)) = assignment(owner) else {
            continue;
        };
        if function.ty() != b"function_definition" {
            continue;
        }
        let Some(body) = function
            .field(b"body")
            .filter(|n| n.ty() == b"braced_expression")
        else {
            continue;
        };
        let mut bound = HashMap::new();
        for statement in body.children() {
            if statement.ty() == b"comment" {
                continue;
            }
            let binding = assignment(statement);
            let expr = binding.map_or(statement, |(_, value)| value);
            if let Some((name, value)) = binding {
                if value.ty() == b"function_definition"
                    && statement
                        .field(b"lhs")
                        .is_some_and(|n| n.ty() == b"identifier")
                {
                    bound.insert(name, statement.start());
                    continue;
                }
            }
            if expr.ty() == b"call" {
                let Some(callee) = expr.field(b"function").filter(|n| n.ty() == b"identifier")
                else {
                    break;
                };
                let name = callee.text(src);
                if let Some(&target) = bound.get(name) {
                    parsed
                        .component_calls
                        .push((owner.start(), target, expr.start_line()));
                }
                // Account for assignments inside arguments as well. A
                // reflective write or replacement target ends the proof.
                if !bound.is_empty() {
                    let mut stack = vec![expr];
                    while let Some(part) = stack.pop() {
                        if let Some((name, _)) = assignment(part) {
                            if part
                                .field(b"lhs")
                                .is_some_and(|lhs| lhs.ty() == b"identifier")
                            {
                                bound.remove(name);
                            } else {
                                bound.clear();
                                break;
                            }
                        } else if part
                            .field(b"operator")
                            .is_some_and(|op| matches!(op.text(src), b"<<-" | b"->" | b"->>"))
                            || part.field(b"function").is_some_and(|f| {
                                matches!(
                                    f.text(src),
                                    b"assign"
                                        | b"eval"
                                        | b"evalq"
                                        | b"load"
                                        | b"source"
                                        | b"rm"
                                        | b"remove"
                                        | b"list2env"
                                )
                            })
                        {
                            bound.clear();
                            break;
                        }
                        stack.extend(part.children());
                    }
                }
            } else if !matches!(expr.ty(), b"identifier" | b"string" | b"integer" | b"float") {
                bound.clear();
            }
            if let Some((name, _)) = binding {
                bound.remove(name);
            }
        }
    }
}

#[test]
fn r_nested_calls_follow_direct_assignment_in_the_current_frame() {
    let src = br#"merge.data.frame <- function(x) {
  fix.by <- function(y) { charmatch(y, x) }
  x <- fix.by(x)
}
other <- function(x) { fix.by(x) }
replaced <- function(x) {
  fix.by <- function(y) y
  fix.by <- x
  fix.by(x)
}"#;
    let parsed = crate::syntax::parse("merge.R", "R", src);
    assert_eq!(
        parsed.component_calls,
        [(0, src.windows(6).position(|s| s == b"fix.by").unwrap(), 3)]
    );
}

#[test]
fn r_do_call_uses_named_what_in_either_order_and_unbraced_bodies() {
    let parsed = crate::syntax::parse(
        "example.R",
        "R",
        br#"charge <- function() 1
direct <- function() do.call("charge",list())
single <- function() { do.call('charge',list()) }
named <- function() do.call(what=charge,args=list())
reverse <- function() do.call(args=list(),what="charge")
shadow <- function(charge) do.call(charge,list())
partial <- function() do.call(wh="charge",args=list())
other <- function() do.call("charge",envir=parent.frame())
"#,
    );
    let lines: Vec<_> = parsed.component_calls.iter().map(|r| r.2).collect();
    assert_eq!(lines, [2, 3, 4, 5]);
}
