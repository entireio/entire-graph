use super::*;

pub(in super::super) fn cpp_path(node: Node, src: &[u8]) -> Option<String> {
    let mut name = path(node, src)?;
    if matches!(
        node.ty(),
        b"qualified_identifier" | b"nested_namespace_specifier"
    ) && node.all_children().first().is_some_and(|t| t.ty() == b"::")
    {
        name.insert(0, '.');
    }
    Some(name)
}

// A typed receiver is resolved where it was declared, even when the
// same name is imported again inside the block containing the call.
pub(super) fn cpp_binding(mut n: Node, src: &[u8]) -> Option<String> {
    for _ in 0..LIMIT {
        match n.ty() {
            b"identifier" | b"field_identifier" => return path(n, src),
            b"pointer_declarator" | b"reference_declarator" | b"init_declarator" => {
                n = n.field(b"declarator").or_else(|| {
                    n.children()
                        .into_iter()
                        .find(|child| child.ty() != b"comment")
                })?;
            }
            _ => break,
        }
    }
    None
}

pub(super) fn hide(hidden: &mut Hidden, decl: Node, src: &[u8], until: usize) {
    if let Some((name, _)) = c_family::binding(decl, src, false) {
        hidden.entry(name).or_default().push(decl.start()..until);
    }
}

// The type path alone describes a value or reference, not a pointer,
// array or function declarator.
pub(super) fn object_declarator(decl: Node) -> bool {
    if decl.has_error() {
        return false;
    }
    let decl = decl
        .field(b"declarator")
        .filter(|_| decl.ty() == b"init_declarator")
        .unwrap_or(decl);
    match decl.ty() {
        b"identifier" => true,
        b"reference_declarator" | b"abstract_reference_declarator" => decl
            .children()
            .iter()
            .all(|n| matches!(n.ty(), b"identifier" | b"comment")),
        _ => false,
    }
}

// Only trust a literal path supplied by the C++ grammar. For a directive
// masked as a comment, its parent in the complete tree establishes file
// scope. Parse just the original directive to recover the path.
pub(super) fn cpp_include(node: Node, src: &[u8], parser: &mut Option<Parser>) -> Option<Include> {
    if node.ty() == b"comment" && !node.text(src).starts_with(b"#") {
        return None;
    }
    if node.parent()?.ty() != b"translation_unit" {
        return None;
    }
    let tree;
    let (include, text) = if node.ty() == b"comment" {
        // The comment token ends before the newline the directive consumes.
        let line = &src[node.start()..(node.end() + 1).min(src.len())];
        let parser =
            parser.get_or_insert_with(|| Parser::new(unsafe { c_family::tree_sitter_cpp() }));
        tree = parser.parse(line)?;
        let root = unsafe { ts_tree_root_node(tree.0) };
        (*root.children().first()?, line)
    } else {
        (node, src)
    };
    if include.ty() != b"preproc_include" || include.has_error() {
        return None;
    }
    let path = include.field(b"path")?;
    if !matches!(path.ty(), b"string_literal" | b"system_lib_string") {
        return None;
    }
    let raw = std::str::from_utf8(path.text(text)).ok()?;
    let name = raw.get(1..raw.len().saturating_sub(1))?;
    (!name.is_empty() && !name.starts_with('/')).then(|| Include {
        at: node.end(),
        path: name.to_owned(),
    })
}

pub(super) fn cpp_owner(scope: Node, src: &[u8]) -> String {
    let mut segments = Vec::new();
    let mut ancestor = Some(scope);
    while let Some(node) = ancestor {
        if node.ty() == b"namespace_definition" {
            if let Some(name) = cpp_name(node, src) {
                segments.push(name);
            }
        }
        ancestor = node.parent();
    }
    segments.reverse();
    segments.join(".")
}

// A namespace-scope prototype or forward declaration can make a later
// definition visible without contributing a separate symbol to the graph.
pub(super) fn cpp_forward(n: Node, src: &[u8], sites: &mut Sites) {
    let Some(scope) = n.parent().filter(|s| {
        s.ty() == b"declaration_list"
            && s.parent()
                .is_some_and(|p| p.ty() == b"namespace_definition")
    }) else {
        return;
    };
    if n.has_error() {
        return;
    }
    let mut record = |name: String| {
        let owner = cpp_owner(scope, src);
        sites
            .forwards
            .entry(format!("{owner}.{name}"))
            .or_insert(n.end());
    };
    if n.ty() == b"declaration" {
        for decl in c_family::declarators(n) {
            if let Some((name, true)) = c_family::binding(decl, src, false) {
                record(name);
            }
        }
    } else if let Some(name) = n.field(b"name").and_then(|id| path(id, src)) {
        record(name);
    }
}

pub(super) fn cpp_bases(clause: Node, src: &[u8]) -> Option<Vec<String>> {
    if clause.has_error() {
        return None;
    }
    let mut bases = Vec::new();
    for part in clause.all_children() {
        if matches!(
            part.ty(),
            b":" | b"," | b"virtual" | b"access_specifier" | b"comment"
        ) {
            continue;
        }
        // cpp_path normally erases template arguments. Doing so here could
        // mistake a dependent specialization for an indexed class.
        let mut name = part;
        while name.ty() == b"qualified_identifier" {
            if name
                .field(b"scope")
                .is_some_and(|s| s.ty() == b"template_type")
            {
                return None;
            }
            name = name.field(b"name")?;
        }
        if name.ty() != b"type_identifier" {
            return None;
        }
        bases.push(cpp_path(part, src)?);
    }
    // A template parameter can hide a class with the very same spelling.
    let scopes = std::iter::successors(clause.parent(), |n| n.parent());
    for template in scopes.filter(|s| s.ty() == b"template_declaration") {
        for param in template.field(b"parameters")?.children() {
            let id = param.field(b"name").or_else(|| {
                param
                    .children()
                    .into_iter()
                    .find(|c| c.ty() == b"type_identifier")
            });
            let Some(id) = id else { continue };
            if bases.iter().any(|base| {
                base.split('.')
                    .next()
                    .is_some_and(|name| name.as_bytes() == id.text(src))
            }) {
                return None;
            }
        }
    }
    (!bases.is_empty()).then_some(bases)
}

// A lambda body or a nested template-id can contain commas. Count only
// direct arguments on an intact grammar node. A pack may expand to any
// number of arguments, and a projected CUDA launch is not an ordinary call.
pub(super) fn call_arity(n: Node, src: &[u8]) -> Option<u16> {
    if n.ty() != b"call_expression" || n.has_error() {
        return None;
    }
    let args = n.field(b"arguments")?;
    let text = args.text(src);
    if !text.starts_with(b"(") || !text.ends_with(b")") || text.windows(3).any(|s| s == b"...") {
        return None;
    }
    let mut count = 0u16;
    for arg in args.children() {
        if arg.ty() == b"comment" {
            continue;
        }
        // A macro can splice a comma-separated sequence into the list.
        let head = arg
            .text(src)
            .split(|c| !c.is_ascii_alphanumeric() && *c != b'_')
            .next()?;
        if head.iter().any(u8::is_ascii_uppercase) && !head.iter().any(u8::is_ascii_lowercase) {
            return None;
        }
        count = count.checked_add(1)?;
    }
    Some(count)
}

pub(in super::super) fn cpp_sites(root: Node, src: &[u8]) -> Sites {
    let mut sites = Sites::default();
    // The walk visits declarations before uses. Even locals with no
    // receiver type can hide a free function until their block ends.
    let mut hidden = HashMap::new();
    let mut include_parser = None;
    let mut pending = vec![root];
    while let Some(n) = pending.pop() {
        match n.ty() {
            b"namespace_definition" if cpp_name(n, src).is_some() => sites.named = true,
            b"base_class_clause" => {
                if let Some(class) = n.parent() {
                    sites.bases.insert(class.start(), cpp_bases(n, src));
                }
            }
            b"for_range_loop" => {
                for decl in c_family::declarators(n) {
                    hide(&mut hidden, decl, src, n.end());
                }
            }
            b"preproc_include" | b"comment" => {
                sites
                    .includes
                    .extend(cpp_include(n, src, &mut include_parser));
                continue;
            }
            b"alias_declaration" | b"type_definition"
                if n.parent()
                    .is_some_and(|p| p.ty() == b"field_declaration_list") =>
            {
                sites.class_alias_lines.push(line(n));
            }
            b"class_specifier" | b"struct_specifier" if n.field(b"body").is_none() => {
                sites.bases.insert(n.start(), None);
                cpp_forward(n, src, &mut sites);
            }
            b"declaration" => {
                cpp_forward(n, src, &mut sites);
                // Defaults on prototypes (including function templates)
                // are inherited by definitions that omit the default.
                if n.text(src).contains(&b'=') {
                    for decl in c_family::declarators(n) {
                        if let Some((name, true)) = c_family::binding(decl, src, false) {
                            sites.cpp_prototypes.insert(name);
                        }
                    }
                }
                sites.cpp_reference(n, src, &mut hidden);
            }
            b"parameter_declaration"
            | b"optional_parameter_declaration"
            | b"function_definition"
            | b"field_declaration"
            | b"call_expression"
            | b"new_expression" => sites.cpp_reference(n, src, &mut hidden),
            _ => {}
        }
        if !matches!(n.ty(), b"using_declaration" | b"namespace_alias_definition") {
            pending.extend(n.children().into_iter().rev());
            continue;
        }
        if n.has_error() {
            continue;
        }
        let Some(scope) = n.parent() else { continue };
        let kind = if n.ty() == b"namespace_alias_definition" {
            let Some(alias) = n.field(b"name").and_then(|id| path(id, src)) else {
                continue;
            };
            UsingKind::Alias(alias)
        } else if n.all_children().iter().any(|t| t.ty() == b"namespace") {
            UsingKind::Directive
        } else {
            UsingKind::Declaration
        };
        let namespace_level = scope.ty() == b"translation_unit"
            || scope.ty() == b"declaration_list"
                && scope.parent().is_some_and(|p| {
                    p.ty() == b"namespace_definition" && cpp_name(p, src).is_some()
                });
        for item in n.children() {
            // In an alias definition only the right-hand side names a target.
            if matches!(kind, UsingKind::Alias(_))
                && n.field(b"name")
                    .is_some_and(|id| id.start() == item.start())
            {
                continue;
            }
            let Some(name) = cpp_path(item, src) else {
                continue;
            };
            sites.using.push(Using {
                span: n.end()..scope.end(),
                block_start: (!namespace_level).then(|| scope.start()),
                path: name,
                kind: kind.clone(),
                owner: cpp_owner(scope, src),
            });
        }
    }
    sites.calls.sort_unstable_by_key(|call| call.at);
    sites
}

pub(super) fn cpp_name(n: Node, src: &[u8]) -> Option<String> {
    // A macro compatibility mask can synthesize a namespace token. Only
    // a real namespace declaration in the source supplies a public name.
    if !n
        .all_children()
        .iter()
        .any(|t| t.ty() == b"namespace" && t.text(src) == b"namespace")
    {
        return None;
    }
    path(n.field(b"name")?, src)
}

pub(in super::super) fn cpp(
    n: Node,
    src: &[u8],
    parent: &str,
    entities: &mut Vec<Entity>,
) -> Result<Option<String>, ()> {
    let Some(segments) = cpp_name(n, src) else {
        return Ok(None);
    };
    // One compact definition can describe thousands of logical scopes.
    // Apply the walk limit before allocating a symbol for each prefix.
    if parent.split_terminator('.').count() + segments.split('.').count() >= LIMIT as usize {
        return Err(());
    }
    let mut name = parent.to_owned();
    for segment in segments.split('.') {
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(segment);
        let end_line = unsafe { ts_node_end_point(n).row as usize + 1 };
        entities.push(entity(n, name.clone(), src, n.end(), end_line));
    }
    Ok(Some(name))
}
