//! Full C and C++ grammar walk used by raw parser parity tests. The production
//! fast profile, like Go's fast profile, has a separate structural scanner.
use super::*;
mod mask;
use regex::Regex;
use std::sync::LazyLock;

extern "C" {
    fn tree_sitter_c() -> *const c_void;
    fn tree_sitter_cpp() -> *const c_void;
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
fn qualify(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.into()
    } else {
        format!("{scope}.{name}")
    }
}
fn entity(node: Node, src: &[u8], kind: &str, name: String, token: Node) -> Entity {
    let block = text(node, src);
    let mut e = Entity {
        kind: kind.into(),
        name,
        signature: node.signature(src),
        start_line: line(node),
        end_line: unsafe { ts_node_end_point(node).row as usize + 1 },
        source_start_byte: node.start(),
        source_end_byte: node.end(),
        name_line: line(token),
        body_hash: hash(&normalize(block)),
        ..Default::default()
    };
    e.fingerprint = fingerprint(&e, block);
    e
}
fn declarators(n: Node) -> Vec<Node> {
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
fn binding(mut n: Node, src: &[u8], definition: bool) -> Option<(Node, String, bool)> {
    let mut callable = false;
    for _ in 0..LIMIT {
        match n.ty() {
            b"operator_cast" => return Some((n, conversion(n, src), true)),
            b"operator_name" => return Some((n, canonical_operator(text(n, src)), true)),
            b"qualified_identifier" | b"destructor_name" if definition => {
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
                    n,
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
        n = n.field(b"declarator").or_else(|| {
            n.children().into_iter().find(|c| {
                c.ty().ends_with(b"declarator")
                    || c.ty().ends_with(b"identifier")
                    || c.ty() == b"operator_name"
            })
        })?;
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
    let decls = declarators(n);
    let span = template.unwrap_or(n);
    for &decl in &decls {
        let Some((token, name, method)) = binding(decl, src, false) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        if method {
            if !cpp {
                continue;
            }
            let mut e = entity(span, src, "method", qualify(scope, &name), token);
            if decls.len() > 1 {
                let prefix = &src[span.start()..decls[0].start()];
                e.signature = normalize(&format!(
                    "{}{}",
                    String::from_utf8_lossy(prefix),
                    text(decl, src)
                ));
            }
            e.bodyless = true;
            e.body_hash = hash(&normalize(&e.signature));
            e.fingerprint = e.body_hash.clone();
            entities.push(e);
        } else if n.ty() == b"field_declaration" {
            let mut e = entity(n, src, "field", qualify(scope, &name), token);
            let mut spelling = text(decl, src).to_string();
            if let Some(width) = n
                .children()
                .into_iter()
                .find(|c| c.start() >= decl.end())
                .filter(|c| c.ty() == b"bitfield_clause")
            {
                spelling.push(' ');
                spelling.push_str(text(width, src));
            }
            let ty = String::from_utf8_lossy(n.field_type(src));
            e.signature = format!("{spelling} {ty}").trim().to_string();
            e.body_hash = hash(format!("{ty} {}", spelling.replacen(&name, "", 1)).trim());
            e.fingerprint = hash(&normalize(&e.signature));
            fields.push(e.name.clone());
            entities.push(e);
        }
    }
    fields
}

fn walk(root: Node, src: &[u8], cpp: bool, out: &mut Vec<Entity>) -> bool {
    let mut exceeded = false;
    let mut stack = vec![(root, 0, String::new(), false, None, false)];
    while let Some((n, depth, mut scope, member, template, mut local)) = stack.pop() {
        if depth >= LIMIT {
            exceeded = true;
            continue;
        }
        let children = n.children();
        match n.ty() {
            b"type_definition" => {
                for decl in declarators(n) {
                    if let Some((token, name, _)) = binding(decl, src, false) {
                        scope = name.clone();
                        out.push(entity(n, src, "type", name, token));
                    }
                }
            }
            b"class_specifier" | b"struct_specifier" | b"enum_specifier"
                if n.ty() == b"class_specifier" || n.field(b"body").is_some() =>
            {
                if let Some(token) = n.field(b"name") {
                    let kind = match n.ty() {
                        b"class_specifier" => "class",
                        b"struct_specifier" => "struct",
                        _ => "enum",
                    };
                    // Specializations carry a template_type rather than a
                    // bare type_identifier. Go's nodeName uses its base name.
                    scope = String::from_utf8_lossy(n.name(src, LIMIT)).into_owned();
                    out.push(entity(n, src, kind, scope.clone(), token));
                }
            }
            b"declaration" | b"field_declaration" if member && !scope.is_empty() => {
                let fields = members(n, &scope, template, src, cpp, out);
                if !fields.is_empty() {
                    if let Some(ty) = n.field(b"type") {
                        if let Some(body) = ty.field(b"body") {
                            if ty.field(b"name").is_some() {
                                stack.push((ty, depth + 1, scope, false, None, local));
                            } else {
                                for field in fields {
                                    stack.push((body, depth + 1, field, false, None, local));
                                }
                            }
                        }
                    }
                    continue;
                }
            }
            b"function_definition" => {
                if let Some((token, name, callable)) =
                    n.field(b"declarator").and_then(|d| binding(d, src, true))
                {
                    let data =
                        !callable && children.iter().any(|c| c.ty() == b"pure_virtual_clause");
                    let kind = if data {
                        "field"
                    } else if scope.is_empty() {
                        "function"
                    } else {
                        "method"
                    };
                    let mut e = entity(n, src, kind, qualify(&scope, &name), token);
                    if data {
                        e.fingerprint = hash(&normalize(&e.signature));
                    } else {
                        e.local = local;
                        local = true;
                    }
                    out.push(e);
                }
            }
            _ => {}
        }
        let template = (n.ty() == b"template_declaration").then_some(n);
        let member = n.ty() == b"field_declaration_list" || template.is_some() && member;
        for c in children.into_iter().rev() {
            stack.push((c, depth + 1, scope.clone(), member, template, local));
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
        LazyLock::new(|| Regex::new(r"^\s*#\s*define\s+([A-Za-z_]\w*)").unwrap());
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
            if out.iter().any(|e| e.kind == kind && e.name == name) {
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
        if !line.starts_with('#') {
            depth = (depth + line.matches('{').count()).saturating_sub(line.matches('}').count());
        }
    }
}
pub(crate) fn parse(file: &File) -> Parsed {
    let path = &file.path;
    let src = &file.content;
    let cpp = file.language == "C++";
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
    let exceeded = walk(root, src, cpp, &mut parsed.entities);
    supplement(src, cpp, &mut parsed.entities);
    parsed
        .entities
        .sort_by(|a, b| (a.start_line, &a.name).cmp(&(b.start_line, &b.name)));
    if root.has_error() {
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
    fn cpp_method_declarators_preserve_the_operator_token_line() {
        let parsed = raw("C++", "class C {\n bool\n operator ==(const C& c) { return true; }\n int (*callback)(int);\n void Start(), Stop();\n};");
        assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
        let named = |name| parsed.entities.iter().find(|e| e.name == name).unwrap();
        assert_eq!(named("C.operator ==").name_line, 3);
        assert_eq!(named("C.callback").kind, "field");
        assert_eq!(named("C.Stop").signature, "void Stop()");
        assert!(named("C.Start").bodyless);
    }
}
