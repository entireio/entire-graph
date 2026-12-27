//! Promote a file-local table only when a direct function member or
//! file return identifies the binding. Luau uses the same projected tree.
use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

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
    if !matches!(n.ty(), b"string" | b"string_argument") || n.has_error() {
        return None;
    }
    // The grammar separates the content from both quotes and long brackets.
    let key = n.field(b"content")?.text(src);
    (key.first().is_some_and(|c| !c.is_ascii_digit())
        && key.iter().all(|c| *c == b'_' || c.is_ascii_alphanumeric()))
    .then_some(key)
}

enum BracketKey<'a> {
    Member(&'a [u8]),
    Computed,
    NonMember,
}

fn bracket_key<'a>(expr: &[Node], src: &'a [u8]) -> BracketKey<'a> {
    match single(expr) {
        Some(n) if matches!(n.ty(), b"number" | b"boolean") => BracketKey::NonMember,
        Some(n) if n.ty() == b"string" => match string_key(n, src) {
            Some(key) => BracketKey::Member(key),
            // Escapes may spell an identifier. A plain dotted string cannot.
            None if n.text(src).contains(&b'\\') => BracketKey::Computed,
            None => BracketKey::NonMember,
        },
        _ => BracketKey::Computed,
    }
}

// Members are keyed by declaration end byte. Unlike start lines and names,
// these distinguish successive bindings and survive Luau head projection.
// A reference field exports its target without reparenting that function.
pub(in crate::syntax) type Owners = HashMap<usize, usize>;
pub(in crate::syntax) type Exports = BTreeMap<String, usize>;

// Bound a single join even when it occurs outside a loop. An oversized
// set stays ambiguous through copies and cannot be used as a call target.
const MAX_RECEIVERS: usize = 64;

#[derive(Clone, PartialEq, Eq)]
enum Value {
    Table(usize),
    // Possible receivers invalidate exports but never establish a target.
    Possible(Rc<[usize]>),
    TooMany,
    Function(usize),
    Unknown,
}

impl Value {
    // Accumulate only table identities at a control-flow join. Reuse a
    // shared set when no identities change, including a copy into a fresh
    // binding. Even one possible receiver is not a definite assignment.
    fn include(&mut self, value: Option<&Self>) -> bool {
        let Some(value) = value else { return false };
        if matches!(self, Self::TooMany) {
            return false;
        }
        if matches!(value, Self::TooMany) {
            *self = Self::TooMany;
            return true;
        }
        let old = self.tables();
        let incoming = value.tables();
        if incoming.is_empty() || std::ptr::eq(old, incoming) {
            return false;
        }
        if old.is_empty()
            || (old.len() < incoming.len()
                && old.iter().all(|id| incoming.binary_search(id).is_ok()))
        {
            *self = match value {
                Self::Possible(_) => value.clone(),
                _ => Self::Possible(Rc::from(incoming)),
            };
            return true;
        }
        if incoming.iter().all(|id| old.binary_search(id).is_ok()) {
            return false;
        }
        let mut union = old.to_vec();
        union.extend_from_slice(incoming);
        union.sort_unstable();
        union.dedup();
        *self = if union.len() > MAX_RECEIVERS {
            Self::TooMany
        } else {
            Self::Possible(union.into())
        };
        true
    }

    fn tables(&self) -> &[usize] {
        match self {
            Self::Table(table) => std::slice::from_ref(table),
            Self::Possible(tables) => tables,
            _ => &[],
        }
    }
}

#[derive(Default)]
struct Table {
    // Only a file-local literal gets a module declaration.
    row: Option<usize>,
    // A child has its own identity. Replacing a field detaches the old
    // table, so writes through a saved alias cannot affect its replacement.
    members: BTreeMap<Vec<u8>, Value>,
    parent: Option<usize>,
}

#[derive(Default)]
struct Bindings<'a, 'd> {
    // On cache hits the symbols already exist. Only rebuild export facts.
    out: Option<&'d mut Declarations>,
    names: HashMap<&'a [u8], Value>,
    tables: Vec<Table>,
    scopes: Vec<Scope<'a>>,
    // Each loop accumulates entry receivers from a finite set of known
    // tables. Keep inner loops' inputs across visits to their outer loop.
    loop_inputs: HashMap<usize, HashMap<&'a [u8], Value>>,
    // Built only on the first write through an oversized set. Each field
    // is indexed once per definition, never copied into individual aliases.
    by_member: Option<HashMap<Vec<u8>, Vec<usize>>>,
    owners: Owners,
    returned: Option<Value>,
    terminal: bool,
}

struct Write {
    old: Option<Value>,
    possible: Value,
    assigned_branches: usize,
}

struct MemberTarget<'a> {
    parent: Value,
    key: Option<&'a [u8]>,
    // Only a direct write can declare a member of the lexical owner.
    direct_name: Option<&'a [u8]>,
}

#[derive(Default)]
struct Scope<'a> {
    shadows: HashMap<&'a [u8], Option<Value>>,
    writes: HashMap<&'a [u8], Write>,
    changed: HashSet<&'a [u8]>,
    completed_branches: usize,
    may_skip_write: bool,
    loop_node: Option<Node>,
    revisit: bool,
    conditional: bool,
    // A block can guarantee a return only if it covers every path and
    // each completed branch returned. Track the current branch separately.
    exhaustive: bool,
    terminal: bool,
}

impl<'a> Bindings<'a, '_> {
    fn bind(&mut self, name: &'a [u8], value: Value, local: bool) {
        let old = self.names.insert(name, value);
        if let Some(scope) = self.scopes.last_mut() {
            if local {
                scope.shadows.entry(name).or_insert(old);
            } else if !scope.shadows.contains_key(name) {
                scope.changed.insert(name);
                scope.writes.entry(name).or_insert(Write {
                    old,
                    possible: Value::Unknown,
                    assigned_branches: 0,
                });
            }
        }
    }

    fn restore(&mut self, name: &'a [u8], old: Option<Value>) {
        if let Some(old) = old {
            self.names.insert(name, old);
        } else {
            self.names.remove(name);
        }
    }

    // Each alternative starts from the same bindings. At the join, a
    // possible write in any branch invalidates the outer value.
    fn next_branch(&mut self) {
        if let Some(mut scope) = self.scopes.pop() {
            scope.exhaustive &= scope.terminal;
            scope.terminal = false;
            for (name, old) in std::mem::take(&mut scope.shadows) {
                self.restore(name, old);
            }
            // A long chain of alternatives need only visit names written
            // in this branch. Account for omissions once at the final join.
            for name in std::mem::take(&mut scope.changed) {
                if let Some(write) = scope.writes.get_mut(name) {
                    write.assigned_branches += 1;
                    write.possible.include(self.names.get(name));
                    self.restore(name, write.old.clone());
                }
            }
            scope.completed_branches += 1;
            self.scopes.push(scope);
        }
    }

    fn enter(&mut self, stmt: Node, children: &[Node]) {
        let exhaustive = stmt.ty() == b"do_statement"
            || (stmt.ty() == b"if_statement"
                && !stmt.has_error()
                && children.iter().any(|c| c.ty() == b"if_else"));
        let mut scope = Scope {
            conditional: stmt.ty() != b"do_statement",
            may_skip_write: !exhaustive,
            exhaustive,
            ..Default::default()
        };
        if matches!(
            stmt.ty(),
            b"while_statement" | b"for_statement" | b"repeat_statement"
        ) {
            scope.loop_node = Some(stmt);
            if let Some(inputs) = self.loop_inputs.get(&stmt.start()) {
                scope.revisit = true;
                for (&name, tables) in inputs {
                    let mut possible = tables.clone();
                    possible.include(self.names.get(name));
                    let old = self.names.insert(name, possible.clone());
                    scope.writes.insert(
                        name,
                        Write {
                            old,
                            possible,
                            assigned_branches: 0,
                        },
                    );
                }
            }
        }
        self.scopes.push(scope);
    }

    fn leave(&mut self) -> Option<Node> {
        let scope = self.scopes.pop()?;
        let mut repeat = None;
        if scope.exhaustive && scope.terminal {
            self.mark_terminal();
        }
        for (name, old) in scope.shadows {
            self.restore(name, old);
        }
        for (name, mut write) in scope.writes {
            let current = self.names.remove(name).unwrap_or(Value::Unknown);
            let value = if scope.conditional {
                // The final branch contributes current, which is already
                // the original value if that branch did not write the name.
                if scope.may_skip_write || write.assigned_branches < scope.completed_branches {
                    write.possible.include(write.old.as_ref());
                }
                let grew = write.possible.include(Some(&current));
                // A write near the start can see an assignment at the end
                // of a previous iteration. Revisit only for new identities.
                if let Some(node) = scope.loop_node.filter(|_| !scope.terminal && grew) {
                    self.loop_inputs
                        .entry(node.start())
                        .or_default()
                        .insert(name, write.possible.clone());
                    repeat = Some(node);
                }
                write.possible
            } else {
                // A do block executes unconditionally.
                current
            };
            self.restore(name, write.old);
            self.bind(name, value, false);
        }
        repeat
    }

    fn conditional(&self) -> bool {
        self.scopes.iter().any(|scope| scope.conditional)
    }

    fn revisiting(&self) -> bool {
        self.scopes.iter().any(|s| s.revisit)
    }

    fn mark_terminal(&mut self) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.terminal = true;
        } else {
            self.terminal = true;
        }
    }

    fn table(&mut self, row: Option<usize>) -> usize {
        let index = self.tables.len();
        self.tables.push(Table {
            row,
            ..Default::default()
        });
        index
    }

    // An otherwise unbound qualified declaration can define a global
    // module. A shadow or a write to an unknown value cannot revive it.
    fn receiver(&mut self, name: &'a [u8]) -> Value {
        match self.names.get(name) {
            Some(value) => value.clone(),
            None if !self.conditional() => {
                let table = self.table(None);
                self.bind(name, Value::Table(table), false);
                Value::Table(table)
            }
            _ => Value::Unknown,
        }
    }

    fn reference(&self, expr: Node, src: &[u8]) -> Option<usize> {
        match self.names.get(identifier(expr, src)?) {
            Some(Value::Function(end)) => Some(*end),
            _ => None,
        }
    }

    // Only fresh literals and the prefixes of known dotted declarations
    // create child tables. Aliases refer to them without copying their fields.
    fn child_table(&mut self, parent: usize, key: &[u8]) -> usize {
        let child = self.table(None);
        self.insert_member(parent, key, Value::Table(child));
        child
    }

    fn insert_member(&mut self, parent: usize, key: &[u8], value: Value) {
        if let Value::Table(child) = value {
            self.tables[child].parent = Some(parent);
        }
        if let Some(index) = &mut self.by_member {
            index.entry(key.to_vec()).or_default().push(parent);
        }
        self.tables[parent].members.insert(key.to_vec(), value);
    }

    fn select(&self, mut value: Value, keys: &[Option<&[u8]>]) -> Value {
        for key in keys {
            if matches!(value, Value::TooMany) {
                return Value::TooMany;
            }
            if let (Value::Table(table), Some(key)) = (&value, key) {
                value = self.tables[*table]
                    .members
                    .get(*key)
                    .cloned()
                    .unwrap_or(Value::Unknown);
                continue;
            }
            // A computed key or a conditional receiver can invalidate any
            // matching child, but cannot establish a definite export.
            let mut children = BTreeSet::new();
            for &table in value.tables() {
                let members = &self.tables[table].members;
                if let Some(key) = key {
                    if let Some(Value::Table(child)) = members.get(*key) {
                        children.insert(*child);
                    }
                } else {
                    for child in members.values().flat_map(Value::tables) {
                        children.insert(*child);
                        if children.len() > MAX_RECEIVERS {
                            return Value::TooMany;
                        }
                    }
                }
            }
            if children.is_empty() {
                return Value::Unknown;
            }
            value = Value::Possible(children.into_iter().collect());
        }
        value
    }

    fn invalidate(&mut self, table: usize, key: Option<&[u8]>) {
        if let Some(key) = key {
            if let Some(Value::Table(child)) = self.tables[table].members.remove(key) {
                self.tables[child].parent = None;
            }
        } else {
            for field in std::mem::take(&mut self.tables[table].members).into_values() {
                if let Value::Table(child) = field {
                    self.tables[child].parent = None;
                }
            }
        }
    }

    fn member(&mut self, mut table: usize, key: &[u8], value: Value) {
        let known = !matches!(value, Value::Unknown) && !self.conditional();
        if let Some(Value::Table(earlier)) = self.returned {
            // A return on an earlier path cannot see this later write.
            let mut ancestor = Some(table);
            while let Some(id) = ancestor {
                if id == earlier && !self.revisiting() {
                    self.returned = Some(Value::Unknown);
                    break;
                }
                ancestor = self.tables[id].parent;
            }
        }
        let mut path = key.split(|&c| c == b'.');
        let Some(leaf) = path.next_back() else { return };
        for part in path {
            table = match self.tables[table].members.get(part) {
                Some(Value::Table(child)) => *child,
                _ if known => self.child_table(table, part),
                _ => return,
            };
        }
        self.invalidate(table, Some(leaf));
        if known {
            self.insert_member(table, leaf, value);
        }
    }

    // The public export map stays flat. Walk only the returned table's
    // attached children, without recursing through unbounded dotted paths.
    fn exports(&self, table: usize) -> Exports {
        let mut exports = Exports::new();
        let mut path = String::new();
        let mut stack = vec![(0, self.tables[table].members.iter())];
        while let Some((len, fields)) = stack.last_mut() {
            path.truncate(*len);
            let Some((key, value)) = fields.next() else {
                stack.pop();
                continue;
            };
            let Ok(key) = std::str::from_utf8(key) else {
                continue;
            };
            path.push_str(key);
            match value {
                Value::Function(end) => {
                    exports.insert(path.clone(), *end);
                }
                Value::Table(child) => {
                    path.push('.');
                    stack.push((path.len(), self.tables[*child].members.iter()));
                }
                _ => {}
            }
        }
        exports
    }

    fn promote(
        &mut self,
        table: usize,
        receiver: Option<&[u8]>,
        function: Option<Node>,
    ) -> Option<usize> {
        if self.revisiting() {
            return None;
        }
        let out = self.out.as_deref_mut()?;
        let row = self.tables[table].row?;
        // Aliases share exports, but only a direct member declaration
        // belongs to the literal's lexical owner. A return has no receiver.
        if receiver.is_some_and(|name| name != out.scope(Some(row))) {
            return None;
        }
        out.rows[row].flags &= !SCOPE_ONLY;
        if let Some(function) = function {
            self.owners.insert(function.end(), out.rows[row].node.end());
        }
        Some(row)
    }

    fn field(
        &mut self,
        table: usize,
        name: Option<&[u8]>,
        key: &[u8],
        value: Option<Node>,
        src: &[u8],
    ) {
        // The first visit already emitted declarations and ownership.
        if self.revisiting() {
            return self.member(table, key, Value::Unknown);
        }
        let end = match value {
            Some(n) if n.ty() == b"function" => {
                let row = self.promote(table, name, Some(n));
                if let Some(out) = &mut self.out {
                    if let Some(row) = row {
                        out.emit(n, Kind::Function, Some(row), key, 0);
                    } else if let Some(name) = name {
                        out.emit(n, Kind::Function, None, &[name, key].join(&b'.'), 0);
                    }
                }
                Some(n.end())
            }
            Some(n) => {
                let target = self.reference(n, src);
                if target.is_some() {
                    self.promote(table, name, None);
                }
                target
            }
            None => None,
        };
        self.member(table, key, end.map_or(Value::Unknown, Value::Function));
    }

    fn fields(&mut self, expr: Node, src: &[u8], root: usize, name: Option<&[u8]>) {
        // Record nested literals before their first write: an alias can be
        // saved before the function it will later overwrite is declared.
        let mut pending = vec![(expr, root)];
        while let Some((expr, table)) = pending.pop() {
            let Some(list) = expr.child(b"fieldlist") else {
                continue;
            };
            let mut has_computed_key = false;
            for field in list.children().into_iter().filter(|f| f.ty() == b"field") {
                let children = tokens(field);
                let Some(eq) = children.iter().position(|n| n.ty() == b"=") else {
                    continue; // Positional fields have integer keys.
                };
                let key = match &children[..eq] {
                    [id] => identifier(*id, src),
                    [left, expr @ .., right]
                        if left.ty() == b"field_left_bracket"
                            && right.ty() == b"field_right_bracket" =>
                    {
                        match bracket_key(expr, src) {
                            BracketKey::Member(key) => Some(key),
                            BracketKey::Computed => {
                                has_computed_key = true;
                                None
                            }
                            BracketKey::NonMember => None,
                        }
                    }
                    _ => None,
                };
                if let Some(key) = key {
                    let value = single(&children[eq + 1..]);
                    if let Some(literal) = value.filter(|n| n.ty() == b"tableconstructor") {
                        if self.conditional() {
                            continue;
                        }
                        let child = self.table(None);
                        self.member(table, key, Value::Table(child));
                        pending.push((literal, child));
                    } else if table == root {
                        self.field(table, name, key, value, src);
                    } else {
                        let end = value.and_then(|v| self.reference(v, src));
                        self.member(table, key, end.map_or(Value::Unknown, Value::Function));
                    }
                }
            }
            // Constructor assignments have no guaranteed order. Keep declarations
            // and ownership, but a computed key can replace any named export.
            if has_computed_key {
                self.invalidate(table, None);
            }
        }
    }

    fn binding(&self, nodes: &[Node], src: &[u8]) -> Option<Value> {
        // Parentheses can surround the whole expression or just a receiver.
        let groups = nodes.iter().take_while(|n| n.ty() == b"left_paren").count();
        let (base, rest) = nodes[groups..].split_first()?;
        let value = self.names.get(identifier(*base, src)?)?.clone();
        let keys = selectors(rest, src, Some(groups))?;
        Some(self.select(value, &keys))
    }

    fn member_target<'s>(
        &self,
        receiver: Value,
        name: &'s [u8],
        parts: &[Node],
        src: &'s [u8],
    ) -> Option<MemberTarget<'s>> {
        let keys = selectors(parts, src, None)?;
        let (key, prefix) = keys.split_last()?;
        Some(MemberTarget {
            parent: self.select(receiver, prefix),
            key: *key,
            direct_name: prefix.is_empty().then_some(name),
        })
    }

    // The receiver is uncertain, but a literal key still rules out other
    // fields. Drain matching entries so repeated writes cannot rescan all
    // tables. A later definite assignment records a fresh entry.
    fn invalidate_any_receiver(&mut self, key: Option<&[u8]>) {
        let index = self.by_member.get_or_insert_with(|| {
            let mut index = HashMap::<_, Vec<usize>>::new();
            for (id, table) in self.tables.iter().enumerate() {
                for field in table.members.keys() {
                    index.entry(field.clone()).or_default().push(id);
                }
            }
            index
        });
        if let Some(key) = key {
            for table in index.remove(key).unwrap_or_default() {
                self.invalidate(table, Some(key));
            }
        } else {
            for (key, tables) in std::mem::take(index) {
                for table in tables {
                    self.invalidate(table, Some(&key));
                }
            }
        }
    }

    fn invalidate_target(&mut self, target: MemberTarget) {
        if matches!(target.parent, Value::TooMany) {
            return self.invalidate_any_receiver(target.key);
        }
        for &table in target.parent.tables() {
            self.invalidate(table, target.key);
        }
    }

    fn assign_member(
        &mut self,
        target: MemberTarget,
        value: Option<Node>,
        src: &[u8],
    ) -> Option<(Node, usize)> {
        let (Value::Table(table), Some(key)) = (&target.parent, target.key) else {
            self.invalidate_target(target);
            return None;
        };
        let table = *table;
        if let Some(literal) = value.filter(|n| n.ty() == b"tableconstructor") {
            if self.conditional() {
                self.member(table, key, Value::Unknown);
            } else {
                let child = self.table(None);
                self.member(table, key, Value::Table(child));
                return Some((literal, child));
            }
        } else if let Some(name) = target.direct_name {
            self.field(table, Some(name), key, value, src);
        } else {
            let end = value.and_then(|v| self.reference(v, src));
            self.member(table, key, end.map_or(Value::Unknown, Value::Function));
        }
        None
    }

    // A block comment next to '[' can consume that token. The grammar
    // then recovers the target as a string call followed by an ERROR
    // starting with ']'. Keep the diagnostic and invalidate only paths
    // matching the parsed receiver, selector count and remaining suffix.
    fn incomplete_index(&mut self, error: Node, suffix: &[Node], src: &[u8]) {
        let parts = tokens(error);
        match parts.as_slice() {
            [close, eq, ..] if close.ty() == b"]" && eq.ty() == b"=" => {}
            [close] if close.ty() == b"]" && !suffix.is_empty() => {}
            _ => return,
        }
        let Some(mut call) = error.sibling(false) else {
            return;
        };
        let mut lost_bracket = false;
        let mut path = Vec::new();
        while call.ty() == b"function_call" {
            let children = tokens(call);
            let [base, rest @ .., arg] = children.as_slice() else {
                return;
            };
            if arg.ty() != b"string_argument" {
                return;
            }
            lost_bracket |= call
                .child(b"comment")
                .is_some_and(|n| trim(n.text(src)).starts_with(b"["));
            path.push(*arg);
            path.extend(rest.iter().rev());
            call = *base;
        }
        if !lost_bracket {
            return;
        }
        let Some(name) = identifier(call, src) else {
            return;
        };
        if let Some(receiver) = self.names.get(name).cloned() {
            path.reverse();
            path.extend_from_slice(suffix);
            if let Some(target) = self.member_target(receiver, name, &path, src) {
                self.invalidate_target(target);
            }
        }
    }

    fn assignment(&mut self, stmt: Node, src: &'a [u8]) {
        let children = tokens(stmt);
        let local = children.first().is_some_and(|c| c.ty() == b"local");
        let mut sides = children.splitn(2, |c| c.ty() == b"=");
        let targets = sides.next().unwrap_or_default();
        let multiple = targets.iter().any(|c| c.ty() == b",");
        let mut values = sides.next().unwrap_or_default().split(|c| c.ty() == b",");
        // Both receivers and right-hand sides see the old bindings.
        let mut writes = Vec::new();
        let mut member_writes = Vec::new();
        let mut literals = Vec::new();
        for target in targets.iter().filter(|c| c.ty() == b"variable_declarator") {
            let rhs = values
                .next()
                .filter(|_| !stmt.has_error())
                .unwrap_or_default();
            let value = single(rhs);
            let path = tokens(*target);
            let Some(name) = path.first().and_then(|id| identifier(*id, src)) else {
                if let [_, error, suffix @ ..] = path.as_slice() {
                    if error.ty() == b"ERROR" {
                        self.incomplete_index(*error, suffix, src);
                    }
                }
                continue;
            };
            if path.len() == 1 {
                let first = value.and_then(|n| self.table_argument(n, src));
                let rhs = first.as_deref().unwrap_or(rhs);
                // A do block can initialize a returned table, but only a
                // local declared at file scope can own a module symbol.
                let binding = match single(rhs).filter(|_| !self.conditional()) {
                    Some(expr) if expr.ty() == b"tableconstructor" => {
                        let node = if multiple { *target } else { stmt };
                        let file_local = local && self.scopes.is_empty();
                        let row = self.out.as_mut().filter(|_| file_local).map(|out| {
                            out.emit(node, Kind::Module, None, name, SCOPE_ONLY | LOCAL)
                        });
                        let table = self.table(row);
                        literals.push((expr, table, Some(name)));
                        Value::Table(table)
                    }
                    Some(expr) if expr.ty() == b"function_call" => Value::Table(self.table(None)),
                    // Copy the value at assignment time, including a function's
                    // declaration identity or the selected child table.
                    _ => self.binding(rhs, src).unwrap_or(Value::Unknown),
                };
                writes.push((name, binding));
            } else {
                let receiver = self.receiver(name);
                if let Some(target) = self.member_target(receiver, name, &path[1..], src) {
                    member_writes.push((target, value));
                }
            }
        }
        // In M.sub, M.sub.ping = {}, send the second write belongs to
        // the original child, even after the first one detaches it.
        for (target, value) in member_writes {
            if let Some((literal, child)) = self.assign_member(target, value, src) {
                literals.push((literal, child, None));
            }
        }
        // No left-hand side can refer to a fresh right-hand table, even
        // through an oversized receiver set. Populate those tables after
        // invalidating old members, while names still have their old values.
        for (expr, table, name) in literals {
            self.fields(expr, src, table, name);
        }
        for (name, binding) in writes {
            self.bind(name, binding, local);
        }
    }

    fn function(&mut self, stmt: Node, src: &'a [u8]) {
        let Some(name) = stmt.field(b"name").filter(|n| !n.has_error()) else {
            return;
        };
        // A local function has a bare identifier. An ordinary function
        // wraps even an unqualified name in a function_name node.
        let parts = tokens(name);
        let (base, path) = parts.split_first().unwrap_or((&name, &[]));
        let Some(id) = identifier(*base, src) else {
            return;
        };
        if path.is_empty() {
            self.bind(
                id,
                Value::Function(stmt.end()),
                stmt.child(b"local").is_some(),
            );
            return;
        }
        let Some(key) = member_path(path, src) else {
            return;
        };
        let receiver = self.receiver(id);
        if matches!(receiver, Value::TooMany) {
            return self.invalidate_any_receiver(key.rsplit(|&c| c == b'.').next());
        }
        let definite = matches!(receiver, Value::Table(_));
        for &table in receiver.tables() {
            if definite && path.len() == 2 {
                // The ordinary walk already emitted the declaration.
                self.promote(table, Some(id), Some(stmt));
            }
            self.member(
                table,
                &key,
                if definite {
                    Value::Function(stmt.end())
                } else {
                    Value::Unknown
                },
            );
        }
    }

    // The unshadowed builtin returns its first argument. Other calls
    // can receive members later, but their arguments imply no exports.
    fn table_argument(&self, expr: Node, src: &[u8]) -> Option<Vec<Node>> {
        if expr.ty() != b"function_call" || self.names.contains_key(b"setmetatable".as_slice()) {
            return None;
        }
        let call = tokens(expr);
        let [callee, open, args, close] = call.as_slice() else {
            return None;
        };
        if identifier(*callee, src) != Some(b"setmetatable")
            || open.ty() != b"function_call_paren"
            || close.ty() != b"function_call_paren"
            || args.ty() != b"function_arguments"
        {
            return None;
        }
        let args = tokens(*args);
        let mut parts = args.split(|c| c.ty() == b",");
        let first = parts.next()?;
        (!first.is_empty() && !parts.next()?.is_empty() && parts.next().is_none())
            .then(|| first.to_vec())
    }

    fn result(&mut self, nodes: &[Node], src: &[u8]) -> Option<usize> {
        let first = single(nodes).and_then(|expr| self.table_argument(expr, src));
        let nodes = first.as_deref().unwrap_or(nodes);
        if let Some(expr) = single(nodes).filter(|expr| expr.ty() == b"tableconstructor") {
            let table = self.table(None);
            self.fields(expr, src, table, None);
            return Some(table);
        }
        // A returned selector has the same binding as a local alias.
        // Only a definite table can supply exports to a caller.
        match self.binding(nodes, src)? {
            Value::Table(table) => Some(table),
            _ => None,
        }
    }

    fn returned(&mut self, stmt: Node, src: &[u8]) {
        let children = tokens(stmt);
        let mut first = Value::Unknown;
        if let Some((_, values)) = children.split_first().filter(|_| !stmt.has_error()) {
            for (index, part) in values.split(|c| c.ty() == b",").enumerate() {
                if let Some(table) = self.result(part, src) {
                    self.promote(table, None, None);
                    if index == 0 {
                        first = Value::Table(table);
                    }
                }
            }
        }
        // A require receives only the first result, and only when
        // every possible file return identifies the same binding.
        self.mark_terminal();
        self.returned = Some(match self.returned {
            Some(ref earlier) if *earlier != first => Value::Unknown,
            _ => first,
        });
    }
}

// Both sides use the same parsed selectors. A read may close groups
// around a receiver. Only a write can contain a recovered string argument.
fn selectors<'a>(
    mut parts: &[Node],
    src: &'a [u8],
    groups: Option<usize>,
) -> Option<Vec<Option<&'a [u8]>>> {
    let mut parens = groups.unwrap_or_default();
    let mut keys = Vec::new();
    while !parts.is_empty() {
        let (key, rest) = match parts {
            [close, rest @ ..] if close.ty() == b"right_paren" && parens > 0 => {
                parens -= 1;
                parts = rest;
                continue;
            }
            [dot, id, rest @ ..] if dot.ty() == b"." || dot.ty() == b"table_dot" => {
                let key = identifier(*id, src)?;
                (Some(key), rest)
            }
            [open, rest @ ..] if open.ty() == b"[" => {
                let (expr, rest) = bracket_contents(rest)?;
                let key = match bracket_key(expr, src) {
                    BracketKey::Member(key) => Some(key),
                    BracketKey::Computed => None,
                    BracketKey::NonMember => return None,
                };
                (key, rest)
            }
            // Only incomplete_index supplies a recovered string argument.
            [arg, rest @ ..] if groups.is_none() && arg.ty() == b"string_argument" => {
                (string_key(*arg, src), rest)
            }
            _ => return None,
        };
        keys.push(key);
        parts = rest;
    }
    (parens == 0).then_some(keys)
}

// The target's children are flat, including brackets in a key like keys[i].
// The opening bracket has already been consumed.
fn bracket_contents(parts: &[Node]) -> Option<(&[Node], &[Node])> {
    let mut depth = 0usize;
    for (i, n) in parts.iter().enumerate() {
        match n.ty() {
            b"[" => depth += 1,
            b"]" if depth == 0 => return Some((&parts[..i], &parts[i + 1..])),
            b"]" => depth -= 1,
            _ => {}
        }
    }
    None
}

fn member_path(parts: &[Node], src: &[u8]) -> Option<Vec<u8>> {
    if parts.is_empty() || parts.len() % 2 != 0 {
        return None;
    }
    let mut path = Vec::new();
    for pair in parts.chunks_exact(2) {
        if !matches!(
            pair[0].ty(),
            b"table_dot" | b"table_colon" | b"." | b"self_call_colon"
        ) {
            return None;
        }
        if !path.is_empty() {
            path.push(b'.');
        }
        path.extend_from_slice(identifier(pair[1], src)?);
    }
    Some(path)
}

pub(in crate::syntax) fn call_path(n: Node, src: &[u8]) -> Option<(String, usize)> {
    let call = tokens(n);
    let (base, rest) = call.split_first()?;
    let end = rest.iter().position(|c| {
        matches!(
            c.ty(),
            b"function_call_paren" | b"string_argument" | b"tableconstructor"
        )
    })?;
    let path = member_path(&rest[..end], src)?;
    let name = [identifier(*base, src)?, &path].join(&b'.');
    Some((String::from_utf8(name).ok()?, rest[end - 1].end()))
}

pub(in crate::syntax) fn modules(
    root: Node,
    src: &[u8],
    out: Option<&mut Declarations>,
) -> (Owners, Exports) {
    let mut bindings = Bindings {
        out,
        ..Default::default()
    };
    // Share the revisit budget across nested loops. If a fixed point is
    // still unknown, keep walking declarations but publish no export facts.
    const MAX_REVISITS: usize = 32;
    let mut revisits = 0;
    let mut incomplete = false;
    let mut stack = vec![root.children().into_iter()];
    while let Some(block) = stack.last_mut() {
        let stmt = if let Some(stmt) = block.next() {
            stmt
        } else {
            stack.pop();
            let Some(node) = bindings.leave() else {
                continue;
            };
            if revisits == MAX_REVISITS {
                incomplete = true;
                continue;
            }
            revisits += 1;
            node
        };
        match stmt.ty() {
            b"do_statement" | b"if_statement" | b"while_statement" | b"for_statement"
            | b"repeat_statement" => {
                if stack.len() >= LIMIT as usize {
                    if let Some(out) = bindings.out {
                        out.exceeded = true;
                        drop_scope_only(out);
                    }
                    return Default::default();
                }
                let children = stmt.children();
                bindings.enter(stmt, &children);
                stack.push(children.into_iter());
            }
            b"if_else" | b"if_elseif" => bindings.next_branch(),
            b"break_statement" => {
                // A direct break, including through do blocks, prevents a
                // back edge. A conditional break still permits another pass.
                if let Some(scope) = bindings.scopes.iter_mut().rev().find(|s| s.conditional) {
                    scope.loop_node = None;
                }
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
                    bindings.bind(name, Value::Unknown, true);
                }
            }
            b"variable_declaration" => bindings.assignment(stmt, src),
            b"ERROR" => bindings.incomplete_index(stmt, &[], src),
            b"function_statement" => bindings.function(stmt, src),
            b"module_return_statement" | b"return_statement" => bindings.returned(stmt, src),
            _ => {}
        }
    }
    let exports =
        if let Some(Value::Table(table)) = bindings.returned.take().filter(|_| bindings.terminal) {
            if let (Some(out), Some(row)) = (&mut bindings.out, bindings.tables[table].row) {
                out.rows[row].flags &= !LOCAL;
            }
            if incomplete {
                Exports::new()
            } else {
                bindings.exports(table)
            }
        } else {
            Exports::default()
        };
    if let Some(out) = bindings.out {
        drop_scope_only(out);
        out.rows.sort_by_key(|r| r.node.start());
    }
    (bindings.owners, exports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lua_alias_joins_share_unchanged_sets_and_bound_growth() {
        let mut source = Value::Unknown;
        for id in 0..MAX_RECEIVERS {
            assert!(source.include(Some(&Value::Table(id))));
        }
        let mut copy = Value::Unknown;
        assert!(copy.include(Some(&source)));
        assert!(!copy.include(Some(&source)));
        assert!(!copy.include(Some(&Value::Table(0))));
        let (Value::Possible(a), Value::Possible(b)) = (&source, &copy) else {
            panic!("expected bounded possible receivers");
        };
        assert!(Rc::ptr_eq(a, b));
        assert_eq!(a.len(), MAX_RECEIVERS);
        let mut subset = Value::Unknown;
        assert!(subset.include(Some(&Value::Table(0))));
        assert!(subset.include(Some(&source)));
        assert!(std::ptr::eq(subset.tables(), source.tables()));
        assert!(copy.include(Some(&Value::Table(MAX_RECEIVERS))));
        assert!(matches!(copy, Value::TooMany));
        assert!(!copy.include(Some(&source)));
        assert_eq!(source.tables().len(), MAX_RECEIVERS);
        let mut forwarded = Value::Unknown;
        assert!(forwarded.include(Some(&copy)));
        assert!(matches!(forwarded, Value::TooMany));
    }
}
