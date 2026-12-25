//! Named blocks that run code without being declarations: a Rake `task`, a
//! declarative Ruby `test`, a Zig `test` and a JavaScript or TypeScript class
//! `static {}` block. Each becomes a symbol so the calls inside it have a
//! caller. Names come from the syntax tree only; a block whose name is not
//! a literal, such as an interpolated string, gets no symbol and its calls
//! stay with the enclosing scope.
use super::*;

pub(super) fn entities(root: Node, src: &[u8], lang: Language, out: &mut Vec<Entity>) {
    match lang {
        Language::Ruby => ruby(root, src, out),
        Language::Zig => zig(root, src, out),
        Language::JavaScript | Language::TypeScript => static_blocks(root, src, out),
        _ => {}
    }
}

fn entity(n: Node, src: &[u8], kind: &str, name: String, signature: String) -> Entity {
    let block = String::from_utf8_lossy(n.text(src));
    let start_line = unsafe { ts_node_start_point(n).row as usize + 1 };
    let mut e = Entity {
        kind: kind.into(),
        name,
        signature,
        start_line,
        end_line: unsafe { ts_node_end_point(n).row as usize + 1 },
        name_line: start_line,
        source_start_byte: n.start(),
        source_end_byte: n.end(),
        body_hash: hash(&normalize(&block)),
        parameter_names: Some(Vec::new()),
        ..Default::default()
    };
    e.fingerprint = fingerprint(&e, &block);
    e
}

// The text of a string literal. An escaped quote or backslash stands for
// itself; any other escape or an interpolation makes the name unknown.
fn literal(n: Node, src: &[u8]) -> Option<String> {
    let parts = n.all_children();
    let mut text = Vec::new();
    for part in &parts {
        match part.ty() {
            b"string_content" => text.extend_from_slice(part.text(src)),
            b"escape_sequence" => match part.text(src) {
                [b'\\', c @ (b'"' | b'\'' | b'\\')] => text.push(*c),
                _ => return None,
            },
            b"\"" | b"'" => {}
            _ => return None,
        }
    }
    let text = String::from_utf8(text).ok()?;
    (!text.trim().is_empty()).then_some(text)
}

// The literal name a Rake or Minitest call gives its block: a symbol, a
// string, or the key of the first pair, as in `task fix: :environment`.
fn ruby_name(arguments: Node, src: &[u8]) -> Option<String> {
    let first = *arguments.children().first()?;
    let key = if first.ty() == b"pair" {
        first.field(b"key")?
    } else {
        first
    };
    match key.ty() {
        b"simple_symbol" => {
            let text = std::str::from_utf8(key.text(src)).ok()?;
            Some(text.strip_prefix(':')?.to_owned())
        }
        b"hash_key_symbol" | b"identifier" | b"constant" if first.ty() == b"pair" => {
            Some(std::str::from_utf8(key.text(src)).ok()?.to_owned())
        }
        b"string" => literal(key, src),
        _ => None,
    }
    .filter(|name| !name.is_empty())
}

// A receiverless call with a literal first argument and a block, as in
// `task :fix do ... end`.
fn ruby_block_call(n: Node, src: &[u8]) -> Option<(String, String, Node)> {
    if n.ty() != b"call" || n.field(b"receiver").is_some() {
        return None;
    }
    let method = n.field(b"method")?;
    if method.ty() != b"identifier" {
        return None;
    }
    let block = n.field(b"block")?;
    let name = ruby_name(n.field(b"arguments")?, src)?;
    let method = std::str::from_utf8(method.text(src)).ok()?.to_owned();
    Some((method, name, block))
}

// The block's calls run with the task or test; its arguments, such as the
// prerequisites in `task build: deps() do`, run when the file loads. The
// symbol's lines keep the whole call; its scanned bytes are the block's.
fn body_only(mut e: Entity, block: Node) -> Entity {
    e.source_start_byte = block.start();
    e
}

fn ruby(root: Node, src: &[u8], out: &mut Vec<Entity>) {
    // Each node with the Rake namespaces around it.
    let mut stack = vec![(root, Vec::<String>::new(), 0)];
    while let Some((n, namespaces, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        let mut inner = namespaces.clone();
        if let Some((method, name, block)) = ruby_block_call(n, src) {
            let header = normalize(&String::from_utf8_lossy(&src[n.start()..block.start()]));
            match method.as_str() {
                "namespace" => inner.push(name),
                "task" => {
                    let mut full = namespaces.join(":");
                    if !full.is_empty() {
                        full.push(':');
                    }
                    full.push_str(&name);
                    out.push(body_only(entity(n, src, "task", full, header), block));
                }
                "test" => out.push(body_only(entity(n, src, "test", name, header), block)),
                _ => {}
            }
        }
        stack.extend(
            n.children()
                .into_iter()
                .rev()
                .map(|c| (c, inner.clone(), depth + 1)),
        );
    }
}

fn zig(root: Node, src: &[u8], out: &mut Vec<Entity>) {
    for n in root.children() {
        if n.ty() != b"test_declaration" {
            continue;
        }
        let Some(body) = n.children().into_iter().find(|c| c.ty() == b"block") else {
            continue;
        };
        let name = n.children().into_iter().find_map(|c| match c.ty() {
            b"string" => literal(c, src),
            b"identifier" => Some(String::from_utf8_lossy(c.text(src)).into_owned()),
            _ => None,
        });
        // An unnamed test belongs to the file, like other top-level code.
        let Some(name) = name else {
            continue;
        };
        let header = normalize(&String::from_utf8_lossy(&src[n.start()..body.start()]));
        out.push(entity(n, src, "test", name, header));
    }
}

// A class static block runs once, when the class is defined. It is a member
// named `static` of its class, as a Kotlin `init` block is a member `init`.
fn static_blocks(root: Node, src: &[u8], out: &mut Vec<Entity>) {
    let mut found = Vec::new();
    let mut stack = vec![(root, 0)];
    while let Some((n, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        if n.ty() == b"class_static_block" {
            found.push(n);
        }
        stack.extend(n.children().into_iter().map(|c| (c, depth + 1)));
    }
    // A declared member named `static` keeps its ID: its class's blocks get
    // no symbol rather than share the name.
    let declared: std::collections::HashSet<String> = out.iter().map(|e| e.name.clone()).collect();
    for n in found {
        // The class declaration entity that directly encloses the block.
        let Some(class) = out
            .iter()
            .filter(|e| {
                e.kind == "class"
                    && e.source_start_byte <= n.start()
                    && n.end() <= e.source_end_byte
            })
            .min_by_key(|e| e.source_end_byte - e.source_start_byte)
        else {
            continue;
        };
        let Some(body) = n.parent() else {
            continue;
        };
        if body.parent().map(Node::start) != Some(class.source_start_byte)
            && body.parent().map(Node::end) != Some(class.source_end_byte)
        {
            continue;
        }
        let name = format!("{}.static", class.name);
        if declared.contains(&name) {
            continue;
        }
        out.push(entity(n, src, "method", name, "static".into()));
    }
}
