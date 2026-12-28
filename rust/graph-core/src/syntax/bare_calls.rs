//! What the syntax tree tells about bare calls that the bare-call reach
//! rule needs beside a file's outline (`shape`): which Rust calls carry no
//! path qualifier, and where Elixir and Scala code imports names.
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
    /// Where the source does not parse.
    pub(crate) errors: Vec<Range<usize>>,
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
    if !matches!(language, "Rust" | "Elixir" | "Scala" | "Java" | "Kotlin") {
        return None;
    }
    let tree = shape::tree(path, language, src)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut facts = Facts::default();
    // `module_body` is the depth of the calls a module body makes itself.
    let mut stack = vec![(root, 0usize, None)];
    while let Some((n, depth, module_body)) = stack.pop() {
        if depth > 512 {
            continue;
        }
        if n.ty() == b"ERROR" || unsafe { ts_node_is_missing(n) } {
            facts.errors.push(n.start()..n.end());
        }
        let kids = n.all_children();
        match (language, n.ty()) {
            ("Kotlin", b"import_header") => {
                facts.unmodelled |= kids.iter().any(|k| k.ty() == b"wildcard_import")
            }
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
                let module_level = module_body == Some(depth);
                if module_level && kids.first().is_some_and(|k| k.ty() == b"dot") {
                    facts.imports.push(n.start());
                }
                if let Some(target) = kids.first().filter(|k| k.ty() == b"identifier") {
                    match &src[target.start()..target.end()] {
                        b"defmodule" => facts.modules.push(n.start()..n.end()),
                        // `defdelegate` calls another module, and any call
                        // the module body makes that is not known can be a
                        // macro that imports.
                        b"import" | b"use" | b"defdelegate" => facts.imports.push(n.start()),
                        name if module_level && !elixir_form(name) => facts.imports.push(n.start()),
                        _ => {}
                    }
                }
            }
            ("Scala", b"self_type" | b"extension_definition" | b"export_declaration") => {
                facts.unmodelled = true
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
            _ => {}
        }
        // `defmodule M do ... end`: the calls stand below its `do_block`.
        let module = language == "Elixir"
            && n.ty() == b"call"
            && kids.first().is_some_and(|k| {
                matches!(
                    &src[k.start()..k.end()],
                    b"defmodule" | b"defimpl" | b"defprotocol"
                )
            });
        let below = if module { Some(depth + 2) } else { module_body };
        stack.extend(kids.into_iter().map(|k| (k, depth + 1, below)));
    }
    shape::merge(&mut facts.errors);
    facts.unqualified.sort_by_key(|&(_, at)| at);
    facts.qualified.sort_by_key(|&(_, at)| at);
    Some(facts)
}

// The calls an Elixir module body makes that bring no name into scope.
fn elixir_form(name: &[u8]) -> bool {
    matches!(
        name,
        b"def"
            | b"defp"
            | b"defmacro"
            | b"defmacrop"
            | b"defmodule"
            | b"defstruct"
            | b"defexception"
            | b"defprotocol"
            | b"defimpl"
            | b"defguard"
            | b"defguardp"
            | b"defoverridable"
            | b"alias"
            | b"require"
    )
}
