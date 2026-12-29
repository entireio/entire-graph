//! Shared C and C++ grammar walk for full snapshots and the raw parser API.
//! C++ headers, named namespaces and nested types also need the grammar walk
//! in shallow profiles.
use super::*;
mod attributes;
mod linkage;
pub(super) mod macros;
mod mask;
pub(crate) mod objcpp;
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
// Apply decisive markers and flag ambiguous headers that might need the
// C++ grammar even in a shallow profile. Only the tree can confirm them.
pub(crate) fn classify(file: &mut File) -> bool {
    use regex::bytes::Regex;
    static OBJC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?m-u)^\s*(?:@(?:interface|implementation|protocol|class|end)\b|#import\b)"#)
            .unwrap()
    });
    static CPP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?m-u)^\s*(?:namespace\b\s*(?:\{|\w+\s*(?:\{|=))|template\s*<|class\s+\w|struct\s+\w+\s*:|using\s+\w+\s*=|(?:inline\s+)?auto\s+\w+\s*\()|::"#).unwrap()
    });
    if file.language != "C" || !c_header(&file.path) {
        return false;
    }
    let src = &file.content;
    let code = crate::c::header_code(src);
    if OBJC.is_match(&code) {
        file.language = "Objective-C".into();
    } else if CPP.is_match(&code) || unguarded_linkage(src, &code) {
        file.language = "C++".into();
    } else {
        // References and templates can occur outside a struct. For methods
        // and access specifiers, look for punctuation inside a possible body.
        if code.contains(&b'&') || code.windows(8).any(|w| w == b"template") {
            return true;
        }
        if code.contains(&b'{')
            && (code.windows(6).any(|w| w == b"struct") || code.windows(5).any(|w| w == b"union"))
        {
            let mut depth = 0usize;
            for byte in code {
                match byte {
                    b'{' => depth += 1,
                    b'}' => depth = depth.saturating_sub(1),
                    b'(' | b':' if depth != 0 => return true,
                    _ => {}
                }
            }
        }
    }
    false
}

// A C grammar can accept a method declaration as a field. Keep the selected
// tree for extraction and distinguish a C timeout from a skipped probe.
fn header_tree(file: &mut File, read: fn(&[u8], bool) -> Option<Tree>) -> Option<Tree> {
    let src = &file.content;
    let c = read(src, false)?;
    let (errors, method) = header_evidence(&c, src, false);
    if errors != 0 || method {
        if let Some(cpp) = read(src, true) {
            let (cpp_errors, evidence) = header_evidence(&cpp, src, true);
            if evidence && cpp_errors <= errors {
                file.language = "C++".into();
                return Some(cpp);
            }
        }
    }
    Some(c)
}

// The string itself is blanked in code. Check its spelling at the same
// byte offset only after a live extern token outside a C interface guard.
fn unguarded_linkage(src: &[u8], code: &[u8]) -> bool {
    if !src.windows(3).any(|w| w == b"\"C\"") {
        return false;
    }
    let mut guards = Vec::new();
    let mut offset = 0;
    for line in code.split_inclusive(|&b| b == b'\n') {
        let mut check_linkage = true;
        if let Some(directive) = line.trim_ascii_start().strip_prefix(b"#") {
            let mut words = directive
                .split(|b| b.is_ascii_whitespace() || matches!(b, b'(' | b')'))
                .filter(|s| !s.is_empty());
            let keyword = words.next();
            // A macro replacement can supply linkage. Other directives
            // (including diagnostics) are not declarations.
            check_linkage = keyword == Some(b"define");
            match keyword {
                Some(b"if" | b"ifdef" | b"ifndef" | b"elif") => {
                    if keyword == Some(b"elif") {
                        guards.pop();
                    }
                    let mut negated = keyword == Some(b"ifndef");
                    let mut guard = None;
                    for word in words {
                        let token = word.strip_prefix(b"!");
                        if token.is_some() {
                            negated = !negated;
                        }
                        match token.unwrap_or(word) {
                            b"__cplusplus" => {
                                guard = Some(!negated);
                                break;
                            }
                            b"" | b"defined" => {}
                            _ => negated = false,
                        }
                    }
                    guards.push(guard);
                }
                Some(b"else") => {
                    if let Some(Some(guard)) = guards.last_mut() {
                        *guard = !*guard;
                    }
                }
                Some(b"endif") => {
                    guards.pop();
                }
                _ => {}
            }
        }
        if check_linkage
            && !guards.contains(&Some(true))
            && line.windows(6).enumerate().any(|(i, word)| {
                word == b"extern"
                    && (i == 0 || !(line[i - 1].is_ascii_alphanumeric() || line[i - 1] == b'_'))
                    && src[offset + i + 6..]
                        .trim_ascii_start()
                        .starts_with(b"\"C\"")
            })
        {
            return true;
        }
        offset += line.len();
    }
    false
}

fn header_evidence(tree: &Tree, src: &[u8], cpp: bool) -> (usize, bool) {
    let mut stack = vec![(unsafe { ts_tree_root_node(tree.0) }, false)];
    let mut errors = 0;
    let mut evidence = false;
    while let Some((node, member)) = stack.pop() {
        let kind = node.ty();
        if kind == b"ERROR" || unsafe { ts_node_is_missing(node) } {
            errors += 1;
        } else if !evidence {
            evidence = match kind {
                // Recovery can turn a C attribute macro after a field into
                // a function declarator. Require the whole field to parse.
                b"field_declaration" if member && !node.has_error() => declarators(node)
                    .into_iter()
                    .any(|d| binding(d, src, false).is_some_and(|(_, callable)| callable)),
                b"function_definition" if member => cpp,
                b"access_specifier"
                | b"reference_declarator"
                | b"abstract_reference_declarator"
                | b"template_declaration" => cpp,
                _ => false,
            };
        }
        stack.extend(
            node.all_children()
                .into_iter()
                .map(|child| (child, kind == b"field_declaration_list")),
        );
    }
    (errors, evidence)
}

// A `.h` file, which the extension alone cannot assign to one C-family language.
fn c_header(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("h"))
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
pub(super) fn binding(mut n: Node, src: &[u8], definition: bool) -> Option<(String, bool)> {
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
    qualified: bool,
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
                owners: linkage::owners(n, scope, src, qualified),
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

// An out-of-line definition can precede an include. Make the header's
// declarations visible only from the include's position onwards.
#[derive(Clone, PartialEq, Eq)]
struct TypeOwner {
    at: usize,
    name: std::rc::Rc<str>,
}
type TypeOwners = std::collections::HashMap<std::rc::Rc<str>, TypeOwner>;

// Callers that supply a projected tree use the original, flat declaration
// walk. Only a C++ parse with confirmed namespace sites opts into ownership.
fn walk(root: Node, src: &[u8], cpp: bool, out: &mut Vec<Entity>) -> bool {
    let projected = (!cpp).then(|| attributes::project(root, src)).flatten();
    walk_scoped(
        root,
        projected.as_deref().unwrap_or(src),
        cpp,
        None,
        TypeOwners::new(),
        out,
    )
}

fn walk_scoped(
    root: Node,
    src: &[u8],
    cpp: bool,
    sites: Option<&namespaces::Sites>,
    mut type_owners: TypeOwners,
    out: &mut Vec<Entity>,
) -> bool {
    let namespaced = sites.is_some_and(|s| s.named);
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
            b"namespace_definition" if namespaced => match namespaces::cpp(n, src, &namespace, out)
            {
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
            b"alias_declaration" if !local && (namespaced || sites.is_some() && member) => {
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
                    let owner = if sites.is_some() && member {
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
                if let Some(id) = n.field(b"name") {
                    let kind = match n.ty() {
                        b"class_specifier" => "class",
                        b"struct_specifier" => "struct",
                        b"union_specifier" => "union",
                        _ => "enum",
                    };
                    // An aggregate can be defined outside its namespace.
                    // Keep the written owner for the entire body, including
                    // nested types. A leading :: starts at global scope.
                    let written = if sites.is_some() && id.ty() == b"qualified_identifier" {
                        // A recovered name can still have a usable leaf and
                        // body even when its qualifier is not trustworthy.
                        namespaces::cpp_path(id, src).map(|path| match path.strip_prefix('.') {
                            Some(global) => global.to_owned(),
                            None => qualify(&namespace, &path),
                        })
                    } else {
                        None
                    };
                    // A written qualifier may still be a namespace from a
                    // header. Without local namespaces, require a visible
                    // type before using that qualifier as a member's name.
                    if let Some(name) = written.as_deref().and_then(|name| {
                        if namespaced {
                            return Some(name.to_owned());
                        }
                        let (path, leaf) = name.rsplit_once('.')?;
                        let owner = type_owners.get(path)?;
                        (owner.at <= n.start()).then(|| qualify(&owner.name, leaf))
                    }) {
                        if namespaced {
                            namespace = name.rsplit_once('.').map_or("", |(p, _)| p).into();
                        }
                        scope = name.into();
                    } else {
                        let name = String::from_utf8_lossy(n.name(src, LIMIT));
                        // The native C++ walk has namespace sites even in
                        // files whose enclosing type is at global scope.
                        let owner = if sites.is_some() && member {
                            &scope
                        } else {
                            &namespace
                        };
                        scope = qualify(owner, &name).into();
                    }
                    let mut ty = entity(n, src, kind, scope.to_string(), &[]);
                    if cpp {
                        // A forward declaration names the same class. Prefer
                        // its definition when both are in the inventory.
                        let defined = n.field(b"body").is_some();
                        ty.bodyless =
                            (!namespace.is_empty() || sites.is_some() && member) && !defined;
                        if sites.is_some() && !namespaced && !local && defined && kind != "enum" {
                            let path = written.as_deref().map_or_else(|| scope.clone(), Into::into);
                            type_owners.insert(
                                path,
                                TypeOwner {
                                    at: n.start(),
                                    name: scope.clone(),
                                },
                            );
                        }
                        // Keep the C++ spelling for out-of-line definitions
                        // and for elidable inline namespace segments.
                        let owners = match written {
                            // The namespace may be declared in an included
                            // header. Keep the public ID of this file stable.
                            Some(path) if !namespaced => vec![path.replace('.', "::")],
                            _ => linkage::owners(n, &scope, src, sites.is_some()),
                        };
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
                let fields = members(
                    n,
                    &scope,
                    template,
                    src,
                    cpp && member,
                    sites.is_some(),
                    out,
                );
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
                    // Reject a bogus binding without skipping the child walk.
                    .filter(|(name, _)| cpp || !n.has_error() || !attributes::keyword(name))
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
                        } else if !namespace.is_empty() && kind == "function" {
                            let owners = linkage::owners(n, &e.name, src, true);
                            if owners.iter().any(|owner| owner.contains('\0')) {
                                e.cpp = Some(Box::new(CppMetadata {
                                    owners,
                                    ..Default::default()
                                }));
                            }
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
            || member && (template.is_some() || sites.is_some() && n.ty() == b"field_declaration");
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
            r"^\s*(?:template\s*<[^>\n]+>\s*)?(?P<decl>using)\s+(?P<alias>[A-Za-z_][A-Za-z0-9_]*)\s*=\s*[^;]+;",
        )
        .unwrap()
    });
    static DEFINE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?-u)^\s*#\s*define\s+([A-Za-z_]\w*)").unwrap());
    let mut seen = std::collections::HashSet::new();
    let mut member_aliases = std::collections::HashSet::new();
    if cpp {
        for e in out.iter().filter(|e| e.kind == "type") {
            if e.name.contains('.') {
                member_aliases.insert(e.source_start_byte);
            }
            seen.insert(("type", e.name.clone()));
        }
    }
    let mut depth = 0usize;
    let mut offset = 0;
    for (i, raw) in src.split_inclusive(|&b| b == b'\n').enumerate() {
        let start = offset;
        offset += raw.len();
        let s = String::from_utf8_lossy(raw);
        let line = s.trim();
        for (kind, pat) in [("macro", &*DEFINE), ("type", &*USING)] {
            if kind == "type" && (!cpp || depth > 1) {
                continue;
            }
            let Some(cap) = pat.captures(line) else {
                continue;
            };
            // A global alias can share both a line and a name with a
            // class alias. Skip only the declaration the walker emitted.
            let name = if let Some(decl) = cap.name("decl") {
                let indent = s.len() - s.trim_start().len();
                if member_aliases.contains(&(start + indent + decl.start())) {
                    continue;
                }
                &cap["alias"]
            } else {
                &cap[1]
            };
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
            if !cpp && depth == 0 && attributes::prefix_error(child, children.get(i + 1), src) {
                continue;
            }
            if !cpp
                && depth == 1
                && child.ty() == b"ERROR"
                && attributes::annotation(node, src)
                    .is_some_and(|attr| attr.start() == child.start())
            {
                continue;
            }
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
    declarations_with(file, full, parse_dialect, dialect_tree)
}

fn declarations_with(
    file: &mut File,
    full: bool,
    probe: fn(&File, bool) -> Parsed,
    read: fn(&[u8], bool) -> Option<Tree>,
) -> Parsed {
    let header = c_header(&file.path);
    let candidate = classify(file);
    let tree = if header && file.language == "C" && (full || candidate) {
        let Some(tree) = header_tree(file, read) else {
            return if full {
                parse_timeout(&file.path)
            } else {
                scan(file)
            };
        };
        Some(tree)
    } else {
        None
    };
    if file.language == "C" && header || !full && !header && file.language == "C++" {
        if let Some(parsed) = namespaced(file, probe) {
            file.language = "C++".into();
            return parsed;
        }
    }
    if !full && (!header || file.language == "C") {
        return scan(file);
    }
    let parsed = match tree {
        Some(tree) => parse_tree(file, file.language == "C++", tree, TypeOwners::new()),
        None => parse(file),
    };
    if header
        && file.language == "C"
        && parsed.failures.iter().any(|f| f.code == "E_PARSE_ERROR")
        && objective_c_expressions(&file.content)
    {
        file.language = "Objective-C".into();
        return parse(file);
    }
    parsed
}

fn namespaced(file: &File, probe: fn(&File, bool) -> Parsed) -> Option<Parsed> {
    // CUDA launch bounds also need the C++ grammar in shallow profiles.
    // The line scanner takes the first parenthesized name as the function.
    if dialect::kernels::has_launch_bounds(&file.path, &file.content) {
        let parsed = probe(file, true);
        // Without a tree, keep the declarations available from the scanner.
        return parsed.namespace_sites.is_some().then_some(parsed);
    }
    // Avoid the speculative grammar walk for comments, literals, identifier
    // fragments and using directives. Only the grammar can establish an owner.
    fn words(src: &[u8]) -> impl Iterator<Item = &[u8]> {
        src.split(|b| !b.is_ascii_alphanumeric() && *b != b'_')
            .filter(|s| !s.is_empty())
    }
    if !words(&file.content).any(|word| {
        matches!(
            word,
            b"namespace" | b"class" | b"struct" | b"union" | b"enum"
        )
    }) {
        return None;
    }
    let stripped = if c_header(&file.path) {
        crate::c::header_code(&file.content)
    } else {
        crate::c::strip(&file.content)
    };
    let mut using = false;
    let namespace = words(&stripped).any(|word| {
        let declaration = word == b"namespace" && !using;
        using = word == b"using";
        declaration
    });
    // A header with nested structs alone may be ordinary C.
    let cpp = file.language == "C++"
        || c_header(&file.path) && words(&stripped).any(|word| word == b"class");
    if !(namespace || cpp && possible_member_type(&stripped)) {
        return None;
    }
    let parsed = probe(file, true);
    // A timeout or an unconfirmed member keeps the original reader.
    (parsed.namespace_sites.as_ref().is_some_and(|s| s.named)
        || cpp
            && parsed.entities.iter().any(|e| {
                matches!(
                    e.kind.as_str(),
                    "class" | "struct" | "union" | "enum" | "type"
                ) && (e.name.contains('.') || e.cpp.as_ref().is_some_and(|c| !c.owners.is_empty()))
            }))
    .then_some(parsed)
}

// Inspect each statement or block header once. A template parameter such
// as <class T> and an elaborated variable type such as struct stat st;
// do not by themselves justify a grammar walk in shallow profiles.
fn possible_member_type(src: &[u8]) -> bool {
    static MEMBER: LazyLock<Option<regex::bytes::Regex>> = LazyLock::new(|| {
        regex::bytes::Regex::new(r"(?-u)\b(?:(?:class|struct|union|enum)\b[^>{};]*(?::[^{};]*)?\{|class\s+\w+\s*;|typedef\b|using\s+\w+\s*=)").ok()
    });
    static QUALIFIED: LazyLock<Option<regex::bytes::Regex>> = LazyLock::new(|| {
        regex::bytes::Regex::new(r"(?-u)\b(?:class|struct|union|enum)\s+\w+\s*::").ok()
    });
    // If either cheap filter is unavailable, let the grammar decide.
    let (Some(member), Some(qualified)) = (&*MEMBER, &*QUALIFIED) else {
        return true;
    };
    let mut depth = 0usize;
    for part in src.split_inclusive(|b| matches!(b, b'{' | b'}' | b';')) {
        if depth > 0 && member.is_match(part) || depth == 0 && qualified.is_match(part) {
            return true;
        }
        match part.last() {
            Some(b'{') => depth += 1,
            Some(b'}') => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

pub(crate) fn fast(file: &File) -> Parsed {
    if file.language == "C++" {
        if let Some(parsed) = namespaced(file, parse_dialect) {
            return parsed;
        }
    }
    scan(file)
}

fn scan(file: &File) -> Parsed {
    let scanner_source = if file.language == "C" {
        attributes::scanner_source(&file.content)
    } else {
        None
    };
    let src = scanner_source.as_deref().unwrap_or(&file.content);
    let mut entities = crate::c::extract(src);
    let mut needs_projection = false;
    if file.language == "C" {
        for e in &entities {
            if e.kind == "function" {
                if attributes::keyword(&e.name) {
                    return parse(file);
                }
                needs_projection |= attributes::candidate(&e.signature, &e.name);
            }
        }
    }
    if needs_projection {
        if let Some(tree) = dialect_tree(&file.content, false) {
            let root = unsafe { ts_tree_root_node(tree.0) };
            if let Some(src) = attributes::project(root, src) {
                entities = crate::c::extract(&src);
            }
            // A damaged declarator can absorb the prefix into the same
            // error. Never trust a remaining untyped, unfinished call as
            // the function name. Let the grammar report the invalid binding.
            if entities.iter().any(|e| {
                e.kind == "function"
                    && (attributes::keyword(&e.name)
                        || e.signature.split_once('(').is_some_and(|(head, tail)| {
                            head.trim() == e.name && !tail.contains(')')
                        }))
            }) {
                return parse(file);
            }
        }
    }
    Parsed {
        entities,
        ..Default::default()
    }
}

// A preprocessor condition that is a plain decimal literal, inside any depth
// of parentheses, has a fixed value: zero is false, any other number true.
// Anything else, a suffix or another base included, is not decided here.
fn literal_condition(condition: Node, src: &[u8]) -> Option<bool> {
    let mut n = condition;
    for _ in 0..LIMIT {
        match n.ty() {
            b"parenthesized_expression" | b"preproc_parenthesized_expression" => {
                let [inner] = n.children()[..] else {
                    return None;
                };
                n = inner;
            }
            b"number_literal" => {
                let digits = n.text(src);
                return digits
                    .iter()
                    .all(u8::is_ascii_digit)
                    .then(|| digits.iter().any(|&d| d != b'0'));
            }
            _ => return None,
        }
    }
    None
}

/// Whether `child` of `parent` is code the preprocessor removes: the body of
/// an `#if` or `#elif` whose condition is a literal zero, or the `#else` or
/// `#elif` branch of one whose condition is a literal non-zero number. A walk
/// that skips these children never enters dead code at any depth.
pub(super) fn disabled(parent: Node, child: Node, src: &[u8]) -> bool {
    if !matches!(parent.ty(), b"preproc_if" | b"preproc_elif") {
        return false;
    }
    let Some(condition) = parent.field(b"condition") else {
        return false;
    };
    let Some(taken) = literal_condition(condition, src) else {
        return false;
    };
    let alternative = parent
        .field(b"alternative")
        .is_some_and(|a| a.start() == child.start());
    if taken {
        alternative
    } else {
        !alternative && child.start() >= condition.end()
    }
}

// A header the C grammar rejects is Objective-C when the Objective-C grammar
// reads Objective-C in it without error: a message, a block, a block pointer
// or an @ literal. Comments and strings are leaves of that tree, so lookalikes
// inside them do not count, nor does code the preprocessor removes, and a
// header C accepts is never reparsed.
fn objective_c_expressions(src: &[u8]) -> bool {
    let mut parser = Parser::new(unsafe { tree_sitter_objc() });
    let masked = super::mask::objc(src);
    let Some(tree) = parser.parse(&masked) else {
        return false;
    };
    let mut stack = vec![unsafe { ts_tree_root_node(tree.0) }];
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"ERROR" => {}
            b"message_expression"
            | b"block_literal"
            | b"at_expression"
            | b"array_literal"
            | b"dictionary_literal"
            | b"selector_expression"
            | b"encode_expression"
            | b"available_expression"
            | b"block_pointer_declarator"
            | b"abstract_block_pointer_declarator"
                if !n.has_error() =>
            {
                return true
            }
            // @"text", @42 and @YES are literals with an @ token.
            b"string_literal" | b"number_literal" | b"true" | b"false"
                if !n.has_error() && n.text(&masked).starts_with(b"@") =>
            {
                return true
            }
            _ => stack.extend(
                n.children()
                    .into_iter()
                    .filter(|c| !disabled(n, *c, &masked)),
            ),
        }
    }
    false
}

/// The raw change parser uses the same header decision as a full snapshot.
pub(crate) fn parse_refined(file: &mut File) -> Parsed {
    declarations(file, true)
}

pub(crate) fn parse(file: &File) -> Parsed {
    parse_dialect(file, file.language == "C++")
}

// The cache omits transient sites. Rebuild them from the very same tree
// selection as declaration extraction, including declaration-macro recovery.
pub(super) fn dialect_tree(src: &[u8], cpp: bool) -> Option<Tree> {
    let grammar = unsafe {
        if cpp {
            tree_sitter_cpp()
        } else {
            tree_sitter_c()
        }
    };
    let mut parser = Parser::new(grammar);
    let directives = (!cpp).then(|| attributes::directive_source(src)).flatten();
    let mut masked = mask::mask(directives.as_deref().unwrap_or(src), cpp);
    let mut tree = parser.parse(&masked)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        // Masking blanks preprocessor lines, so read definitions from the
        // source as written. Both keep the same byte offsets.
        let directives = (masked != src)
            .then(|| Parser::new(grammar).parse(src))
            .flatten();
        let directives = directives
            .as_ref()
            .map(|tree| (unsafe { ts_tree_root_node(tree.0) }, src));
        let types = macros::type_arguments(root, &masked, grammar, directives);
        if !types.is_empty() {
            macros::apply(&mut masked, &types);
            // A retry that runs out of time keeps the first tree.
            if let Some(retried) = parser.parse(&masked) {
                tree = retried;
            }
        }
    }
    Some(tree)
}

fn parse_dialect(file: &File, cpp: bool) -> Parsed {
    parse_with_owners(file, cpp, TypeOwners::new())
}

// A written qualifier in an otherwise namespace-free file can refer to a
// namespace or to a class defined in a header. File checkpoints alone cannot
// tell them apart. Recheck those definitions after all files are available,
// including on a cache hit where only the included header has changed.
pub(crate) fn qualify_included_types(inv: &mut Inventory) {
    use std::collections::HashMap;
    // A header may itself define Outer::Inner out of line. Its users
    // need the corrected spelling before resolving Outer::Inner::Detail.
    // Each pass propagates one more level, regardless of file order.
    let mut applied = HashMap::new();
    let sources: Vec<_> = inv
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            !f.skip
                && f.language == "C++"
                && f.symbols.iter().any(|s| written_type_owner(s).is_some())
                && namespaces::sites(f).is_some_and(|s| !s.named && !s.includes.is_empty())
        })
        .map(|(i, _)| i)
        .collect();
    if sources.is_empty() {
        return;
    }
    let mut paths = crate::edges::PathIndex::default();
    for (i, f) in inv.files.iter().enumerate() {
        paths.push_file(&f.path, i);
    }
    // Bound even malformed include cycles by the number of files that
    // can change. Normally only the final translation unit needs a pass.
    for _ in 0..sources.len() {
        let (updates, revisit) = included_type_updates(inv, &paths, &sources, &applied);
        for (index, owners) in updates {
            applied.insert(index, owners.clone());
            // Reuse the ordinary walker and symbol builder for nested members,
            // overload hashes, byte ranges and container links.
            crate::process_guarded(&mut inv.files[index], |file| {
                let parsed = parse_with_owners(file, true, owners);
                if parsed.failures.iter().any(|d| d.code == "E_PARSE_TIMEOUT") {
                    file.failures.extend(parsed.failures);
                    return;
                }
                file.symbols = crate::symbols::records(&inv.key, file, parsed.entities);
            });
        }
        if !revisit {
            break;
        }
    }
}

fn written_type_owner(s: &Symbol) -> Option<&str> {
    if !matches!(s.kind.as_str(), "class" | "struct" | "union" | "enum")
        || s.bodyless
        || !s.container_id.as_str().is_empty()
    {
        return None;
    }
    s.cpp
        .as_ref()?
        .owners
        .first()?
        .rsplit_once("::")
        .map(|(owner, _)| owner)
}

fn header_type_names(file: &File) -> std::collections::HashMap<std::borrow::Cow<'_, str>, &str> {
    use std::borrow::Cow;
    file.symbols
        .iter()
        .filter(|ty| {
            !ty.local && !ty.bodyless && matches!(ty.kind.as_str(), "class" | "struct" | "union")
        })
        .map(|ty| {
            // Outer::Inner can be named Inner when Outer is a namespace.
            // Look up the written path but emit the class's public name.
            let path = ty
                .cpp
                .as_ref()
                .and_then(|m| m.owners.first())
                .filter(|p| p.contains("::") && !p.contains('\0'))
                .map(|p| Cow::Owned(p.replace("::", ".")))
                .unwrap_or_else(|| Cow::Borrowed(ty.qualified_name.as_str()));
            (path, ty.qualified_name.as_str())
        })
        .collect()
}

fn included_type_updates(
    inv: &Inventory,
    paths: &crate::edges::PathIndex,
    sources: &[usize],
    applied: &std::collections::HashMap<usize, TypeOwners>,
) -> (Vec<(usize, TypeOwners)>, bool) {
    use std::collections::{HashMap, HashSet};
    let mut headers = HashMap::new();
    let mut updates = Vec::new();
    for &index in sources {
        let file = &inv.files[index];
        let Some(sites) = namespaces::sites(file) else {
            continue;
        };
        let candidates: Vec<_> = file
            .symbols
            .iter()
            .filter_map(|s| Some((s, written_type_owner(s)?.replace("::", "."))))
            .collect();
        let mut owners = TypeOwners::new();
        // Follow literal includes in source order, entering each file
        // once even with cycles. A transitive declaration becomes visible
        // at the outermost include, in the source file's byte coordinates.
        let mut seen = HashSet::from([index]);
        let mut pending: Vec<_> = sites
            .includes
            .iter()
            .rev()
            .map(|include| (file, include, include.at))
            .collect();
        while let Some((parent, include, at)) = pending.pop() {
            let Some(i) = paths.import(&parent.path, &include.path) else {
                continue;
            };
            let header = &inv.files[i];
            if header.skip || !seen.insert(i) {
                continue;
            }
            // A .h umbrella containing only includes can be classified as C.
            if header.language == "C++" || header.language == "C" && c_header(&header.path) {
                if let Some(nested) = namespaces::sites(header) {
                    pending.extend(
                        nested
                            .includes
                            .iter()
                            .rev()
                            .map(|child| (header, child, at)),
                    );
                }
            }
            if header.language != "C++" {
                continue;
            }
            // Index each included header once, retaining only the owners
            // needed by this translation unit for the subsequent walk.
            let types = headers
                .entry(i)
                .or_insert_with(|| header_type_names(header));
            for (_, owner) in &candidates {
                if let Some(&name) = types.get(owner.as_str()) {
                    owners
                        .entry(owner.as_str().into())
                        .or_insert_with(|| TypeOwner {
                            at,
                            name: name.into(),
                        });
                }
            }
        }
        let needs_update = if let Some(last) = applied.get(&index) {
            last != &owners
        } else {
            candidates.iter().any(|(s, owner)| {
                let included = owners
                    .get(owner.as_str())
                    .filter(|owner| owner.at <= s.source_start_byte);
                match included {
                    Some(owner) => {
                        s.qualified_name.rsplit_once('.').map(|(p, _)| p)
                            != Some(owner.name.as_ref())
                    }
                    None => file.cached && s.qualified_name != s.name,
                }
            })
        };
        if needs_update {
            updates.push((index, owners));
        }
    }
    let revisit = updates.iter().any(|(i, _)| headers.contains_key(i));
    (updates, revisit)
}

fn parse_with_owners(file: &File, cpp: bool, owners: TypeOwners) -> Parsed {
    let path = &file.path;
    let projected = cpp
        .then(|| dialect::kernels::project(path, &file.content))
        .flatten();
    let src = projected.as_deref().unwrap_or(&file.content);
    if file.language == "Objective-C" {
        return super::parse(path, &file.language, src);
    }
    let Some(tree) = dialect_tree(src, cpp) else {
        return parse_timeout(path);
    };
    parse_tree(file, cpp, tree, owners)
}

fn parse_timeout(path: &str) -> Parsed {
    let mut parsed = Parsed::default();
    parsed.failures.push(diagnostic(
        path,
        "E_PARSE_TIMEOUT",
        "tree-sitter parse exceeded 5s".into(),
    ));
    parsed
}

fn parse_tree(file: &File, cpp: bool, tree: Tree, owners: TypeOwners) -> Parsed {
    let path = &file.path;
    let src = &file.content;
    let mut parsed = Parsed::default();
    let root = unsafe { ts_tree_root_node(tree.0) };
    if !cpp {
        let mut exclusions = call_sites::c_exclusions(root);
        exclusions.extend(attributes::prefixes(root, src));
        parsed.call_exclusions = call_sites::Exclusions::Native(exclusions);
        if file.cached {
            return parsed;
        }
    }
    // The projection changes syntax, never the declaration text or offsets.
    let src = &file.content;
    if cpp {
        parsed.namespace_sites = Some(Box::new(namespaces::cpp_sites(root, src)));
    }
    let namespaced = parsed.namespace_sites.as_ref().is_some_and(|s| s.named);
    let exceeded = if cpp {
        walk_scoped(
            root,
            src,
            cpp,
            parsed.namespace_sites.as_deref(),
            owners,
            &mut parsed.entities,
        )
    } else {
        walk(root, src, cpp, &mut parsed.entities)
    };
    // For files with namespaces the grammar supplies aliases in their
    // actual scope. The flat supplement is still used for legacy files.
    let directives = (!cpp).then(|| attributes::directive_source(src)).flatten();
    supplement(
        directives.as_deref().unwrap_or(src),
        cpp && !namespaced,
        &mut parsed.entities,
    );
    if namespaced {
        // Reopened namespaces can share a line and a name. Their declarations
        // have to follow the block that contains their byte range.
        parsed
            .entities
            .sort_by_key(|e| (e.relation_start(), e.source_start_byte));
    } else {
        order::sort(&mut parsed.entities);
    }
    // Parenthesized keywords such as int (void) {} can parse without
    // an ERROR node. They still cannot bind a C function name.
    let mut invalid_name = false;
    if !cpp {
        parsed.entities.retain(|e| {
            let invalid = e.kind == "function" && attributes::keyword(&e.name);
            invalid_name |= invalid;
            !invalid
        });
    }
    if invalid_name {
        parsed.failures.push(diagnostic(
            path,
            "E_PARSE_ERROR",
            "reserved word used as a C function name".into(),
        ));
    } else if root.has_error() && !only_implicit_tokens(root, src, cpp) {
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

    #[test]
    fn namespace_probe_timeout_retains_the_original_reader() {
        fn timeout(file: &File, cpp: bool) -> Parsed {
            assert!(cpp);
            Parsed {
                failures: vec![diagnostic(&file.path, "E_PARSE_TIMEOUT", "probe".into())],
                ..Default::default()
            }
        }
        for (language, path, full) in [
            ("C++", "unit.cpp", false),
            ("C", "unit.h", false),
            ("C", "unit.h", true),
        ] {
            // This replacement list invites a probe without classifying the
            // header as C++ or supplying an actual namespace declaration.
            let mut file = File {
                language: language.into(),
                path: path.into(),
                content: b"#define TOKEN namespace\nint preserved(void) { return 7; }\n".to_vec(),
                ..Default::default()
            };
            let parsed = declarations_with(&mut file, full, timeout, dialect_tree);
            assert_eq!(file.language, language);
            assert!(
                parsed.entities.iter().any(|e| e.name == "preserved"),
                "{path} {parsed:?}"
            );
            assert!(parsed.namespace_sites.is_none());
        }

        let cuda = File {
            language: "C++".into(),
            path: "launch.cu".into(),
            content:
                b"int preserved() { return 7; }\n\n__global__ void __launch_bounds__(64) k() {}"
                    .to_vec(),
            ..Default::default()
        };
        let parsed = namespaced(&cuda, timeout).unwrap_or_else(|| scan(&cuda));
        assert!(parsed.entities.iter().any(|e| e.name == "preserved"));
    }

    #[test]
    fn namespace_probe_skips_non_declarations_and_checks_real_blocks() {
        for source in [
            "int pid_namespace;",
            "/* namespace ignored {} */",
            "const char *msg = \"namespace ignored {}\";",
            "using /* words */ namespace std;",
            "class A {}; class B {};",
            "enum class Mode { Normal, Fast };",
            "class A { template<class T> T get() { return T{}; } };",
            "struct A { void read() { struct sockaddr addr; } };",
            "struct A { /* class B {}; */ };",
            r#"struct A { const char *p = "class B {};"; };"#,
        ] {
            let file = File {
                language: "C++".into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            };
            assert!(namespaced(&file, |_, _| panic!("unexpected grammar probe")).is_none());
        }
        let file = File {
            language: "C++".into(),
            content: b"using namespace a;\nnamespace/**/b { struct K {}; }".to_vec(),
            ..Default::default()
        };
        assert!(fast(&file).entities.iter().any(|e| e.name == "b.K"));
    }

    #[test]
    fn cpp_nested_includes_leave_the_first_parse_and_nearby_members_intact() {
        let src = br#"
class Lathe {
#include "levers.inc"
public:
    int pull() { return 7; }
};
struct Cabin {
#include <controls.inc>
    int press() { return 4; }
};
enum Toggle {
#include "modes.def"
    Up, Down
};
int prices[] = {
#include "prices.inc"
};
// {
const char* brace = "{";
const char* banner = R"txt(
{
#include "not-a-directive.hpp"
)txt";
#if 0
namespace inactive {
#include "inactive.hpp"
#endif
#include "public.hpp"
int speed() { return 2; }
"#;
        let code = masked(src);
        assert_eq!(code.len(), src.len());
        let Some(tree) = Parser::new(unsafe { tree_sitter_cpp() }).parse(&code) else {
            panic!("C++ parse timed out");
        };
        let root = unsafe { ts_tree_root_node(tree.0) };
        assert!(!root.has_error(), "{}", String::from_utf8_lossy(&code));
        let sites = namespaces::cpp_sites(root, src);
        assert_eq!(sites.includes.len(), 1);
        assert_eq!(sites.includes[0].path, "public.hpp");
        let file = File {
            language: "C++".into(),
            path: "controls.cpp".into(),
            content: src.to_vec(),
            ..Default::default()
        };
        let parsed = parse(&file);
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        for name in ["Lathe.pull", "Cabin.press", "Toggle", "speed"] {
            assert!(
                parsed.entities.iter().any(|e| e.name == name),
                "{name}: {parsed:?}"
            );
        }
    }

    #[test]
    fn cpp_cached_sites_reuse_the_declaration_macro_retry() {
        let file = File {
            language: "C++".into(),
            path: "prices.cpp".into(),
            content: br#"#define HANDLE(seed, name, t) static t *name = seed
namespace a { int price() {return 3;} }
namespace b {
using a::price;
int total() { HANDLE(0, ref, decltype(price()) *); return price(); }
}
"#
            .to_vec(),
            ..Default::default()
        };
        let grammar = unsafe { tree_sitter_cpp() };
        let masked = masked(&file.content);
        let first = Parser::new(grammar).parse(&masked).unwrap();
        let root = unsafe { ts_tree_root_node(first.0) };
        assert!(root.has_error());
        // Only the first tree sees a second price() in the type argument.
        // A one-pass cache reparse would incorrectly restore that call.
        let original = namespaces::cpp_sites(root, &file.content);
        let parsed = parse(&file);
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        let fresh = parsed.namespace_sites.as_deref().unwrap();
        let restored = namespaces::sites(&file).unwrap();
        let facts = |s: &namespaces::Sites| {
            let calls: Vec<_> = s
                .calls_in(0..file.content.len())
                .iter()
                .map(|c| (c.at, c.path.clone()))
                .collect();
            let imports: Vec<_> = s
                .using
                .iter()
                .map(|u| (u.owner.clone(), u.path.clone(), u.span.clone()))
                .collect();
            (s.named, calls, imports)
        };
        assert!(fresh.named && fresh.using[0].path == "a.price");
        let prices = |s: &namespaces::Sites| {
            s.calls_in(0..file.content.len())
                .iter()
                .filter(|c| c.path == "price")
                .count()
        };
        assert_eq!(prices(&original), 2);
        assert_eq!(prices(fresh), 1);
        assert_eq!(facts(fresh), facts(restored));
    }

    fn raw(language: &str, content: &str) -> Parsed {
        parse(&File {
            language: language.into(),
            content: content.as_bytes().to_vec(),
            ..Default::default()
        })
    }

    fn header(content: &str) -> (File, Parsed) {
        let mut f = File {
            path: "sample.h".into(),
            language: "C".into(),
            content: content.as_bytes().to_vec(),
            ..Default::default()
        };
        let parsed = parse_refined(&mut f);
        (f, parsed)
    }

    #[test]
    fn header_cpp_structure_in_both_readers() {
        for full in [false, true] {
            for src in [
                "struct Service { void fetch() {} };",
                "struct Service { void fetch(); };",
                "struct Service { struct State { int n; }; void fetch(); };",
                "struct Service { void fetch(const S& s = S()); };",
                "struct Service { void fetch(const S& = S()); };",
                "struct Service { public: void fetch(); };",
                "struct Service { template<class T> T fetch(); };",
            ] {
                let mut file = File {
                    path: "b.h".into(),
                    language: "C".into(),
                    content: src.as_bytes().to_vec(),
                    ..Default::default()
                };
                let parsed = declarations(&mut file, full);
                assert_eq!(file.language, "C++", "{src}, full={full}");
                assert!(parsed.failures.is_empty(), "{src}: {parsed:?}");
                assert!(
                    parsed
                        .entities
                        .iter()
                        .any(|e| e.kind == "method" && e.name == "Service.fetch"),
                    "{src}: {parsed:?}"
                );
            }
        }
    }

    #[test]
    fn header_plain_scans_skip_grammar_and_full_timeout_is_final() {
        for src in [
            "int read(void);",
            "struct S { int n; }; void read(struct S *s);",
            "/* struct S { void f(); }; */ int n;",
            "int API(version) read(void);",
        ] {
            let mut file = File {
                path: "plain.h".into(),
                language: "C".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            };
            let fast = declarations_with(&mut file, false, parse_dialect, |_, _| {
                panic!("unexpected grammar walk")
            });
            assert!(fast.failures.is_empty());
            let full = declarations_with(&mut file, true, parse_dialect, |_, cpp| {
                assert!(!cpp);
                None
            });
            assert_eq!(full.failures.len(), 1);
            assert_eq!(full.failures[0].code, "E_PARSE_TIMEOUT");
        }
    }

    #[test]
    fn header_numeric_separators_keep_live_scope_operators() {
        for full in [false, true] {
            for src in [
                "const int total = 1'000 + limits::extra + 2'000;",
                "const int mask = 0xA'B + flags::bits + 0xC'D;",
            ] {
                let mut file = File {
                    path: "values.h".into(),
                    language: "C".into(),
                    content: src.as_bytes().to_vec(),
                    ..Default::default()
                };
                let parsed = declarations(&mut file, full);
                assert_eq!(file.language, "C++", "{src}");
                assert!(parsed.failures.is_empty(), "{parsed:?}");
            }
        }
    }

    #[test]
    fn header_raw_strings_keep_live_code_and_offsets() {
        let src = r#"const char *a = R"(")"; int value = limits::extra; const char *b = "";"#;
        let (file, parsed) = header(src);
        assert_eq!(file.language, "C++");
        assert!(parsed.failures.is_empty(), "{parsed:?}");

        for prefix in ["R", "u8R", "uR", "UR", "LR"] {
            let literal = format!("{prefix}\"tag(\" )other\" // std::\r\n@interface)tag\"");
            let code = crate::c::header_code(format!("{literal};live::x").as_bytes());
            let mut expected = literal.into_bytes();
            for byte in &mut expected {
                if !matches!(*byte, b'\r' | b'\n') {
                    *byte = b' ';
                }
            }
            expected.extend_from_slice(b";live::x");
            assert_eq!(code, expected, "{prefix}");
        }
    }

    #[test]
    fn header_linkage_branches() {
        for (guard, expected) in [
            ("#if (defined(__cplusplus))", "C"),
            ("#if OTHER\n#elif defined(__cplusplus)", "C"),
            ("#ifndef __cplusplus\n#else", "C"),
            ("#ifdef __cplusplus\n#else", "C++"),
            ("#ifdef __cplusplus\n#elif OTHER", "C++"),
            ("#if __cplusplus_extra", "C++"),
            ("#if !defined(__cplusplus)\n#else", "C"),
            ("#ifdef __cplusplus\n#if OTHER\n#else\n#endif", "C"),
        ] {
            for linkage in [
                r#"extern "C" { int f(void); }"#,
                r#"#define API extern "C""#,
            ] {
                let src = format!("{guard}\n{linkage}\n#endif\n");
                let (file, _) = header(&src);
                assert_eq!(file.language, expected, "{src}");
            }
        }
    }

    #[test]
    fn header_preserves_c_and_explicit_dialects() {
        for full in [false, true] {
            for (path, language, src, expected) in [
                ("b.h", "C", "struct S { int n; };", "C"),
                ("b.h", "C", r#"const char *a = R"(")"; int value = limits::extra; const char *b = "";"#, "C++"),
                ("b.h", "C", "#define EXAMPLE R\"doc(\" std::string \")doc\"\nint read(void);", "C"),
                ("b.h", "C", "struct Config { int major,\n    namespace; };", "C"),
                ("b.h", "C", "// example \\\nstd::string\nint read(void);", "C"),
                ("b.h", "C", "// example \\\r\nnamespace N {}\r\nint read(void);", "C"),
                ("b.h", "C", "namespace N { int n; }", "C++"),
                ("b.h", "C", "namespace { int n; }", "C++"),
                ("b.h", "C", "struct S { int class; int private; };", "C"),
                ("b.h", "C", "struct S { unsigned public:1; };", "C"),
                ("b.h", "C", "struct S { void (*fetch)(int); };", "C"),
                ("b.h", "C", "struct x { TAILQ_ENTRY(x) link; };", "C"),
                ("b.h", "C", "struct x { DECLARE_BITMAP(b, 64); };", "C"),
                ("b.h", "C", "struct x { int field ATTR(aligned); };", "C"),
                ("b.h", "C", "int read(n) int n; { return n; }", "C"),
                ("b.h", "C", "int API(version) read(void);", "C"),
                ("b.h", "C", "// std::string\nint read(void);", "C"),
                ("b.h", "C", "/* API *//* std::string */ int n;", "C"),
                ("b.h", "C", r#"const char *s = /* API */"std::string";"#, "C"),
                ("b.h", "C", "/*\nnamespace Fake {\n@interface Fake\n*/\nint n;", "C"),
                ("b.h", "C", r#"const char *s = "std::string";"#, "C"),
                ("b.h", "C", "#ifdef __cplusplus\nextern \"C\" {\n#endif\nint f(void);\n#ifdef __cplusplus\n}\n#endif", "C"),
                ("b.h", "C", "extern \"C\" { int f(void); }", "C++"),
                ("b.h", "C", "#define API extern \"C\"\nvoid fetch(int n = 0);\n", "C++"),
                ("b.h", "C", "#define API 1 // extern \"C\"\nint n;", "C"),
                ("b.h", "C", "#error use extern \"C\"\nint n;", "C"),
                ("b.h", "C", "void run(const S& s = S());", "C++"),
                ("b.h", "C", "@interface Service\n@end", "Objective-C"),
                ("b.hpp", "C++", "struct S { int n; };", "C++"),
            ] {
                let mut file = File {
                    path: path.into(),
                    language: language.into(),
                    content: src.as_bytes().to_vec(),
                    ..Default::default()
                };
                let parsed = declarations(&mut file, full);
                assert_eq!(file.language, expected, "{src}, full={full}");
                if expected == "C++" {
                    assert!(parsed.failures.is_empty(), "{src}: {parsed:?}");
                }
            }
        }
    }

    #[test]
    fn header_objective_c_expressions_without_imports() {
        for body in [
            r#"return @"ok";"#,
            "return @[value];",
            "return @{@\"k\": value};",
            "return @(1 + 2);",
            "return @42;",
            "return @YES;",
            "return [Widget new];",
            "return [self run:arg];",
            "return ^(int x) { return x; };",
            "return ^{ return 1; };",
            "return @selector(run:);",
        ] {
            let (f, parsed) = header(&format!("// header\nstatic id value(void) {{ {body} }}\n"));
            assert_eq!(f.language, "Objective-C", "{body}");
            assert!(parsed.failures.is_empty(), "{body}: {parsed:?}");
            assert!(
                parsed
                    .entities
                    .iter()
                    .any(|e| e.name == "value" && e.start_line == 2),
                "{body}: {parsed:?}"
            );
        }
    }

    #[test]
    fn header_block_pointers_are_objective_c() {
        for src in [
            "typedef void (^Completion)(int);\n",
            "void run(void (^done)(int));\n",
        ] {
            let (f, parsed) = header(src);
            assert_eq!(f.language, "Objective-C", "{src}");
            assert!(parsed.failures.is_empty(), "{src}: {parsed:?}");
        }
    }

    #[test]
    fn header_objective_c_lookalikes_keep_c_and_cpp() {
        for (src, expected) in [
            ("/*\n[Widget new] @\"ok\" ^{ }\n*/\n// @[x]\nint n;", "C"),
            (r#"char *s = "[Widget new] @\"ok\" ^{ @[] }";"#, "C"),
            (
                "int foo(int n, int array[static n]) { return n ^ (array[0]); }",
                "C",
            ),
            // C rejects these, so the probe runs and finds only lookalikes.
            ("/* [Widget new] ^{ } */ int broken( ;", "C"),
            ("char *s = \"@\\\"x\\\" [A b] ^{ }\"; int broken( ;", "C"),
            ("// @[x] @YES\nint broken( ;", "C"),
            ("namespace A { /* [Foo bar] */ class Widget {}; }", "C++"),
            ("extern \"C\" { int f(void); }", "C++"),
        ] {
            let (f, _) = header(src);
            assert_eq!(f.language, expected, "{src}");
        }
        // Objective-C the preprocessor removes is not in the file.
        const OBJC: &str = "static id value(void) { return @\"ok\"; }\n\
                            static void kick(id x) { [x run]; }\n";
        for src in [
            format!("#if 0\n{OBJC}#endif\nint broken( ;\n"),
            format!("#if (0)\n{OBJC}#endif\nint broken( ;\n"),
            format!("#if ((0))\n{OBJC}#endif\nint broken( ;\n"),
            format!("#if 1\nint live;\n#else\n{OBJC}#endif\nint broken( ;\n"),
            format!("#ifdef X\n#if 0\n{OBJC}#endif\n#endif\nint broken( ;\n"),
        ] {
            let (f, parsed) = header(&src);
            assert_eq!(f.language, "C", "{src}");
            assert!(
                parsed.failures.iter().any(|d| d.code == "E_PARSE_ERROR"),
                "{src}: {parsed:?}"
            );
        }
        // A .c file keeps its language whatever it contains.
        let mut f = File {
            path: "sample.c".into(),
            language: "C".into(),
            content: br#"static id value(void) { return @"ok"; }"#.to_vec(),
            ..Default::default()
        };
        assert!(!parse_refined(&mut f).failures.is_empty());
        assert_eq!(f.language, "C");
    }

    #[test]
    fn header_objective_c_beside_dead_blocks() {
        // Live Objective-C outside a dead block still relabels.
        let (f, parsed) = header(concat!(
            "#if 0\nint dead;\n#endif\n",
            "static id value(void) { return @\"ok\"; }\n",
        ));
        assert_eq!(f.language, "Objective-C");
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        // The #else branch of `#if 0` is live. C keeps only the first branch
        // of a conditional, so the C error here is the unrelated one.
        let (f, parsed) = header(concat!(
            "#if 0\nint dead;\n#else\n",
            "static id value(void) { return @\"ok\"; }\n",
            "#endif\nint broken( ;\n",
        ));
        assert_eq!(f.language, "Objective-C");
        assert!(parsed
            .entities
            .iter()
            .any(|e| e.name == "value" && e.start_line == 4));
    }

    #[test]
    fn declaration_macros_defined_in_dead_blocks() {
        const DEF: &str = "#define DECL(name, ret, ...) static ret (*name)(__VA_ARGS__)\n";
        const USE: &str = "DECL(make, void, void *, int *);\n";
        for language in ["C", "Objective-C"] {
            for src in [
                format!("{DEF}{USE}"),
                format!("#if 1\n{DEF}#endif\n{USE}"),
                format!("#if 0\n#else\n{DEF}#endif\n{USE}"),
            ] {
                let parsed = raw(language, &src);
                assert!(parsed.failures.is_empty(), "{language}: {src}: {parsed:?}");
            }
            for src in [
                format!("#if 0\n{DEF}#endif\n{USE}"),
                format!("#if (0)\n{DEF}#endif\n{USE}"),
                format!("#if ((0))\n{DEF}#endif\n{USE}"),
                format!("#if 1\n#else\n{DEF}#endif\n{USE}"),
            ] {
                let parsed = raw(language, &src);
                assert!(!parsed.failures.is_empty(), "{language}: {src}");
            }
        }
    }

    #[test]
    fn header_local_declaration_macro_pointer_arguments() {
        let src = concat!(
            "#define DECL(name, ret, ...) static ret (*name)(__VA_ARGS__)\n",
            "#define LONG(name, \\\n  ret, ...) \\\n  static ret (*name)(__VA_ARGS__)\n",
            "DECL(make, void, void *, int *);\n",
            "DECL(other, Result, void *, // comment\n",
            "     CustomRef *, uint64_t, const char **);\n",
            "LONG(longer, void, struct Pair *);\n",
            "#undef DECL\n",
            "static int next(void) { return 1; }\n",
        );
        for language in ["C", "C++", "Objective-C"] {
            let parsed = raw(language, src);
            let next = parsed.entities.iter().find(|e| e.name == "next").unwrap();
            assert_eq!(next.start_line, 10, "{language}");
            assert_eq!(next.source_start_byte, src.find("static int").unwrap());
            // C++ has no top-level expression statement, so the invocation
            // itself stays an error there; the declaration after it is kept.
            if language == "C++" {
                continue;
            }
            assert!(parsed.failures.is_empty(), "{language}: {parsed:?}");
            // The declared name is never masked, a call after #undef is not a
            // declaration macro, and other errors stay.
            for broken in [
                src.replace("DECL(make,", "DECL(make *,"),
                format!("{src}DECL(bad, void, int *);\n"),
                format!("{src}static int oops = ;\n"),
            ] {
                assert!(
                    !raw(language, &broken).failures.is_empty(),
                    "{language}: {broken}"
                );
            }
        }
        // A function-like macro whose body declares nothing, a macro defined
        // only in `#if 0`, and an empty argument before a malformed name are
        // left to the grammar.
        for (language, other) in [
            ("C", "#define CALL(f, ...) f(__VA_ARGS__)\nCALL(run, void *);\n"),
            ("C++", "#define CALL(f, x) f(x)\nint g() { CALL(run, void *); }\n"),
            (
                "C",
                "#if 0\n#define DECL(n, ...) static int (*n)(__VA_ARGS__)\n#endif\nDECL(bad *, int *);\n",
            ),
            (
                "C",
                "#define D(attr, name, ...) attr int (*name)(__VA_ARGS__)\nD(, p *, int *);\n",
            ),
        ] {
            assert!(!raw(language, other).failures.is_empty(), "{other}");
        }
    }

    #[test]
    fn declaration_macro_arguments_masked_only_in_type_positions() {
        // A pointer-type argument is masked only when its parameter stands
        // in a type position of the body's declaration, and nowhere else.
        for (src, clean) in [
            (
                "#define VAR(name, t) static t *name\nVAR(count, int *);\n",
                true,
            ),
            ("#define FN(name, t) void name(t)\nFN(run, char *);\n", true),
            (
                "#define V(name, ...) static int (*name)(__VA_ARGS__)\nV(f, char *, int *);\n",
                true,
            ),
            (
                "#define MIX(name, t, v) static t *name = v\nMIX(p, int *, 0);\n",
                true,
            ),
            (
                "#define MIX(name, t, v) static t *name = v\nMIX(p, int *, char *);\n",
                false,
            ),
            (
                "#define QUOTED(name, t) static t *name = \"t\"\nQUOTED(p, char *);\n",
                true,
            ),
            (
                "#define FP(name, t) static void *name = (void (*)(t))0\nFP(p, int *);\n",
                false,
            ),
            (
                "#define CAST(name, t) static void *name = (t)0\nCAST(p, int *);\n",
                false,
            ),
            (
                // The tree reads `sizeof(t)` as an expression operand, not a type.
                "#define SIZED(name, t) static char name[sizeof(t)]\nSIZED(buf, int *);\n",
                false,
            ),
            (
                "#define INIT(name, value) int name = value\nINIT(count, int *);\n",
                false,
            ),
            (
                "#define INIT(name, value) int name = value\nINIT(count, 3);\n",
                true,
            ),
            (
                "#define ARR(name, n) static int name[n]\nARR(buf, int *);\n",
                false,
            ),
            (
                "#define BOTH(name, t) static t name[t]\nBOTH(buf, int *);\n",
                false,
            ),
            (
                "#define UNUSED(name, t) static int name\nUNUSED(count, int *);\n",
                false,
            ),
        ] {
            for language in ["C", "Objective-C"] {
                let parsed = raw(language, src);
                assert_eq!(
                    parsed.failures.is_empty(),
                    clean,
                    "{language}: {src}: {parsed:?}"
                );
            }
        }
    }

    // Each source is parsed as C and as Objective-C; `clean` is whether
    // each language reports no failure, in that order.
    fn assert_declaration_macro_cases(cases: &[(&str, &str, [bool; 2])]) {
        for (case, src, clean) in cases {
            for (language, clean) in ["C", "Objective-C"].into_iter().zip(clean) {
                let parsed = raw(language, src);
                assert_eq!(
                    parsed.failures.is_empty(),
                    *clean,
                    "{case}: {language}: {src}: {parsed:?}"
                );
            }
        }
    }

    #[test]
    fn declaration_macro_calls_fit_the_definition() {
        // A call is recovered only when its argument count fits: equal to
        // the parameters, or at least the named ones for a variadic macro.
        // Arguments split at top-level commas; only parentheses nest. An
        // empty list is one empty argument. A call that does not fit masks
        // nothing, so it reads as the grammar reads it.
        const VAR: &str = "#define VAR(name, t) static t *name\n";
        const INIT: &str = "#define INIT(name, t, v) static t *name = v\n";
        const V: &str = "#define V(t, name, ...) static t *name\n";
        assert_declaration_macro_cases(&[
            ("exact", &format!("{VAR}VAR(p, int *);\n"), [true, true]),
            (
                "too many",
                &format!("{VAR}VAR(p, int *, extra);\n"),
                [false, false],
            ),
            ("too few", &format!("{VAR}VAR(int *);\n"), [true, true]),
            (
                "too few, function",
                "#define FN(name, t) void name(t)\nFN(char *);\n",
                [true, true],
            ),
            (
                "variadic, no extra",
                &format!("{V}V(int *, p);\n"),
                [true, true],
            ),
            (
                "variadic, extra",
                &format!("{V}V(int *, p, 1, 2);\n"),
                [true, true],
            ),
            (
                "variadic, too few",
                &format!("{V}V(int *);\n"),
                [true, true],
            ),
            (
                "named variadic",
                "#define NV(name, t...) static t *name\nNV(p, int *);\n",
                [true, true],
            ),
            (
                "empty list, one parameter",
                "#define P(t) static t *one\nP();\n",
                [true, true],
            ),
            (
                "braces split",
                &format!("{INIT}INIT(p, int *, {{1, 2}});\n"),
                [false, false],
            ),
            (
                "brackets split",
                &format!("{INIT}INIT(p, int *, a[1, 2]);\n"),
                [false, false],
            ),
            (
                "parentheses group",
                &format!("{INIT}INIT(p, int *, (1, 2));\n"),
                [true, true],
            ),
        ]);
    }

    #[test]
    fn declaration_macro_definition_in_effect_at_the_call() {
        // The definitions that may be in effect at a call follow the
        // preprocessor structure up to the call. A definition in straight
        // code replaces the one before; under a condition that cannot be
        // decided it adds to it after the conditional, while code in the
        // same branch sees it alone, so an include guard keeps the fix.
        // Every possible definition must accept the call alike.
        const VAR: &str = "#define VAR(name, t) static t *name\n";
        const TYPE: &str = "#define D(name, t) static t *name\n";
        const VALUE: &str = "#define D(name, v) static int name = v\n";
        const USE: &str = "D(p, int *);\n";
        assert_declaration_macro_cases(&[
            (
                "#ifdef, type then value",
                &format!("#ifdef A\n{TYPE}#else\n{VALUE}#endif\n{USE}"),
                [false, false],
            ),
            (
                "#ifdef, value then type",
                &format!("#ifdef A\n{VALUE}#else\n{TYPE}#endif\n{USE}"),
                [false, false],
            ),
            (
                "#ifdef, both take the type",
                &format!(
                    "#ifdef A\n{TYPE}#else\n#define D(name, t) static const t *name\n#endif\n{USE}"
                ),
                [true, true],
            ),
            (
                "#if 0",
                &format!("#if 0\n{TYPE}#endif\n{USE}"),
                [false, false],
            ),
            (
                "#if 1 keeps the value body",
                &format!("#if 1\n{VALUE}#else\n{TYPE}#endif\n{USE}"),
                [false, false],
            ),
            (
                "#else of #if 0",
                &format!("#if 0\n#else\n{TYPE}#endif\n{USE}"),
                [true, true],
            ),
            ("#undef", &format!("{TYPE}#undef D\n{USE}"), [false, false]),
            (
                "redefined to take the type",
                &format!("{VALUE}{TYPE}{USE}"),
                [true, true],
            ),
            (
                "redefined to take a value",
                &format!("{TYPE}{VALUE}{USE}"),
                [false, false],
            ),
            (
                "defined after the call",
                &format!("{USE}{TYPE}"),
                [false, false],
            ),
            (
                "include guard",
                &format!("#ifndef SAMPLE_H\n#define SAMPLE_H\n{VAR}VAR(p, int *);\n#endif\n"),
                [true, true],
            ),
            (
                "after an include guard",
                &format!("#ifndef SAMPLE_H\n#define SAMPLE_H\n{VAR}#endif\nVAR(p, int *);\n"),
                [false, false],
            ),
            (
                "only under #ifdef",
                &format!("#ifdef A\n{VAR}#endif\nVAR(p, int *);\n"),
                [false, false],
            ),
            (
                "#undef under #ifdef",
                &format!("{VAR}#ifdef A\n#undef VAR\n#endif\nVAR(p, int *);\n"),
                [false, false],
            ),
            // An #undef names the first identifier of its argument.
            (
                "#undef, line comment",
                &format!("{TYPE}#undef D // done\n{USE}"),
                [false, false],
            ),
            (
                "#undef, block comment",
                &format!("{TYPE}#undef D /* done */\n{USE}"),
                [false, false],
            ),
            (
                "#undef, comment first",
                &format!("{TYPE}#undef /* done */ D\n{USE}"),
                [false, false],
            ),
            (
                "#undef, trailing spaces",
                &format!("{TYPE}#undef D   \n{USE}"),
                [false, false],
            ),
            (
                "#undef, continued line",
                &format!("{TYPE}#undef \\\nD\n{USE}"),
                [false, false],
            ),
            (
                "#undef of a name the grammar reads as a type",
                "#define size_t(name, t) static t *name\n#undef size_t // done\nsize_t(p, int *);\n",
                [false, false],
            ),
            (
                "#undef of another name, commented",
                &format!("{TYPE}#undef E // D\n{USE}"),
                [true, true],
            ),
        ]);
    }

    #[test]
    fn declaration_macro_possible_definitions_are_bounded() {
        // Sixteen definitions that all take the type may be in effect at a
        // call; with one more the name may be anything and the call keeps
        // its error. Conditionals nested deeper than 32 recover nothing.
        const TYPE: &str = "#define D(name, t) static t *name\n";
        let blocks = |n: usize| {
            (0..n)
                .map(|i| format!("#ifdef A{i}\n{TYPE}#endif\n"))
                .collect::<String>()
        };
        assert_declaration_macro_cases(&[
            (
                "nested 32 deep",
                &format!(
                    "{}{TYPE}D(p, int *);\n{}",
                    "#ifdef A\n".repeat(32),
                    "#endif\n".repeat(32)
                ),
                [true, true],
            ),
            (
                "nested 33 deep",
                &format!(
                    "{}{TYPE}D(p, int *);\n{}",
                    "#ifdef A\n".repeat(33),
                    "#endif\n".repeat(33)
                ),
                [false, false],
            ),
            (
                "sixteen",
                &format!("{TYPE}{}D(p, int *);\n", blocks(15)),
                [true, true],
            ),
            (
                "seventeen",
                &format!("{TYPE}{}D(p, int *);\n", blocks(16)),
                [false, false],
            ),
        ]);
    }

    #[test]
    fn declaration_macro_misuses_read_as_before() {
        // Calls this recovery must leave alone, each as the grammar reads it
        // without the recovery.
        const VAR: &str = "#define VAR(name, t) static t *name\n";
        assert_declaration_macro_cases(&[
            (
                "call argument",
                "#define CALL(name, v) static int name = f(v)\nCALL(x, int *);\n",
                [false, false],
            ),
            (
                "operand",
                "#define OP(name, v) static int name = 1 + v\nOP(x, int *);\n",
                [false, false],
            ),
            (
                "type and cast",
                "#define BOTH(name, t) static t name = (t)0\nBOTH(p, int *);\n",
                [false, false],
            ),
            (
                "type and sizeof",
                "#define BOTH(name, t) static t name[sizeof(t)]\nBOTH(p, int *);\n",
                [false, false],
            ),
            (
                "not a declaration",
                "#define NOTDECL(t) t + 1\nNOTDECL(int *);\n",
                [true, true],
            ),
            (
                "a call body",
                "#define CALLIT(f, t) f(t)\nCALLIT(h, int *);\n",
                [false, false],
            ),
            (
                "wrapped in another macro",
                &format!("{VAR}#define OUTER(name, t) VAR(name, t)\nOUTER(p, int *);\n"),
                [false, false],
            ),
            // The two grammars read this nested call differently without
            // the recovery as well.
            (
                "call as an argument",
                &format!("{VAR}VAR(p, VAR(q, int *));\n"),
                [true, false],
            ),
            (
                "variadic values",
                "#define V(name, ...) static int name[] = { __VA_ARGS__ }\nV(a, int *, char *);\n",
                [false, false],
            ),
        ]);
    }

    #[test]
    fn declaration_macro_recovered_only_where_a_declaration_stands() {
        // A call is recovered only as a whole item where a declaration may
        // stand. Anywhere else it reads as it did without the recovery,
        // which in some places the C mask already reads cleanly. Positions
        // in struct and Objective-C bodies are checked in `macros`.
        const D: &str = "#define D(name, t) static t *name\n";
        assert_declaration_macro_cases(&[
            ("file scope", &format!("{D}D(p, int *);\n"), [true, true]),
            (
                "local declaration",
                &format!("{D}int f(void) {{ D(p, int *); return 0; }}\n"),
                [true, true],
            ),
            (
                "include guard",
                &format!("#ifndef SAMPLE_H\n#define SAMPLE_H\n{D}D(p, int *);\n#endif\n"),
                [true, true],
            ),
            (
                "block in a statement",
                &format!("{D}int f(int x) {{ if (x) {{ D(p, int *); }} return 0; }}\n"),
                [true, true],
            ),
            (
                "initialized",
                &format!("{D}D(p, int *) = 0;\n"),
                [true, true],
            ),
            (
                "return value",
                &format!("{D}int f(void) {{ return D(p, int *); }}\n"),
                [false, false],
            ),
            (
                "initializer value",
                &format!("{D}int x = D(p, int *);\n"),
                [true, false],
            ),
            (
                "call argument",
                &format!("{D}int f(void) {{ g(D(p, int *)); return 0; }}\n"),
                [true, true],
            ),
            (
                "condition",
                &format!("{D}int f(void) {{ if (D(p, int *)) return 1; return 0; }}\n"),
                [true, false],
            ),
            (
                "sizeof",
                &format!("{D}int f(void) {{ return sizeof(D(p, int *)); }}\n"),
                [true, true],
            ),
            (
                "operand",
                &format!("{D}int f(void) {{ D(p, int *) + 1; return 0; }}\n"),
                [false, false],
            ),
            (
                "array size",
                &format!("{D}int a[D(p, int *)];\n"),
                [false, false],
            ),
            (
                "statement outside a block",
                &format!("{D}int f(void) {{ for (;;) D(p, int *); }}\n"),
                [false, false],
            ),
        ]);
    }

    #[test]
    fn header_objective_c_with_declaration_macro() {
        let (f, parsed) = header(concat!(
            "#define DECL(name, ret, ...) static ret (*name)(__VA_ARGS__)\n",
            "DECL(make, void, void *, int *);\n",
            "static id value(void) { return @\"ok\"; }\n",
        ));
        assert_eq!(f.language, "Objective-C");
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        assert!(parsed
            .entities
            .iter()
            .any(|e| e.name == "value" && e.start_line == 3));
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
    fn c_function_attribute_preserves_the_declarator() {
        for (annotated, plain) in [
            ("static int __init helper(void)", "static int helper(void)"),
            ("Result annotation helper(int n)", "Result helper(int n)"),
            ("int API *helper(void)", "int *helper(void)"),
        ] {
            for full in [false, true] {
                let functions = |decl: &str| {
                    let mut file = File {
                        path: "sample.c".into(),
                        language: "C".into(),
                        content: format!("{decl} {{ return target(); }}").into_bytes(),
                        ..Default::default()
                    };
                    let parsed = declarations(&mut file, full);
                    assert!(parsed.failures.is_empty(), "{decl}: {:?}", parsed.failures);
                    let entities = parsed.entities;
                    assert_eq!(entities.len(), 1, "{decl}");
                    assert_eq!(entities[0].name, "helper");
                    entities[0].signature.clone()
                };
                assert_eq!(functions(annotated), functions(plain));
            }
        }
        let src = b"int marker helper(void) { return marker(42); }";
        let tree = dialect_tree(src, false).unwrap();
        let root = unsafe { ts_tree_root_node(tree.0) };
        assert_eq!(
            attributes::project(root, src).unwrap(),
            b"int        helper(void) { return marker(42); }"
        );
        let prototype = raw("C", "int marker helper(void);");
        assert!(prototype.failures.is_empty());
        assert_eq!(
            prototype.entities.len(),
            raw("C", "int helper(void);").entities.len()
        );
    }

    #[test]
    fn c_function_attribute_prefix_matches_plain_definition() {
        for prefix in [
            "MARK_API()\n",
            "DECORATE(42)\n",
            "DEFINE_FOO(a,\n b)\n",
            "API\n",
            "decorate()\n",
            "API() ",
        ] {
            for full in [false, true] {
                let read = |prefix: &str, attr: &str| {
                    let mut file = File {
                        language: "C".into(),
                        path: "prefix.c".into(),
                        content: format!(
                            "{prefix}static int {attr}begin(void) {{ return MARK_API(); }}"
                        )
                        .into_bytes(),
                        ..Default::default()
                    };
                    let parsed = declarations(&mut file, full);
                    assert!(
                        parsed.failures.is_empty(),
                        "{prefix:?}: {:?}",
                        parsed.failures
                    );
                    assert_eq!(parsed.entities.len(), 1, "{prefix:?}");
                    assert_eq!(parsed.entities[0].name, "begin", "{prefix:?}");
                    parsed.entities[0].signature.clone()
                };
                assert_eq!(read(prefix, ""), read("", ""), "{prefix:?}");
            }
        }
    }

    #[test]
    fn c_function_attribute_multiline_prefix_is_one_range() {
        for prefix in ["DEFINE_FOO(a,\n b)", "mark(\r\n 7)", "TAG(\n)"] {
            let src = format!("{prefix}\nint begin(void) {{ return DEFINE_FOO(1, 2); }}");
            let tree = dialect_tree(src.as_bytes(), false).unwrap();
            let root = unsafe { ts_tree_root_node(tree.0) };
            let ranges = attributes::prefixes(root, src.as_bytes());
            assert_eq!(ranges, vec![0..prefix.len()], "{prefix}");
            let projected = attributes::project(root, src.as_bytes()).unwrap();
            assert_eq!(&projected[prefix.len()..], &src.as_bytes()[prefix.len()..]);
            for (old, new) in prefix.bytes().zip(projected) {
                assert_eq!(
                    new,
                    if matches!(old, b'\r' | b'\n') {
                        old
                    } else {
                        b' '
                    }
                );
            }
            let parsed = raw("C", &src);
            assert!(
                parsed.failures.is_empty(),
                "{prefix}: {:?}",
                parsed.failures
            );
            assert_eq!(parsed.entities[0].name, "begin");
        }
    }

    #[test]
    fn c_function_attribute_prefix_skips_preprocessor_text() {
        for before in [
            "#define PREPARE() \\\n    do_setup()\n",
            "#if 0\n    disabled()\n#endif\n",
        ] {
            for marker in ["", "MARK_API()\n"] {
                let src = format!("{before}{marker}int begin(void) {{ return 1; }}");
                let tree = dialect_tree(src.as_bytes(), false).unwrap();
                let root = unsafe { ts_tree_root_node(tree.0) };
                let ranges = attributes::prefixes(root, src.as_bytes());
                assert_eq!(
                    ranges.len(),
                    usize::from(!marker.is_empty()),
                    "{src}: {ranges:?}"
                );
                if let Some(range) = ranges.first() {
                    assert_eq!(&src[range.clone()], "MARK_API()");
                }
                let parsed = scan(&File {
                    language: "C".into(),
                    path: "directive.c".into(),
                    content: src.as_bytes().to_vec(),
                    ..Default::default()
                });
                assert_eq!(parsed.entities.len(), 1, "{src}");
                assert_eq!(parsed.entities[0].name, "begin", "{src}");
                if let Some(projected) = attributes::project(root, src.as_bytes()) {
                    assert_eq!(&projected[..before.len()], before.as_bytes());
                }
            }
        }
    }

    #[test]
    fn c_function_attribute_continuations_respect_block_comments() {
        for before in [
            "#define SLASH \\ /* not a continuation */",
            "#define SLASH \\ // not a continuation\r",
            "#define SLASH(x) \\\n x \\ /* ends here */",
            "#define PREPARE() /* still continued */ \\\n do_setup()",
            "/*\n#define UNUSED \\\n*/",
            "/*\r\n  #define UNUSED \\\r\n*/",
            "#define PREPARE() \\\n do_setup() /*\nint fake(void) { return 0; }\n*/",
            "/* comment */ #define PREPARE() \\\n do_setup()",
        ] {
            for full in [false, true] {
                let mut file = File {
                    language: "C".into(),
                    path: "comments.c".into(),
                    content: format!("{before}\nint kept(void) {{ return 1; }}\n\nint caller(void) {{ return kept(); }}").into_bytes(),
                    ..Default::default()
                };
                let parsed = declarations(&mut file, full);
                assert!(
                    parsed.failures.is_empty(),
                    "{before}: {:?}",
                    parsed.failures
                );
                let names: Vec<_> = parsed
                    .entities
                    .iter()
                    .filter(|e| e.kind == "function")
                    .map(|e| e.name.as_str())
                    .collect();
                assert_eq!(names, ["kept", "caller"], "{before}");
                assert!(!parsed.entities.iter().any(|e| e.name == "UNUSED"));
            }
        }
    }

    #[test]
    fn c_function_attribute_multiline_prefix_preserves_malformed_body() {
        for full in [false, true] {
            let mut file = File {
                language: "C".into(),
                path: "bad.c".into(),
                content:
                    b"BAD_API(a,\n b)\nint attr void(void) { struct Kept { int n; }; return 0; }"
                        .to_vec(),
                ..Default::default()
            };
            let parsed = declarations(&mut file, full);
            assert!(parsed.failures.iter().any(|f| f.code == "E_PARSE_ERROR"));
            assert!(parsed.entities.iter().any(|e| e.name == "Kept"));
            assert!(parsed.entities.iter().all(|e| e.kind != "function"));
        }
    }

    #[test]
    fn c_function_attribute_prefix_does_not_bind_a_keyword() {
        for decl in ["int attr void(void)", "int (void)"] {
            for full in [false, true] {
                let mut file = File {
                    language: "C".into(),
                    path: "bad.c".into(),
                    content: format!("BAD_API()\n{decl} {{ return 0; }}").into_bytes(),
                    ..Default::default()
                };
                let parsed = declarations(&mut file, full);
                assert!(
                    parsed.failures.iter().any(|f| f.code == "E_PARSE_ERROR"),
                    "{decl}"
                );
                assert!(parsed.entities.is_empty(), "{decl}");
            }
        }
    }

    #[test]
    fn c_function_attribute_skips_ordinary_fast_signatures() {
        for decl in [
            "static bool f(void)",
            "static size_t f(void)",
            "static inline uint32_t f(void)",
            "static Result f(void)",
            "static struct foo *f(void)",
            "const char *f(void)",
            "static const unsigned long f",
            "static const struct foo",
            "static inline Result",
        ] {
            assert!(!attributes::candidate(decl, "f"), "{decl}");
        }
    }

    #[test]
    fn c_function_attribute_survives_conditionals_and_split_headers() {
        for header in [
            "static int __init helper(void)",
            "static int __init helper\n(void)",
            "static int __init\nhelper(void)",
        ] {
            for full in [false, true] {
                let signature = |decl: &str| {
                    let mut file = File {
                        path: "sample.c".into(),
                        language: "C".into(),
                        content: format!("#ifdef CONFIG_X\n{decl} {{ return 1; }}\n#endif\n")
                            .into_bytes(),
                        ..Default::default()
                    };
                    let parsed = declarations(&mut file, full);
                    assert!(parsed.failures.is_empty(), "{decl}: {:?}", parsed.failures);
                    assert_eq!(parsed.entities.len(), 1);
                    assert_eq!(parsed.entities[0].name, "helper");
                    parsed.entities[0].signature.clone()
                };
                assert_eq!(signature(header), signature(&header.replace(" __init", "")));
            }
        }
    }

    #[test]
    fn c_keyword_recovery_keeps_body_declarations() {
        let parsed = raw(
            "C",
            "int attr void(void) { struct Kept { int value; }; return 0; }",
        );
        assert_eq!(parsed.failures[0].code, "E_PARSE_ERROR");
        assert!(parsed
            .entities
            .iter()
            .any(|e| e.kind == "struct" && e.name == "Kept"));
        assert!(parsed
            .entities
            .iter()
            .all(|e| e.name != "void" && e.name != "attr"));
    }

    #[test]
    fn c_function_attribute_does_not_hide_other_errors() {
        for src in [
            "int attr helper(void { return 0; }",
            "int attr helper(void) { return 0 }",
            "int attr void(void) {}",
            "int attr + helper(void) {}",
        ] {
            let parsed = raw("C", src);
            assert_eq!(parsed.failures[0].code, "E_PARSE_ERROR", "{src}");
            assert!(
                parsed
                    .entities
                    .iter()
                    .all(|e| e.name != "attr" && e.name != "void"),
                "{src}"
            );
        }
        for decl in [
            "unsigned long count(void)",
            "struct Result make(void)",
            "int (actual)(int)",
        ] {
            let parsed = raw("C", &format!("{decl} {{ return 0; }}"));
            assert!(parsed.failures.is_empty());
            assert_eq!(parsed.entities[0].signature, decl);
        }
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
