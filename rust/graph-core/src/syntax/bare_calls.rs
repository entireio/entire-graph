//! What the syntax tree tells about bare calls that the bare-call reach
//! rule needs: which Rust calls carry no path qualifier, where Elixir and
//! Scala code imports names, and which supertype a Java anonymous class
//! body extends.
use super::*;
use std::ops::Range;

#[derive(Default)]
pub(crate) struct Facts {
    /// Rust calls whose callee is a bare identifier, by name and offset.
    pub(crate) unqualified: Vec<(String, usize)>,
    /// Rust calls whose callee is a path, a field or a generic, by the
    /// last name and offset.
    pub(crate) qualified: Vec<(String, usize)>,
    /// Elixir `defmodule` spans, and the offsets of `import` and `use`
    /// calls; for Scala the offsets of import declarations.
    pub(crate) modules: Vec<Range<usize>>,
    pub(crate) imports: Vec<usize>,
    /// Java anonymous class bodies and the type each one creates, and the
    /// Scala ones without it.
    pub(crate) anonymous: Vec<(Range<usize>, String)>,
    /// Kotlin lambda literals.
    pub(crate) lambdas: Vec<Range<usize>>,
    /// The members a Java file imports statically, None for `X.*`; filled
    /// by the caller from the file's header.
    pub(crate) static_imports: Vec<Option<String>>,
    /// Whether a Scala import ends in a wildcard (`._`, `.*`), and the
    /// names Scala imports end in or select.
    pub(crate) scala_wildcard: bool,
    pub(crate) scala_names: std::collections::HashSet<String>,
    /// Whether the file shows a construct that brings members into a bare
    /// name's reach and that the reach rule does not model: a Kotlin star
    /// import, a Scala self-type, extension or export, a
    /// Lombok `@Delegate` or `@ExtensionMethod`.
    pub(crate) unmodelled: bool,
}

/// The facts of a Rust, Elixir, Scala, Java or Kotlin source; None for
/// another language or a source that does not parse.
pub(crate) fn read(path: &str, language: &str, src: &[u8]) -> Option<Facts> {
    if language == "Kotlin" {
        let facts = kotlin_members::read(path, src)?;
        let mut lambdas: Vec<_> = facts
            .bindings
            .iter()
            .filter(|b| b.kind == kotlin_members::Kind::Lambda)
            .map(|b| b.scope.0..b.scope.1)
            .collect();
        lambdas.dedup();
        // Anonymous objects (`object : Base() { ... }`) and their supertype,
        // read from the same masked source, which keeps byte offsets.
        let masked = mask::kotlin(src, path.ends_with(".kts"));
        let mut parser = Parser::new(unsafe { tree_sitter_kotlin() });
        let mut anonymous = vec![];
        let mut unmodelled = false;
        // Anonymous objects with a supertype, as text and as the tree has
        // them: one the grammar cannot read (`object : I by i { ... }`) may
        // bring any member.
        let written = {
            let mut words = masked
                .split(|b| !b.is_ascii_alphanumeric() && !matches!(b, b'_' | b':'))
                .filter(|w| !w.is_empty())
                .peekable();
            let mut previous: &[u8] = b"";
            let mut count = 0usize;
            while let Some(word) = words.next() {
                let colon = word == b"object:"
                    || word == b"object" && words.peek().is_some_and(|w| w.starts_with(b":"));
                count += usize::from(colon && previous != b"companion");
                previous = word;
            }
            count
        };
        let mut read = 0usize;
        if let Some(tree) = parser.parse(&masked) {
            let mut stack = vec![(unsafe { ts_tree_root_node(tree.0) }, 0usize)];
            while let Some((n, depth)) = stack.pop() {
                if depth > 512 {
                    continue;
                }
                let kids = n.all_children();
                match n.ty() {
                    b"object_literal" => {
                        let body = kids.iter().find(|k| k.ty() == b"class_body");
                        read += usize::from(kids.iter().any(|k| k.ty() == b":"));
                        // Every supertype, by the last name of its type.
                        for d in kids.iter().filter(|k| k.ty() == b"delegation_specifier") {
                            if let (Some(body), Some(ty)) = (body, last_type(*d)) {
                                let name = String::from_utf8_lossy(&masked[ty.start()..ty.end()]);
                                anonymous.push((body.start()..body.end(), name.into_owned()));
                            }
                        }
                    }
                    b"import_header" => {
                        unmodelled |= kids.iter().any(|k| k.ty() == b"wildcard_import")
                    }
                    _ => {}
                }
                stack.extend(kids.into_iter().map(|k| (k, depth + 1)));
            }
        }
        return Some(Facts {
            lambdas,
            anonymous,
            unmodelled: unmodelled || read < written,
            ..Default::default()
        });
    }
    let grammar = unsafe {
        match language {
            "Rust" => tree_sitter_rust(),
            "Elixir" => tree_sitter_elixir(),
            "Scala" => tree_sitter_scala(),
            "Java" => tree_sitter_java(),
            _ => return None,
        }
    };
    let mut parser = Parser::new(grammar);
    let tree = parser.parse(src)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut facts = Facts::default();
    let mut stack = vec![(root, 0usize)];
    while let Some((n, depth)) = stack.pop() {
        if depth > 512 {
            continue;
        }
        let kids = n.all_children();
        match (language, n.ty()) {
            ("Rust", b"call_expression") => {
                if let Some(callee) = kids.first() {
                    let text =
                        |m: Node| String::from_utf8_lossy(&src[m.start()..m.end()]).into_owned();
                    match callee.ty() {
                        b"identifier" => facts.unqualified.push((text(*callee), n.start())),
                        _ => {
                            let last = text(*callee);
                            let last = last
                                .split(['<', '(', ' '])
                                .next()
                                .unwrap_or("")
                                .rsplit([':', '.'])
                                .next()
                                .unwrap_or("")
                                .to_owned();
                            facts.qualified.push((last, n.start()));
                        }
                    }
                }
            }
            ("Elixir", b"call") => {
                if let Some(target) = kids.first().filter(|k| k.ty() == b"identifier") {
                    match &src[target.start()..target.end()] {
                        b"defmodule" => facts.modules.push(n.start()..n.end()),
                        b"import" | b"use" => facts.imports.push(n.start()),
                        _ => {}
                    }
                }
            }
            ("Scala", b"self_type" | b"extension_definition" | b"export_declaration") => {
                facts.unmodelled = true
            }
            ("Scala", b"instance_expression") => {
                // `new Base { ... }`, whose bases are left to the caller.
                if let Some(body) = kids.iter().find(|k| k.ty() == b"template_body") {
                    let body = body.start()..body.end();
                    facts.anonymous.push((body, String::new()));
                }
            }
            ("Java", b"marker_annotation" | b"annotation") => {
                // `@Delegate` or `@lombok.experimental.Delegate`.
                if let Some(name) = kids
                    .iter()
                    .find(|k| matches!(k.ty(), b"identifier" | b"scoped_identifier"))
                {
                    let name = &src[name.start()..name.end()];
                    let name = name.rsplit(|&b| b == b'.').next().unwrap_or(name);
                    facts.unmodelled |= matches!(name, b"Delegate" | b"ExtensionMethod");
                }
            }
            ("Scala", b"import_declaration") => {
                facts.imports.push(n.start());
                let mut inner = vec![(n, 0usize)];
                while let Some((m, d)) = inner.pop() {
                    let parts = m.all_children();
                    match m.ty() {
                        b"wildcard" | b"namespace_wildcard" => facts.scala_wildcard = true,
                        b"identifier" | b"type_identifier" => {
                            let text = &src[m.start()..m.end()];
                            if text == b"_" || text == b"*" {
                                facts.scala_wildcard = true;
                            } else {
                                facts
                                    .scala_names
                                    .insert(String::from_utf8_lossy(text).into());
                            }
                        }
                        _ if parts.is_empty()
                            && matches!(&src[m.start()..m.end()], b"_" | b"*") =>
                        {
                            facts.scala_wildcard = true
                        }
                        _ => {}
                    }
                    if d < 32 {
                        inner.extend(parts.into_iter().map(|k| (k, d + 1)));
                    }
                }
            }
            ("Java", b"object_creation_expression") => {
                if let (Some(ty), Some(body)) = (
                    kids.iter().find(|k| {
                        matches!(
                            k.ty(),
                            b"type_identifier" | b"generic_type" | b"scoped_type_identifier"
                        )
                    }),
                    kids.iter().find(|k| k.ty() == b"class_body"),
                ) {
                    let name = String::from_utf8_lossy(&src[ty.start()..ty.end()]);
                    let name = name
                        .split('<')
                        .next()
                        .unwrap_or("")
                        .rsplit('.')
                        .next()
                        .unwrap_or("");
                    facts
                        .anonymous
                        .push((body.start()..body.end(), name.to_owned()));
                }
            }
            _ => {}
        }
        stack.extend(kids.into_iter().map(|k| (k, depth + 1)));
    }
    facts.unqualified.sort_by_key(|&(_, at)| at);
    facts.qualified.sort_by_key(|&(_, at)| at);
    Some(facts)
}

// The type a Kotlin delegation specifier names, by its last name: `Base`
// of `Base()` or `p.Base<T>`.
fn last_type(n: Node) -> Option<Node> {
    let user = find(n, b"user_type")?;
    user.all_children()
        .into_iter()
        .filter(|k| k.ty() == b"type_identifier")
        .last()
        .or_else(|| find(user, b"type_identifier"))
}

// The first node of kind `ty` at or below `n`, depth first.
fn find(n: Node, ty: &[u8]) -> Option<Node> {
    let mut stack = vec![(n, 0usize)];
    while let Some((m, d)) = stack.pop() {
        if m.ty() == ty {
            return Some(m);
        }
        if d < 16 {
            let mut kids = m.all_children();
            kids.reverse();
            stack.extend(kids.into_iter().map(|k| (k, d + 1)));
        }
    }
    None
}
