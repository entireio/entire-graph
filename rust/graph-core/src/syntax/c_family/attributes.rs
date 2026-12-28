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

// The scanner records the first source line as the signature. Only consult
// the grammar if a function has room for an extra word before its name.
pub(super) fn candidate(signature: &str) -> bool {
    let Some((prefix, _)) = signature.split_once('(') else {
        return false;
    };
    let mut words = prefix.split_ascii_whitespace().rev();
    words.nth(1).is_some_and(|word| !keyword(word)) && words.next().is_some()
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
