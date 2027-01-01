use super::*;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "Haskell" => Rules {
            validate: Some(haskell),
            ..Rules::default()
        },
        "OCaml" => Rules {
            needed: |_| true,
            collect,
            // Retain an argument in an outer application when masking a
            // shadowed value so the call to the outer function survives.
            replacement: Some(b'0'),
            validate: Some(ocaml_calls),
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}

fn collect(root: Node, src: &[u8], _: bool) -> Masks {
    let ranges = walk(root, |n, children, state| {
        ocaml::exclude(n, src, children, &mut state.params, &mut state.ranges)
    });
    (ranges, false)
}

fn haskell(root: Node, src: &[u8], facts: &mut Validation) {
    specialists::walk(root, |node, _, _| {
        match node.ty() {
            // Nested contexts can rebind an outer name. Ordinary parameters
            // have already been excluded by Imports::scan.
            b"let_in" | b"lambda" | b"case" | b"do" | b"local_binds" => return false,
            b"apply" => application(node, src, facts),
            _ => {}
        }
        true
    });
}

fn ocaml_calls(root: Node, src: &[u8], facts: &mut Validation) {
    specialists::walk(root, |node, _, _| {
        if node.ty() == b"application_expression" {
            application(node, src, facts);
        }
        true
    });
}

// Callback arguments and callable value references may share an edge
// with an application. Only its function child is a direct call.
fn application(node: Node, src: &[u8], facts: &mut Validation) {
    if let Some(function) = node.field(b"function") {
        let name = match function.ty() {
            b"variable" => Some(function),
            b"qualified" => function.field(b"id"),
            b"value_path" => function
                .children()
                .into_iter()
                .find(|n| n.ty() == b"value_name"),
            _ => None,
        };
        if let Some(name) = name {
            let key = function.text(src);
            // Use the same lexical exclusions as the native
            // resolver, including within a mixed-scope edge.
            if facts
                .native
                .binary_search_by_key(&function.start(), |r| r.start)
                .is_err()
            {
                facts.specialists.insert(key, name);
            }
        }
    }
}
