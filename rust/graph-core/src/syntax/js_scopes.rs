//! Resolve only lexical TypeScript namespace receivers. A dotted call
//! on an ordinary object never becomes a bare workspace name.
use super::{tree_sitter_tsx, tree_sitter_typescript, ts_tree_root_node, File, Node, Parser};
use std::collections::{BTreeSet, HashMap, HashSet};

/// A truncated declaration walk and a truncated scope walk omit different
/// facts. On affected files, independently check the scope tree before
/// merging diagnostics. Keep raw parser results free of relation metadata.
pub(crate) fn check_truncation(file: &mut File) {
    if !matches!(file.language.as_str(), "JavaScript" | "TypeScript" | "Vue")
        || !file.failures.iter().any(|d| {
            matches!(
                d.code.as_str(),
                "E_PARSE_DEPTH_EXCEEDED" | "E_PARSE_TIMEOUT"
            ) || d.detail.contains("AST nesting also exceeded")
        })
    {
        return;
    }
    let (code, effect, detail) = match scope_truncated(file) {
        Some(false) => return,
        Some(true) => (
            "E_PARSE_DEPTH_EXCEEDED",
            "relation-phase scope walk truncated at the parser depth limit; calls nested deeper than that were not classified",
            format!("AST nesting exceeded the {}-level walk limit during relation construction", super::LIMIT),
        ),
        None => (
            "E_PARSE_TIMEOUT",
            "relation-phase scope parse failed; namespace-qualified call classification skipped for this file",
            "context deadline exceeded: tree-sitter scope parse exceeded 5s".to_owned(),
        ),
    };
    if let Some(d) = file.failures.iter_mut().find(|d| d.code == code) {
        d.detail.push_str("; also: ");
        d.detail.push_str(&detail);
        d.effect_on_semantic_completeness.push_str("; also: ");
        d.effect_on_semantic_completeness.push_str(effect);
    } else {
        let mut d = super::diagnostic(&file.path, code, detail);
        d.effect_on_semantic_completeness = effect.into();
        file.failures.push(d);
    }
}

fn scope_truncated(file: &File) -> Option<bool> {
    use std::borrow::Cow;
    let mut src = Cow::Borrowed(file.content.as_slice());
    let grammar = unsafe {
        match file.path.rsplit('.').next()?.to_ascii_lowercase().as_str() {
            "ts" | "vue" => {
                src = Cow::Owned(super::mask::typescript(&src, false));
                tree_sitter_typescript()
            }
            "tsx" => tree_sitter_tsx(),
            _ if super::flow::detected(&src) => {
                src = Cow::Owned(super::flow::mask(&src));
                tree_sitter_tsx()
            }
            "jsx" => tree_sitter_tsx(),
            _ => super::tree_sitter_javascript(),
        }
    };
    let mut parser = Parser::new(grammar);
    for pass in 0..=4 {
        let tree = parser.parse(&src)?;
        let root = unsafe { ts_tree_root_node(tree.0) };
        if pass < 4 && root.has_error() && super::mask::jsx(root, src.to_mut()) {
            continue;
        }
        let mut stack = vec![(root, 0)];
        while let Some((n, depth)) = stack.pop() {
            if depth >= super::LIMIT {
                return Some(true);
            }
            stack.extend(n.children().into_iter().map(|child| (child, depth + 1)));
        }
        break;
    }
    Some(false)
}

#[derive(Default)]
pub(crate) struct Scan {
    pub(crate) namespace: HashMap<String, String>,
    pub(crate) calls: HashMap<String, BTreeSet<String>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Span(isize, usize);

impl Span {
    fn new(node: Node) -> Self {
        Self(node.start() as isize, node.end())
    }
    fn contains(self, pos: usize) -> bool {
        self.0 < pos as isize && pos < self.1
    }
}

#[derive(Clone)]
struct Context {
    lexical: Span,
    function: Span,
    prefix: String,
}

struct Namespace {
    path: String,
    body: Span,
    declaration: Span,
}

fn qualify(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}.{name}")
    }
}

fn bindings<'a>(source: &'a [u8], node: Option<Node>, span: Span, out: &mut Vec<(&'a str, Span)>) {
    let mut stack: Vec<_> = node.into_iter().collect();
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"identifier" | b"type_identifier" | b"shorthand_property_identifier_pattern" => {
                out.push((text(source, n), span))
            }
            b"required_parameter" | b"optional_parameter" => {
                stack.extend(n.field(b"pattern").or_else(|| n.field(b"name")))
            }
            b"assignment_pattern" | b"object_assignment_pattern" => stack.extend(n.field(b"left")),
            b"pair_pattern" => stack.extend(n.field(b"value")),
            b"rest_pattern" | b"formal_parameters" | b"object_pattern" | b"array_pattern" => {
                stack.extend(n.children())
            }
            _ => {}
        }
    }
}

fn text(src: &[u8], n: Node) -> &str {
    std::str::from_utf8(n.text(src)).unwrap_or("")
}

fn member(src: &[u8], mut n: Node) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    while n.ty() == b"member_expression" {
        let prop = n.field(b"property")?;
        if prop.ty() != b"property_identifier" {
            return None;
        }
        parts.push(text(src, prop));
        n = n.field(b"object")?;
    }
    if n.ty() != b"identifier" || parts.is_empty() {
        return None;
    }
    parts.push(text(src, n));
    parts.reverse();
    Some(parts)
}

impl Scan {
    pub(crate) fn new(
        file: &File,
        budget: Option<&(u64, String)>,
        failures: &mut Vec<crate::model::Diagnostic>,
    ) -> Option<Self> {
        let src = &file.content;
        // A word boundary avoids re-parsing ordinary module identifiers
        // and import specifiers on the hot path through large TS projects.
        static DECLARATION: std::sync::LazyLock<regex::bytes::Regex> =
            std::sync::LazyLock::new(|| {
                regex::bytes::Regex::new(r"(?-u:\b(?:namespace|module)(?:\s|/))").unwrap()
            });
        if !matches!(file.language.as_str(), "TypeScript" | "Vue") || !DECLARATION.is_match(src) {
            return None;
        }
        let mut parser = Parser::new(unsafe {
            if file.path.ends_with(".tsx") {
                tree_sitter_tsx()
            } else {
                tree_sitter_typescript()
            }
        });
        // The entity and relation walks have independent time budgets.
        // Tree-sitter interprets zero as unlimited, even for an expired budget.
        if let Some((micros, _)) = budget {
            unsafe {
                super::ts_parser_set_timeout_micros(parser.0, (*micros).max(1));
            }
        }
        // The component's position-preserving script view has no extension.
        // Use the same TypeScript masking as the content-only Go scope scan.
        let masked = (file.language == "Vue").then(|| super::mask::typescript(src, false));
        let Some(tree) = parser.parse(masked.as_deref().unwrap_or(src)) else {
            let duration = budget.map_or("5s", |(_, label)| label.as_str());
            let mut d = super::diagnostic(
                &file.path,
                "E_PARSE_TIMEOUT",
                format!("context deadline exceeded: tree-sitter scope parse exceeded {duration}"),
            );
            d.effect_on_semantic_completeness="relation-phase scope parse failed; namespace-qualified call classification skipped for this file".into();
            failures.push(d);
            return None;
        };
        let root = unsafe { ts_tree_root_node(tree.0) };
        let scope = Span(-1, src.len());
        let mut stack = vec![(
            root,
            0,
            Context {
                lexical: scope,
                function: scope,
                prefix: String::new(),
            },
        )];
        let mut namespaces = Vec::new();
        let mut hidden = Vec::new();
        let mut declarations = Vec::new();
        let mut calls = Vec::new();
        while let Some((n, depth, mut ctx)) = stack.pop() {
            if depth >= super::LIMIT {
                continue;
            }
            let children = n.children();
            match n.ty() {
                b"internal_module" | b"module" => {
                    if let (Some(name), Some(body)) = (n.field(b"name"), n.field(b"body")) {
                        if matches!(name.ty(), b"identifier" | b"nested_identifier")
                            && body.ty() == b"statement_block"
                        {
                            let name = text(src, name)
                                .split('.')
                                .map(str::trim)
                                .collect::<Vec<_>>()
                                .join(".");
                            ctx.prefix = qualify(&ctx.prefix, &name);
                            namespaces.push(Namespace {
                                path: ctx.prefix.clone(),
                                body: Span::new(body),
                                declaration: ctx.lexical,
                            });
                        }
                    }
                }
                b"statement_block" | b"class_body" | b"switch_body" | b"for_statement" => {
                    ctx.lexical = Span::new(n)
                }
                b"function_declaration"
                | b"generator_function_declaration"
                | b"function_signature"
                | b"class_declaration"
                | b"abstract_class_declaration"
                | b"enum_declaration" => {
                    if let Some(name) = n.field(b"name").map(|name| text(src, name)) {
                        declarations.push((name, qualify(&ctx.prefix, name), ctx.lexical));
                    }
                }
                b"class" | b"function" | b"function_expression" | b"generator_function" => {
                    bindings(src, n.field(b"name"), Span::new(n), &mut hidden)
                }
                b"lexical_declaration" | b"variable_declaration" => {
                    for child in &children {
                        if child.ty() == b"variable_declarator" {
                            bindings(
                                src,
                                child.field(b"name"),
                                if n.ty() == b"lexical_declaration" {
                                    ctx.lexical
                                } else {
                                    ctx.function
                                },
                                &mut hidden,
                            );
                        }
                    }
                }
                b"for_in_statement" => {
                    if let Some(k) = n.field(b"kind") {
                        bindings(
                            src,
                            n.field(b"left"),
                            if k.ty() == b"var" {
                                ctx.function
                            } else {
                                Span::new(n)
                            },
                            &mut hidden,
                        );
                    }
                }
                b"catch_clause" => bindings(src, n.field(b"parameter"), Span::new(n), &mut hidden),
                b"call_expression" | b"new_expression" => {
                    if let Some(callee) = n.field(b"function").or_else(|| n.field(b"constructor")) {
                        if let Some(parts) = member(src, callee) {
                            calls.push((callee.start(), parts));
                        }
                    }
                }
                _ => {}
            }
            if matches!(
                n.ty(),
                b"function_declaration"
                    | b"generator_function_declaration"
                    | b"function_signature"
                    | b"function"
                    | b"function_expression"
                    | b"generator_function"
                    | b"arrow_function"
                    | b"method_definition"
            ) {
                ctx.function = Span::new(n);
                bindings(
                    src,
                    n.field(b"parameters").or_else(|| n.field(b"parameter")),
                    ctx.function,
                    &mut hidden,
                );
            }
            stack.extend(
                children
                    .into_iter()
                    .rev()
                    .map(|child| (child, depth + 1, ctx.clone())),
            );
        }
        if namespaces.is_empty() {
            return None;
        }
        let mut paths = HashSet::new();
        for ns in &namespaces {
            paths.insert(ns.path.as_str());
            for (i, _) in ns.path.match_indices('.') {
                paths.insert(&ns.path[..i]);
            }
        }
        // A declaration in the very same lexical scope as its namespace
        // merges into the namespace, so its name need not shadow the receiver.
        for (name, path, scope) in declarations {
            if !namespaces.iter().any(|ns| {
                ns.declaration == scope
                    && (ns.path == path
                        || ns
                            .path
                            .strip_prefix(&path)
                            .is_some_and(|s| s.starts_with('.')))
            }) {
                hidden.push((name, scope))
            }
        }
        let enclosing = |pos: usize| {
            namespaces
                .iter()
                .filter(|ns| ns.body.contains(pos))
                .max_by_key(|ns| ns.body.0)
                .map(|ns| ns.path.as_str())
        };
        let mut result = Self::default();
        for symbol in &file.symbols {
            if let Some(scope) = enclosing(symbol.source_start_byte) {
                result.namespace.insert(symbol.id.clone(), scope.to_owned());
            }
        }
        for (pos, parts) in calls {
            let (terminal, receiver) = parts.split_last().unwrap();
            let raw = receiver.join(".");
            let mut prefix = enclosing(pos).unwrap_or_default();
            let path = loop {
                let path = qualify(prefix, &raw);
                if paths.contains(path.as_str()) {
                    break Some(path);
                }
                if prefix.is_empty() {
                    break None;
                }
                prefix = prefix.rsplit_once('.').map_or("", |(parent, _)| parent);
            };
            let Some(path) = path else { continue };
            let anchor = namespaces
                .iter()
                .filter(|s| {
                    !prefix.is_empty()
                        && s.body.contains(pos)
                        && (s.path == prefix
                            || s.path
                                .strip_prefix(prefix)
                                .is_some_and(|tail| tail.starts_with('.')))
                })
                .map(|s| s.body.0)
                .min()
                .unwrap_or(-1);
            if hidden
                .iter()
                .any(|(name, span)| *name == receiver[0] && span.contains(pos) && span.0 >= anchor)
            {
                continue;
            }
            let full = qualify(&path, terminal);
            let mut top = true;
            for symbol in &file.symbols {
                if (symbol.source_start_byte..symbol.source_end_byte).contains(&pos) {
                    result
                        .calls
                        .entry(symbol.id.clone())
                        .or_default()
                        .insert(full.clone());
                    top = false;
                }
            }
            if top {
                result
                    .calls
                    .entry(file.id.clone())
                    .or_default()
                    .insert(full);
            }
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lexical_receivers_beat_outer_bindings_and_respect_parameters() {
        let file = File {
            path: "src/example.ts".into(),
            language: "TypeScript".into(),
            id: "file".into(),
            content: br#"
              const Tools = {};
              namespace App {
                export namespace Tools { export function run() {} }
                Tools.run();
                export function f(Tools: any) { Tools.hidden(); }
                export function g() { const {Tools} = value; Tools.alsoHidden(); }
              }
              declare module "outside" { }
              outside.helper();
            "#
            .to_vec(),
            ..Default::default()
        };
        let scan = Scan::new(&file, None, &mut Vec::new()).unwrap();
        assert_eq!(
            scan.calls["file"],
            BTreeSet::from(["App.Tools.run".to_owned()])
        );
    }
}
