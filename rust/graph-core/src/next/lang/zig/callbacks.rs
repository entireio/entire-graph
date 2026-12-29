//! A direct invocation of an anytype argument has a concrete target for
//! each instantiation that passes a known function declaration. Keep the
//! invocation on the generic body and exclude values merely passed on.
use crate::{
    model::Parsed,
    syntax::{Node, View},
};
use std::collections::{HashMap, HashSet};

struct Function {
    start: usize,
    arity: usize,
    callbacks: Vec<(usize, usize, usize)>,
}

fn calls(body: Node, mut visit: impl FnMut(Node, Node, &[Node])) {
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        if matches!(
            n.ty(),
            b"function_declaration"
                | b"struct_declaration"
                | b"union_declaration"
                | b"enum_declaration"
                | b"opaque_declaration"
        ) {
            continue;
        }
        let children = n.children();
        if n.ty() == b"call_expression" {
            if let Some((head, args)) = children.split_first() {
                if head.ty() == b"identifier" && !args.iter().any(|n| n.ty() == b"comment") {
                    visit(n, *head, args);
                }
            }
        }
        stack.extend(children.into_iter().rev());
    }
}

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    let src = view.src;
    if view.root.has_error() || !src.windows(7).any(|s| s == b"anytype") {
        return;
    }
    let mut functions = HashMap::new();
    let mut bodies = Vec::new();
    for decl in view.root.children() {
        if decl.ty() == b"test_declaration" {
            bodies.push(decl);
            continue;
        }
        if decl.ty() != b"function_declaration" {
            continue;
        }
        let (Some(name), Some(body), Some(list)) = (
            decl.field(b"name"),
            decl.field(b"body"),
            decl.child(b"parameters"),
        ) else {
            continue;
        };
        let params: Vec<_> = list
            .children()
            .into_iter()
            .filter(|p| p.ty() == b"parameter")
            .collect();
        let mut callbacks = Vec::new();
        for (pos, p) in params.iter().enumerate() {
            if !p
                .field(b"type")
                .is_some_and(|ty| ty.text(src) == b"anytype")
            {
                continue;
            }
            let Some(id) = p.field(b"name") else {
                continue;
            };
            calls(body, |site, callee, args| {
                if callee.text(src) == id.text(src) {
                    callbacks.push((pos, args.len(), site.start_line()));
                }
            });
        }
        bodies.push(body);
        if functions
            .insert(
                name.text(src),
                Function {
                    start: decl.start(),
                    arity: params.len(),
                    callbacks,
                },
            )
            .is_some()
        {
            return;
        }
    }
    if !functions.values().any(|f| !f.callbacks.is_empty()) {
        return;
    }
    let mut seen = HashSet::new();
    for body in bodies {
        calls(body, |_, head, args| {
            let Some(generic) = functions.get(head.text(src)) else {
                return;
            };
            if args.len() != generic.arity {
                return;
            }
            for &(pos, arity, line) in &generic.callbacks {
                let arg = args[pos];
                if arg.ty() != b"identifier" {
                    continue;
                }
                let Some(target) = functions.get(arg.text(src)) else {
                    continue;
                };
                if arity == target.arity
                    && generic.start != target.start
                    && seen.insert((generic.start, target.start, line))
                {
                    parsed
                        .component_calls
                        .push((generic.start, target.start, line));
                }
            }
        });
    }
}

#[test]
fn zig_generic_callback_binds_only_direct_function_values() {
    let src = br#"fn one(x: u8) void { _ = x; }
fn two(x: u8) void { _ = x; }
fn call(f: anytype) void { f(1); }
fn pass(g: anytype) void { _ = g; }
test "apply" { call(one); call(two); pass(one); call(pkg.one); }"#;
    let parsed = crate::syntax::parse("file.zig", "Zig", src);
    let pairs = &parsed.component_calls;
    assert_eq!(pairs.len(), 2);
    assert!(pairs
        .iter()
        .all(|&(a, b, line)| src[a..].starts_with(b"fn call")
            && (src[b..].starts_with(b"fn one") || src[b..].starts_with(b"fn two"))
            && line == 3));
}
