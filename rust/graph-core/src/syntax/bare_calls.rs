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
    /// Java anonymous class bodies and the type each one creates.
    pub(crate) anonymous: Vec<(Range<usize>, String)>,
    /// Kotlin lambda literals.
    pub(crate) lambdas: Vec<Range<usize>>,
    /// The members a Java file imports statically, None for `X.*`; filled
    /// by the caller from the file's header.
    pub(crate) static_imports: Vec<Option<String>>,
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
        return Some(Facts {
            lambdas,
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
            ("Scala", b"import_declaration") => facts.imports.push(n.start()),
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
    Some(facts)
}
