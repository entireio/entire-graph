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
    specialists::walk(root, |node, _, _| {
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
                    facts.calls.push((atom.start(), arguments(node, src)));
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
