use super::*;
use Kind::*;

fn julia_name(mut node: Node, src: &[u8]) -> Option<&[u8]> {
    let signature = node.ty() == b"signature";
    for _ in 0..LIMIT {
        match node.ty() {
            b"signature" | b"where_expression" | b"typed_expression" => {
                node = *node.children().first()?
            }
            b"identifier" if signature => return Some(node.text(src)),
            b"call_expression" => {
                let callee = *node.children().first()?;
                return match callee.ty() {
                    b"identifier" | b"operator" | b"field_expression" => Some(callee.text(src)),
                    b"curly_expression" | b"parametrized_type_expression" => {
                        Some(callee.child(b"identifier")?.text(src))
                    }
                    _ => None,
                };
            }
            _ => return None,
        }
    }
    None
}

fn r_assignment(n: Node, src: &[u8]) -> Option<(Node, Node)> {
    let lhs = n.field(b"lhs")?;
    let rhs = n.field(b"rhs")?;
    match n.field(b"operator")?.text(src) {
        b"=" | b"<-" | b"<<-" => Some((lhs, rhs)),
        b"->" | b"->>" => Some((rhs, lhs)),
        _ => None,
    }
}

// Each suffix of a chain is a separate declaration. Cache the distance
// to its terminal value as well as the kind, since a suffix can be inside
// the depth budget even when the head is not.
fn r_declaration<'a>(n: Node, src: &'a [u8], chains: &mut Chains) -> Option<(Kind, &'a [u8])> {
    let (target, mut value) = r_assignment(n, src)?;
    let name = match target.ty() {
        b"identifier" => target.text(src),
        b"string" => trim(target.child(b"string_content")?.text(src)),
        _ => return None,
    };
    let mut path = Vec::new();
    let mut terminal = loop {
        if value.ty() != b"binary_operator" {
            break match value.ty() {
                b"function_definition" => Some((Kind::Function, 0)),
                b"call"
                    if value.field(b"function").is_some_and(|f| {
                        matches!(
                            trim(f.text(src)),
                            b"R6Class" | b"R6::R6Class" | b"setRefClass" | b"methods::setRefClass"
                        )
                    }) =>
                {
                    Some((Kind::Class, 0))
                }
                _ => None,
            };
        }
        let key = (value.start(), value.end());
        if let Some(result) = chains.get(&key) {
            break *result;
        }
        // The entity walk can visit at most LIMIT suffixes. Looking ahead
        // another LIMIT assignments proves none can reach a declaration.
        if path.len() >= 2 * LIMIT as usize {
            path.truncate(LIMIT as usize);
            break None;
        }
        path.push(key);
        let Some((_, next)) = r_assignment(value, src) else {
            break None;
        };
        value = next;
    };
    for key in path.into_iter().rev() {
        terminal =
            terminal.and_then(|(kind, depth)| (depth + 1 < LIMIT).then_some((kind, depth + 1)));
        chains.insert(key, terminal);
    }
    terminal.map(|(kind, _)| (kind, name))
}

fn julia(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    match n.ty() {
        b"function_definition" | b"macro_definition" => {
            return Some((Function, julia_name(n.child(b"signature")?, src)?))
        }
        b"assignment" => return Some((Function, julia_name(*n.children().first()?, src)?)),
        _ => declaration(n, src, _local),
    }
}

fn r(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    match n.ty() {
        b"function_definition" => return None,
        _ => declaration(n, src, _local),
    }
}

fn julia_metadata(row: &Row, src: &[u8], mut e: Entity) -> Entity {
    let n = row.node;
    let header = |end: usize| normalize(&String::from_utf8_lossy(&src[n.start()..end]));
    let head = match n.ty() {
        b"function_definition" | b"macro_definition" => n.child(b"signature"),
        b"struct_definition" => n.child(b"type_head"),
        b"abstract_definition" | b"primitive_definition" => Some(n),
        b"module_definition" => n.field(b"name"),
        b"assignment" => n.children().first().copied(),
        _ => None,
    };
    if let Some(h) = head {
        e.signature = header(h.end());
        // Julia keeps its header as the signature but uses the full
        // definition as rename evidence, including one-line bodies.
        let block = String::from_utf8_lossy(n.text(src));
        let name = e
            .name
            .get(e.name.len().saturating_sub(row.unqualified)..)
            .unwrap_or(&e.name);
        e.fingerprint = match block.split_once('\n') {
            Some((_, tail)) => hash(&normalize(tail)),
            None => hash(&normalize(&block.replace(name, "<name>"))),
        };
        return e;
    }
    finish_metadata(src, e)
}

pub(in crate::syntax) const JULIA: Rules = Rules {
    declare: julia,
    metadata: julia_metadata,
    qualified: true,
    ..Rules::DEFAULT
};

pub(in crate::syntax) const R: Rules = Rules {
    declare: r,
    chain: Some((b"binary_operator", r_declaration)),
    child: Some(|n, ctx| {
        if n.ty() == b"function_definition" {
            ctx.local = true;
        }
    }),
    body_scopes: true,
    ..Rules::DEFAULT
};
