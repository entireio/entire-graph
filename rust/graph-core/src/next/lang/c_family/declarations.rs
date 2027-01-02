//! Shared C and C++ grammar walk for full snapshots and the raw parser API.
//! C++ headers, named namespaces and nested types also need the grammar walk
//! in shallow profiles.
use super::*;
#[path = "attributes.rs"]
mod attributes;
#[path = "linkage.rs"]
mod linkage;
#[path = "macros.rs"]
pub(super) mod macros;
#[path = "mask.rs"]
mod mask;
#[path = "objcpp.rs"]
pub(crate) mod objcpp;
#[path = "order.rs"]
mod order;
use crate::next::pattern::Regex;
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
    use crate::next::pattern::bytes::Regex;
    static OBJC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?m-u)^\s*(?:@(?:interface|implementation|protocol|class|end)\b|#import\b)"#)
    });
    static CPP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?m-u)^\s*(?:namespace\b\s*(?:\{|\w+\s*(?:\{|=))|template\s*<|class\s+\w|struct\s+\w+\s*:|using\s+\w+\s*=|(?:inline\s+)?auto\s+\w+\s*\()|::"#,
        )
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
fn header_tree(file: &mut File, views: &Views) -> Option<()> {
    let src = &file.content;
    let c = views.tree(file, false)?;
    let (errors, method) = header_evidence(c, src, false);
    if errors != 0 || method {
        if let Some(cpp) = views.tree(file, true) {
            let (cpp_errors, evidence) = header_evidence(cpp, src, true);
            if evidence && cpp_errors <= errors {
                file.language = "C++".into();
                return Some(());
            }
        }
    }
    Some(())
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
    static COMMENTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/|//[^\n]*"));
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
                static TRAILING: LazyLock<Regex> =
                    LazyLock::new(|| Regex::new(r"([A-Za-z_][A-Za-z0-9_]*)\s*(?:\[[^\]]*\])?\s*$"));
                static COMMENTS: LazyLock<Regex> =
                    LazyLock::new(|| Regex::new(r#"(?s)/\*.*?\*/|//[^\n]*"#));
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
    });
    static DEFINE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?-u)^\s*#\s*define\s+([A-Za-z_]\w*)"));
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

#[path = "views.rs"]
mod views;
use views::Views;

pub(crate) fn declarations(file: &mut File, full: bool) -> Parsed {
    extract(file, full, None)
}

/// The raw parser must make the same dialect decision. A returned tree
/// always represents exactly the bytes used by the change-key reader.
pub(crate) fn parse_refined(file: &mut File, keep: &mut Option<Tree>) -> Parsed {
    extract(file, true, Some(keep))
}

fn extract(file: &mut File, full: bool, raw: Option<&mut Option<Tree>>) -> Parsed {
    let project = full && raw.is_none() && crate::next::use_family(&file.language);
    let views = Views::new(project, raw.is_some());
    let header = c_header(&file.path);
    let candidate = classify(file);
    if header && file.language == "C" && (full || candidate) && header_tree(file, &views).is_none()
    {
        return if full {
            parse_timeout(&file.path)
        } else {
            scan(file, &views)
        };
    }
    if file.language == "Objective-C" {
        return families::objective_header(file, None, raw, project);
    }
    let probe = file.language == "C" && header || !full && !header && file.language == "C++";
    let parsed = if let Some(parsed) = probe.then(|| namespaced(file, &views)).flatten() {
        file.language = "C++".into();
        parsed
    } else if !full && (!header || file.language == "C") {
        scan(file, &views)
    } else {
        views.parse(file, file.language == "C++")
    };
    if full
        && header
        && file.language == "C"
        && parsed.failures.iter().any(|f| f.code == "E_PARSE_ERROR")
    {
        if let Some(objc) = objective_c_expressions(&file.content) {
            file.language = "Objective-C".into();
            drop(views);
            return families::objective_header(file, Some(objc), raw, project);
        }
    }
    views.finish(file, raw);
    parsed
}

fn namespaced(file: &File, views: &Views) -> Option<Parsed> {
    // CUDA launch bounds also need the C++ grammar in shallow profiles.
    // The line scanner takes the first parenthesized name as the function.
    if dialect::kernels::has_launch_bounds(&file.path, &file.content) {
        let parsed = views.parse(file, true);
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
    let parsed = views.parse(file, true);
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
    let views = Views::new(false, false);
    if file.language == "C++" {
        if let Some(parsed) = namespaced(file, &views) {
            return parsed;
        }
    }
    scan(file, &views)
}

// A shallow scan can only target functions declared in this file. Skip
// the grammar when all occurrences are ordinary call or definition heads.
// Parameter lists also admit adjusted function declarators like f(int g()).
// This is only a negative filter. The grammar decides scope and binding.
fn possible_shadow(src: &[u8], entities: &[Entity]) -> bool {
    let names: std::collections::HashSet<_> = entities
        .iter()
        .filter(|e| e.kind == "function")
        .map(|e| e.name.as_bytes())
        .collect();
    if names.is_empty() {
        return false;
    }
    let identifier =
        |b: &u8| !b.is_ascii() || b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$');
    let mut depth = 0usize;
    let mut rest = src;
    while let Some((first, tail)) = rest.split_first() {
        match first {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ if identifier(first) => {
                let len = 1 + tail.iter().take_while(|b| identifier(b)).count();
                let (word, next) = rest.split_at(len);
                if names.contains(word) && (depth > 0 || !next.trim_ascii_start().starts_with(b"("))
                {
                    return true;
                }
                rest = next;
                continue;
            }
            _ => {}
        }
        rest = tail;
    }
    false
}

fn scan(file: &File, views: &Views) -> Parsed {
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
                    return views.parse(file, false);
                }
                needs_projection |= attributes::candidate(&e.signature, &e.name);
            }
        }
    }
    if needs_projection {
        if let Some(tree) = views.tree(file, false) {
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
                return views.parse(file, false);
            }
        }
    }
    let mut parsed = Parsed {
        entities,
        ..Default::default()
    };
    // Fast lookup only binds a direct C function in this file. Keep the
    // shallow declaration scan and consult syntax for possible collisions.
    if file.language == "C"
        && crate::next::use_family("C")
        && possible_shadow(&file.content, &parsed.entities)
    {
        if let Some(tree) = views.tree(file, false) {
            let root = unsafe { ts_tree_root_node(tree.0) };
            parsed.call_exclusions =
                call_sites::Exclusions::Native(views::shadowed_calls(root, &file.content));
        }
    }
    parsed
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
fn objective_c_expressions(src: &[u8]) -> Option<(Vec<u8>, Tree)> {
    let mut parser = Parser::new(unsafe { tree_sitter_objc() });
    let masked = super::mask::objc(src);
    let tree = parser.parse(&masked)?;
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
                return Some((masked, tree))
            }
            // @"text", @42 and @YES are literals with an @ token.
            b"string_literal" | b"number_literal" | b"true" | b"false"
                if !n.has_error() && n.text(&masked).starts_with(b"@") =>
            {
                return Some((masked, tree))
            }
            _ => stack.extend(
                n.children()
                    .into_iter()
                    .filter(|c| !disabled(n, *c, &masked)),
            ),
        }
    }
    None
}

// A shallow scan may never have requested the C++ grammar. Namespace
// lookup can still request the same view on demand.
pub(super) fn dialect_tree(src: &[u8], cpp: bool) -> Option<Tree> {
    views::read(src, cpp, None, false).map(|view| view.tree)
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
    let views = Views::new(false, false);
    let Some(tree) = views.tree(file, cpp) else {
        return parse_timeout(&file.path);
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

fn parse_tree(file: &File, cpp: bool, tree: &Tree, owners: TypeOwners) -> Parsed {
    let path = &file.path;
    let src = &file.content;
    let mut parsed = Parsed::default();
    let root = unsafe { ts_tree_root_node(tree.0) };
    if !cpp {
        let mut exclusions = call_sites::c_exclusions(root);
        exclusions.extend(attributes::prefixes(root, src));
        if crate::next::use_family("C") {
            exclusions.extend(views::shadowed_calls(root, src));
        }
        parsed.call_exclusions = call_sites::Exclusions::Native(exclusions);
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
