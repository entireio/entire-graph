//! Inputs observable by another JS/TS module. The caller also checks the
//! declaration table (including locations) and the module search context.
//! The owner always checks its exact bytes, even for a local implementation edit.
use super::{File, Node};
use sha2::{Digest, Sha256};

pub(crate) fn export_stamp(file: &File) -> Option<[u8; 32]> {
    super::projection(file)?.surface
}

// Work on the declaration tree while it is live. Spans between omitted
// expressions cover imports, forwarding lists, loader arguments, CommonJS
// writes, class initializers, decorators and assignment order verbatim.
// Do not generalize this to stripping function bodies: even a nested write
// can invalidate an exported instance, and require() can change script scope.
pub(super) fn surface(root: Node, src: &[u8]) -> Option<[u8; 32]> {
    if root.has_error() || root.ty() != b"program" {
        return None;
    }
    let statements = root.children();
    let end = statements.last()?.end();
    let tail = src.get(end..)?;
    // Require a real line terminator beyond the final syntax node. Keep
    // comments, template text, escaped newlines and any masked suffix.
    let end = if tail.starts_with(b"\n") && tail.iter().all(|&b| b == b'\n') {
        end + 1
    } else {
        src.len()
    };
    let mut h = Sha256::new();
    let mut start = 0;
    for stmt in statements {
        let decl = if stmt.ty() == b"export_statement" {
            let Some(decl) = stmt.field(b"declaration") else {
                continue;
            };
            decl
        } else {
            stmt
        };
        if decl.ty() != b"function_declaration" {
            continue;
        }
        let body = decl.field(b"body")?;
        for statement in body.children() {
            if statement.ty() != b"return_statement" {
                continue;
            }
            let values = statement.children();
            let [value] = values.as_slice() else { continue };
            if !numeric_expression(*value, src, 0) {
                continue;
            }
            let preceding = src.get(start..value.start())?;
            h.update((preceding.len() as u64).to_le_bytes());
            h.update(preceding);
            // Preserve byte locations for everything that follows.
            h.update(((value.end() - value.start()) as u64).to_le_bytes());
            start = value.end();
        }
    }
    let rest = src.get(start..end)?;
    h.update((rest.len() as u64).to_le_bytes());
    h.update(rest);
    Some(h.finalize().into())
}

// Keep expressions with identifiers, strings, calls, bigint values, type
// assertions, comments and recovery nodes. Only local numeric computation
// is invisible to the module, type and receiver readers.
fn numeric_expression(node: Node, src: &[u8], depth: u8) -> bool {
    if depth > 16 {
        return false;
    }
    match node.ty() {
        b"number" => node.text(src).iter().all(u8::is_ascii_digit),
        b"parenthesized_expression" | b"binary_expression" | b"unary_expression" => {
            let children = node.children();
            !children.is_empty()
                && children
                    .into_iter()
                    .all(|n| numeric_expression(n, src, depth + 1))
                && node
                    .text(src)
                    .iter()
                    .all(|b| b.is_ascii_digit() || b" ()+-*/%~^&|".contains(b))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{project, Scan};
    use super::*;

    fn stamp(src: &str) -> Option<[u8; 32]> {
        let mut file = File {
            language: "TypeScript".into(),
            path: "provider.ts".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        };
        let tree = Scan::parse_tree(&file, None)?;
        project(&mut file, &tree);
        export_stamp(&file)
    }

    #[test]
    fn script_module_stamp_preserves_nonlocal_inputs() {
        let base = stamp("export function f() { return 2 + 3; }\n");
        assert!(base.is_some());
        assert_eq!(base, stamp("export function f() { return 4 * 5; }\n\n"));
        for (left, right) in [
            ("export { x } from './a'", "export { x } from './b'"),
            ("module.exports = east", "module.exports = west"),
            ("export const x = new A()", "export const x = new B()"),
            (
                "export function f() { return east(); }",
                "export function f() { return west(); }",
            ),
            ("export const x = `a\n`", "export const x = `a\n\n`"),
        ] {
            let a = stamp(left).expect("clean module");
            let b = stamp(right).expect("clean module");
            assert_ne!(a, b);
        }
        assert!(stamp("export function f( {").is_none());
    }
}
