//! TypeScript references by callable. Keep source offsets so generic bindings
//! are tested at the use, including in arrow initializers and their annotations.
use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Position {
    Parameter,
    Result,
    Other,
    Body,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reference {
    Type,
    Query,
    Constructor,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Target {
    Local(usize),
    Import {
        module: String,
        path: String,
        query: bool,
    },
}

pub(crate) struct Use {
    end: usize,
    at: usize,
    pub position: Position,
    reference: Reference,
    pub target: Option<Target>,
}

pub(crate) type Uses = HashMap<(usize, usize), Vec<Use>>;

impl Use {
    pub(crate) fn spelling<'a>(&self, src: &'a [u8]) -> &'a str {
        // The collector validated this span as UTF-8 before recording it.
        std::str::from_utf8(&src[self.at..self.end]).unwrap_or_default()
    }
}

// One signature consumer per file and an independent export lookup. Store
// only source spans and resolved targets, never the native tree or its nodes.
pub(super) struct Projection {
    uses: std::sync::Mutex<Option<Uses>>,
    exports: std::sync::Mutex<Option<TypePaths>>,
}

pub(super) fn project(file: &File, root: Node) -> Option<Box<Projection>> {
    if file.language != "TypeScript" {
        return None;
    }
    // With a clean, unmasked declaration tree the type input is identical:
    // retaining generic headers only removes a mask. TSX uses the same grammar.
    let uses = file
        .symbols
        .iter()
        .any(|s| matches!(s.kind.as_str(), "method" | "function") && !s.signature.is_empty())
        .then(|| {
            let mut uses = collect_from(file, root);
            uses.retain(|_, sites| !sites.is_empty());
            uses.shrink_to_fit();
            for sites in uses.values_mut() {
                sites.shrink_to_fit();
            }
            uses
        });
    Some(Box::new(Projection {
        uses: uses.into(),
        exports: Some(exports_from(file, root)).into(),
    }))
}

fn projection(file: &File, timeout_us: Option<u64>) -> Option<&Projection> {
    if timeout_us.is_some_and(|micros| micros != super::TIMEOUT_MICROS) {
        return None;
    }
    file.facts.as_ref()?.javascript.as_ref()?.types.as_deref()
}

// Match declaration recovery, retaining multiline generic headers for their
// constraints. A header the grammar rejects still gets the declaration mask.
fn type_tree(file: &File, timeout_us: Option<u64>) -> Option<Tree> {
    let src = &file.content;
    let tsx = js_scopes::Scan::is_jsx(file);
    let mut parser = Parser::new(unsafe {
        if tsx {
            tree_sitter_tsx()
        } else {
            tree_sitter_typescript()
        }
    });
    if let Some(micros) = timeout_us {
        unsafe { ts_parser_set_timeout_micros(parser.0, micros.max(1)) };
    }
    let lang = Language::TypeScript;
    let mut masked = mask::typescript_source(src, tsx, true);
    let mut first = None;
    if !tsx && src.contains(&b'<') {
        let tree = parser.parse(&masked)?;
        if !unsafe { ts_tree_root_node(tree.0) }.has_error() {
            return Some(tree);
        }
        let retry = mask::typescript(src, false);
        // Generic-header recovery may leave the input byte-for-byte
        // unchanged. Keep the error tree to drive the dialect/JSX pass.
        if timeout_us.is_none_or(|v| v == super::TIMEOUT_MICROS)
            && retry == masked
            && crate::next::selected("TypeScript")
        {
            first = Some(tree);
        }
        masked = retry;
    }
    for pass in 0..=4 {
        let tree = first.take().or_else(|| parser.parse(&masked))?;
        let tree = reparse::recover(&mut parser, tree, &masked, lang);
        let root = unsafe { ts_tree_root_node(tree.0) };
        if !root.has_error() {
            return Some(tree);
        }
        if pass == 0
            && dialect::Dialect::of(lang, &file.path).and_then(|d| d.project(src, &mut masked))
                == Some(true)
        {
            continue;
        }
        if pass == 4 || !mask::jsx(root, &mut masked) {
            return Some(tree);
        }
    }
    None
}

// Type paths must match in full. A value query may continue past a
// class or enum to one of its properties, as in typeof Api.Service.run.
#[derive(Default)]
pub(crate) struct TypePaths(HashMap<String, (usize, bool)>);

impl TypePaths {
    pub(crate) fn resolve(&self, mut path: &str, query: bool) -> Option<usize> {
        loop {
            if let Some(&(start, value)) = self.0.get(path) {
                return (!query || value).then_some(start);
            }
            if !query {
                return None;
            }
            path = path.rsplit_once('.')?.0;
        }
    }
}

// Collect public names per lexical scope before matching their declarations.
// A local list can precede or follow its declaration. A re-export with a
// source, on the other hand, belongs to the module resolver.
fn export_names<'a>(statements: &[Node], src: &'a [u8]) -> HashMap<&'a str, Vec<(&'a str, bool)>> {
    let mut names: HashMap<_, Vec<_>> = HashMap::new();
    let text = |n: Node| std::str::from_utf8(n.text(src)).ok();
    let type_only = |n: Node| n.all_children().iter().any(|c| c.ty() == b"type");
    for &stmt in statements {
        if stmt.ty() != b"export_statement" || stmt.field(b"source").is_some() {
            continue;
        }
        if let Some(value) = stmt.field(b"value").filter(|v| v.ty() == b"identifier") {
            if let Some(local) = text(value) {
                names.entry(local).or_default().push(("default", true));
            }
        }
        for clause in stmt
            .children()
            .into_iter()
            .filter(|c| c.ty() == b"export_clause")
        {
            for item in clause.children() {
                let Some(local) = item.field(b"name").and_then(text) else {
                    continue;
                };
                let public = item.field(b"alias").and_then(text).unwrap_or(local);
                names
                    .entry(local)
                    .or_default()
                    .push((public, !type_only(stmt) && !type_only(item)));
            }
        }
    }
    names
}

pub(crate) fn exported_types(file: &File, timeout_us: Option<u64>) -> Option<TypePaths> {
    if let Some(paths) = projection(file, timeout_us).and_then(|p| p.exports.lock().ok()?.take()) {
        return Some(paths);
    }
    let tree = type_tree(file, timeout_us)?;
    Some(exports_from(file, unsafe { ts_tree_root_node(tree.0) }))
}

fn exports_from(file: &File, root: Node) -> TypePaths {
    let mut paths = TypePaths::default();
    let mut stack = vec![(root, String::new(), false, true)];
    while let Some((body, prefix, ambient, values)) = stack.pop() {
        let statements = body.children();
        let names = export_names(&statements, &file.content);
        for stmt in statements {
            let export = stmt.ty() == b"export_statement";
            let mut decl = if export {
                let Some(decl) = stmt.field(b"declaration") else {
                    continue;
                };
                decl
            } else {
                stmt
            };
            let declared = decl.ty() == b"ambient_declaration";
            if declared || decl.ty() == b"expression_statement" {
                let Some(inner) = decl.children().into_iter().find(|c| c.ty() != b"comment") else {
                    continue;
                };
                decl = inner;
            }
            let Some(name) = decl.field(b"name") else {
                continue;
            };
            let Ok(local) = std::str::from_utf8(name.text(&file.content)) else {
                continue;
            };
            let default = export && stmt.all_children().iter().any(|c| c.ty() == b"default");
            let direct =
                (ambient || export).then_some((if default { "default" } else { local }, true));
            for (public, value) in direct
                .into_iter()
                .chain(names.get(local).into_iter().flatten().copied())
            {
                let mut path = prefix.clone();
                path.extend(public.split_whitespace());
                let value = values && value;
                match decl.ty() {
                    b"internal_module" | b"module" => {
                        if let Some(body) = decl.field(b"body") {
                            path.push('.');
                            stack.push((
                                body,
                                path,
                                ambient || declared || file.path.ends_with(".d.ts"),
                                value,
                            ));
                        }
                    }
                    b"class_declaration" | b"abstract_class_declaration" | b"enum_declaration" => {
                        paths.0.insert(path, (decl.start(), value));
                    }
                    b"interface_declaration" | b"type_alias_declaration" => {
                        paths.0.insert(path, (decl.start(), false));
                    }
                    _ => {}
                }
            }
        }
    }
    paths
}

pub(crate) fn collect(file: &File, timeout_us: Option<u64>) -> Option<Uses> {
    if let Some(uses) = projection(file, timeout_us).and_then(|p| p.uses.lock().ok()?.take()) {
        return Some(uses);
    }
    let tree = type_tree(file, timeout_us)?;
    Some(collect_from(file, unsafe { ts_tree_root_node(tree.0) }))
}

fn collect_from(file: &File, root: Node) -> Uses {
    let owners: HashSet<_> = file
        .symbols
        .iter()
        .filter(|s| matches!(s.kind.as_str(), "method" | "function"))
        .map(|s| (s.source_start_byte, s.source_end_byte))
        .collect();
    let mut uses = Uses::new();
    let mut stack = root.children();
    let mut has_type_parameters = false;
    while let Some(node) = stack.pop() {
        has_type_parameters = has_type_parameters || node.ty() == b"type_parameters";
        let span = (node.start(), node.end());
        // Recovered anonymous defaults intentionally have no symbol span.
        // Locate their exported expression without changing the symbol itself.
        let owner = if owners.contains(&span) {
            Some((span, node))
        } else if node.ty() == b"export_statement"
            && owners.contains(&(0, 0))
            && node.all_children().iter().any(|c| c.ty() == b"default")
        {
            node.children()
                .into_iter()
                .find(|c| {
                    matches!(
                        c.ty(),
                        b"function_expression"
                            | b"function"
                            | b"arrow_function"
                            | b"generator_function"
                    ) && c.field(b"name").is_none()
                })
                .map(|function| ((0, 0), function))
        } else {
            None
        };
        if let Some((key, function)) = owner {
            callable(
                function,
                &file.content,
                &owners,
                uses.entry(key).or_default(),
            );
        }
        stack.extend(node.children());
    }
    // Read bindings from the same tree as the references. The declaration
    // mask can erase a multiline arrow header while this tree retains it.
    if has_type_parameters {
        let scopes = generics::scopes_from_root(root, "TypeScript", &file.content);
        for sites in uses.values_mut() {
            sites.retain(|site| {
                site.reference != Reference::Type
                    || site.spelling(&file.content).contains('.')
                    || !generics::binds(
                        &scopes,
                        generics::At::Byte(site.at),
                        site.spelling(&file.content),
                        true,
                    )
            });
        }
    }
    if uses
        .values()
        .flatten()
        .any(|site| site.reference != Reference::Type)
    {
        let binding = js_scopes::value_binding(root, &file.content);
        for sites in uses.values_mut() {
            sites.retain_mut(|site| {
                if site.reference == Reference::Type {
                    return true;
                }
                let name = site
                    .spelling(&file.content)
                    .split('.')
                    .next()
                    .unwrap_or_default()
                    .trim();
                match binding(name, site.at) {
                    None => true,
                    Some(Some(start))
                        if name == site.spelling(&file.content)
                            || site.reference == Reference::Query =>
                    {
                        site.target = Some(Target::Local(start));
                        true
                    }
                    Some(_) => false,
                }
            });
        }
    }
    if js_scopes::Scan::needs_namespace(file)
        || uses.values().flatten().any(|site| {
            site.reference == Reference::Query && site.spelling(&file.content).contains('.')
        })
    {
        let facts = js_scopes::Scan::module_facts_from_tree(root, &file.content);
        let mut targets = TypePaths::default();
        for symbol in &file.symbols {
            let path = facts.namespace_at(symbol.source_start_byte);
            if !path.is_empty()
                && matches!(
                    symbol.kind.as_str(),
                    "class" | "interface" | "type" | "enum"
                )
            {
                targets.0.insert(
                    format!("{path}.{}", symbol.name),
                    (
                        symbol.source_start_byte,
                        matches!(symbol.kind.as_str(), "class" | "enum"),
                    ),
                );
            }
        }
        // A dotted namespace declaration also introduces each parent.
        let mut namespaces = HashSet::new();
        for (path, _) in &facts.namespaces {
            namespaces.insert(path.as_str());
            namespaces.extend(path.match_indices('.').map(|(end, _)| &path[..end]));
        }
        for sites in uses.values_mut() {
            sites.retain_mut(|site| {
                if site.target.is_some() {
                    return true;
                }
                let Some((first, rest)) = site.spelling(&file.content).split_once('.') else {
                    return true;
                };
                let first = first.trim();
                let key: String = site.spelling(&file.content).split_whitespace().collect();
                let query = site.reference == Reference::Query;
                // Resolve the first segment before looking for the member.
                // A nearer namespace hides an outer one even if it lacks
                // that member, so never retry the leaf against another owner.
                let mut scope = facts.namespace_at(site.at);
                while !scope.is_empty() {
                    if namespaces.contains(format!("{scope}.{first}").as_str()) {
                        site.target = targets
                            .resolve(&format!("{scope}.{key}"), query)
                            .map(Target::Local);
                        return site.target.is_some();
                    }
                    scope = scope.rsplit_once('.').map_or("", |(parent, _)| parent);
                }
                site.target = targets.resolve(&key, query).map(Target::Local);
                if query && site.target.is_none() {
                    if let Some([(_, range)]) = facts.values.get(first).map(Vec::as_slice) {
                        site.target = Some(Target::Local(range.start));
                    } else if let Some([(module, member)]) =
                        facts.imports.get(first).map(Vec::as_slice)
                    {
                        let suffix: String = rest.split_whitespace().collect();
                        let path = if member == "*" {
                            suffix
                        } else {
                            format!("{member}.{suffix}")
                        };
                        site.target = Some(Target::Import {
                            module: module.clone(),
                            path,
                            query,
                        });
                    } else {
                        return false;
                    }
                }
                true
            });
        }
    }
    uses
}

// The grammar leaves the name in `infer T extends Bound` unfielded.
fn infer_name(node: Node) -> Option<Node> {
    node.children()
        .into_iter()
        .find(|c| c.ty() == b"type_identifier")
}

fn callable(node: Node, src: &[u8], owners: &HashSet<(usize, usize)>, out: &mut Vec<Use>) {
    let function = node.function_value().unwrap_or(node);
    let mut stack = vec![(function, Position::Other)];
    let mut outer = None;
    // A typed variable may have an outer function type as well as an initializer.
    if node.id != function.id {
        if let Some(annotation) = node.field(b"type") {
            outer = annotation
                .children()
                .into_iter()
                .find(|n| n.ty() == b"function_type");
            stack.push((annotation, Position::Other));
        }
    }
    let body = function.field(b"body");
    let params = function.field(b"parameters");
    let result = function.field(b"return_type");
    let outer_params = outer.and_then(|n| n.field(b"parameters"));
    let outer_result = outer.and_then(|n| n.field(b"return_type"));
    let mut record = |n: Node, position, reference| {
        if !n.has_error() {
            if let Ok(spelling) = std::str::from_utf8(n.text(src)) {
                // The parser masks the import expression. Its original bytes
                // preserve the module specifier and full exported member path.
                let target = if let Some(rest) = spelling.strip_prefix("import(") {
                    let Some((module, member)) = rest.rsplit_once(')') else {
                        return;
                    };
                    let Some(member) = member.trim_start().strip_prefix('.') else {
                        return;
                    };
                    Some(Target::Import {
                        module: module.trim().trim_matches(['\'', '"']).to_owned(),
                        path: member.split_whitespace().collect(),
                        query: false,
                    })
                } else {
                    None
                };
                out.push(Use {
                    end: n.end(),
                    at: n.start(),
                    position,
                    reference,
                    target,
                });
            }
        }
    };
    // A mapped key binds throughout its index signature. An inferred
    // type binds only in the consequence of its own conditional. Drop
    // both when the depth-first walk reaches a pending sibling.
    let mut bound: Vec<(usize, Node, &[u8])> = Vec::new();
    while let Some((n, mut position)) = stack.pop() {
        while bound
            .last()
            .is_some_and(|(pending, ..)| stack.len() < *pending)
        {
            bound.pop();
        }
        // An anonymous callback without a symbol still contributes type
        // uses to its enclosing callable, never its own parameter roles.
        if n.id != function.id && owners.contains(&(n.start(), n.end())) {
            continue;
        }
        if body.is_some_and(|b| b.id == n.id) {
            position = Position::Body;
        } else if result.is_some_and(|r| r.id == n.id) || outer_result.is_some_and(|r| r.id == n.id)
        {
            position = Position::Result;
        }
        match n.ty() {
            b"conditional_type" => {
                if let (Some(pattern), Some(yes)) = (n.field(b"right"), n.field(b"consequence")) {
                    let mut pending = vec![pattern];
                    while let Some(part) = pending.pop() {
                        // A nested conditional owns its own infer declarations.
                        if part.ty() == b"conditional_type" {
                            continue;
                        }
                        if part.ty() == b"infer_type" {
                            if let Some(name) = infer_name(part) {
                                bound.push((stack.len(), yes, name.text(src)));
                            }
                        }
                        pending.extend(part.children());
                    }
                }
            }
            b"type_identifier"
                if bound.iter().any(|(_, scope, key)| {
                    scope.start() <= n.start() && n.end() <= scope.end() && *key == n.text(src)
                }) =>
            {
                continue
            }
            b"type_identifier" | b"nested_type_identifier" => {
                record(n, position, Reference::Type);
                continue;
            }
            b"type_query" => {
                if let Some(value) = n
                    .children()
                    .into_iter()
                    .find(|v| matches!(v.ty(), b"identifier" | b"member_expression"))
                {
                    record(value, position, Reference::Query);
                }
            }
            b"new_expression" => {
                if let Some(value) = n
                    .field(b"constructor")
                    .filter(|v| matches!(v.ty(), b"identifier" | b"member_expression"))
                {
                    record(value, position, Reference::Constructor);
                }
            }
            b"class_declaration"
            | b"abstract_class_declaration"
            | b"class"
            | b"interface_declaration" => continue,
            // Keep constraints and defaults but omit the declared name.
            b"type_parameter" | b"type_alias_declaration" | b"infer_type" => {
                let name = if n.ty() == b"infer_type" {
                    infer_name(n)
                } else {
                    n.field(b"name")
                };
                stack.extend(
                    n.children()
                        .into_iter()
                        .filter(|c| !name.is_some_and(|v| v.id == c.id))
                        .map(|c| (c, position)),
                );
                continue;
            }
            _ => {}
        }
        let children = n.children();
        if n.ty() == b"index_signature" {
            if let Some(key) = children
                .iter()
                .find(|c| c.ty() == b"mapped_type_clause")
                .and_then(|clause| clause.field(b"name"))
            {
                bound.push((stack.len(), n, key.text(src)));
            }
        }
        if params.is_some_and(|p| p.id == n.id) || outer_params.is_some_and(|p| p.id == n.id) {
            for param in children {
                let annotation = param.field(b"type");
                for child in param.children() {
                    let role = if annotation.is_some_and(|a| a.id == child.id) {
                        Position::Parameter
                    } else {
                        Position::Other
                    };
                    stack.push((child, role));
                }
            }
        } else {
            stack.extend(children.into_iter().map(|c| (c, position)));
        }
    }
}
