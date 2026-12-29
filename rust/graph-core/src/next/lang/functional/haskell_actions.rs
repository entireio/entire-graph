//! An expression statement in a do block executes an action. A bare name
//! enclosed in parentheses can still be a direct reference to that action.
//! Ignore arbitrary expressions, parameters, where clauses and every statement
//! after a potential local binding.
use super::super::local_targets::Targets;
use crate::{model::Parsed, syntax::View};

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    if view.root.has_error() || !view.src.contains(&b'(') {
        return;
    }
    let Some(decls) = view.root.child(b"declarations") else {
        return;
    };
    let bindings: Vec<_> = decls
        .children()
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
