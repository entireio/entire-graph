//! Direct calls and do-block actions from the Haskell syntax tree.
use super::super::local_targets::Targets;
use crate::{
    model::Parsed,
    syntax::{Node, View},
};

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    if view.root.has_error() {
        return;
    }
    let Some(decls) = view.root.child(b"declarations") else {
        return;
    };
    let declarations = decls.children();
    equations(&declarations, view.src, parsed);
    if !view.src.contains(&b'(') {
        return;
    }
    // Bare, parenthesized do-block actions before any potential binding.
    let bindings: Vec<_> = declarations
        .into_iter()
        .filter(|n| n.ty() == b"bind" && n.field(b"name").is_some_and(|id| id.ty() == b"variable"))
        .collect();
    let mut targets = Targets::new(&parsed.entities, &bindings);
    for caller in bindings {
        if caller.child(b"local_binds").is_some() {
            continue;
        }
        let Some(body) = caller
            .field(b"match")
            .and_then(|n| n.field(b"expression"))
            .filter(|n| n.ty() == b"do")
        else {
            continue;
        };
        for statement in body.children() {
            match statement.ty() {
                b"comment" => continue,
                b"exp" => {}
                _ => break,
            }
            let Some(id) = statement
                .child(b"parens")
                .and_then(|n| n.field(b"expression"))
                .filter(|n| n.ty() == b"variable")
            else {
                continue;
            };
            if let Some(at) = targets.get(id.text(view.src)) {
                targets.record(&mut parsed.component_calls, caller, at, id);
            }
        }
    }
}

#[test]
fn haskell_parenthesized_action_requires_unshadowed_statement() {
    let src = b"module Main where
total = putStrLn \"total\"
other = putStrLn \"other\"
main = do
  (total)
  run (other)
  let other = putStrLn \"local\"
  (other)
";
    let parsed = crate::syntax::parse("Main.hs", "Haskell", src);
    let sites: Vec<_> = parsed.component_calls.iter().map(|row| row.2).collect();
    assert_eq!(sites, [5]);
}

// The first equation supplies the symbol and byte range. Inspect later
// equations separately, since each has a fresh set of parameter bindings.
fn equations(decls: &[Node], src: &[u8], parsed: &mut Parsed) {
    // A similarly named binding in a different equation's where clause
    // is not in scope here. Pass only actual top-level declarations.
    let top: std::collections::HashSet<_> = decls.iter().map(|n| n.start()).collect();
    let mut targets = Targets::new(
        parsed
            .entities
            .iter()
            .filter(|e| top.contains(&e.source_start_byte)),
        decls,
    );
    // Symbolic operators are applications too. Only inspect expressions
    // if this module actually defines a symbolic infix function.
    if crate::next::use_family("Haskell")
        && decls.iter().any(|d| {
            d.ty() == b"function"
                && d.child(b"infix")
                    .and_then(|n| n.field(b"operator"))
                    .is_some_and(|op| op.ty() == b"operator")
        })
    {
        for &owner in decls {
            if owner.ty() != b"function"
                || owner.child(b"local_binds").is_some()
                || !owner
                    .field(b"name")
                    .is_some_and(|id| targets.get(id.text(src)) == Some(owner.start()))
            {
                continue;
            }
            let mut todo = vec![owner];
            while let Some(n) = todo.pop() {
                match n.ty() {
                    b"infix" => {
                        if let Some(op) = n.field(b"operator").filter(|op| op.ty() == b"operator") {
                            if let Some(at) = targets.get(op.text(src)) {
                                targets.record(&mut parsed.component_calls, owner, at, op);
                            }
                        }
                        todo.extend(n.field(b"left_operand"));
                        todo.extend(n.field(b"right_operand"));
                    }
                    b"function" | b"alternatives" | b"alternative"
                        if n.child(b"local_binds").is_none() =>
                    {
                        todo.extend(
                            n.children()
                                .into_iter()
                                .filter(|x| matches!(x.ty(), b"match" | b"alternative")),
                        );
                    }
                    b"match" if n.child(b"guards").is_none() => todo.extend(n.field(b"expression")),
                    b"case" => todo.extend(n.field(b"alternatives")),
                    b"parens" => todo.extend(n.field(b"expression")),
                    _ => {}
                }
            }
        }
    }
    let mut first: Option<(Node, &[u8])> = None;
    for &decl in decls {
        if matches!(decl.ty(), b"comment" | b"haddock" | b"pragma") {
            continue;
        }
        let Some(id) = decl
            .field(b"name")
            .filter(|id| decl.ty() == b"function" && id.ty() == b"variable")
        else {
            first = None;
            continue;
        };
        let name = id.text(src);
        let Some((owner, _)) = first.filter(|(_, n)| *n == name) else {
            first = Some((decl, name));
            continue;
        };
        if targets.get(name) != Some(owner.start()) || decl.child(b"local_binds").is_some() {
            continue;
        }
        let Some(patterns) = decl.field(b"patterns") else {
            continue;
        };
        // A record wildcard may implicitly bind the name of a field.
        if patterns.text(src).windows(2).any(|s| s == b"..") {
            continue;
        }
        for rhs in decl
            .children()
            .into_iter()
            .filter(|n| n.ty() == b"match" && n.child(b"guards").is_none())
        {
            let Some(root) = rhs.field(b"expression") else {
                continue;
            };
            let mut expressions = vec![root];
            while let Some(mut expr) = expressions.pop() {
                if expr.ty() == b"infix" {
                    expressions.extend(expr.field(b"left_operand"));
                    expressions.extend(expr.field(b"right_operand"));
                    continue;
                }
                if expr.ty() != b"apply" {
                    continue;
                }
                // Peel f x y to its unqualified head. No traversal into lambdas,
                // case alternatives or other scopes with nested bindings.
                while expr.ty() == b"apply" {
                    let Some(head) = expr.field(b"function") else {
                        break;
                    };
                    expr = head;
                }
                if expr.ty() != b"variable" {
                    continue;
                }
                let callee = expr.text(src);
                let Some(target) = targets.get(callee) else {
                    continue;
                };
                let mut stack = vec![patterns];
                let mut shadowed = false;
                while let Some(pattern) = stack.pop() {
                    if pattern.text(src) == callee {
                        shadowed = true;
                        break;
                    }
                    stack.extend(pattern.children());
                }
                if !shadowed {
                    targets.record(&mut parsed.component_calls, owner, target, expr);
                }
            }
        }
    }
}

#[test]
fn haskell_later_equation_requires_unshadowed_application() {
    let src = b"module M where
fallback x = x
pick [] = []
-- same function
pick (x:xs) = x : fallback xs
run [] = id
run (fallback:_) = fallback 1
other [] = []
other (_:xs) = fallback xs where fallback = reverse
";
    let parsed = crate::syntax::parse("M.hs", "Haskell", src);
    let sites: Vec<_> = parsed.component_calls.iter().map(|row| row.2).collect();
    assert_eq!(sites, [5]);
}

#[test]
fn haskell_infix_application_distinguishes_local_binders_and_sections() {
    let parsed = crate::syntax::parse(
        "M.hs",
        "Haskell",
        b"module M where
x <+> y = x
run x y = case x of
    True -> x <+> y
    False -> y
shadow x y = x <+> y where a <+> b = b
section x = (x <+>)
value = (<+>)
qualified x y = x Other.<+> y
",
    );
    let sites: Vec<_> = parsed.component_calls.iter().map(|s| s.2).collect();
    assert_eq!(sites, [4]);
}
