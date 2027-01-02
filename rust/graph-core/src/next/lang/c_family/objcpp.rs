//! Objective-C++ uses both bundled grammars. The Objective-C tree owns
//! interfaces, implementations, selectors and sends. In the C++ view those
//! declarations give way to their method bodies, at their original offsets.
//! Prefer the C++ walk for native declarations. On partial input a complete
//! Objective-C function declarator can recover a missing definition.
use super::*;
use std::collections::{HashMap, HashSet};
#[path = "native.rs"]
mod native;
#[path = "objcpp_recovery.rs"]
mod recovery;
use native::native_calls;
pub(crate) use native::{Declaration, Parameters};

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Facts {
    pub objc: objc::Facts,
    pub objc_starts: HashSet<usize>,
    pub superclasses: Vec<(String, String)>,
    pub calls: Vec<Call>,
    // C++ symbol names omit the enclosing namespace. Keep the parsed owner
    // separate from the public names, including for out-of-line definitions.
    pub scopes: HashMap<usize, String>,
    // Only class definitions have field maps.
    pub fields: HashMap<String, HashMap<String, Field>>,
    bases: HashMap<String, native::Base>,
    // Namespace blocks can reopen. Unlike class fields, these values
    // become visible only at their point of declaration.
    namespace_values: HashMap<String, HashMap<String, NamespaceValue>>,
    // First declaration of each type by owner, including forward declarations.
    pub types: HashMap<String, HashMap<String, usize>>,
    pub prototypes: HashMap<String, HashMap<String, Prototype>>,
    // Only a call inside the declaring block can refer to these declarations.
    block_prototypes: Vec<(String, Prototype)>,
    // A using-declaration introduces the name here, but the definition
    // and any matching prototype still belong to the imported scope.
    pub imports: HashMap<String, Vec<UsingDeclaration>>,
    // Unlike a using-declaration, a directive nominates a namespace. Its
    // visible members are determined at each use, including after reopening.
    pub directives: HashMap<String, Vec<UsingDirective>>,
    // An unnamed namespace is implicitly imported by its parent, but
    // declarations in the parent still take priority in qualified lookup.
    anonymous: HashMap<String, String>,
    // Inline children contribute even to qualified lookup with a direct hit.
    inline_namespaces: HashMap<String, Vec<String>>,
    pub parameters: HashMap<usize, Parameters>,
    pub exported: HashSet<usize>,
    // Even an ivar without a named receiver type hides an outer function.
    ivars: HashMap<String, HashMap<String, Option<String>>>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct UsingDeclaration {
    pub scope: String,
    pub owner: String,
    pub start: usize,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct UsingDirective {
    pub owner: Option<String>,
    pub start: usize,
    pub block_end: Option<usize>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Prototype {
    pub start: usize,
    pub parameters: Option<Parameters>,
    pub external: bool,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Field {
    // Resolve a field in its declaring scope, before any later directives.
    ty: Option<(String, usize)>,
    is_static: bool,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct NamespaceValue {
    start: usize,
    ty: Option<String>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
enum BlockBinding {
    Local {
        scope: String,
        prototype: Option<usize>,
    },
    Import(UsingDeclaration),
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Call {
    pub at: usize,
    pub name: String,
    pub owner: Option<String>,
    // A bare call can find a member before reaching an enclosing local.
    block: Option<BlockBinding>,
    // File-level initializers have no caller symbol to supply a lexical scope.
    pub initializer_scope: Option<String>,
}

fn blank(bytes: &mut [u8]) {
    for b in bytes {
        if !matches!(*b, b'\n' | b'\r') {
            *b = b' ';
        }
    }
}

// The two trees share byte offsets. Method headers and block literals
// belong to the Objective-C tree, qualified type names to the C++ tree.
#[derive(Default)]
struct Embedded {
    bodies: HashMap<usize, Node>,
    qualified: HashMap<usize, String>,
}

impl Embedded {
    fn type_name(&self, name: Node, src: &[u8]) -> String {
        self.qualified
            .get(&name.start())
            .cloned()
            .unwrap_or_else(|| text(name, src).into())
    }
}

fn objc_source(root: Node, src: &[u8], embedded: &mut Embedded, recover: bool) -> Vec<u8> {
    let mut out = src.to_vec();
    let mut stack = vec![root];
    let mut previous: Option<Node> = None;
    let mut separator: Option<Node> = None;
    while let Some(n) = stack.pop() {
        // The Objective-C grammar treats brackets inside a C struct as
        // array declarators. Expose the C++ member bodies in a block in
        // this view only. The native parse still checks the whole struct.
        if n.ty() == b"struct_specifier" {
            if let Some(body) = n.field(b"body").filter(|b| b.has_error()) {
                blank(&mut out[n.start()..body.start()]);
                stack.push(body);
                continue;
            }
        }
        match n.ty() {
            b"comment" => continue,
            b"optional_parameter_declaration" if recover => {
                recovery::parameter_default(n, &mut out);
                stack.extend(n.all_children().into_iter().rev());
                continue;
            }
            b"raw_string_literal" if n.start() < n.end() => {
                blank(&mut out[n.start()..n.end()]);
                out[n.start()] = b'0';
            }
            // In a recovered method header, :: and both identifiers
            // can be siblings under ERROR. Read the parsed tokens in order.
            // Leave a dangling :: intact so it still produces a diagnostic.
            // A recovered C++ lambda capture may insert a missing :: in
            // [[Class method] send]. Never erase the real Objective-C
            // receiver for a synthetic separator without source bytes.
            b"::" if !recover || n.text(src) == b"::" => {
                separator = Some(n);
                continue;
            }
            b"identifier" | b"type_identifier" | b"namespace_identifier" | b"field_identifier"
                if n.start() < n.end() =>
            {
                if let Some(op) = separator.take() {
                    blank(&mut out[op.start()..op.end()]);
                    if let Some(part) = previous {
                        // Show the last name to the Objective-C grammar.
                        // Trivia between components is not part of the type.
                        blank(&mut out[part.start()..part.end()]);
                        let mut path = embedded
                            .qualified
                            .remove(&part.start())
                            .unwrap_or_else(|| text(part, src).into());
                        path.push_str("::");
                        path.push_str(text(n, src));
                        embedded.qualified.insert(n.start(), path);
                    }
                }
                previous = Some(n);
                continue;
            }
            _ => {
                let children = n.all_children();
                if !children.is_empty() {
                    stack.extend(children.into_iter().rev());
                    continue;
                }
            }
        }
        previous = None;
        separator = None;
    }
    out
}

// The Objective-C grammar recovers a C++ reference as a trailing error
// in a method type. Accept only one parsed reference token after a complete
// type. Reparse the view so any other errors still reach the diagnostic.
fn project_references(root: Node, view: &mut [u8]) -> bool {
    let mut changed = false;
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if !n.has_error() {
            continue;
        }
        if n.ty() != b"method_type" {
            stack.extend(n.children());
            continue;
        }
        let mut parts = n.children();
        parts.retain(|c| c.ty() != b"comment");
        let [ty, error] = parts.as_slice() else {
            continue;
        };
        if ty.ty() == b"type_name"
            && !ty.has_error()
            && error.ty() == b"ERROR"
            && matches!(error.all_children().as_slice(), [t] if matches!(t.ty(), b"&" | b"&&"))
        {
            blank(&mut view[error.start()..error.end()]);
            changed = true;
        }
    }
    changed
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
    embedded: &mut HashMap<usize, Node>,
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
            b"method_definition" if hidden => {
                if let Some(body) = n
                    .children()
                    .into_iter()
                    .find(|c| c.ty() == b"compound_statement")
                {
                    embedded.insert(body.start(), n);
                }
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
                embedded.insert(n.start(), n);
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
    embedded: &Embedded,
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
    let out = secondary::walk::<secondary::ObjectiveC>(root, src);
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
                let ty = children.iter().find(|c| c.ty() == b"type_identifier");
                for d in children.iter().filter(|c| c.ty() == b"struct_declarator") {
                    if let Some((name, false)) = binding(*d, src, false) {
                        facts
                            .ivars
                            .entry(e.name.clone())
                            .or_default()
                            .insert(name, ty.map(|t| embedded.type_name(*t, src)));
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
    parse_view(file, true)
}

fn parse_view(file: &File, recover: bool) -> Parsed {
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
    // Preserve the original bytes for positions and signatures. Both views,
    // including method bodies restored by project, must see the same branches.
    let mut native = mask::mask(&crate::syntax::mask::objc(src), true);
    let grammar = unsafe { tree_sitter_cpp() };
    let mut cpp = Parser::new(grammar);
    let Some(mut tree) = cpp.parse(&native) else {
        parsed.failures.push(timeout());
        return parsed;
    };
    let first = unsafe { ts_tree_root_node(tree.0) };
    let mut objc_tree = None;
    let mut embedded = Embedded::default();
    if first.has_error() {
        let mut masked = objc_source(first, &native, &mut embedded, recover);
        if recover {
            recovery::range_loops(&native, &mut masked);
        }
        let objc_grammar = unsafe { tree_sitter_objc() };
        let mut parser = Parser::new(objc_grammar);
        objc_tree = parser.parse(&masked);
        let mut recovered_types = false;
        if let Some(tree) = &objc_tree {
            let objc = unsafe { ts_tree_root_node(tree.0) };
            // A declaration macro with a pointer argument may be an error
            // around a function declarator in C++, but a whole call in
            // Objective-C. Prove its type positions from the original
            // directives, then replace the same ranges in both views.
            if native != *src && src.contains(&b'#') {
                if let Some(raw) = Parser::new(grammar).parse(src) {
                    let directives = Some((unsafe { ts_tree_root_node(raw.0) }, src.as_slice()));
                    let mut types = macros::type_arguments(first, &native, grammar, directives);
                    if objc.has_error() {
                        types.extend(macros::type_arguments(
                            objc,
                            &masked,
                            objc_grammar,
                            directives,
                        ));
                    }
                    if !types.is_empty() {
                        macros::apply(&mut native, &types);
                        macros::apply(&mut masked, &types);
                        recovered_types = true;
                    }
                }
            }
            if project_references(objc, &mut masked) || recovered_types {
                if let Some(reparsed) = parser.parse(&masked) {
                    objc_tree = Some(reparsed);
                } else {
                    parsed.failures.push(timeout());
                }
            }
        }
        if let Some(objc_tree) = &objc_tree {
            let objc = unsafe { ts_tree_root_node(objc_tree.0) };
            let mut view = native.clone();
            if let Some(error) = project(objc, &native, &masked, &mut view, &mut embedded.bodies) {
                parsed.failures.push(diagnostic(
                    &file.path,
                    "E_PARSE_ERROR",
                    syntax_errors(error, src, 0),
                ));
            }
            if recovered_types || view != native {
                if let Some(projected) = cpp.parse(&view) {
                    tree = projected;
                    let root = unsafe { ts_tree_root_node(tree.0) };
                    if recover && recovery::member_semicolons(root, &mut view) {
                        if let Some(reparsed) = cpp.parse(&view) {
                            tree = reparsed;
                        } else {
                            parsed.failures.push(timeout());
                        }
                    }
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
    // Block and method nodes used by native_calls borrow the Objective-C tree.
    if let Some(tree) = &objc_tree {
        let objc = unsafe { ts_tree_root_node(tree.0) };
        facts.objc = objc::facts_from_tree(objc, &String::from_utf8_lossy(src), false);
        exceeded |= objc_declarations(
            objc,
            src,
            &embedded,
            &mut facts,
            &mut parsed.entities,
            root.has_error(),
        );
    }
    order::sort(&mut parsed.entities);
    native_calls(root, src, &embedded, &mut facts);
    parsed.objcpp = Some(Box::new(facts));
    if root.has_error() && parsed.failures.is_empty() {
        parsed.failures.push(diagnostic(
            &file.path,
            "E_PARSE_ERROR",
            syntax_errors(root, src, 0),
        ));
    }
    if exceeded {
        if let Some(error) = parsed
            .failures
            .iter_mut()
            .find(|f| f.code == "E_PARSE_ERROR")
        {
            error.detail.push_str(&format!("; AST nesting also exceeded the {LIMIT}-level walk limit, so declarations nested deeper than that were not extracted"));
        } else {
            parsed.failures.push(diagnostic(
                &file.path,
                "E_PARSE_DEPTH_EXCEEDED",
                format!("AST nesting exceeded the {LIMIT}-level walk limit; declarations nested deeper than that were not extracted"),
            ));
        }
    }
    parsed
}

#[cfg(test)]
#[path = "../../../syntax/c_family/objcpp/tests.rs"]
mod tests;
