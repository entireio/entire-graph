//! Objective-C++ uses both bundled grammars. The Objective-C tree owns
//! interfaces, implementations, selectors and sends. In the C++ view those
//! declarations give way to their method bodies, at their original offsets.
//! Prefer the C++ walk for native declarations. On partial input a complete
//! Objective-C function declarator can recover a missing definition.
use super::*;
use std::collections::{HashMap, HashSet};
mod native;
use native::native_calls;
pub(crate) use native::Parameters;

#[derive(Debug, Default)]
pub(crate) struct Facts {
    pub objc: objc::Facts,
    pub objc_starts: HashSet<usize>,
    pub superclasses: Vec<(String, String)>,
    pub calls: Vec<Call>,
    // C++ symbol names omit the enclosing namespace. Keep the parsed owner
    // separate from the public names, including for out-of-line definitions.
    pub scopes: HashMap<usize, String>,
    pub prototypes: HashMap<String, Option<Parameters>>,
    pub parameters: HashMap<usize, Parameters>,
    pub exported: HashSet<usize>,
    ivars: HashMap<String, HashMap<String, String>>,
}

#[derive(Debug)]
pub(crate) struct Call {
    pub at: usize,
    pub name: String,
    pub owner: Option<String>,
    pub initializer: bool,
}

fn blank(bytes: &mut [u8]) {
    for b in bytes {
        if !matches!(*b, b'\n' | b'\r') {
            *b = b' ';
        }
    }
}

// Preserve a raw literal as a single expression. A C++ scope operator
// inside a message argument must not turn into two selector colons.
// Read both tokens from the C++ tree, including inside recovered nodes.
fn objc_source(root: Node, src: &[u8]) -> Vec<u8> {
    let mut out = src.to_vec();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.ty() == b"raw_string_literal" && n.start() < n.end() {
            blank(&mut out[n.start()..n.end()]);
            out[n.start()] = b'0';
        } else {
            if n.ty() == b"qualified_identifier" {
                for token in n.all_children() {
                    if token.ty() == b"::" && token.start() < token.end() {
                        blank(&mut out[token.start()..token.end()]);
                        out[token.start()] = b'.';
                    }
                }
            }
            stack.extend(n.children());
        }
    }
    out
}

// [receiver a:x b:y] becomes (receiver  ,x  ,y). Keeping the receiver
// and arguments lets the C++ tree see calls nested in a message. The
// selector itself is read only from the original Objective-C tree.
fn project_send(n: Node, out: &mut [u8]) {
    let children = n.all_children();
    let mut receiver = true;
    let mut argument = false;
    for c in children {
        match c.ty() {
            b"[" => out[c.start()] = b'(',
            b"]" => out[c.start()] = b')',
            b":" => {
                out[c.start()] = b',';
                argument = true;
            }
            b"comment" => {}
            _ if receiver => receiver = false,
            _ if argument => argument = false,
            b"identifier" => blank(&mut out[c.start()..c.end()]),
            _ => {}
        }
    }
}

// Interface and method headers are checked by the Objective-C grammar.
// An error in a body may just be C++ syntax, so keep that body for the
// C++ grammar to check. Never hide a missing delimiter in a blanked span.
fn project(
    root: Node,
    src: &[u8],
    objc_view: &[u8],
    out: &mut [u8],
    blocks: &mut HashMap<usize, Node>,
) -> Option<Node> {
    let mut bad = None;
    let mut stack = vec![(root, false)];
    while let Some((n, mut hidden)) = stack.pop() {
        match n.ty() {
            b"class_interface"
            | b"protocol_declaration"
            | b"class_declaration"
            | b"protocol_forward_declaration"
            | b"compatibility_alias_declaration" => {
                if n.has_error() {
                    bad.get_or_insert(n);
                }
                blank(&mut out[n.start()..n.end()]);
                continue;
            }
            b"class_implementation" | b"category_implementation" => {
                blank(&mut out[n.start()..n.end()]);
                hidden = true;
            }
            b"compound_statement" | b"function_definition" if hidden => {
                out[n.start()..n.end()].copy_from_slice(n.text(src));
                hidden = false;
            }
            _ if hidden => {
                if n.ty() == b"ERROR" || unsafe { ts_node_is_missing(n) } {
                    bad.get_or_insert(n);
                }
            }
            b"message_expression" if !n.has_error() => project_send(n, out),
            // A complete Objective-C block is one expression in its C++
            // surroundings. Walk the original block at that expression's
            // position. Leave any masked C++ syntax to the native parser.
            b"block_literal" if !n.has_error() && n.text(src) == n.text(objc_view) => {
                blocks.insert(n.start(), n);
                blank(&mut out[n.start()..n.end()]);
                out[n.start()] = b'0';
                continue;
            }
            // A block parameter has the same binding shape as a function
            // pointer. Keep the original signature for the symbol record.
            b"block_pointer_declarator" if !n.has_error() => {
                for token in n.all_children() {
                    if token.ty() == b"^" {
                        out[token.start()] = b'*';
                    }
                }
            }
            b"type_qualifier"
                if matches!(
                    n.text(src),
                    b"__block" | b"_Nullable" | b"_Nonnull" | b"_Null_unspecified"
                ) =>
            {
                blank(&mut out[n.start()..n.end()]);
            }
            // The grammar places @autoreleasepool inside a compound
            // statement. Keep the braces and every expression in its body.
            b"@autoreleasepool" | b"@finally" => blank(&mut out[n.start()..n.end()]),
            // try/finally without a handler is two ordinary blocks in
            // this view. With handlers, keep the native catch scopes.
            b"try_statement" => {
                let children = n.all_children();
                let handlers = children.iter().any(|c| c.ty() == b"catch_clause");
                if let Some(keyword) = children
                    .iter()
                    .find(|c| c.ty() == b"@try" && c.start() < c.end())
                {
                    if handlers {
                        out[keyword.start()] = b' ';
                    } else {
                        blank(&mut out[keyword.start()..keyword.end()]);
                    }
                }
            }
            b"@throw" | b"@catch" if n.start() < n.end() => out[n.start()] = b' ',
            b"for_statement" => {
                // Fast enumeration has a range expression and a binding.
                if let Some(token) = n
                    .all_children()
                    .iter()
                    .find(|c| c.ty() == b"in" && c.start() < c.end())
                {
                    blank(&mut out[token.start()..token.end()]);
                    out[token.start()] = b':';
                }
            }
            b"@synchronized" if n.end() >= n.start() + 2 => {
                // Retain both the lock expression and the following block.
                blank(&mut out[n.start()..n.end()]);
                out[n.start()..n.start() + 2].copy_from_slice(b"if");
            }
            // Keep expressions in boxed values and collection literals.
            // Their punctuation becomes a C++ initializer list, so calls
            // in keys, values and array elements keep their byte offsets.
            b"array_literal" | b"dictionary_literal" | b"dictionary_pair" | b"at_expression"
                if !n.has_error() =>
            {
                for c in n.all_children() {
                    let replacement = match c.ty() {
                        b"@" => b' ',
                        b"@[" | b"@{" | b"[" | b"{" => b'{',
                        b"]" | b"}" => b'}',
                        b":" => b',',
                        _ => continue,
                    };
                    blank(&mut out[c.start()..c.end()]);
                    out[c.start()] = replacement;
                }
            }
            b"string_literal" if n.text(src).starts_with(b"@") => out[n.start()] = b' ',
            b"selector_expression" | b"encode_expression" | b"available_expression"
                if !n.has_error() =>
            {
                blank(&mut out[n.start()..n.end()]);
                out[n.start()] = b'0';
                continue;
            }
            _ => {}
        }
        stack.extend(n.all_children().into_iter().rev().map(|c| (c, hidden)));
    }
    bad
}

fn objc_declarations(
    root: Node,
    src: &[u8],
    facts: &mut Facts,
    entities: &mut Vec<Entity>,
    recover: bool,
) -> bool {
    // A leading attribute or qualifier can move the first byte in the
    // C++ view. Match the end of a complete body as well as its start.
    let (starts, ends): (HashSet<_>, HashSet<_>) = if recover {
        entities
            .iter()
            .map(|e| (e.source_start_byte, e.source_end_byte))
            .unzip()
    } else {
        Default::default()
    };
    let out = secondary::walk(root, src, Language::ObjectiveC);
    for row in &out.rows {
        // The Objective-C grammar accepts even an empty C++ class as a
        // function_definition. Require a complete callable declarator.
        if recover
            && row.kind == Kind::Function
            && !row.node.has_error()
            && !starts.contains(&row.node.start())
            && !ends.contains(&row.node.end())
            && row
                .node
                .field(b"declarator")
                .and_then(|d| binding(d, src, true))
                .is_some_and(|(_, callable)| callable)
        {
            let mut e = metadata(row, &out.names, src);
            e.parameter_names = parameter_names(row.node, src);
            e.signature_types = signature_types(row.node, src);
            entities.push(e);
            continue;
        }
        if !matches!(
            row.node.ty(),
            b"class_interface"
                | b"class_implementation"
                | b"protocol_declaration"
                | b"method_definition"
        ) {
            continue;
        }
        let mut e = metadata(row, &out.names, src);
        if row.node.ty() == b"class_interface" {
            let tokens = row.node.all_children();
            let mut base = tokens.iter().skip_while(|t| t.ty() != b":").skip(1);
            if let Some(name) = base
                .find(|t| t.ty() != b"comment")
                .filter(|t| t.ty() == b"identifier")
            {
                facts
                    .superclasses
                    .push((e.name.clone(), text(*name, src).into()));
            }
        }
        if row.kind == Kind::Class {
            // A C++ value may be an instance variable, visible in instance
            // methods in a separate @implementation of the same class.
            let mut pending: Vec<_> = row
                .node
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"instance_variables")
                .collect();
            while let Some(n) = pending.pop() {
                if n.ty() != b"struct_declaration" {
                    pending.extend(n.children());
                    continue;
                }
                let children = n.children();
                let Some(ty) = children.iter().find(|c| c.ty() == b"type_identifier") else {
                    continue;
                };
                for d in children.iter().filter(|c| c.ty() == b"struct_declarator") {
                    if let Some((name, false)) = binding(*d, src, false) {
                        facts
                            .ivars
                            .entry(e.name.clone())
                            .or_default()
                            .insert(name, text(*ty, src).into());
                    }
                }
            }
        }
        if row.kind == Kind::Method {
            e.parameter_names = parameter_names(row.node, src);
            e.signature_types = signature_types(row.node, src);
        }
        facts.objc_starts.insert(e.source_start_byte);
        entities.push(e);
    }
    out.exceeded
}

pub(crate) fn parse(file: &File) -> Parsed {
    let src = &file.content;
    let mut parsed = Parsed::default();
    let mut facts = Facts::default();
    let timeout = || {
        diagnostic(
            &file.path,
            "E_PARSE_TIMEOUT",
            "tree-sitter parse exceeded 5s".into(),
        )
    };
    let mut cpp = Parser::new(unsafe { tree_sitter_cpp() });
    let Some(mut tree) = cpp.parse(src) else {
        parsed.failures.push(timeout());
        return parsed;
    };
    let first = unsafe { ts_tree_root_node(tree.0) };
    let mut objc_tree = None;
    let mut blocks = HashMap::new();
    if first.has_error() {
        let masked = objc_source(first, src);
        objc_tree = Parser::new(unsafe { tree_sitter_objc() }).parse(&masked);
        if let Some(objc_tree) = &objc_tree {
            let objc = unsafe { ts_tree_root_node(objc_tree.0) };
            let mut view = src.clone();
            if let Some(error) = project(objc, src, &masked, &mut view, &mut blocks) {
                parsed.failures.push(diagnostic(
                    &file.path,
                    "E_PARSE_ERROR",
                    syntax_errors(error, src, 0),
                ));
            }
            if view != *src {
                if let Some(projected) = cpp.parse(&view) {
                    tree = projected;
                } else {
                    parsed.failures.push(timeout());
                }
            }
        } else {
            // The first C++ tree can still contain readable declarations.
            parsed.failures.push(timeout());
        }
    }
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut exceeded = walk(root, src, true, &mut parsed.entities);
    // Block nodes used by native_calls borrow the Objective-C tree.
    if let Some(tree) = &objc_tree {
        let objc = unsafe { ts_tree_root_node(tree.0) };
        facts.objc = objc::facts_from_tree(objc, &String::from_utf8_lossy(src), false);
        exceeded |= objc_declarations(
            objc,
            src,
            &mut facts,
            &mut parsed.entities,
            root.has_error(),
        );
    }
    order::sort(&mut parsed.entities);
    native_calls(root, src, &blocks, &mut facts);
    parsed.objcpp = Some(Box::new(facts));
    if root.has_error() && parsed.failures.is_empty() {
        parsed.failures.push(diagnostic(
            &file.path,
            "E_PARSE_ERROR",
            syntax_errors(root, src, 0),
        ));
    } else if exceeded {
        parsed.failures.push(diagnostic(
            &file.path,
            "E_PARSE_DEPTH_EXCEEDED",
            format!("AST nesting exceeded the {LIMIT}-level walk limit"),
        ));
    }
    parsed
}

#[cfg(test)]
mod tests;
