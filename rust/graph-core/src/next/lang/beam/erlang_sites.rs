//! Function identities in Erlang include arity. Keep the argument counts
//! from the declaration tree, so nested arguments never become separators.
use super::*;

#[derive(Default, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Facts {
    pub declarations: Vec<(usize, usize)>,
    pub calls: Vec<(usize, Option<Arguments>)>,
    pub includes: Vec<(usize, String)>,
    pub defines: Vec<(String, bool)>,
    pub conditional: bool,
    pub opaque: bool,
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Arguments {
    pub count: usize,
    pub pending: Option<String>,
}

fn arguments(node: Node, src: &[u8]) -> Option<Arguments> {
    let args = node.field(b"args")?;
    if args.has_error() || args.is_missing() {
        return None;
    }
    let mut count = 0;
    let mut pending = None;
    for arg in args.children() {
        if arg.ty() == b"comment" {
            continue;
        }
        // An unexpanded macro can stand for a comma-separated list. The
        // predefined module name is a single atom in any compilation unit.
        if arg.ty() == b"macro_call_expr" && arg.text(src) != b"?MODULE" {
            let name = std::str::from_utf8(arg.text(src).strip_prefix(b"?")?).ok()?;
            if pending.is_some() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return None;
            }
            pending = Some(name.to_owned());
        }
        count += 1;
    }
    Some(Arguments { count, pending })
}

// Only plain literal filenames are eligible. Macro-composed names,
// include_lib, undef and conditional definitions do not establish a value.
fn include(node: Node, src: &[u8]) -> Option<String> {
    let file = node.field(b"file")?.text(src);
    let name = std::str::from_utf8(file.strip_prefix(b"\"")?.strip_suffix(b"\"")?).ok()?;
    (name.ends_with(".hrl")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        && node
            .children()
            .iter()
            .filter(|n| n.ty() != b"comment")
            .count()
            == 1)
        .then(|| name.to_owned())
}

pub(in crate::syntax) fn collect(root: Node, src: &[u8]) -> Exclusions {
    let mut facts = Facts {
        opaque: root.has_error(),
        ..Facts::default()
    };
    // A literal defined unconditionally in this file is known from the
    // directive onward. A previous conditional include does not invalidate
    // it. Never infer a definition from just one preprocessing branch.
    let mut depth = (!root.has_error()).then_some(0usize);
    let mut literals = std::collections::HashMap::<&[u8], usize>::new();
    specialists::walk(root, |node, _, _| {
        match node.ty() {
            b"pp_include" | b"pp_include_lib" | b"pp_undef" => literals.clear(),
            b"pp_if" | b"pp_ifdef" | b"pp_ifndef" => depth = depth.map(|n| n + 1),
            b"pp_endif" => depth = depth.and_then(|n| n.checked_sub(1)),
            b"pp_else" | b"pp_elif" if depth == Some(0) => depth = None,
            _ => {}
        }
        match node.ty() {
            b"fun_decl" => {
                if let Some(args) = node
                    .child(b"function_clause")
                    .and_then(|c| arguments(c, src))
                    .filter(|a| a.pending.is_none())
                {
                    facts.declarations.push((node.start(), args.count));
                }
            }
            b"call" => {
                if let Some(atom) = node.field(b"expr").filter(|n| n.ty() == b"atom") {
                    let mut args = arguments(node, src);
                    if let Some(args) = args.as_mut() {
                        if depth.is_some()
                            && args
                                .pending
                                .as_deref()
                                .and_then(|name| literals.get(name.as_bytes()))
                                .is_some_and(|end| *end <= atom.start())
                        {
                            args.pending = None;
                        }
                    }
                    facts.calls.push((atom.start(), args));
                }
            }
            b"pp_include" => match include(node, src) {
                Some(name) => facts.includes.push((node.end(), name)),
                None => facts.opaque = true,
            },
            b"pp_undef" | b"pp_include_lib" => facts.opaque = true,
            b"pp_define" => {
                if let Some(lhs) = node.field(b"lhs") {
                    let name = String::from_utf8_lossy(lhs.text(src)).into_owned();
                    let single = node.field(b"replacement").is_some_and(|n| {
                        matches!(n.ty(), b"integer" | b"tuple") && !n.text(src).contains(&b'?')
                    });
                    if single && depth == Some(0) {
                        literals.insert(lhs.text(src), node.end());
                    } else {
                        literals.remove(lhs.text(src));
                    }
                    facts.defines.push((name, single));
                } else {
                    facts.opaque = true;
                }
            }
            b"pp_if" | b"pp_ifdef" | b"pp_ifndef" | b"pp_elif" | b"pp_else" | b"pp_endif" => {
                facts.conditional = true
            }
            _ => {}
        }
        true
    });
    Exclusions::ErlangCalls(Box::new(facts))
}

// erlang:apply(F, Args) uses the arity of the proper list. Count
// top-level cells only. A variable tail or macro can change its length.
fn applied(expr: Node, src: &[u8]) -> Option<(Node, usize)> {
    let module = expr.field(b"module")?.field(b"module")?;
    let call = expr.field(b"fun")?;
    if module.text(src) != b"erlang" || call.field(b"expr")?.text(src) != b"apply" {
        return None;
    }
    let args = call.field(b"args")?.children();
    let [fun, list] = args.as_slice() else {
        return None;
    };
    let mut tail = Some(*list);
    let mut count = 0;
    while let Some(list) = tail.take() {
        if list.ty() != b"list" {
            return None;
        }
        for item in list.children() {
            match item.ty() {
                b"macro_call_expr" => return None,
                b"comment" => continue,
                b"pipe" => {
                    if item.field(b"lhs")?.ty() == b"macro_call_expr" {
                        return None;
                    }
                    tail = Some(item.field(b"rhs")?);
                }
                _ => {}
            }
            count += 1;
        }
    }
    Some((*fun, count))
}

// Named fun values are not calls until invoked. Only read straight-line
// expressions in a clause body. Erlang variables are single-assignment, but
// the same spelling in another clause or an anonymous fun has a new scope.
pub(in crate::syntax) fn named_invocations(
    view: &crate::syntax::View,
    parsed: &mut crate::model::Parsed,
) {
    use std::collections::{HashMap, HashSet};
    let Exclusions::ErlangCalls(facts) = &parsed.call_exclusions else {
        return;
    };
    let src = view.src;
    if !crate::next::use_family("Erlang")
        || facts.conditional
        || view.root.has_error()
        || !src.windows(3).any(|w| w == b"fun")
    {
        return;
    }
    let mut targets = HashMap::new();
    for entity in parsed.entities.iter().filter(|e| e.kind == "function") {
        let offset = entity.source_start_byte;
        let Ok(idx) = facts.declarations.binary_search_by_key(&offset, |d| d.0) else {
            continue;
        };
        let key = (entity.name.as_bytes(), facts.declarations[idx].1);
        targets
            .entry(key)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(offset));
    }
    let mut seen = HashSet::new();
    for declaration in view
        .root
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"fun_decl")
    {
        let Some(clause) = declaration.child(b"function_clause") else {
            continue;
        };
        let (Some(name), Some(arity), Some(body)) = (
            clause.field(b"name"),
            arguments(clause, src),
            clause.field(b"body"),
        ) else {
            continue;
        };
        if arity.pending.is_some() {
            continue;
        }
        let Some(&Some(caller)) = targets.get(&(name.text(src), arity.count)) else {
            continue;
        };
        let mut bindings = HashMap::new();
        for expr in body.children() {
            if expr.ty() == b"match_expr" {
                if let (Some(lhs), Some(rhs)) = (
                    expr.field(b"lhs").filter(|n| n.ty() == b"var"),
                    expr.field(b"rhs").filter(|n| n.ty() == b"internal_fun"),
                ) {
                    bindings.insert(lhs.text(src), rhs);
                }
                continue;
            }
            let site = match expr.ty() {
                b"remote" if crate::next::use_family("Erlang") => applied(expr, src),
                b"call" => expr.field(b"expr").zip(
                    arguments(expr, src)
                        .filter(|args| args.pending.is_none())
                        .map(|args| args.count),
                ),
                _ => None,
            };
            let Some((callee, supplied)) = site else {
                continue;
            };
            let candidate = match callee.ty() {
                b"var" => bindings.get(callee.text(src)).copied(),
                b"paren_expr" => callee.field(b"expr").filter(|n| n.ty() == b"internal_fun"),
                b"internal_fun" if crate::next::use_family("Erlang") => Some(callee),
                _ => None,
            };
            let Some(fun) = candidate else { continue };
            let Some(arity) = fun
                .field(b"arity")
                .and_then(|n| n.field(b"value"))
                .filter(|n| n.ty() == b"integer")
                .and_then(|n| n.text_str(src).parse::<usize>().ok())
            else {
                continue;
            };
            let Some(name) = fun.field(b"fun").filter(|n| n.ty() == b"atom") else {
                continue;
            };
            if supplied != arity {
                continue;
            }
            if let Some(&Some(target)) = targets.get(&(name.text(src), arity)) {
                if seen.insert((caller, target)) {
                    parsed
                        .component_calls
                        .push((caller, target, expr.start_line()));
                }
            }
        }
    }
}

#[test]
fn erlang_named_fun_requires_local_matching_invocation() {
    let src = b"-module(cart).
charge() -> ok.
charge(A) -> A.
entry() ->
    F = fun charge/1,
    F(42),
    (fun charge/0)().
reference() -> fun charge/0.
wrong() -> (fun charge/1)().
receive_it(F) -> F().
nested() -> fun() -> (fun charge/0)() end.";
    let parsed = crate::syntax::parse("cart.erl", "Erlang", src);
    let line = |at| {
        parsed
            .entities
            .iter()
            .find(|e| e.source_start_byte == at)
            .unwrap()
            .start_line
    };
    let sites: Vec<_> = parsed
        .component_calls
        .iter()
        .map(|&(from, to, site)| (line(from), line(to), site))
        .collect();
    assert_eq!(sites, [(4, 3, 6), (4, 2, 7)]);
}

#[test]
fn erlang_apply_requires_known_fun_and_proper_argument_list() {
    let src = b"-module(direct).
target(X) -> X.
target(X,Y) -> {X,Y}.
one(X) -> erlang:apply(fun target/1,[X]).
two(X) -> erlang:apply(fun target/2,[{X,1},[X]]).
bound(X) -> F=fun target/1, erlang:apply(F,[X]).
tail(X) -> erlang:apply(fun target/2,[X|[X]]).
unknown(X) -> erlang:apply(fun target/2,[X|X]).
wrong(X) -> erlang:apply(fun target/2,[X]).
shadow(X) -> other:apply(fun target/1,[X]).
dynamic(F,X) -> erlang:apply(F,[X]).";
    let parsed = crate::syntax::parse("direct.erl", "Erlang", src);
    let sites: Vec<_> = parsed
        .component_calls
        .iter()
        .map(|&(_, to, site)| {
            let target = parsed
                .entities
                .iter()
                .find(|e| e.source_start_byte == to)
                .unwrap();
            (site, target.start_line)
        })
        .collect();
    assert_eq!(sites, [(4, 2), (5, 3), (6, 2), (7, 3)]);
}
