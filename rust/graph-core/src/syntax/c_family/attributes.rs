//! A bare annotation between a C return type and a function declarator.
//! The C grammar retains both bindings and puts the extra identifier in
//! an ERROR of its own. Never infer a name from the annotation or parameters.
use super::*;

fn function(mut decl: Node) -> Option<Node> {
    for _ in 0..LIMIT {
        match decl.ty() {
            b"pointer_declarator" => decl = decl.field(b"declarator")?,
            b"function_declarator" => {
                let name = decl.field(b"declarator")?;
                return (name.ty() == b"identifier" && name.end() > name.start()).then_some(name);
            }
            _ => return None,
        }
    }
    None
}

pub(super) fn annotation(node: Node, src: &[u8]) -> Option<Node> {
    if !node.has_error() || !matches!(node.ty(), b"function_definition" | b"declaration") {
        return None;
    }
    let ty = node.field(b"type")?;
    let decl = node.field(b"declarator")?;
    if ty.has_error() || decl.has_error() {
        return None;
    }
    if keyword(text(function(decl)?, src)) {
        return None;
    }
    let error = node.children().into_iter().find(|n| n.ty() == b"ERROR")?;
    if error.start() < ty.end() || error.end() > decl.start() {
        return None;
    }
    let children = error.all_children();
    let [id] = children.as_slice() else {
        return None;
    };
    (id.ty() == b"identifier"
        && id.start() == error.start()
        && id.end() == error.end()
        && !keyword(text(*id, src)))
    .then_some(error)
}

// Keep all source offsets stable for name lines, body boundaries and calls.
// Only allocate when the tree confirms an annotation on a file-level function.
pub(super) fn project(root: Node, src: &[u8]) -> Option<Vec<u8>> {
    if !root.has_error() {
        return None;
    }
    let mut result = None;
    for node in root.children() {
        if let Some(error) = annotation(node, src) {
            result.get_or_insert_with(|| src.to_vec())[error.start()..error.end()].fill(b' ');
        }
    }
    result
}

// The scanner knows the name even when the first line ends before it
// or the parameter list. Allow the return type (including a typedef or a
// tag) before looking for an extra identifier. The tree decides its role.
pub(super) fn candidate(signature: &str, name: &str) -> bool {
    let prefix = signature
        .split_once('(')
        .map_or(signature, |(prefix, _)| prefix);
    let mut words = prefix
        .split(|c: char| c.is_ascii_whitespace() || c == '*')
        .filter(|w| !w.is_empty())
        .skip_while(|w| {
            matches!(
                *w,
                "static"
                    | "extern"
                    | "inline"
                    | "const"
                    | "volatile"
                    | "restrict"
                    | "_Noreturn"
                    | "_Atomic"
            )
        });
    if matches!(words.next(), Some("struct" | "union" | "enum")) {
        words.next();
    }
    words.any(|word| word != name && !keyword(word))
}

// Error recovery can label a reserved word as an identifier.
pub(super) fn keyword(word: &str) -> bool {
    matches!(
        word,
        "auto"
            | "break"
            | "case"
            | "char"
            | "const"
            | "continue"
            | "default"
            | "do"
            | "double"
            | "else"
            | "enum"
            | "extern"
            | "float"
            | "for"
            | "goto"
            | "if"
            | "inline"
            | "int"
            | "long"
            | "register"
            | "restrict"
            | "return"
            | "short"
            | "signed"
            | "sizeof"
            | "static"
            | "struct"
            | "switch"
            | "typedef"
            | "union"
            | "unsigned"
            | "void"
            | "volatile"
            | "while"
            | "_Alignas"
            | "_Alignof"
            | "_Atomic"
            | "_Bool"
            | "_Complex"
            | "_Generic"
            | "_Imaginary"
            | "_Noreturn"
            | "_Static_assert"
            | "_Thread_local"
    )
}
