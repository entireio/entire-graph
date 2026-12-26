// Keep authored byte ranges and signatures while feeding the proto3 grammar.
use super::*;
use regex::bytes::Regex;
use std::sync::LazyLock;
pub(super) fn parse(path: &str, src: &[u8]) -> Parsed {
    let (entity, masked, injected) = prepare(src);
    validate_protobuf(path, &entity, &masked, injected as usize)
}

/// The authored source behind a synthetic syntax line when it has none, the
/// masked proto3 view of it the declaration pass parses (aligned byte for
/// byte), and the length of that synthetic line.
pub(super) fn masked(src: &[u8]) -> (Vec<u8>, Vec<u8>, usize) {
    let (entity, masked, injected) = prepare(src);
    let prefix = if injected {
        entity.len() - src.len()
    } else {
        0
    };
    (entity, masked, prefix)
}

// The source with a synthetic syntax line when it has none, and the masked
// proto3 view of it.
fn prepare(src: &[u8]) -> (Vec<u8>, Vec<u8>, bool) {
    static SYNTAX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)^(?:(?:\s+|//[^\n]*|/\*.*?\*/))*syntax\b"#).unwrap());
    static LABEL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:required|optional)\b").unwrap());
    static GROUP: LazyLock<Regex> = LazyLock::new(|| {
        // A group declaration must have a positive decimal, octal or hex tag.
        // Leave malformed declarations intact for the grammar's error recovery.
        Regex::new(r"\b(?:required|optional|repeated)\s+group\s+([A-Z][A-Za-z0-9_]*)\s*=\s*(?:0[xX]0*[a-fA-F1-9][a-fA-F0-9]*|0+([1-7][0-7]*)|[1-9][0-9]*)\s*\{").unwrap()
    });
    let bom = if src.starts_with(b"\xef\xbb\xbf") {
        3
    } else {
        0
    };
    let syntax = SYNTAX.find(&src[bom..]);
    let mut entity = src.to_vec();
    let mut legacy = syntax.is_none();
    if legacy {
        entity.splice(bom..bom, b"syntax = \"proto3\";\n".iter().copied());
    }
    let mut masked = entity.clone();
    masked[..bom].fill(b' ');
    if let Some(decl) = syntax {
        let start = bom + decl.end();
        if let Some(pos) = entity[start..]
            .iter()
            .position(|&b| b == b'\'' || b == b'"')
        {
            let from = start + pos;
            if let Some(lit) = entity.get(from..from + 8) {
                legacy = matches!(lit, b"\"proto2\"" | b"'proto2'");
                if legacy || matches!(lit, b"'proto3'") {
                    masked[from..from + 8].copy_from_slice(b"\"proto3\"");
                }
            }
        }
    }
    if legacy {
        let structure = crate::c::strip(&entity);
        for m in LABEL.find_iter(&structure) {
            masked[m.range()].copy_from_slice(b"repeated");
        }
        for c in GROUP.captures_iter(&structure) {
            let decl = c.get(0).unwrap();
            let name = c.get(1).unwrap();
            for i in (decl.start()..name.start()).chain(name.end()..decl.end() - 1) {
                if masked[i] != b'\n' {
                    masked[i] = b' ';
                }
            }
            masked[decl.start()..decl.start() + 7].copy_from_slice(b"message");
        }
    }
    (entity, masked, syntax.is_none())
}
pub(super) fn walk(root: Node, src: &[u8]) -> Declarations {
    let mut out = Declarations::default();
    let mut stack = vec![(root, None, 0u32)];
    while let Some((n, mut owner, depth)) = stack.pop() {
        if depth >= LIMIT {
            out.exceeded = true;
            break;
        }
        let children = n.children();
        let kind = match n.ty() {
            b"message" => Some(Kind::Message),
            b"service" => Some(Kind::Service),
            b"rpc" => Some(Kind::Rpc),
            b"enum" => Some(Kind::Enum),
            _ => None,
        };
        if let Some(kind) = kind {
            if let Some(name) = children.iter().find(|c| {
                matches!(
                    c.ty(),
                    b"message_name" | b"service_name" | b"rpc_name" | b"enum_name" | b"identifier"
                )
            }) {
                owner = Some(out.emit(n, kind, owner, name.text(src), 0));
            }
        }
        stack.extend(
            children
                .into_iter()
                .rev()
                .map(|child| (child, owner, depth + 1)),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn synthetic_declaration_does_not_move_nested_symbols() {
        let p = parse(
            "api.proto",
            b"message Outer {\n message Inner { required string name = 1; }\n}\n",
        );
        assert!(p.failures.is_empty(), "{:?}", p.failures);
        assert_eq!(p.entities.len(), 2);
        assert_eq!(
            (&*p.entities[1].name, p.entities[1].start_line),
            ("Outer.Inner", 2)
        );
    }
}
