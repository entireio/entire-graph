use super::*;
use Kind::*;

/// Byte ranges of the code an OCaml implementation runs at its top level,
/// read from the syntax tree whatever lines it spans: the body of a `let`
/// that binds no name (`let () = ...`, `let _ = ...`) and a top-level
/// expression item. None when the tree has an error, so nothing is guessed.
pub(crate) fn ocaml_top_level(src: &[u8]) -> Option<Vec<std::ops::Range<usize>>> {
    let masked = module_sites::masked(Language::OCaml, src);
    let mut parser = Parser::new(unsafe { tree_sitter_ocaml() });
    let tree = parser.parse(&masked)?;
    top_level_from(unsafe { ts_tree_root_node(tree.0) }, &masked)
}

pub(in super::super) fn top_level_from(
    root: Node,
    masked: &[u8],
) -> Option<Vec<std::ops::Range<usize>>> {
    if root.has_error() {
        return None;
    }
    let mut out = Vec::new();
    for n in root.children() {
        match n.ty() {
            b"value_definition" if !ocaml_binds_name(n, masked) => {
                for binding in n.children() {
                    if let Some(body) = binding
                        .field(b"body")
                        .filter(|_| binding.ty() == b"let_binding")
                    {
                        out.push(body.start()..body.end());
                    }
                }
            }
            b"expression_item" => out.push(n.start()..n.end()),
            _ => {}
        }
    }
    Some(out)
}

// Whether a let definition binds any name: a unit or wildcard pattern in
// every binding binds none.
fn ocaml_binds_name(n: Node, src: &[u8]) -> bool {
    let bindings: Vec<_> = n
        .children()
        .into_iter()
        .filter(|c| c.ty() == b"let_binding")
        .collect();
    bindings.is_empty()
        || bindings.into_iter().any(|binding| {
            let Some(pattern) = binding
                .field(b"pattern")
                .or_else(|| binding.children().into_iter().next())
            else {
                return true;
            };
            !(pattern.ty() == b"unit" || pattern.ty() == b"value_name" && pattern.text(src) == b"_")
        })
}

fn haskell_adjacent(n: Node, next: bool) -> Option<Node> {
    let mut other = n.sibling(next)?;
    while matches!(other.ty(), b"comment" | b"haddock" | b"pragma" | b"cpp") {
        other = other.sibling(next)?
    }
    Some(other)
}

// Prefix signatures and infix equations have different grammar shapes.
// Use the operator token for both, including a backticked variable.
fn haskell_binder(n: Node) -> Option<Node> {
    if !crate::next::use_family("Haskell") {
        return n.field(b"name");
    }
    let id = n.field(b"name").or_else(|| {
        if n.ty() != b"function" {
            return None;
        }
        n.child(b"infix")?.field(b"operator")
    })?;
    match id.ty() {
        b"prefix_id" => id.child(b"operator"),
        b"infix_id" => id.child(b"variable"),
        b"variable" | b"operator" => Some(id),
        _ => None,
    }
}

fn haskell(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    let kind = match n.ty() {
        b"class" => Class,
        b"function" | b"bind" | b"signature" => {
            let name = haskell_binder(n)?.text(src);
            if haskell_adjacent(n, n.ty() == b"signature").is_some_and(|other| {
                matches!(other.ty(), b"function" | b"bind")
                    && haskell_binder(other).is_some_and(|c| c.text(src) == name)
            }) {
                return None;
            }
            return Some((Function, name));
        }
        _ => return declaration(n, src, _local),
    };
    Some((kind, n.ident(src)))
}

fn ocaml(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    match n.ty() {
        // `let () = main ()` and `let _ = f ()` bind no name: they are
        // top-level code, not declarations.
        b"value_definition" if !ocaml_binds_name(n, src) => return None,
        b"value_definition" if crate::next::use_family("OCaml") => {
            // Attribute payloads can contain value names before the binder,
            // for example let[@inline never] exchange r v = ...
            if let Some(pattern) = n
                .child(b"let_binding")
                .and_then(|binding| binding.field(b"pattern"))
                .filter(|pat| pat.ty() == b"value_name" && pat.text(src) != b"_")
            {
                return Some((Function, pattern.text(src)));
            }
            declaration(n, src, _local)
        }
        _ => declaration(n, src, _local),
    }
}

fn enter(n: Node, src: &[u8], ctx: &mut Context, out: &mut Declarations) -> Enter {
    let value_parent = if n.ty() == b"value_definition" {
        n.parent()
    } else {
        None
    };
    if let Some(item) = value_parent.and_then(|p| ocaml_modules::structure_item(n, p, src)) {
        if let ocaml_modules::StructureItem::Group(members) = item {
            let kind = if value_parent.is_some_and(|p| p.ty() == b"compilation_unit") {
                Function
            } else {
                Method
            };
            for member in members {
                let row = out.emit(
                    member.binding,
                    kind,
                    ctx.owner,
                    member.name.text(src),
                    ELEMENT,
                );
                let line = unsafe { ts_node_start_point(member.keyword).row as usize + 1 };
                out.elements
                    .insert(row, (member.keyword.start(), member.binding.end(), line));
            }
        }
        // Even a hidden row for a private binding would count as a
        // duplicate when assigning symbol IDs. Still visit its body.
        ctx.local = true;
        return Enter::Children;
    }
    Enter::Continue
}
pub(in crate::syntax) const HASKELL: Rules = Rules {
    declare: haskell,
    ..Rules::DEFAULT
};

pub(in crate::syntax) const OCAML: Rules = Rules {
    declare: ocaml,
    enter: Some(enter),
    elements: true,
    flags: |n, _, _| {
        if n.ty() == b"value_definition" && n.parent().is_some_and(|p| p.ty() == b"let_expression")
        {
            LOCAL
        } else {
            0
        }
    },
    ..Rules::DEFAULT
};

#[test]
fn ocaml_compilation_unit_recursive_bindings_keep_independent_spans() {
    let src = b"let[@inline never] step n = n - 1
let rec even n = n = 0 || odd (step n)
and odd n = n <> 0 && even (step n)
let plain x = let rec inner x = x and local x = inner x in local x
module M = struct
  let rec a x = b x
  and b x = a x
end";
    let parsed = crate::syntax::parse("pairs.ml", "OCaml", src);
    let defs: Vec<_> = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "function" && !e.local)
        .map(|e| (e.name.as_str(), e.start_line, e.end_line))
        .collect();
    assert_eq!(
        defs,
        [
            ("step", 1, 1),
            ("even", 2, 2),
            ("odd", 3, 3),
            ("plain", 4, 4)
        ]
    );
    let methods: Vec<_> = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "method")
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(methods, ["M.a", "M.b"]);
}

#[test]
fn haskell_infix_binder_uses_first_equation_not_signature() {
    let src = b"module Library where
(<+>) :: a -> b -> a
x <+> y = x
choose :: a -> a -> a
x `choose` y = x
x `choose` _ = x
f a b = a <+> b
";
    let parsed = crate::syntax::parse("Library.hs", "Haskell", src);
    let names: Vec<_> = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "function")
        .map(|e| (e.name.as_str(), e.start_line))
        .collect();
    assert_eq!(names, [("<+>", 3), ("choose", 5), ("f", 7)]);
}
