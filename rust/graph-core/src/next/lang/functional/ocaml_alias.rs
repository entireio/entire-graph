//! A non-recursive local let can name an earlier top-level function.
//! Follow the alias only to an immediate application in its own body.
use super::super::local_targets::Targets;
use crate::{
    model::Parsed,
    syntax::{Node, View},
};

fn binding(definition: Node) -> Option<Node> {
    let children = definition.children();
    let [binding] = children.as_slice() else {
        return None;
    };
    (binding.ty() == b"let_binding").then_some(*binding)
}

fn invoked(expr: Node, src: &[u8]) -> Option<(Node, Node)> {
    let children = expr.children();
    let [def, body] = children.as_slice() else {
        return None;
    };
    if def.ty() != b"value_definition" || def.all_children().iter().any(|n| n.ty() == b"rec") {
        return None;
    }
    let local = binding(*def)?;
    if local.child(b"parameter").is_some() {
        return None;
    }
    let alias = local
        .field(b"pattern")
        .filter(|n| n.ty() == b"value_name")?;
    let value = local
        .field(b"body")
        .filter(|n| n.ty() == b"value_path" && n.children().len() == 1)?;
    let first = if body.ty() == b"sequence_expression" {
        body.field(b"left")?
    } else {
        *body
    };
    let function = first.field(b"function")?;
    (first.ty() == b"application_expression" && function.text(src) == alias.text(src))
        .then_some((value, function))
}

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    let src = view.src;
    if view.root.has_error() || !view.path.ends_with(".ml") || !src.windows(2).any(|w| w == b"in") {
        return;
    }
    let mut declarations = Vec::new();
    for form in view.root.children() {
        if form.ty() == b"comment" {
            continue;
        }
        // Opens, includes and destructuring patterns can replace a name.
        if form.ty() != b"value_definition" {
            return;
        }
        let Some(item) = binding(form) else {
            return;
        };
        match item.field(b"pattern").map(Node::ty) {
            Some(b"value_name") if item.child(b"parameter").is_some() => declarations.push(form),
            Some(b"unit") => {}
            _ => return,
        }
    }
    let mut targets = Targets::new(&parsed.entities, &declarations);
    for decl in declarations {
        let Some(item) = binding(decl) else { continue };
        let Some(mut expr) = item.field(b"body") else {
            continue;
        };
        while expr.ty() == b"sequence_expression" {
            let Some(next) = expr.field(b"right") else {
                break;
            };
            expr = next;
        }
        if expr.ty() != b"let_expression" {
            continue;
        }
        let Some((target, site)) = invoked(expr, src) else {
            continue;
        };
        let name = target.text(src);
        if item
            .children()
            .iter()
            .filter(|n| n.ty() == b"parameter")
            .any(|p| {
                !p.field(b"pattern").is_some_and(|n| {
                    n.ty() == b"unit" || n.ty() == b"value_pattern" && n.text(src) != name
                })
            })
        {
            continue;
        }
        if let Some(at) = targets.get(name).filter(|&at| at < decl.start()) {
            targets.record(&mut parsed.component_calls, decl, at, site);
        }
    }
}

#[test]
fn ocaml_alias_must_apply_unshadowed_function_in_its_scope() {
    let parsed = crate::syntax::parse(
        "cart.ml",
        "OCaml",
        b"let total () = ()
let checkout () = let f = total in f ()
let shadow total = let f = total in f ()
let escape () = let f = total in f
let changed () = let f = total in let f = print_endline in f \"ignored\"
",
    );
    let sites: Vec<_> = parsed.component_calls.iter().map(|s| s.2).collect();
    assert_eq!(sites, [2]);
}
