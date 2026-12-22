//! Resolve TypeScript namespace receivers and bare calls whose imported
//! name collides with a local function.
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
pub(crate) struct ScopedUse {
    pub imported: bool,
    pub locals: Vec<usize>,
    // Caller-relative byte offset to declaration, or None for the import.
    sites: HashMap<usize, Option<usize>>,
}

impl ScopedUse {
    fn add(&mut self, target: Option<usize>) {
        if let Some(start) = target {
            if !self.locals.contains(&start) {
                self.locals.push(start);
            }
        } else {
            self.imported = true;
        }
    }

    pub(crate) fn at(&self, offsets: &[usize]) -> Self {
        let mut selected = Self::default();
        for pos in offsets {
            if let Some(target) = self.sites.get(pos) {
                selected.add(*target);
            }
        }
        selected
    }
}

#[derive(Default)]
pub(crate) struct Scan {
    pub(crate) renders: Vec<Render>,
    pub(crate) bare: HashMap<String, HashMap<String, ScopedUse>>,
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
    jsx_exports: Vec<(String, usize)>,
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

pub(crate) struct Render {
    pub tag: String,
    pub line: usize,
    pub pos: usize,
    pub target: Component,
}

pub(crate) enum Component {
    Local {
        start: usize,
        method: bool,
    },
    Import {
        module: String,
        member: String,
        imported_member: Option<String>,
    },
}

// Namespace blocks can be reopened. Retain direct value exports by
// declaration offset and check uniqueness across all matching blocks.
fn jsx_namespace_exports(body: Node, src: &[u8]) -> Vec<(String, usize)> {
    let mut exports = Vec::new();
    let mut add = |decl: Node| {
        if let Some(name) = decl.field(b"name") {
            exports.push((text(src, name).to_owned(), decl.start()));
        }
    };
    for decl in body
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"export_statement")
        .filter_map(|n| n.field(b"declaration"))
    {
        match decl.ty() {
            b"function_declaration" | b"class_declaration" | b"abstract_class_declaration" => {
                add(decl)
            }
            b"lexical_declaration" | b"variable_declaration" => {
                decl.children().into_iter().for_each(&mut add)
            }
            _ => {}
        }
    }
    exports
}

// Index only methods available directly on the binding, never nested
// methods or those requiring an instance.
fn jsx_methods(
    decl: Node,
    body: Option<Node>,
    methods: &mut HashMap<(usize, String), Option<usize>>,
    src: &[u8],
) {
    let Some(body) = body.filter(|b| matches!(b.ty(), b"object" | b"class_body")) else {
        return;
    };
    for method in body.children() {
        // Value fields only match when the declaration parser emitted
        // a method symbol at this exact offset.
        if !matches!(
            method.ty(),
            b"method_definition" | b"field_definition" | b"public_field_definition"
        ) || (body.ty() == b"class_body"
            && !method.all_children().iter().any(|c| c.ty() == b"static"))
        {
            continue;
        }
        if let Some(name) = method.field(b"name").or_else(|| method.field(b"property")) {
            methods
                .entry((decl.start(), text(src, name).to_owned()))
                .and_modify(|pos| *pos = None)
                .or_insert(Some(method.start()));
        }
    }
}

fn jsx_imports<'a>(
    src: &'a [u8],
    node: Node,
    imports: &mut HashMap<&'a str, Vec<(&'a str, &'a str)>>,
) {
    let Some(spec) = node.field(b"source") else {
        return;
    };
    // The type-only keyword and an imported identifier named type have
    // different syntax nodes, regardless of whitespace and comments.
    let type_only = |n: Node| n.all_children().iter().any(|c| c.ty() == b"type");
    if type_only(node) {
        return;
    }
    let module = text(src, spec).trim_matches(['\'', '"']);
    let mut add =
        |local: &'a str, name: &'a str| imports.entry(local).or_default().push((module, name));
    for clause in node
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"import_clause")
    {
        for item in clause.children() {
            match item.ty() {
                b"identifier" => add(text(src, item), "default"),
                b"namespace_import" => {
                    if let Some(id) = item.children().first() {
                        add(text(src, *id), "*")
                    }
                }
                b"named_imports" => {
                    for spec in item.children() {
                        if let Some(name) = spec.field(b"name") {
                            if !type_only(spec) {
                                add(
                                    text(src, spec.field(b"alias").unwrap_or(name)),
                                    text(src, name),
                                )
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn bindings<'a>(
    source: &'a [u8],
    node: Option<Node>,
    span: Span,
    out: &mut Vec<(&'a str, Span, Option<usize>)>,
) {
    let mut stack: Vec<_> = node.into_iter().collect();
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"identifier" | b"type_identifier" | b"shorthand_property_identifier_pattern" => {
                out.push((text(source, n), span, None))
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
    pub(crate) fn needs_namespace_scan(file: &File) -> bool {
        let src = &file.content;
        // A word boundary avoids re-parsing ordinary module identifiers
        // and import specifiers on the hot path through large TS projects.
        static DECLARATION: std::sync::LazyLock<regex::bytes::Regex> =
            std::sync::LazyLock::new(|| {
                regex::bytes::Regex::new(r"(?-u:\b(?:namespace|module)(?:\s|/))").unwrap()
            });
        Self::is_jsx(file)
            || matches!(file.language.as_str(), "TypeScript" | "Vue") && DECLARATION.is_match(src)
    }

    fn is_jsx(file: &File) -> bool {
        file.path.rsplit_once('.').is_some_and(|(_, ext)| {
            ext.eq_ignore_ascii_case("jsx") || ext.eq_ignore_ascii_case("tsx")
        })
    }
    pub(crate) fn scan(
        file: &File,
        collisions: &HashSet<&str>,
        budget: Option<&(u64, String)>,
        failures: &mut Vec<crate::model::Diagnostic>,
    ) -> Option<Self> {
        let src = &file.content;
        let jsx = Self::is_jsx(file);
        let mut parser = Parser::new(unsafe {
            if file.language == "JavaScript" && !jsx {
                super::tree_sitter_javascript()
            } else if jsx {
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
        let mut imports = HashMap::new();
        let mut methods = HashMap::new();
        let mut signatures = HashSet::new();
        let mut renders = Vec::new();
        let mut bare = vec![];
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
                                jsx_exports: if jsx {
                                    jsx_namespace_exports(body, src)
                                } else {
                                    vec![]
                                },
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
                        if jsx && n.ty() == b"function_signature" {
                            signatures.insert(n.start());
                        }
                        if jsx
                            && matches!(
                                n.ty(),
                                b"class_declaration" | b"abstract_class_declaration"
                            )
                        {
                            jsx_methods(n, n.field(b"body"), &mut methods, src);
                        }
                        declarations.push((
                            name,
                            qualify(&ctx.prefix, name),
                            ctx.lexical,
                            n.start(),
                        ));
                    }
                }
                b"class" | b"function" | b"function_expression" | b"generator_function" => {
                    if let Some(id) = n.field(b"name") {
                        if jsx && n.ty() == b"class" {
                            jsx_methods(n, n.field(b"body"), &mut methods, src);
                        }
                        hidden.push((text(src, id), Span::new(n), Some(n.start())));
                    }
                }
                b"lexical_declaration" | b"variable_declaration" => {
                    for child in &children {
                        if child.ty() == b"variable_declarator" {
                            let name = child.field(b"name");
                            let scope = if n.ty() == b"lexical_declaration" {
                                ctx.lexical
                            } else {
                                ctx.function
                            };
                            if let Some(id) = name.filter(|v| v.ty() == b"identifier") {
                                if jsx {
                                    jsx_methods(*child, child.field(b"value"), &mut methods, src);
                                }
                                hidden.push((text(src, id), scope, Some(child.start())));
                            } else {
                                bindings(src, name, scope, &mut hidden);
                            }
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
                b"import_statement" if jsx => jsx_imports(src, n, &mut imports),
                b"jsx_opening_element" | b"jsx_self_closing_element" if jsx => {
                    if let Some(name) = n.field(b"name") {
                        let parts = if name.ty() == b"identifier" {
                            vec![text(src, name)]
                        } else {
                            member(src, name).unwrap_or_default()
                        };
                        if matches!(parts.len(), 2 | 3)
                            || parts.len() == 1
                                && parts[0]
                                    .as_bytes()
                                    .first()
                                    .is_some_and(|c| !c.is_ascii_lowercase())
                        {
                            // TSX nodes can start with whitespace before the '<'.
                            let prefix = &src[n.start()..name.start()];
                            if let Some(offset) = prefix.iter().position(|c| *c == b'<') {
                                let line =
                                    unsafe { super::ts_node_start_point(n).row as usize + 1 }
                                        + prefix[..offset].iter().filter(|c| **c == b'\n').count();
                                renders.push((n.start() + offset, line, parts));
                            }
                        }
                    }
                }
                // Resolve bare callback arguments in the same lexical scope as direct calls.
                b"arguments" if !collisions.is_empty() => {
                    for arg in n.children() {
                        if arg.ty() == b"identifier" && collisions.contains(text(src, arg)) {
                            bare.push((text(src, arg), arg.start()));
                        }
                    }
                }
                b"call_expression" | b"new_expression" => {
                    if let Some(callee) = n.field(b"function").or_else(|| n.field(b"constructor")) {
                        if !collisions.is_empty()
                            && callee.ty() == b"identifier"
                            && collisions.contains(text(src, callee))
                        {
                            bare.push((text(src, callee), callee.start()));
                        }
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
        if namespaces.is_empty() && renders.is_empty() && bare.is_empty() {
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
        // A merged declaration still supplies the runtime value for bare calls and JSX.
        let mut merged = Vec::new();
        for (name, path, scope, decl) in declarations {
            if !namespaces.iter().any(|ns| {
                ns.declaration == scope
                    && (ns.path == path
                        || ns
                            .path
                            .strip_prefix(&path)
                            .is_some_and(|s| s.starts_with('.')))
            }) {
                hidden.push((name, scope, Some(decl)))
            } else if !renders.is_empty() || !bare.is_empty() {
                merged.push((name, scope, Some(decl)))
            }
        }
        let enclosing = |pos: usize| {
            namespaces
                .iter()
                .filter(|ns| ns.body.contains(pos))
                .max_by_key(|ns| ns.body.0)
                .map(|ns| ns.path.as_str())
        };
        let namespace_path = |pos: usize, receiver: &[&str]| {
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
            let path = path?;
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
            if hidden.iter().any(|(name, span, _)| {
                *name == receiver[0] && span.contains(pos) && span.0 >= anchor
            }) {
                return None;
            }
            Some(path)
        };
        let mut result = Self::default();
        for (name, pos) in bare {
            // An owner can contain calls on both sides of a block boundary.
            let binding = hidden
                .iter()
                .chain(&merged)
                .filter(|(local, span, _)| *local == name && span.contains(pos))
                .max_by_key(|(_, span, _)| span.0);
            let mut add = |id: &str, start: usize| {
                let usage = result
                    .bare
                    .entry(id.to_owned())
                    .or_default()
                    .entry(name.to_owned())
                    .or_default();
                let target = match binding {
                    Some((_, _, None)) => return,
                    Some((_, _, decl)) => *decl,
                    None => None,
                };
                usage.sites.insert(pos - start, target);
                usage.add(target);
            };
            let mut top = true;
            for s in &file.symbols {
                if file.language == "Vue"
                    && matches!(s.kind.as_str(), "component" | "document" | "element")
                {
                    continue;
                }
                if (s.source_start_byte..s.source_end_byte).contains(&pos) {
                    add(&s.id, s.source_start_byte);
                    top = false;
                }
            }
            if top {
                add(&file.id, 0)
            }
        }
        for (pos, line, parts) in renders {
            let root = parts[0];
            let matches = hidden.iter().chain(&merged).filter(|(name, scope, decl)| {
                *name == root
                    && scope.contains(pos)
                    && !decl.is_some_and(|start| signatures.contains(&start))
            });
            let namespace = parts.split_last().and_then(|(name, receiver)| {
                if receiver.is_empty() {
                    return None;
                }
                let path = namespace_path(pos, receiver)?;
                let mut exports = namespaces
                    .iter()
                    .filter(|ns| ns.path == path)
                    .flat_map(|ns| &ns.jsx_exports)
                    .filter(|(local, _)| local == name);
                let (_, start) = exports.next()?;
                Some(exports.next().is_none().then_some(*start))
            });
            let target = if let Some(start) = namespace {
                let Some(start) = start else { continue };
                Component::Local {
                    start,
                    method: false,
                }
            } else if let Some((_, scope, decl)) =
                matches.clone().max_by_key(|(_, scope, _)| scope.0)
            {
                let Some(decl) = decl else { continue };
                if parts.len() > 2 || matches.filter(|(_, s, _)| s.0 == scope.0).count() != 1 {
                    continue;
                }
                let offset = if parts.len() == 2 {
                    let Some(Some(pos)) = methods.get(&(*decl, parts[1].to_owned())) else {
                        continue;
                    };
                    *pos
                } else {
                    *decl
                };
                Component::Local {
                    start: offset,
                    method: parts.len() == 2,
                }
            } else {
                let Some(&[(module, member)]) = imports.get(root).map(Vec::as_slice) else {
                    continue;
                };
                let (name, imported_member) = match (member, parts.as_slice()) {
                    ("*", [_, member, field]) => (*member, Some((*field).to_owned())),
                    ("*", [_, member]) => (*member, None),
                    ("*", _) => continue,
                    (name, [_, field]) => (name, Some((*field).to_owned())),
                    (name, [_]) => (name, None),
                    _ => continue,
                };
                Component::Import {
                    module: module.to_owned(),
                    member: name.to_owned(),
                    imported_member,
                }
            };
            result.renders.push(Render {
                tag: parts.join("."),
                pos,
                line,
                target,
            });
        }
        if namespaces.is_empty() {
            return Some(result);
        }

        for symbol in &file.symbols {
            if let Some(scope) = enclosing(symbol.source_start_byte) {
                result.namespace.insert(symbol.id.clone(), scope.to_owned());
            }
        }
        for (pos, parts) in calls {
            let (terminal, receiver) = parts.split_last().unwrap();
            let Some(path) = namespace_path(pos, receiver) else {
                continue;
            };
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
        let scan = Scan::scan(&file, &HashSet::new(), None, &mut Vec::new()).unwrap();
        assert_eq!(
            scan.calls["file"],
            BTreeSet::from(["App.Tools.run".to_owned()])
        );
    }
}
