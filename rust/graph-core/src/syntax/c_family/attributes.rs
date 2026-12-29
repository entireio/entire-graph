//! Annotations before a C function or between its return type and declarator.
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

// Some standalone annotations are blanked by the dialect mask. Others
// survive as a separate error immediately before a complete definition.
// Only consider that file-scope gap, never a statement in a function body.
fn prefix(line: &[u8]) -> bool {
    let Ok(line) = std::str::from_utf8(line.trim_ascii()) else {
        return false;
    };
    let name = if let Some((name, args)) = line.split_once('(') {
        let Some(args) = args.strip_suffix(')') else {
            return false;
        };
        if args.contains(['(', ')', ';', '{', '}']) {
            return false;
        }
        name.trim_end()
    } else {
        line
    };
    name.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
        && name.bytes().all(|c| c == b'_' || c.is_ascii_alphanumeric())
        && !keyword(name)
}

pub(super) fn prefix_error(error: Node, next: Option<&Node>, src: &[u8]) -> bool {
    if !error.has_error()
        || !next.is_some_and(|n| n.ty() == b"function_definition" && n.field(b"type").is_some())
    {
        return false;
    }
    // After another definition the grammar can insert a semicolon instead
    // of wrapping the prefix in ERROR. No other recovery is safe to ignore.
    if error.ty() == b"expression_statement" {
        let parts = error.all_children();
        let [call, semi] = parts.as_slice() else {
            return false;
        };
        if call.ty() != b"call_expression"
            || call.has_error()
            || semi.ty() != b";"
            || !unsafe { ts_node_is_missing(*semi) }
        {
            return false;
        }
    } else if error.ty() != b"ERROR" {
        return false;
    }
    error.text(src).contains(&b'(') && prefix(error.text(src))
}

pub(super) fn prefixes(root: Node, src: &[u8]) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let nodes = root.children();
    let mut start = 0;
    for (i, &node) in nodes.iter().enumerate() {
        let recovered = prefix_error(node, nodes.get(i + 1), src);
        if recovered || node.ty() == b"function_definition" {
            // Only the suffix adjacent to the declaration can be a masked
            // prefix. Stop at directives (including #endif) and never take
            // the last physical line of a continued directive.
            let mut lines = src[start..node.start()].rsplit(|&b| b == b'\n').peekable();
            let mut end = node.start();
            let first = ranges.len();
            while let Some(line) = lines.next() {
                let at = end - line.len();
                if lines
                    .peek()
                    .is_some_and(|prev| prev.trim_ascii_end().ends_with(b"\\"))
                {
                    break;
                }
                if !line.trim_ascii().is_empty() {
                    if !prefix(line) {
                        break;
                    }
                    ranges.push(at..end);
                }
                end = at.saturating_sub(1);
            }
            ranges[first..].reverse();
            if recovered {
                ranges.push(node.start()..node.end());
            }
        }
        start = node.end();
    }
    ranges
}

// Keep all source offsets stable for name lines, body boundaries and calls.
// Only allocate when the tree confirms an annotation on a file-level function.
pub(super) fn project(root: Node, src: &[u8]) -> Option<Vec<u8>> {
    let mut result = None;
    for range in prefixes(root, src) {
        for byte in &mut result.get_or_insert_with(|| src.to_vec())[range] {
            if !matches!(*byte, b'\r' | b'\n') {
                *byte = b' ';
            }
        }
    }
    if !root.has_error() {
        return result;
    }
    for node in root.children() {
        if let Some(error) = annotation(node, src) {
            result.get_or_insert_with(|| src.to_vec())[error.start()..error.end()].fill(b' ');
        }
    }
    result
}

// The grammar mask and macro supplement both recognize directives at the
// start of a physical line. Hide a commented-out marker from both readers,
// leaving the comment itself and all source positions intact.
pub(super) fn directive_source(src: &[u8]) -> Option<Vec<u8>> {
    if !src.contains(&b'#') || !src.windows(2).any(|w| w == b"/*") {
        return None;
    }
    let code = crate::c::strip(src);
    let mut result = None;
    let mut offset = 0;
    for line in src.split(|&b| b == b'\n') {
        let trimmed = line.trim_ascii_start();
        if trimmed.starts_with(b"#") {
            let marker = offset + line.len() - trimmed.len();
            if code[marker] != b'#' {
                result.get_or_insert_with(|| src.to_vec())[marker] = b' ';
            }
        }
        offset += line.len() + 1;
    }
    result
}

// The line scanner already skips directive heads. Mask replacement tokens
// on subsequent lines, keeping comment delimiters for its lexical pass.
pub(super) fn scanner_source(src: &[u8]) -> Option<Vec<u8>> {
    if !src.contains(&b'\\') || !src.contains(&b'#') {
        return None;
    }
    let code = crate::c::strip(src);
    let mut result = None;
    let mut continued = false;
    let mut offset = 0;
    for line in code.split(|&b| b == b'\n') {
        if continued {
            let view = result.get_or_insert_with(|| src.to_vec());
            for (byte, token) in view[offset..].iter_mut().zip(line) {
                if !token.is_ascii_whitespace() {
                    *byte = b' ';
                }
            }
        }
        // A comment can hide a directive head, but stripping a trailing
        // comment must not turn an earlier backslash into a line splice.
        let physical = &src[offset..offset + line.len()];
        continued = (continued || line.trim_ascii_start().starts_with(b"#"))
            && physical.trim_ascii_end().ends_with(b"\\");
        offset += line.len() + 1;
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
    // A call-shaped first line has no return type. A bare annotation
    // can also be the entire first line of a split definition.
    if prefix.trim() == name
        || (signature == prefix
            && signature
                .bytes()
                .all(|b| b == b'_' || b.is_ascii_uppercase() || b.is_ascii_digit()))
    {
        return true;
    }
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
