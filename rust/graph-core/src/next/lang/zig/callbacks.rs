//! A direct invocation of an anytype or function argument has a concrete target for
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

// Zig callbacks often live in a function-local namespace. The same
// `S.compare` spelling in another test or a nested block is unrelated.
type LocalMethods<'s> = HashMap<(&'s [u8], &'s [u8]), Option<(usize, usize)>>;
fn local_methods(body: Node, src: &[u8]) -> LocalMethods<'_> {
    let block = body
        .child(b"block")
        .filter(|_| body.ty() == b"test_declaration")
        .unwrap_or(body);
    let mut methods = LocalMethods::new();
    for decl in block
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"variable_declaration")
    {
        let children = decl.children();
        let [name, container] = children.as_slice() else {
            continue;
        };
        if name.ty() != b"identifier"
            || container.ty() != b"struct_declaration"
            || !decl.all_children().iter().any(|n| n.ty() == b"const")
        {
            continue;
        }
        for f in container
            .children()
            .into_iter()
            .filter(|n| n.ty() == b"function_declaration")
        {
            let (Some(method), Some(params), Some(_)) =
                (f.field(b"name"), f.child(b"parameters"), f.field(b"body"))
            else {
                continue;
            };
            let arity = params
                .children()
                .iter()
                .filter(|p| p.ty() == b"parameter")
                .count();
            methods
                .entry((name.text(src), method.text(src)))
                .and_modify(|v| *v = None)
                .or_insert(Some((f.start(), arity)));
        }
    }
    methods
}

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    let src = view.src;
    let typed = crate::next::use_family("Zig");
    if view.root.has_error()
        || (!src.windows(7).any(|s| s == b"anytype") && !src.windows(8).any(|s| s == b"comptime"))
    {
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
            if !p.field(b"type").is_some_and(|ty| {
                ty.text(src) == b"anytype"
                    || (typed
                        && ty.ty() == b"function_signature"
                        && p.all_children().iter().any(|n| n.ty() == b"comptime"))
            }) {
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
        let methods = if typed {
            local_methods(body, src)
        } else {
            LocalMethods::default()
        };
        calls(body, |site, head, args| {
            let Some(generic) = functions.get(head.text(src)) else {
                return;
            };
            if args.len() != generic.arity {
                return;
            }
            for &(pos, arity, line) in &generic.callbacks {
                let arg = args[pos];
                let target = match arg.ty() {
                    b"identifier" => functions.get(arg.text(src)).map(|f| (f.start, f.arity)),
                    b"field_expression" => arg
                        .field(b"object")
                        .filter(|v| v.ty() == b"identifier")
                        .zip(arg.field(b"member"))
                        .and_then(|(v, m)| methods.get(&(v.text(src), m.text(src))))
                        .copied()
                        .flatten()
                        .filter(|(at, _)| *at < site.start()),
                    _ => None,
                };
                let Some((target, parameters)) = target else {
                    continue;
                };
                if arity == parameters
                    && generic.start != target
                    && seen.insert((generic.start, target, line))
                {
                    parsed.component_calls.push((generic.start, target, line));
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

#[test]
fn zig_typed_callbacks_respect_the_invoking_block_and_arity() {
    let src = br#"fn visit(x: u8, comptime cmp: fn (u8, u8) bool) bool { return cmp(x, x); }
fn consume(comptime cmp: fn (u8, u8) bool) void { _ = cmp; }
test "first" {
    const S = struct { fn check(a: u8, b: u8) bool { return a < b; } };
    _ = visit(1, S.check);
    consume(S.check);
}
test "second" {
    const S = struct { fn check(a: u8, b: u8) bool { return a > b; } };
    _ = visit(1, S.check);
}
test "unknown" { _ = visit(1, S.check); }
test "wrong" {
    const S = struct { fn check(a: u8) bool { return a == 1; } };
    _ = visit(1, S.check);
}"#;
    let parsed = crate::syntax::parse("sort.zig", "Zig", src);
    assert_eq!(parsed.component_calls.len(), 2);
    let starts: Vec<_> = parsed
        .component_calls
        .iter()
        .map(|&(a, b, line)| {
            assert_eq!((a, line), (0, 1));
            assert!(src[b..].starts_with(b"fn check"));
            b
        })
        .collect();
    assert!(starts[0] < starts[1]);
}
