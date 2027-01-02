// Keep authored byte ranges and signatures while feeding the proto3 grammar.
use super::*;
use crate::next::pattern::bytes::Regex;
use std::sync::LazyLock;
pub(super) fn parse(path: &str, src: &[u8]) -> Parsed {
    let (entity, masked, prefix) = masked(src);
    let mut parsed = validate_protobuf(path, &entity, &masked, usize::from(prefix != 0));
    if let Some(facts) = &mut parsed.proto {
        facts.restore_offsets(prefix)
    }
    parsed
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
        LazyLock::new(|| Regex::new(r#"(?s)^(?:(?:\s+|//[^\n]*|/\*.*?\*/))*syntax\b"#));
    static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:required|optional)\b"));
    static GROUP: LazyLock<Regex> = LazyLock::new(|| {
        // A group declaration must have a positive decimal, octal or hex tag.
        // Leave malformed declarations intact for the grammar's error recovery.
        Regex::new(
            r"\b(?:required|optional|repeated)\s+group\s+([A-Z][A-Za-z0-9_]*)\s*=\s*(?:0[xX]0*[a-fA-F1-9][a-fA-F0-9]*|0+([1-7][0-7]*)|[1-9][0-9]*)\s*\{",
        )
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
    let structure = crate::c::strip(&entity);
    descriptor_clauses(&entity, &structure, &mut masked, legacy);
    if legacy {
        for m in LABEL.find_iter(&structure) {
            masked[m.range()].copy_from_slice(b"repeated");
        }
        for c in GROUP.captures_iter(&structure) {
            let Some(decl) = c.get(0) else {
                continue;
            };
            let Some(name) = c.get(1) else {
                continue;
            };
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

// The proto3 grammar lacks proto2 extension ranges, reserved enum
// numbers and quoted reservations. None introduce fields. Project only
// complete clauses and leave malformed tags and option bodies visible.
fn descriptor_clauses(entity: &[u8], structure: &[u8], masked: &mut [u8], legacy: bool) {
    use regex::bytes::Regex;
    static CLAUSE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(
            r#"(?x)
        \b(?:
          reserved\s+(?:
              -?[0-9]+(?:\s+to\s+(?:-?[0-9]+|max))?
              (?:\s*,\s*-?[0-9]+(?:\s+to\s+(?:-?[0-9]+|max))?)*
            | "[a-zA-Z_]\w*"(?:\s*,\s*"[a-zA-Z_]\w*")*
          )
        | extensions\s+[1-9][0-9]*(?:\s+to\s+(?:[1-9][0-9]*|max))?
          (?:\s*\[\s*declaration\s*=\s*\{[^{};]*\}
             (?:\s*,\s*declaration\s*=\s*\{[^{};]*\})*\s*\])?
        )\s*;"#,
        )
    });
    static DECLARATION: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(
            r#"(?x)^\s*number\s*:\s*[1-9][0-9]*\s*,?
           (?:\s*(?:full_name|type)\s*:\s*"[.a-zA-Z_0-9]+"\s*,?){2}\s*$"#,
        )
    });
    static JOINED: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r#":\s*"(?:[^"\\\n]|\\.)*"((?:\s*"(?:[^"\\\n]|\\.)*")+)"#));
    // If a pattern cannot be compiled, leave the original syntax for
    // the grammar to diagnose instead of losing any declarations.
    let (Ok(clause), Ok(declaration), Ok(joined)) = (&*CLAUSE, &*DECLARATION, &*JOINED) else {
        return;
    };
    let blank = |bytes: &mut [u8]| {
        for b in bytes {
            if !matches!(*b, b'\r' | b'\n') {
                *b = b' ';
            }
        }
    };
    for m in clause.find_iter(entity) {
        if structure[m.start()] != entity[m.start()]
            || (!legacy && m.as_bytes().starts_with(b"extensions"))
        {
            continue;
        }
        if m.as_bytes().split(|b| *b == b'{').skip(1).any(|body| {
            !declaration.is_match(body.split(|b| *b == b'}').next().unwrap_or_default())
        }) {
            continue;
        }
        blank(&mut masked[m.range()]);
    }
    // Adjacent strings concatenate in text-format aggregate options.
    // One literal suffices for the grammar, the source supplies signatures.
    for c in joined.captures_iter(entity) {
        if let (Some(m), Some(tail)) = (c.get(0), c.get(1)) {
            if structure[m.start()] == b':' {
                blank(&mut masked[tail.range()]);
            }
        }
    }
}

#[test]
fn proto_descriptor_options_preserve_nested_declarations_and_offsets() {
    let src = br#"syntax = "proto2";
message Schema {
    extensions 100 to 200 [declaration = {
        number: 101, full_name: ".sample.value", type: ".sample.Value"
    }];
    reserved "old";
    enum Mode { reserved 1; OFF = 0; }
    optional string name = 1 [custom = { note: "ab"
        "cd" }];
}
message Value {}"#;
    let parsed = parse("schema.proto", src);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    assert!(parsed
        .entities
        .iter()
        .any(|e| e.name == "Value" && e.start_line == 11));
    assert!(parsed
        .entities
        .iter()
        .any(|e| e.name == "Schema.Mode" && e.start_line == 7));
    let bad = br#"syntax = "proto2"; message X { extensions 5 to ; }"#;
    assert!(!parse("bad.proto", bad).failures.is_empty());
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
