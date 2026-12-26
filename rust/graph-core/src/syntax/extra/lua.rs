//! Promote a file-local table only when a direct function member or
//! file return identifies the binding. Luau uses the same projected tree.
use super::*;
use std::collections::HashMap;

pub(super) const MEMBER: u32 = 1 << 29;

// The grammar flattens `return t.x` and `return t[k]` into siblings.
// Keep the punctuation that distinguishes them from a bare return.
fn tokens(n: Node) -> Vec<Node> {
    n.all_children()
        .into_iter()
        .filter(|c| c.ty() != b"comment")
        .collect()
}

fn single(mut nodes: &[Node]) -> Option<Node> {
    while let [left, inner @ .., right] = nodes {
        if left.ty() != b"left_paren" || right.ty() != b"right_paren" {
            return None;
        }
        nodes = inner;
    }
    let [node] = nodes else { return None };
    Some(*node)
}

fn identifier(n: Node, src: &[u8]) -> Option<&[u8]> {
    (n.ty() == b"identifier")
        .then(|| trim(n.text(src)))
        .filter(|s| !s.is_empty())
}

// A computed key or a dotted string cannot name a direct dotted member.
fn string_key(n: Node, src: &[u8]) -> Option<&[u8]> {
    if n.ty() != b"string" {
        return None;
    }
    let [quote @ (b'\'' | b'"'), key @ .., end] = trim(n.text(src)) else {
        return None;
    };
    (quote == end
        && key.first().is_some_and(|c| !c.is_ascii_digit())
        && key.iter().all(|c| *c == b'_' || c.is_ascii_alphanumeric()))
    .then_some(key)
}

fn member(out: &mut Declarations, table: usize, key: &[u8], function: Node) {
    out.rows[table].flags &= !SCOPE_ONLY;
    out.emit(function, Kind::Function, Some(table), key, MEMBER);
}

fn fields(expr: Node, src: &[u8], out: &mut Declarations, table: usize) {
    let Some(list) = expr.child(b"fieldlist") else {
        return;
    };
    for field in list.children().into_iter().filter(|f| f.ty() == b"field") {
        let key = field
            .field(b"name")
            .and_then(|n| identifier(n, src))
            .or_else(|| field.field(b"key").and_then(|n| string_key(n, src)));
        if let (Some(key), Some(function)) = (key, field.function_value()) {
            member(out, table, key, function);
        }
    }
}

fn assignment<'a>(
    stmt: Node,
    src: &'a [u8],
    out: &mut Declarations,
    tables: &mut HashMap<&'a [u8], usize>,
) {
    let children = tokens(stmt);
    let local = children.first().is_some_and(|c| c.ty() == b"local");
    let mut sides = children.splitn(2, |c| c.ty() == b"=");
    let targets = sides.next().unwrap_or_default();
    let multiple = targets.iter().any(|c| c.ty() == b",");
    let mut values = sides.next().unwrap_or_default().split(|c| c.ty() == b",");
    for target in targets.iter().filter(|c| c.ty() == b"variable_declarator") {
        let value = values.next().and_then(single).filter(|_| !stmt.has_error());
        let path = tokens(*target);
        let Some(name) = path.first().and_then(|id| identifier(*id, src)) else {
            continue;
        };
        if path.len() == 1 {
            // A bare assignment or another local ends the old binding.
            tables.remove(name);
            let Some(expr) = value.filter(|n| local && n.ty() == b"tableconstructor") else {
                continue;
            };
            // Avoid overlapping spans for simultaneous local bindings.
            let node = if multiple { *target } else { stmt };
            let table = out.emit(node, Kind::Module, None, name, SCOPE_ONLY);
            tables.insert(name, table);
            fields(expr, src, out, table);
        } else if let (Some(&table), Some(function)) =
            (tables.get(name), value.filter(|n| n.ty() == b"function"))
        {
            let key = match path.as_slice() {
                [_, dot, id] if dot.ty() == b"." => identifier(*id, src),
                [_, l, key, r] if l.ty() == b"[" && r.ty() == b"]" => string_key(*key, src),
                _ => None,
            };
            if let Some(key) = key {
                member(out, table, key, function);
            }
        }
    }
}

pub(super) fn modules(root: Node, src: &[u8], out: &mut Declarations) {
    let mut tables = HashMap::new();
    let original = out.rows.len();
    for stmt in root.children() {
        match stmt.ty() {
            b"variable_declaration" => assignment(stmt, src, out, &mut tables),
            b"function_statement" => {
                let Some(name) = stmt.field(b"name") else {
                    continue;
                };
                if let Some(id) = identifier(name, src) {
                    tables.remove(id);
                    continue;
                }
                let parts = tokens(name);
                let [base, op, key] = parts.as_slice() else {
                    continue;
                };
                if !matches!(op.ty(), b"table_dot" | b"table_colon")
                    || key.ty() != b"identifier"
                    || name.has_error()
                {
                    continue;
                }
                let Some(&table) = identifier(*base, src).and_then(|id| tables.get(id)) else {
                    continue;
                };
                // The ordinary walk already emitted this declaration in source
                // order. Keep its kind, qualified name and compound ID.
                if let Ok(i) =
                    out.rows[..original].binary_search_by_key(&stmt.start(), |row| row.node.start())
                {
                    out.rows[table].flags &= !SCOPE_ONLY;
                    out.rows[i].flags |= MEMBER;
                }
            }
            b"module_return_statement" if !stmt.has_error() => {
                let children = tokens(stmt);
                let Some((_, values)) = children.split_first() else {
                    continue;
                };
                for value in values.split(|c| c.ty() == b",") {
                    if let Some(&table) = single(value)
                        .and_then(|id| identifier(id, src))
                        .and_then(|id| tables.get(id))
                    {
                        out.rows[table].flags &= !SCOPE_ONLY;
                    }
                }
            }
            _ => {}
        }
    }
    if original != out.rows.len() {
        out.rows.sort_by_key(|r| r.node.start());
    }
}
