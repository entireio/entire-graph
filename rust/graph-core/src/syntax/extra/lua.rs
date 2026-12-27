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

// Only file-level locals can become modules. A block-local declaration
// temporarily hides a binding, whereas writing to an outer variable ends it.
#[derive(Default)]
struct Bindings<'a> {
    tables: HashMap<&'a [u8], usize>,
    scopes: Vec<Scope<'a>>,
}

#[derive(Default)]
struct Scope<'a> {
    shadows: Vec<(&'a [u8], usize)>,
    writes: HashMap<&'a [u8], usize>,
}

impl<'a> Bindings<'a> {
    fn rebind(&mut self, name: &'a [u8], local: bool) {
        let Some(table) = self.tables.remove(name) else {
            return;
        };
        if let Some(scope) = self.scopes.last_mut() {
            if local {
                scope.shadows.push((name, table));
            } else {
                scope.writes.insert(name, table);
            }
        }
    }

    // Each alternative starts from the same bindings. At the join, a
    // possible write in any branch invalidates the outer table.
    fn next_branch(&mut self) {
        if let Some(scope) = self.scopes.last_mut() {
            self.tables.extend(scope.shadows.drain(..));
            self.tables.extend(&scope.writes);
        }
    }

    fn leave(&mut self) {
        if let Some(scope) = self.scopes.pop() {
            self.tables.extend(scope.shadows);
            for name in scope.writes.keys() {
                self.tables.remove(name);
            }
            if let Some(parent) = self.scopes.last_mut() {
                parent.writes.extend(scope.writes);
            }
        }
    }
}

fn assignment<'a>(stmt: Node, src: &'a [u8], out: &mut Declarations, bindings: &mut Bindings<'a>) {
    let children = tokens(stmt);
    let local = children.first().is_some_and(|c| c.ty() == b"local");
    let mut sides = children.splitn(2, |c| c.ty() == b"=");
    let targets = sides.next().unwrap_or_default();
    let multiple = targets.iter().any(|c| c.ty() == b",");
    let mut values = sides.next().unwrap_or_default().split(|c| c.ty() == b",");
    // All left-hand sides select their tables before any write takes
    // effect, including the second target in T, T.run = nil, function() end.
    let mut writes = Vec::new();
    for target in targets.iter().filter(|c| c.ty() == b"variable_declarator") {
        let value = values.next().and_then(single).filter(|_| !stmt.has_error());
        let path = tokens(*target);
        let Some(name) = path.first().and_then(|id| identifier(*id, src)) else {
            continue;
        };
        if path.len() == 1 {
            writes.push((name, *target, value));
        } else if let (Some(&table), Some(function)) = (
            bindings.tables.get(name),
            value.filter(|n| n.ty() == b"function"),
        ) {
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
    for (name, target, value) in writes {
        bindings.rebind(name, local);
        let Some(expr) =
            value.filter(|n| local && bindings.scopes.is_empty() && n.ty() == b"tableconstructor")
        else {
            continue;
        };
        // Avoid overlapping spans for simultaneous local bindings.
        let node = if multiple { target } else { stmt };
        let table = out.emit(node, Kind::Module, None, name, SCOPE_ONLY | LOCAL);
        bindings.tables.insert(name, table);
        fields(expr, src, out, table);
    }
}

pub(in crate::syntax) fn returned(stmt: Node, src: &[u8]) -> Vec<Option<&[u8]>> {
    if stmt.has_error() {
        return vec![];
    }
    let children = tokens(stmt);
    let Some((_, values)) = children.split_first() else {
        return vec![];
    };
    values
        .split(|c| c.ty() == b",")
        .map(|value| single(value).and_then(|id| identifier(id, src)))
        .collect()
}

pub(super) fn modules(root: Node, src: &[u8], out: &mut Declarations) {
    let mut bindings = Bindings::default();
    let original = out.rows.len();
    let mut stack = vec![root.children().into_iter()];
    while let Some(block) = stack.last_mut() {
        let Some(stmt) = block.next() else {
            stack.pop();
            bindings.leave();
            continue;
        };
        match stmt.ty() {
            b"do_statement" | b"if_statement" | b"while_statement" | b"for_statement"
            | b"repeat_statement" => {
                if stack.len() >= LIMIT as usize {
                    out.exceeded = true;
                    break;
                }
                bindings.scopes.push(Scope::default());
                stack.push(stmt.children().into_iter());
            }
            b"if_else" | b"if_elseif" => {
                // Branches are flat siblings in the Lua grammar.
                bindings.next_branch();
            }
            b"for_numeric" | b"for_generic" => {
                let names = if stmt.ty() == b"for_numeric" {
                    stmt.child(b"identifier").into_iter().collect()
                } else {
                    stmt.child(b"identifier_list")
                        .map(Node::children)
                        .unwrap_or_default()
                };
                for name in names.into_iter().filter_map(|id| identifier(id, src)) {
                    bindings.rebind(name, true);
                }
            }
            b"variable_declaration" => assignment(stmt, src, out, &mut bindings),
            b"function_statement" => {
                let Some(name) = stmt.field(b"name") else {
                    continue;
                };
                if let Some(id) = identifier(name, src) {
                    bindings.rebind(id, stmt.child(b"local").is_some());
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
                let Some(&table) = identifier(*base, src).and_then(|id| bindings.tables.get(id))
                else {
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
            b"module_return_statement" if bindings.scopes.is_empty() => {
                for (index, name) in returned(stmt, src).into_iter().enumerate() {
                    if let Some(&table) = name.and_then(|id| bindings.tables.get(id)) {
                        out.rows[table].flags &= !SCOPE_ONLY;
                        // require receives only the first returned value.
                        if index == 0 {
                            out.rows[table].flags &= !LOCAL;
                        }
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
