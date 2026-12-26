//! Shared C and C++ grammar walk for full snapshots and the raw parser API.
//! Fast C++ files with namespace declarations also need the grammar walk.
use super::*;
mod linkage;
mod mask;
mod order;
use regex::Regex;
use std::sync::LazyLock;

extern "C" {
    fn tree_sitter_c() -> *const c_void;
    pub(super) fn tree_sitter_cpp() -> *const c_void;
    fn ts_node_field_name_for_child(node: Node, index: u32) -> *const c_char;
}

fn text(node: Node, src: &[u8]) -> &str {
    std::str::from_utf8(node.text(src))
        .unwrap_or_default()
        .trim()
}
fn line(node: Node) -> usize {
    unsafe { ts_node_start_point(node).row as usize + 1 }
}
pub(crate) fn classify(file: &mut File) {
    use regex::bytes::Regex;
    static OBJC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?m-u)^\s*(?:@(?:interface|implementation|protocol|class|end)\b|#import\s+[<"])"#,
        )
        .unwrap()
    });
    static CPP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?m-u)^\s*(?:namespace|template\s*<|class\s+\w|struct\s+\w+\s*:|using\s+\w+\s*=|(?:inline\s+)?auto\s+\w+\s*\()|extern "C"|::"#).unwrap()
    });
    if file.language == "C"
        && file
            .path
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("h"))
    {
        if OBJC.is_match(&file.content) {
            file.language = "Objective-C".into();
        } else if CPP.is_match(&file.content) {
            file.language = "C++".into();
        }
    }
}
fn qualify(scope: &str, name: &str) -> String {
    if scope.is_empty() || name.is_empty() {
        name.into()
    } else {
        format!("{scope}.{name}")
    }
}
// A recovered name can come from a type tag, macro argument or other token
// outside the declarator chain. Match Go's declaratorBindingNode here, which
// only records a line for an actual binding, even when extraction recovered
// the symbol via a more permissive fallback.
fn binding_line(mut n: Node, short: &str, src: &[u8]) -> Option<usize> {
    for _ in 0..LIMIT {
        match n.ty() {
            b"identifier"
            | b"field_identifier"
            | b"type_identifier"
            | b"property_identifier"
            | b"simple_identifier"
            | b"operator_name"
            | b"operator_cast" => {
                return (text(n, src) == short).then(|| line(n));
            }
            b"destructor_name" => {
                let name: String = text(n, src).split_whitespace().collect();
                return (name.strip_prefix('~').unwrap_or(&name)
                    == short.strip_prefix('~').unwrap_or(short))
                .then(|| line(n));
            }
            _ => {}
        }
        n = n
            .field(b"name")
            .or_else(|| n.field(b"declarator"))
            .or_else(|| {
                n.children()
                    .into_iter()
                    .find(|c| c.ty().ends_with(b"declarator"))
            })?;
    }
    None
}

fn entity(node: Node, src: &[u8], kind: &str, name: String, decls: &[Node]) -> Entity {
    let block = text(node, src);
    let short = name_line_short_name(&name);
    let name_line = if decls.is_empty() {
        declaration_name_line(node, &name, src)
    } else if short.is_empty() {
        0
    } else {
        decls
            .iter()
            .find_map(|&d| binding_line(d, short, src))
            .unwrap_or(0)
    };
    let mut e = Entity {
        kind: kind.into(),
        name,
        signature: node.signature(src),
        start_line: line(node),
        end_line: unsafe { ts_node_end_point(node).row as usize + 1 },
        source_start_byte: node.start(),
        source_end_byte: node.end(),
        name_line,
        body_hash: hash(&normalize(block)),
        ..Default::default()
    };
    e.fingerprint = fingerprint(&e, block);
    e
}
pub(super) fn declarators(n: Node) -> Vec<Node> {
    n.all_children()
        .into_iter()
        .enumerate()
        .filter_map(|(i, c)| unsafe {
            let f = ts_node_field_name_for_child(n, i as u32);
            (!f.is_null() && CStr::from_ptr(f).to_bytes() == b"declarator").then_some(c)
        })
        .collect()
}
fn canonical_operator(name: &str) -> String {
    static COMMENTS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/|//[^\n]*").unwrap());
    let name = normalize(&COMMENTS.replace_all(name, " "));
    let bytes = name.as_bytes();
    let word = |c: u8| c == b'_' || c.is_ascii_alphanumeric();
    name.char_indices()
        .filter_map(|(i, c)| {
            (c != ' '
                || (i > 0 && word(bytes[i - 1]) && bytes.get(i + 1).is_some_and(|&b| word(b))))
            .then_some(c)
        })
        .collect()
}

// The operator's own parameter list follows any parameters inside its target.
fn conversion(n: Node, src: &[u8]) -> String {
    let mut stack = n.children();
    let mut last = None;
    while let Some(c) = stack.pop() {
        if c.ty() == b"parameter_list" {
            last = Some(last.unwrap_or(0).max(c.start()));
        } else {
            stack.extend(c.children());
        }
    }
    canonical_operator(&String::from_utf8_lossy(
        &src[n.start()..last.unwrap_or(n.end())],
    ))
}

// Walk the declarator chain toward the identifier. The innermost binding
// distinguishes (*callback)(int), a data member, from (*make())(int), a method.
fn binding(mut n: Node, src: &[u8], definition: bool) -> Option<(String, bool)> {
    let root = n;
    let mut callable = false;
    for _ in 0..LIMIT {
        match n.ty() {
            b"operator_cast" => return Some((conversion(n, src), true)),
            b"operator_name" => return Some((canonical_operator(text(n, src)), true)),
            b"qualified_identifier" | b"template_function" | b"destructor_name" if definition => {
                n = n.field(b"name").or_else(|| n.children().last().copied())?;
                continue;
            }
            b"qualified_identifier"
            | b"destructor_name"
            | b"identifier"
            | b"type_identifier"
            | b"field_identifier" => {
                let name = text(n, src);
                return Some((
                    if !definition && name.starts_with("operator") {
                        canonical_operator(name)
                    } else {
                        name.into()
                    },
                    callable,
                ));
            }
            b"function_declarator" => callable = true,
            b"pointer_declarator" | b"reference_declarator" | b"array_declarator" => {
                callable = false
            }
            _ => {}
        }
        let next = n.field(b"declarator").or_else(|| {
            n.children().into_iter().find(|c| {
                c.ty().ends_with(b"declarator")
                    // In C++ an initialized parenthesized field is parsed as
                    // a definition with an unlabeled field_identifier.
                    || n.ty() == b"parenthesized_declarator" && c.ty() == b"field_identifier"
                    || !definition
                        && (c.ty().ends_with(b"identifier") || c.ty() == b"operator_name")
            })
        });
        if let Some(node) = next {
            // A function-pointer field must have a parenthesized inner
            // declarator. Error recovery can also nest array declarators
            // inside functions, where the identifiers are not member names.
            if !definition && n.ty() == b"function_declarator" && node.ty() == b"array_declarator" {
                return None;
            }
            n = node;
        } else if definition {
            // Unlabelled C declarators fall back to a pre-order identifier
            // search, which includes names recovered inside ERROR nodes.
            let mut queue = vec![(root, 0)];
            while let Some((node, depth)) = queue.pop() {
                if depth >= LIMIT {
                    continue;
                }
                if node.ty() == b"identifier" {
                    return Some((text(node, src).into(), callable));
                }
                queue.extend(node.children().into_iter().rev().map(|c| (c, depth + 1)));
            }
            return None;
        } else {
            return None;
        }
    }
    None
}

fn members(
    n: Node,
    scope: &str,
    template: Option<Node>,
    src: &[u8],
    cpp: bool,
    entities: &mut Vec<Entity>,
) -> Vec<String> {
    let mut fields = Vec::new();
    let mut anonymous = None;
    let decls = declarators(n);
    let span = template.unwrap_or(n);
    for &decl in &decls {
        if decl.ty() == b"ERROR" {
            continue;
        }
        let Some((name, method)) = binding(decl, src, false) else {
            continue;
        };
        if name.is_empty() && decl.ty() != b"field_identifier" {
            continue;
        }
        if method {
            if !cpp {
                continue;
            }
            let mut e = entity(
                span,
                src,
                "method",
                qualify(scope, &name),
                if template.is_some() { &[] } else { &decls },
            );
            if decls.len() > 1 {
                // Keep the declaration's shared return type in the signature,
                // but index parameters and calls at this declarator only.
                e.source_start_byte = decl.start();
                e.source_end_byte = decl.end();
                let prefix = &src[span.start()..decls[0].start()];
                e.signature = normalize(&format!(
                    "{}{}",
                    String::from_utf8_lossy(prefix),
                    text(decl, src)
                ));
            }
            e.cpp = Some(Box::new(CppMetadata {
                owners: linkage::owners(n, scope, src),
                ..Default::default()
            }));
            e.bodyless = true;
            let mut method = decl;
            while method.ty() != b"function_declarator" {
                let Some(next) = method.field(b"declarator") else {
                    break;
                };
                method = next;
            }
            e.signature_types = signature_types(method, src);
            if let (Some(types), Some(ret)) = (&mut e.signature_types, n.field(b"type")) {
                types.1 = text(ret, src).into();
            }
            e.parameter_names = parameter_names(method, src);
            e.body_hash = hash(&normalize(&e.signature));
            e.fingerprint = e.body_hash.clone();
            entities.push(e);
        } else if n.ty() == b"field_declaration" {
            let mut e = entity(n, src, "field", qualify(scope, &name), &decls);
            // The provider finds bitfield width by name. Repeated anonymous
            // padding fields therefore share the first width in a declaration.
            let decl = if name.is_empty() {
                *anonymous.get_or_insert(decl)
            } else {
                decl
            };
            let mut spelling = text(decl, src).to_string();
            if let Some(width) = n
                .children()
                .into_iter()
                // An anonymous bitfield has a zero-width field_identifier.
                // Its start and end coincide, so skip the declarator itself.
                .find(|c| c.id != decl.id && c.start() >= decl.end() && c.ty() != b"comment")
                .filter(|c| c.ty() == b"bitfield_clause")
            {
                spelling.push(' ');
                spelling.push_str(text(width, src));
            }
            let ty = String::from_utf8_lossy(n.field_type(src));
            e.signature = if ty.is_empty() {
                spelling.clone()
            } else {
                format!("{spelling} {ty}")
            };
            e.body_hash = hash(format!("{ty} {}", spelling.replacen(&name, "", 1)).trim());
            e.fingerprint = hash(&normalize(&e.signature));
            fields.push(e.name.clone());
            entities.push(e);
        }
    }
    fields
}

// The binding walk gives us the canonical leaf (including operator names).
// Follow only the declarator's scope and name fields to qualify it, so
// identifiers in template arguments and parameter lists cannot become owners.
fn namespaced_definition(mut n: Node, src: &[u8], scope: &str, leaf: &str) -> Option<String> {
    let mut owner = scope.to_owned();
    for _ in 0..LIMIT {
        match n.ty() {
            b"qualified_identifier" => {
                if let Some(mut part) = n.field(b"scope") {
                    if part.ty() == b"template_type" {
                        part = part.field(b"name")?;
                    }
                    owner = qualify(&owner, &namespaces::path(part, src)?);
                } else if n.all_children().first().is_some_and(|t| t.ty() == b"::") {
                    owner.clear();
                } else {
                    return None;
                }
                n = n.field(b"name")?;
            }
            b"destructor_name" => return Some(qualify(&owner, &format!("~{leaf}"))),
            b"identifier" | b"field_identifier" | b"template_function" | b"operator_name"
            | b"operator_cast" => return Some(qualify(&owner, leaf)),
            _ => n = n.field(b"declarator")?,
        }
    }
    None
}

fn walk(root: Node, src: &[u8], cpp: bool, namespaced: bool, out: &mut Vec<Entity>) -> bool {
    let mut exceeded = false;
    let mut stack = vec![(
        root,
        0,
        std::rc::Rc::<str>::from(""),
        std::rc::Rc::<str>::from(""),
        false,
        None,
        false,
        false,
    )];
    while let Some((n, depth, mut scope, mut namespace, member, template, mut local, in_c)) =
        stack.pop()
    {
        if depth >= LIMIT {
            exceeded = true;
            continue;
        }
        let children = n.children();
        let in_c = linkage::c_scope(n, src, in_c);
        let first = out.len();
        match n.ty() {
            b"namespace_definition" if cpp => match namespaces::cpp(n, src, &namespace, out) {
                Ok(Some(name)) => {
                    namespace = name.into();
                    scope = namespace.clone();
                }
                Ok(None) => {}
                Err(()) => {
                    exceeded = true;
                    continue;
                }
            },
            b"alias_declaration" if namespaced && !local => {
                if let Some(name) = n.field(b"name") {
                    out.push(entity(
                        n,
                        src,
                        "type",
                        qualify(&scope, text(name, src)),
                        &[],
                    ));
                }
            }
            b"type_definition" => {
                let declarations = declarators(n);
                let mut aliases = Vec::new();
                for &decl in &declarations {
                    let alias = String::from_utf8_lossy(decl.first_name(src, LIMIT)).into_owned();
                    if !alias.is_empty() && !aliases.contains(&alias) {
                        aliases.push(alias)
                    }
                }
                // Go first uses the trailing typedef name. On a function
                // pointer that pattern does not match; the fallback then
                // descends the entire type_definition in source order.
                static TRAILING: LazyLock<Regex> = LazyLock::new(|| {
                    Regex::new(r"([A-Za-z_][A-Za-z0-9_]*)\s*(?:\[[^\]]*\])?\s*$").unwrap()
                });
                static COMMENTS: LazyLock<Regex> =
                    LazyLock::new(|| Regex::new(r#"(?s)/\*.*?\*/|//[^\n]*"#).unwrap());
                let content = COMMENTS.replace_all(text(n, src), " ");
                let declaration = content.trim().trim_end_matches(';');
                let alias = declaration
                    .strip_prefix("typedef ")
                    .and_then(|_| TRAILING.captures(declaration))
                    .map(|c| c[1].to_owned())
                    .filter(|name| {
                        !matches!(
                            name.as_str(),
                            "alignof"
                                | "catch"
                                | "do"
                                | "for"
                                | "if"
                                | "return"
                                | "sizeof"
                                | "switch"
                                | "typeof"
                                | "while"
                        )
                    })
                    .unwrap_or_else(|| String::from_utf8_lossy(n.name(src, LIMIT)).into_owned());
                if !alias.is_empty() {
                    let owner = if namespaced && member {
                        scope.clone()
                    } else {
                        namespace.clone()
                    };
                    scope = qualify(&owner, &alias).into();
                    out.push(entity(n, src, "type", scope.to_string(), &declarations));
                    if aliases.len() > 1 {
                        for name in aliases {
                            if name != alias {
                                out.push(entity(
                                    n,
                                    src,
                                    "type",
                                    qualify(&owner, &name),
                                    &declarations,
                                ));
                            }
                        }
                    }
                }
            }
            b"class_specifier" | b"struct_specifier" | b"enum_specifier" | b"union_specifier"
                if n.ty() == b"class_specifier" || n.field(b"body").is_some() =>
            {
                if n.field(b"name").is_some() {
                    let kind = match n.ty() {
                        b"class_specifier" => "class",
                        b"struct_specifier" => "struct",
                        b"union_specifier" => "union",
                        _ => "enum",
                    };
                    // Specializations carry a template_type rather than a
                    // bare type_identifier. Go's nodeName uses its base name.
                    let name = String::from_utf8_lossy(n.name(src, LIMIT));
                    scope = if !namespace.is_empty() && member {
                        qualify(&scope, &name).into()
                    } else {
                        qualify(&namespace, &name).into()
                    };
                    let mut ty = entity(n, src, kind, scope.to_string(), &[]);
                    if cpp {
                        // A forward declaration names the same class. Prefer
                        // its definition when both are in the inventory.
                        ty.bodyless = !namespace.is_empty() && n.field(b"body").is_none();
                        // Existing namespace-free nested classes retain their
                        // short IDs. Keep their lexical path for qualified
                        // uses, as well as the elidable inline segments.
                        let owners = linkage::owners(n, &scope, src);
                        if owners.iter().any(|path| {
                            path.contains('\0') || namespace.is_empty() && path.contains("::")
                        }) {
                            ty.cpp = Some(Box::new(CppMetadata {
                                owners,
                                ..Default::default()
                            }));
                        }
                    }
                    out.push(ty);
                }
            }
            b"declaration" | b"field_declaration"
                if (member || n.ty() == b"field_declaration") && !scope.is_empty() =>
            {
                let fields = members(n, &scope, template, src, cpp && member, out);
                if !fields.is_empty() {
                    if let Some(ty) = n.field(b"type") {
                        if let Some(body) = ty.field(b"body") {
                            if ty.field(b"name").is_some() {
                                stack.push((
                                    ty,
                                    depth + 1,
                                    scope,
                                    namespace,
                                    true,
                                    None,
                                    local,
                                    in_c,
                                ));
                            } else {
                                for field in fields {
                                    stack.push((
                                        body,
                                        depth + 1,
                                        field.into(),
                                        namespace.clone(),
                                        false,
                                        None,
                                        local,
                                        in_c,
                                    ));
                                }
                            }
                        }
                    }
                    continue;
                }
            }
            b"function_definition" => {
                let decl = n.field(b"declarator");
                if let Some((name, callable)) = decl
                    .and_then(|d| binding(d, src, true))
                    .filter(|(name, _)| !name.is_empty())
                    .or_else(|| {
                        // A macro used in the place of a declarator can be
                        // parsed as the type plus a missing identifier.
                        let name = n.name(src, LIMIT);
                        (!name.is_empty())
                            .then(|| (String::from_utf8_lossy(name).into_owned(), true))
                    })
                {
                    let data =
                        !callable && children.iter().any(|c| c.ty() == b"pure_virtual_clause");
                    let kind = if data {
                        "field"
                    } else if scope == namespace {
                        "function"
                    } else {
                        "method"
                    };
                    // Keep the established short ID in files without a
                    // namespace. Inside one, an out-of-line definition
                    // includes the class path written in the declarator.
                    let qualified = if namespace.is_empty() {
                        qualify(&scope, &name)
                    } else {
                        decl.and_then(|d| namespaced_definition(d, src, &scope, &name))
                            .unwrap_or_else(|| qualify(&scope, &name))
                    };
                    let mut e = entity(n, src, kind, qualified, decl.as_slice());
                    if data {
                        e.fingerprint = hash(&normalize(&e.signature));
                    } else {
                        e.signature_types = signature_types(n, src);
                        e.parameter_names = parameter_names(n, src);
                        e.local = local;
                        local = true;
                    }
                    if cpp {
                        if let Some(qualified) = linkage::definition(n, src) {
                            e.cpp = Some(Box::new(CppMetadata {
                                definition_name: qualified,
                                ..Default::default()
                            }));
                        }
                    }
                    out.push(e);
                }
            }
            _ => {}
        }
        if cpp && template.is_some() {
            for e in &mut out[first..] {
                if !e.bodyless {
                    wrapper::extend(e, n, src);
                }
            }
        }
        if in_c {
            for e in &mut out[first..] {
                if !e.bodyless {
                    e.cpp.get_or_insert_with(Default::default).c_linkage = true;
                }
            }
        }
        let template = (n.ty() == b"template_declaration").then_some(n);
        let member = n.ty() == b"field_declaration_list"
            || member && (template.is_some() || namespaced && n.ty() == b"field_declaration");
        for c in children.into_iter().rev() {
            stack.push((
                c,
                depth + 1,
                scope.clone(),
                namespace.clone(),
                member,
                template,
                local,
                in_c,
            ));
        }
    }
    exceeded
}

fn supplement(src: &[u8], cpp: bool, out: &mut Vec<Entity>) {
    static USING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^\s*(?:template\s*<[^>\n]+>\s*)?using\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*([^;]+);",
        )
        .unwrap()
    });
    static DEFINE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?-u)^\s*#\s*define\s+([A-Za-z_]\w*)").unwrap());
    let mut seen = std::collections::HashSet::new();
    if cpp {
        for e in out.iter().filter(|e| e.kind == "type") {
            seen.insert(("type", e.name.clone()));
        }
    }
    let mut depth = 0usize;
    for (i, s) in String::from_utf8_lossy(src).lines().enumerate() {
        let line = s.trim();
        for (kind, pat) in [("macro", &*DEFINE), ("type", &*USING)] {
            if kind == "type" && (!cpp || depth > 1) {
                continue;
            }
            let Some(cap) = pat.captures(line) else {
                continue;
            };
            let name = &cap[1];
            if !seen.insert((kind, name.to_owned())) {
                continue;
            }
            let mut e = Entity {
                kind: kind.into(),
                name: name.into(),
                signature: line.into(),
                start_line: i + 1,
                end_line: i + 1,
                body_hash: hash(&normalize(line)),
                ..Default::default()
            };
            e.fingerprint = fingerprint(&e, line);
            out.push(e);
        }
        if cpp && !line.starts_with('#') {
            depth = (depth + line.matches('{').count()).saturating_sub(line.matches('}').count());
        }
    }
}

// The grammar inserts a missing identifier for C padding and a missing
// semicolon for standalone C++ macro invocations. Only accept those exact
// leaves. A malformed width, argument list or unrelated error still fails.
fn only_implicit_tokens(root: Node, src: &[u8], cpp: bool) -> bool {
    let mut stack = vec![(root, 0)];
    while let Some((node, depth)) = stack.pop() {
        if depth >= LIMIT || node.ty() == b"ERROR" || unsafe { ts_node_is_missing(node) } {
            return false;
        }
        let children = node.all_children();
        let mut errors = children
            .iter()
            .enumerate()
            .filter(|(_, c)| c.has_error())
            .peekable();
        if errors.peek().is_none() {
            return false;
        }
        for (i, &child) in errors {
            if !unsafe { ts_node_is_missing(child) } {
                stack.push((child, depth + 1));
                continue;
            }
            if !cpp
                && node.ty() == b"field_declaration"
                && child.ty() == b"field_identifier"
                && children[i + 1..]
                    .iter()
                    .find(|c| c.ty() != b"comment")
                    .is_some_and(|c| c.ty() == b"bitfield_clause" && !c.has_error())
            {
                continue;
            }
            if cpp && depth == 1 && node.ty() == b"expression_statement" && child.ty() == b";" {
                if let Some(id) = children
                    .iter()
                    .find(|c| c.ty() == b"call_expression")
                    .and_then(|c| c.field(b"function"))
                {
                    let name = id.text(src);
                    if id.ty() == b"identifier"
                        && name.iter().any(u8::is_ascii_uppercase)
                        && name
                            .iter()
                            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
                    {
                        continue;
                    }
                }
            }
            return false;
        }
    }
    true
}

// The C++ source as the parser sees it, with offsets preserved.
pub(super) fn masked(src: &[u8]) -> Vec<u8> {
    mask::mask(src, true)
}

pub(crate) fn declarations(file: &mut File, full: bool) -> Parsed {
    if full {
        classify(file);
    }
    if file.language == "C"
        && file
            .path
            .rsplit_once('.')
            .is_some_and(|(_, e)| e.eq_ignore_ascii_case("h"))
    {
        if let Some(parsed) = namespaced(file) {
            if parsed.namespace_sites.as_ref().is_some_and(|s| s.named) {
                file.language = "C++".into();
            }
            return parsed;
        }
    }
    if full {
        parse(file)
    } else {
        fast(file)
    }
}

fn namespaced(file: &File) -> Option<Parsed> {
    // The line scanner has no lexical owner or column. Only switch to
    // grammar records for an actual namespace, never a comment or string.
    if !file.content.windows(9).any(|b| b == b"namespace") {
        return None;
    }
    let parsed = parse_dialect(file, true);
    (parsed.namespace_sites.as_ref().is_some_and(|s| s.named)
        || parsed.failures.iter().any(|f| f.code == "E_PARSE_TIMEOUT"))
    .then_some(parsed)
}

pub(crate) fn fast(file: &File) -> Parsed {
    if file.language == "C++" {
        if let Some(parsed) = namespaced(file) {
            return parsed;
        }
    }
    Parsed {
        entities: crate::c::extract(&file.content),
        ..Default::default()
    }
}

pub(crate) fn parse(file: &File) -> Parsed {
    parse_dialect(file, file.language == "C++")
}

fn parse_dialect(file: &File, cpp: bool) -> Parsed {
    let path = &file.path;
    let src = &file.content;
    if file.language == "Objective-C" {
        return super::parse(path, &file.language, src);
    }
    let grammar = unsafe {
        if cpp {
            tree_sitter_cpp()
        } else {
            tree_sitter_c()
        }
    };
    let mut parser = Parser::new(grammar);
    let mut parsed = Parsed::default();
    let masked = mask::mask(src, cpp);
    let Some(tree) = parser.parse(&masked) else {
        parsed.failures.push(diagnostic(
            path,
            "E_PARSE_TIMEOUT",
            "tree-sitter parse exceeded 5s".into(),
        ));
        return parsed;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    if !cpp {
        parsed.call_exclusions = call_sites::Exclusions::Native(call_sites::c_exclusions(root));
        if file.cached {
            return parsed;
        }
    }
    if cpp {
        parsed.namespace_sites = Some(Box::new(namespaces::cpp_sites(root, src)));
    }
    let namespaced = parsed.namespace_sites.as_ref().is_some_and(|s| s.named);
    let exceeded = walk(root, src, cpp, namespaced, &mut parsed.entities);
    // For files with namespaces the grammar supplies aliases in their
    // actual scope. The flat supplement is still used for legacy files.
    supplement(src, cpp && !namespaced, &mut parsed.entities);
    if namespaced {
        // Reopened namespaces can share a line and a name. Their declarations
        // have to follow the block that contains their byte range.
        parsed
            .entities
            .sort_by_key(|e| (e.relation_start(), e.source_start_byte));
    } else {
        order::sort(&mut parsed.entities);
    }
    if root.has_error() && !only_implicit_tokens(root, src, cpp) {
        let mut detail = syntax_errors(root, src, 0);
        if exceeded {
            detail.push_str(&format!("; AST nesting also exceeded the {LIMIT}-level walk limit, so declarations nested deeper than that were not extracted"));
        }
        parsed
            .failures
            .push(diagnostic(path, "E_PARSE_ERROR", detail));
    } else if exceeded {
        parsed.failures.push(diagnostic(path,"E_PARSE_DEPTH_EXCEEDED",format!("AST nesting exceeded the {LIMIT}-level walk limit; declarations nested deeper than that were not extracted")));
    }
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(language: &str, content: &str) -> Parsed {
        parse(&File {
            language: language.into(),
            content: content.as_bytes().to_vec(),
            ..Default::default()
        })
    }

    #[test]
    fn initialized_parenthesized_members_do_not_become_methods() {
        let parsed = raw(
            "C++",
            "class Config { int (parens_) = 0; virtual int *method() = 0; };",
        );
        assert!(parsed
            .entities
            .iter()
            .any(|e| e.name == "Config.parens_" && e.kind == "field"));
        assert!(parsed
            .entities
            .iter()
            .any(|e| e.name == "Config.method" && e.kind == "method"));
    }

    #[test]
    fn deeply_nested_function_declarators_are_bounded() {
        let depth = LIMIT as usize + 100;
        let body = format!(
            "int {}f{}(void) {{ return 1; }}",
            "(".repeat(depth),
            ")".repeat(depth)
        );
        let parsed = raw("C", &body);
        assert_eq!(parsed.failures[0].code, "E_PARSE_DEPTH_EXCEEDED");
        assert!(parsed.entities.is_empty());
        assert_eq!(
            raw("C", "int (((f)))(void) {return 1;}").entities[0].name,
            "f"
        );
    }

    #[test]
    fn preprocessor_and_recovery_follow_c_declarator_boundaries() {
        let p = raw(
            "C",
            "#define Moiré 5\nenum CAT2(NAME_LOWER, _requests) { };\n",
        );
        assert!(p
            .entities
            .iter()
            .any(|e| e.name == "Moir" && e.kind == "macro"));
        assert!(p
            .entities
            .iter()
            .any(|e| e.name == "NAME_LOWER" && e.kind == "function"));
        let src = b"  call(x,\n     ARG(struct header,\n         y));\n";
        assert_eq!(mask::mask(src, false), src);
    }
    #[test]
    fn anonymous_bitfields_reuse_the_first_width() {
        let p = raw("C", "struct Flags { unsigned flag:1, :6, next:1, :2; };");
        let blank: Vec<_> = p
            .entities
            .iter()
            .filter(|e| e.kind == "field" && e.name.is_empty())
            .map(|e| e.signature.as_str())
            .collect();
        assert_eq!(blank, [" :6 unsigned", " :6 unsigned"]);
        assert!(p
            .entities
            .iter()
            .filter(|e| e.name.is_empty())
            .all(|e| e.name_line == 0));
    }

    #[test]
    fn name_lines_follow_declarator_bindings_only() {
        use super::super::tests::lookup;
        // A tab after typedef makes the Go extractor recover the tag name.
        // It names the struct but does not bind the typedef.
        let src = "typedef\tstruct Tag { int n; } Alias;\ntypedef int\n *\n First,\n Last;\nint (((f)))(void) {return 1;}";
        for language in ["C", "C++"] {
            let p = raw(language, src);
            assert_eq!(lookup(&p, "type", "Tag").name_line, 0);
            assert_eq!(lookup(&p, "struct", "Tag").name_line, 1);
            assert_eq!(lookup(&p, "type", "First").name_line, 4);
            assert_eq!(lookup(&p, "type", "Last").name_line, 5);
            assert_eq!(lookup(&p, "function", "f").name_line, 0);
        }
    }
    #[test]
    fn cpp_method_declarators_preserve_the_operator_token_line() {
        let parsed = raw("C++", "class C {\n bool\n operator ==(const C& c) { return true; }\n int (*callback)(int);\n void Start(), Stop();\n};");
        assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
        let named = |name| parsed.entities.iter().find(|e| e.name == name).unwrap();
        assert_eq!(named("C.operator ==").kind, "method");
        assert_eq!(named("C.operator ==").name_line, 3);
        assert_eq!(named("C.callback").kind, "field");
        assert_eq!(named("C.Stop").signature, "void Stop()");
        assert!(named("C.Start").bodyless);
    }

    #[test]
    fn cpp_typedef_of_a_function_like_macro_parses_like_c() {
        // tree-sitter's own array.h: the C grammar accepts the macro in type
        // position, the C++ grammar needs its argument list masked.
        let src = "#ifdef __cplusplus\nextern \"C\" {\n#endif\n#define Array(T) struct { T *contents; }\ntypedef Array(void) Array;\nstatic inline void grow(Array *self) {}\n#ifdef __cplusplus\n}\n#endif\n";
        let names = |p: &Parsed| -> Vec<(String, String)> {
            p.entities
                .iter()
                .map(|e| (e.kind.clone(), e.name.clone()))
                .collect()
        };
        let c = raw("C", src);
        let cpp = raw("C++", src);
        assert!(c.failures.is_empty(), "{:?}", c.failures);
        assert!(cpp.failures.is_empty(), "{:?}", cpp.failures);
        assert_eq!(names(&cpp), names(&c));
        assert!(names(&cpp).contains(&("function".into(), "grow".into())));
        // A typedef that is a real declarator, and a genuine syntax error
        // beside the macro typedef, keep their meaning.
        assert!(raw("C++", "typedef int (fn_t)(void);\n")
            .failures
            .is_empty());
        // Type operators are not macros: their arguments stay.
        let decltype = raw("C++", "typedef decltype(nullptr) nullptr_t;\n");
        assert!(decltype.failures.is_empty(), "{:?}", decltype.failures);
        let src = b"typedef decltype(nullptr) nullptr_t;\ntypedef __typeof__(x) T;\n";
        assert_eq!(mask::mask(src, true), src);
        let broken = raw("C++", "typedef Array(void) Array;\nint f( {\n");
        assert_eq!(broken.failures[0].code, "E_PARSE_ERROR");
    }
}
