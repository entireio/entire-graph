use super::*;

pub(super) fn php_kind(node: Node) -> Option<&'static str> {
    node.all_children().into_iter().find_map(|t| match t.ty() {
        b"function" => Some("function"),
        b"const" => Some("const"),
        _ => None,
    })
}

pub(super) fn php_imports(n: Node, src: &[u8], imports: &mut Vec<PhpImport>) {
    if n.ty() != b"namespace_use_declaration" || n.has_error() {
        return;
    }
    let common = php_kind(n);
    let children = n.children();
    let mut prefix = String::new();
    let clauses = if let Some(group) = children.iter().find(|t| t.ty() == b"namespace_use_group") {
        let Some(name) = children
            .iter()
            .find(|t| t.ty() == b"namespace_name")
            .and_then(|&t| path(t, src))
        else {
            return;
        };
        if n.all_children()
            .iter()
            .take_while(|t| t.ty() != b"namespace_name")
            .any(|t| t.ty() == b"\\")
        {
            prefix.push('\\');
        }
        prefix.push_str(&name.replace('.', "\\"));
        prefix.push('\\');
        group.children()
    } else {
        children
    };
    for clause in clauses {
        if !matches!(
            clause.ty(),
            b"namespace_use_clause" | b"namespace_use_group_clause"
        ) {
            continue;
        }
        let parts = clause.children();
        let Some(&target) = parts
            .iter()
            .find(|t| matches!(t.ty(), b"qualified_name" | b"namespace_name" | b"name"))
        else {
            continue;
        };
        let Some(import) = path(target, src) else {
            continue;
        };
        let mut name = prefix.clone();
        if target.children().iter().any(|t| {
            t.ty() == b"namespace_name_as_prefix"
                && t.all_children().first().is_some_and(|c| c.ty() == b"\\")
        }) {
            name.push('\\');
        }
        name.push_str(&import.replace('.', "\\"));
        let alias = parts
            .iter()
            .find(|t| t.ty() == b"namespace_aliasing_clause")
            .and_then(|a| a.children().into_iter().find(|t| t.ty() == b"name"))
            .and_then(|a| path(a, src));
        imports.push(PhpImport {
            at: n.end(),
            kind: common.or_else(|| php_kind(clause)).unwrap_or("type"),
            name,
            alias,
        });
    }
}

// A plain assignment also yields its right-hand value. Follow only
// unconditional assignment chains, never arguments or conditional branches.
pub(super) fn php_value(mut n: Node, src: &[u8]) -> Option<PhpValue> {
    for _ in 0..LIMIT {
        let (target, factory) = match n.ty() {
            b"parenthesized_expression" => {
                n = n.children().into_iter().find(|c| c.ty() != b"comment")?;
                continue;
            }
            b"assignment_expression" => {
                n = n.field(b"right")?;
                continue;
            }
            b"object_creation_expression" => (
                n.children().into_iter().find(|c| c.ty() != b"comment")?,
                false,
            ),
            b"function_call_expression" => (n.field(b"function")?, true),
            _ => return None,
        };
        if !matches!(target.ty(), b"name" | b"qualified_name" | b"relative_name") {
            return None;
        }
        let name = std::str::from_utf8(target.text(src)).ok()?.to_owned();
        return Some(if factory {
            PhpValue::Factory(name)
        } else {
            PhpValue::Constructor(name)
        });
    }
    None
}

// Only a PHPDoc node immediately preceding this declaration can describe
// its result. A second tag or a compound type cannot establish one owner.
pub(super) fn php_doc_return(comment: Node, src: &[u8]) -> Option<&str> {
    if comment.ty() != b"comment" {
        return None;
    }
    let doc = std::str::from_utf8(comment.text(src))
        .ok()?
        .strip_prefix("/**")?
        .strip_suffix("*/")?;
    let mut result = None;
    for line in doc.lines() {
        let mut words = line.trim_start().trim_start_matches('*').split_whitespace();
        if words.next() != Some("@return") {
            continue;
        }
        let ty = words.next()?;
        if result.is_some() || words.any(|s| s == "@return" || s.starts_with(['|', '&', '<', '[']))
        {
            return None;
        }
        let ty = ty.strip_prefix('?').unwrap_or(ty);
        let mut types = ty
            .split('|')
            .filter(|name| !name.eq_ignore_ascii_case("null"));
        let class = types.next()?;
        if types.next().is_some() || class.is_empty() || class.contains(['[', '<', '&']) {
            return None;
        }
        result = Some(class);
    }
    result
}

pub(super) fn php_return(decl: Node, previous: Option<Node>, src: &[u8]) -> Option<&str> {
    let Some(ty) = decl.field(b"return_type") else {
        let comment = previous?;
        if decl.has_error()
            || !src
                .get(comment.end()..decl.start())?
                .iter()
                .all(u8::is_ascii_whitespace)
        {
            return None;
        }
        return php_doc_return(comment, src);
    };
    if ty.has_error() {
        return None;
    }
    let named = match ty.ty() {
        b"named_type" => ty,
        b"optional_type" | b"union_type" => {
            let mut parts = ty.children().into_iter().filter(|child| {
                child.ty() != b"comment" && !child.text(src).eq_ignore_ascii_case(b"null")
            });
            let class = parts.next()?;
            if class.ty() != b"named_type" || parts.next().is_some() {
                return None;
            }
            class
        }
        _ => return None,
    };
    std::str::from_utf8(named.text(src)).ok()
}

pub(super) fn php_only_child(node: Node) -> Option<Node> {
    let mut children = node.children().into_iter().filter(|n| n.ty() != b"comment");
    let child = children.next()?;
    children.next().is_none().then_some(child)
}

// Conditional declarations are not hoisted. Recognize only a literal
// existence check for the very function declared by its body.
pub(super) fn php_guarded_factory(
    stmt: Node,
    section: &Section,
    src: &[u8],
) -> Option<(Node, Option<Node>)> {
    let body = stmt.field(b"body")?;
    let decl = php_only_child(body)?;
    if decl.ty() != b"function_definition" || stmt.has_error() {
        return None;
    }
    let test = php_only_child(stmt.field(b"condition")?)?;
    if test.ty() != b"unary_op_expression" || test.all_children().first()?.ty() != b"!" {
        return None;
    }
    let call = test.field(b"argument")?;
    let name = call.field(b"function")?.text(src);
    if call.ty() != b"function_call_expression"
        || !name
            .strip_prefix(b"\\")
            .unwrap_or(name)
            .eq_ignore_ascii_case(b"function_exists")
    {
        return None;
    }
    if !name.starts_with(b"\\")
        && section
            .imports
            .iter()
            .any(|i| i.binds(stmt.start(), "function", "function_exists"))
    {
        return None;
    }
    let arg = php_only_child(call.field(b"arguments")?)?;
    let literal = php_only_child(arg)?;
    let content = php_only_child(literal)?;
    if !matches!(literal.ty(), b"string" | b"encapsed_string") || content.ty() != b"string_content"
    {
        return None;
    }
    let checked = std::str::from_utf8(content.text(src)).ok()?;
    let declared = std::str::from_utf8(decl.field(b"name")?.text(src)).ok()?;
    let qualified = format!("{}\\{declared}", section.name.replace('.', "\\"));
    if !checked
        .trim_start_matches('\\')
        .eq_ignore_ascii_case(qualified.trim_start_matches('\\'))
    {
        return None;
    }
    let previous = body
        .children()
        .into_iter()
        .take_while(|n| n.start() < decl.start())
        .last();
    Some((decl, previous))
}

// A destructuring key is read. A foreach key and value are both written.
// Do not descend into arbitrary expressions such as a property receiver.
pub(super) fn php_write(
    flow: PhpFlow,
    section: &mut Section,
    target: Node,
    src: &[u8],
    at: usize,
    value: Option<PhpValue>,
) {
    let mut pending = vec![(target, value)];
    while let Some((n, value)) = pending.pop() {
        if let Some(name) = php_variable(n, src) {
            let writes = section.bindings.entry(name.to_owned()).or_default();
            // On a later iteration even a textually later write can reach
            // an earlier read. A completed in-loop assignment supersedes it.
            let mut block = flow.block;
            while let Some(id) = block {
                let scope = &section.blocks[id];
                block = scope.parent;
                if let Some(at) = scope.loop_start {
                    writes.push(PhpBinding {
                        at,
                        block,
                        value: None,
                    });
                }
            }
            writes.push(PhpBinding {
                at,
                value,
                block: flow.block,
            });
        } else if matches!(n.ty(), b"by_ref" | b"pair" | b"array_creation_expression") {
            pending.extend(n.children().into_iter().map(|child| (child, None)));
        } else if matches!(n.ty(), b"list_literal" | b"array_element_initializer") {
            let mut parts = n
                .all_children()
                .into_iter()
                .filter(|c| c.ty() != b"comment")
                .peekable();
            while let Some(part) = parts.next() {
                if !parts.peek().is_some_and(|c| c.ty() == b"=>") {
                    pending.push((part, None));
                }
            }
        }
    }
}

pub(super) fn php_statement(
    stmt: Node,
    previous: Option<Node>,
    src: &[u8],
    section: &mut Section,
    sites: &mut Sites,
) {
    if stmt.ty() == b"namespace_use_declaration" {
        php_imports(stmt, src, &mut section.imports);
        return;
    }
    let factory = match stmt.ty() {
        b"function_definition" => Some((stmt, previous)),
        b"if_statement" => php_guarded_factory(stmt, section, src),
        _ => None,
    };
    if let Some((decl, comment)) = factory {
        if let Some(path) = php_return(decl, comment, src) {
            sites.php_returns.insert(
                decl.start(),
                PhpReturn {
                    path: path.to_owned(),
                    guarded_after: (stmt.ty() == b"if_statement").then_some(stmt.end()),
                },
            );
        }
    }
    let mut pending = vec![(stmt, PhpFlow::default(), false)];
    while let Some((node, flow, assigned)) = pending.pop() {
        let assigned = assigned || (node.ty() == b"expression_statement" && !node.has_error());
        let mut rhs = None;
        match node.ty() {
            b"function_definition"
            | b"method_declaration"
            | b"class_declaration"
            | b"anonymous_function_creation_expression"
            | b"arrow_function" => continue,
            b"unset_statement" => {
                for target in node.children() {
                    php_write(flow, section, target, src, node.end(), None);
                }
            }
            b"foreach_statement" => {
                let mut parts = node.all_children().into_iter();
                if parts.any(|c| c.ty() == b"as") {
                    if let Some(target) = parts.find(|c| c.ty() != b"comment") {
                        php_write(flow, section, target, src, target.end(), None);
                    }
                }
            }
            b"catch_clause" | b"update_expression" => {
                if let Some(target) = node.field(b"name").or_else(|| node.field(b"argument")) {
                    php_write(flow, section, target, src, target.end(), None);
                }
            }
            b"assignment_expression"
            | b"augmented_assignment_expression"
            | b"reference_assignment_expression" => {
                if assigned && node.ty() == b"assignment_expression" {
                    rhs = node.field(b"right");
                }
                if let Some(target) = node.field(b"left") {
                    php_write(
                        flow,
                        section,
                        target,
                        src,
                        node.end(),
                        rhs.and_then(|n| php_value(n, src)),
                    );
                }
            }
            _ => {}
        }
        let group = assigned
            && matches!(
                node.ty(),
                b"expression_statement" | b"parenthesized_expression"
            );
        pending.extend(node.children().into_iter().map(|child| {
            (
                child,
                flow.child(section, node, child),
                group || rhs.is_some_and(|n| n.start() == child.start()),
            )
        }));
    }
}

pub(super) fn php_variable(node: Node, src: &[u8]) -> Option<&str> {
    if node.ty() != b"variable_name" {
        return None;
    }
    std::str::from_utf8(node.text(src)).ok()?.strip_prefix('$')
}

/// A braced namespace ends with its body. A file-scoped PHP namespace
/// owns the following statements up to the next namespace declaration.
pub(in super::super) fn php(root: Node, src: &[u8], entities: Option<&mut Vec<Entity>>) -> Sites {
    let mut sites = Sites::default();
    let mut sections = vec![Section {
        span: 0..src.len() + 1,
        ..Default::default()
    }];
    let mut declarations = Vec::new();
    let mut current = 0;
    let mut previous = None;
    for n in root.children() {
        let preceding = previous.replace(n);
        if n.ty() != b"namespace_definition" {
            php_statement(n, preceding, src, &mut sections[current], &mut sites);
            continue;
        }
        if current != 0 {
            sections[current].span.end = n.start();
        }
        let mut section = Section {
            name: n
                .field(b"name")
                .and_then(|name| path(name, src))
                .unwrap_or_default(),
            span: n.start()..src.len(),
            ..Default::default()
        };
        if let Some(body) = n.field(b"body") {
            section.span.end = body.end();
            let mut previous = None;
            for child in body.children() {
                php_statement(
                    child,
                    previous.replace(child),
                    src,
                    &mut section,
                    &mut sites,
                );
            }
            current = 0;
        } else {
            current = sections.len();
        }
        declarations.push(n);
        sections.push(section);
    }

    // A nested assignment finishes before its containing expression.
    // Even within one import interval, a later write cannot type an earlier call.
    for writes in sections.iter_mut().flat_map(|s| s.bindings.values_mut()) {
        writes.sort_by_key(|w| w.at);
    }
    sites.laravel = super::super::laravel::collect(root, src, &sections);
    sites.php = sections;
    // Cache hits already have qualified declarations.
    let Some(entities) = entities else {
        return sites;
    };
    // The walker emits declarations in lexical order, including members.
    // Qualify before sorting so same-line sections stay apart.
    let mut members = entities.as_mut_slice();
    let mut spaces = Vec::new();
    for (decl, section) in declarations.into_iter().zip(&sites.php[1..]) {
        let span = &section.span;
        let count = members.partition_point(|e| e.source_start_byte < span.end);
        let (here, rest) = members.split_at_mut(count);
        members = rest;
        if section.name.is_empty() {
            // namespace { ... } restores the global scope.
            continue;
        }
        for e in here
            .iter_mut()
            .filter(|e| span.contains(&e.source_start_byte))
        {
            e.name = format!("{}.{}", section.name, e.name);
        }
        let end = span.start + src[span.clone()].trim_ascii_end().len();
        let end_line = line(decl) + src[span.start..end].iter().filter(|&&b| b == b'\n').count();
        spaces.push(entity(decl, section.name.clone(), src, end, end_line));
    }
    entities.extend(spaces);
    sites
}
