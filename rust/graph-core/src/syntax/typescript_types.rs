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

pub(crate) struct Use<'a> {
    pub spelling: &'a str,
    at: usize,
    pub position: Position,
    reference: Reference,
    pub target: Option<Target>,
}

pub(crate) type Uses<'a> = HashMap<(usize, usize), Vec<Use<'a>>>;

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
    if !tsx && src.contains(&b'<') {
        let tree = parser.parse(&masked)?;
        if !unsafe { ts_tree_root_node(tree.0) }.has_error() {
            return Some(tree);
        }
        masked = mask::typescript(src, false);
    }
    for pass in 0..=4 {
        let tree = parser.parse(&masked)?;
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

// Only descend through exported namespaces. A private block with the same
// leaf as a public one must never supply the target of an inline import.
pub(crate) fn exported_types(file: &File, timeout_us: Option<u64>) -> Option<TypePaths> {
    let tree = type_tree(file, timeout_us)?;
    let mut paths = TypePaths::default();
    let mut stack = vec![(unsafe { ts_tree_root_node(tree.0) }, String::new())];
    while let Some((body, prefix)) = stack.pop() {
        for decl in body
            .children()
            .into_iter()
            .filter(|n| n.ty() == b"export_statement")
            .filter_map(|n| n.field(b"declaration"))
        {
            let Some(name) = decl.field(b"name") else {
                continue;
            };
            let mut path = prefix.clone();
            let Ok(name) = std::str::from_utf8(name.text(&file.content)) else {
                continue;
            };
            path.extend(name.split_whitespace());
            match decl.ty() {
                b"internal_module" | b"module" => {
                    if let Some(body) = decl.field(b"body") {
                        path.push('.');
                        stack.push((body, path));
                    }
                }
                b"class_declaration" | b"abstract_class_declaration" | b"enum_declaration" => {
                    paths.0.insert(path, (decl.start(), true));
                }
                b"interface_declaration" | b"type_alias_declaration" => {
                    paths.0.insert(path, (decl.start(), false));
                }
                _ => {}
            }
        }
    }
    Some(paths)
}

pub(crate) fn collect(file: &File, timeout_us: Option<u64>) -> Option<Uses<'_>> {
    let tree = type_tree(file, timeout_us)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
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
                    || site.spelling.contains('.')
                    || !generics::binds(&scopes, generics::At::Byte(site.at), site.spelling, true)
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
                let name = site.spelling.split('.').next().unwrap_or_default().trim();
                match binding(name, site.at) {
                    None => true,
                    Some(Some(start))
                        if name == site.spelling || site.reference == Reference::Query =>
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
        || uses
            .values()
            .flatten()
            .any(|site| site.reference == Reference::Query && site.spelling.contains('.'))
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
                let Some((first, rest)) = site.spelling.split_once('.') else {
                    return true;
                };
                let first = first.trim();
                let key: String = site.spelling.split_whitespace().collect();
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
    Some(uses)
}

fn callable<'a>(
    node: Node,
    src: &'a [u8],
    owners: &HashSet<(usize, usize)>,
    out: &mut Vec<Use<'a>>,
) {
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
                    spelling,
                    at: n.start(),
                    position,
                    reference,
                    target,
                });
            }
        }
    };
    // Each mapped key is in scope for the whole index signature, including
    // the remapped key and the value type. The pending sibling count marks
    // where the depth-first walk leaves that signature.
    let mut mapped: Vec<(usize, &[u8])> = Vec::new();
    while let Some((n, mut position)) = stack.pop() {
        while mapped
            .last()
            .is_some_and(|(pending, _)| stack.len() < *pending)
        {
            mapped.pop();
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
            b"type_identifier" if mapped.iter().any(|(_, key)| *key == n.text(src)) => continue,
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
            b"type_parameter" | b"type_alias_declaration" => {
                let name = n.field(b"name");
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
                mapped.push((stack.len(), key.text(src)));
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
