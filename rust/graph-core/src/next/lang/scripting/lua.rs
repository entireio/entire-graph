//! Promote a file-local table only when a direct function member or
//! file return identifies the binding. Luau uses the same projected tree.
use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};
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

// A slot can hold the same table as a named field, but cannot be a
// component of a dotted export. Keep the two key spaces disjoint.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum FieldKey {
    Name(Rc<[u8]>),
    Number(u64),
    OtherString(Rc<[u8]>),
    Literal(Rc<[u8]>),
}

impl FieldKey {
    fn named(name: &[u8]) -> Self {
        Self::Name(Rc::from(name))
    }

    fn number(value: f64) -> Self {
        Self::Number(if value == 0.0 { 0 } else { value.to_bits() })
    }

    fn size(&self) -> usize {
        match self {
            Self::Name(k) | Self::OtherString(k) | Self::Literal(k) => k.len().max(1),
            Self::Number(_) => 1,
        }
    }

    fn name(&self) -> Option<&[u8]> {
        match self {
            Self::Name(name) => Some(name),
            _ => None,
        }
    }
}

fn string_key(n: Node, src: &[u8]) -> Option<FieldKey> {
    if !matches!(n.ty(), b"string" | b"string_argument") || n.has_error() {
        return None;
    }
    // The grammar separates the content from both quotes and long brackets.
    let key = n
        .field(b"content")
        .map_or(&b""[..], |content| content.text(src));
    if key.contains(&b'\\') {
        return None; // An escape could spell a different identifier.
    }
    if key.first().is_some_and(|c| !c.is_ascii_digit())
        && key.iter().all(|c| *c == b'_' || c.is_ascii_alphanumeric())
    {
        Some(FieldKey::named(key))
    } else {
        Some(FieldKey::OtherString(Rc::from(key)))
    }
}

// Compare parsed numeric literals by value, including 1, 1.0 and 0x1.
// Outside the exact integer range keep the token distinct to avoid rounding.
fn numeric_key(number: Node, src: &[u8], negative: bool) -> Option<FieldKey> {
    let raw = std::str::from_utf8(trim(number.text(src))).ok()?;
    let text = raw.replace('_', "");
    let value = if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()? as f64
    } else if let Some(bits) = text.strip_prefix("0b").or_else(|| text.strip_prefix("0B")) {
        u64::from_str_radix(bits, 2).ok()? as f64
    } else {
        text.parse::<f64>().ok()?
    };
    (value.abs() < (1u64 << 53) as f64)
        .then(|| FieldKey::number(if negative { -value } else { value }))
}

fn bracket_key(expr: &[Node], src: &[u8]) -> Option<FieldKey> {
    let n = single(expr)?;
    let literal = || FieldKey::Literal(Rc::from(n.text(src)));
    let (number, negative) = match n.ty() {
        b"string" => return string_key(n, src),
        b"boolean" => return Some(literal()),
        b"number" => (n, false),
        b"unary_operation" => match tokens(n).as_slice() {
            [op, value] if op.ty() == b"-" && value.ty() == b"number" => (*value, true),
            _ => return None,
        },
        _ => return None,
    };
    Some(numeric_key(number, src, negative).unwrap_or_else(literal))
}

// Members are keyed by declaration end byte. Unlike start lines and names,
// these distinguish successive bindings and survive Luau head projection.
// A reference field exports its target without reparenting that function.
pub(in crate::syntax) type Owners = HashMap<usize, usize>;
pub(in crate::syntax) type Exports = BTreeMap<String, usize>;

// Bound a single join even when it occurs outside a loop. An oversized
// set stays ambiguous through copies and cannot be used as a call target.
const MAX_RECEIVERS: usize = 64;

// Count joins in one test thread to check computed reads without timing them.

#[derive(Clone, Default, PartialEq, Eq)]
enum Value {
    Table(usize),
    // These two forms belong to names, not to the values copied from them.
    // A declaration can introduce an alias or await its first initializer.
    Alias(usize),
    Uninitialized(usize),
    // Possible receivers invalidate exports but never establish a target.
    Possible(Rc<[usize]>),
    TooMany,
    Function(usize),
    #[default]
    Unknown,
}

impl Value {
    // Accumulate only table identities at a control-flow join. Reuse a
    // shared set when no identities change, including a copy into a fresh
    // binding. Even one possible receiver is not a definite assignment.
    fn include(&mut self, value: Option<&Self>) -> bool {
        #[cfg(test)]
        INCLUSIONS.with(|count| count.set(count.get() + 1));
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
            Self::Table(table) | Self::Alias(table) => std::slice::from_ref(table),
            Self::Possible(tables) => tables,
            _ => &[],
        }
    }
}

#[derive(Default)]
struct Table {
    // Only a file-local literal gets a module declaration.
    row: Option<usize>,
    // A field may refer to a table shared by several other fields.
    members: BTreeMap<FieldKey, Value>,
    // An uncertain write cannot establish an export. Keep possible aliases
    // separately so a later write through one can still invalidate a target.
    possible: HashMap<FieldKey, Value>,
    computed: Value,
    // Count distinct receivers across definite and possible fields. A
    // computed read must not visit every function or repeated alias.
    child_refs: BTreeMap<usize, usize>,
    oversized_fields: usize,
}

impl Table {
    fn index_field(&mut self, value: &Value) {
        for &id in value.tables() {
            *self.child_refs.entry(id).or_default() += 1;
        }
        self.oversized_fields += usize::from(matches!(value, Value::TooMany));
    }

    fn take_field(&mut self, key: &FieldKey) -> Option<Value> {
        // A field belongs to exactly one of these maps. Moving it between
        // them on a computed write leaves its receiver counts unchanged.
        let value = self
            .members
            .remove(key)
            .or_else(|| self.possible.remove(key))?;
        for id in value.tables() {
            if let Some(count) = self.child_refs.get_mut(id) {
                *count -= 1;
                if *count == 0 {
                    self.child_refs.remove(id);
                }
            }
        }
        self.oversized_fields -= usize::from(matches!(value, Value::TooMany));
        Some(value)
    }

    fn children(&self) -> Value {
        if self.oversized_fields != 0 || self.child_refs.len() > MAX_RECEIVERS {
            return Value::TooMany;
        }
        if self.child_refs.is_empty() {
            return self.computed.clone();
        }
        let mut value = Value::Possible(self.child_refs.keys().copied().collect());
        value.include(Some(&self.computed));
        value
    }

    fn get(&self, key: &FieldKey) -> Value {
        if let Some(value) = self.members.get(key) {
            return value.clone();
        }
        let mut possible = self.computed.clone();
        possible.include(self.possible.get(key));
        possible
    }

    fn invalidate(&mut self, key: Option<&FieldKey>, incoming: &Value) -> bool {
        if let Some(key) = key {
            let old = self.take_field(key);
            let mut possible = Value::Unknown;
            possible.include(old.as_ref());
            let grew = possible.include(Some(incoming));
            if !matches!(possible, Value::Unknown) {
                self.index_field(&possible);
                self.possible.insert(key.clone(), possible);
            }
            grew
        } else {
            // Drain only definite keys. Repeated computed writes should
            // not rescan all the aliases invalidated by an earlier one.
            for (key, value) in std::mem::take(&mut self.members) {
                if !value.tables().is_empty() || matches!(value, Value::TooMany) {
                    self.possible.entry(key).or_default().include(Some(&value));
                }
            }
            self.computed.include(Some(incoming))
        }
    }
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
    // Revisit a conditional constructor with the same identity. A new
    // identity per iteration would prevent the receiver sets converging.
    conditional_tables: HashMap<usize, usize>,
    // Built only on the first write through an oversized set. Each field
    // is indexed once per definition, never copied into individual aliases.
    by_member: Option<HashMap<FieldKey, Vec<usize>>>,
    owners: Owners,
    exits: Option<Exits>,
    // A computed write or an oversized receiver set can drain many
    // fields. Bound the work of restoring them for sibling branches.
    remaining_undo: Option<usize>,
    terminal: bool,
}

type Slot = (usize, FieldKey);

// Only changed slots need comparing at the next return. In particular,
// repeated early exits never walk or expand an entire module per return.
#[derive(Default)]
struct Exits {
    table: Option<usize>,
    changed: HashMap<Slot, Value>,
    conflicts: HashSet<Slot>,
}

impl Exits {
    fn remember(&mut self, id: usize, table: &Table, key: &FieldKey) {
        if self.table.is_some() && key.name().is_some() {
            self.changed
                .entry((id, key.clone()))
                .or_insert_with(|| table.get(key));
        }
    }
}

#[derive(Default)]
struct Join {
    value: Value,
    paths: usize,
}

impl Join {
    fn add(&mut self, value: Value) {
        if self.paths == 0 {
            self.value = value;
        } else if self.value != value {
            // A function is definite only by declaration identity. For
            // different values keep just the possible mutation receivers.
            self.value = match (&self.value, &value) {
                // Rebinding can remove lexical ownership without changing
                // which table a subsequent field write will reach.
                (Value::Table(a), Value::Alias(b)) | (Value::Alias(a), Value::Table(b))
                    if a == b =>
                {
                    Value::Table(*a)
                }
                _ => {
                    let mut possible = Value::Unknown;
                    possible.include(Some(&self.value));
                    possible.include(Some(&value));
                    possible
                }
            };
        }
        self.paths += 1;
    }

    fn finish(mut self, paths: usize, original: Value) -> Value {
        if self.paths < paths {
            self.add(original);
        }
        self.value
    }
}

struct Write {
    old: Option<Value>,
    joined: Join,
}

// A missing field still sees writes through computed keys. Restoring
// its current read as a definite value would hide later possible aliases.
enum SavedField {
    Member(Value),
    Uncertain(Option<Value>),
}

#[derive(Default)]
struct Branches {
    // Count only paths that reach the next statement, including the
    // implicit unchanged alternative of an if without an else.
    continuing: usize,
    original: HashMap<Slot, SavedField>,
    fields: HashMap<Slot, Join>,
    original_computed: HashMap<usize, Value>,
    computed: HashMap<usize, Value>,
}

impl Branches {
    fn remember(&mut self, id: usize, table: &Table, key: &FieldKey) {
        self.original
            .entry((id, key.clone()))
            .or_insert_with(|| match table.members.get(key) {
                Some(value) => SavedField::Member(value.clone()),
                None => SavedField::Uncertain(table.possible.get(key).cloned()),
            });
    }
}

struct MemberTarget<'a> {
    parent: Value,
    key: Option<FieldKey>,
    // Only a direct write can declare a member of the lexical owner.
    direct_name: Option<&'a [u8]>,
}

#[derive(Default)]
struct Scope<'a> {
    shadows: HashMap<&'a [u8], Option<Value>>,
    writes: HashMap<&'a [u8], Write>,
    changed: HashSet<&'a [u8]>,
    branches: Option<Branches>,
    loop_node: Option<Node>,
    field_changed: bool,
    revisit: bool,
    conditional: bool,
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
                    joined: Join::default(),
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

    // Restore the entry bindings for the next sibling. A return has
    // already recorded its own view, so that arm cannot affect later code.
    fn finish_branch(&mut self, scope: &mut Scope<'a>) {
        let Some(branches) = scope.branches.as_mut() else {
            return;
        };
        for (name, old) in std::mem::take(&mut scope.shadows) {
            self.restore(name, old);
        }
        for name in std::mem::take(&mut scope.changed) {
            if let Some(write) = scope.writes.get_mut(name) {
                if !scope.terminal {
                    write
                        .joined
                        .add(self.names.remove(name).unwrap_or_default());
                }
                self.restore(name, write.old.clone());
            }
        }
        for ((table, key), old) in std::mem::take(&mut branches.original) {
            if !scope.terminal {
                branches
                    .fields
                    .entry((table, key.clone()))
                    .or_default()
                    .add(self.tables[table].get(&key));
            }
            if let Some(exits) = &mut self.exits {
                exits.remember(table, &self.tables[table], &key);
            }
            match old {
                SavedField::Member(value) => self.insert_member(table, key, value),
                SavedField::Uncertain(possible) => {
                    let table = &mut self.tables[table];
                    table.take_field(&key);
                    if let Some(value) = possible {
                        table.index_field(&value);
                        table.possible.insert(key, value);
                    }
                }
            }
        }
        for (table, old) in std::mem::take(&mut branches.original_computed) {
            let value = std::mem::replace(&mut self.tables[table].computed, old);
            if !scope.terminal {
                branches
                    .computed
                    .entry(table)
                    .or_default()
                    .include(Some(&value));
            }
        }
        branches.continuing += usize::from(!scope.terminal);
        scope.terminal = false;
    }

    fn next_branch(&mut self) {
        if let Some(mut scope) = self.scopes.pop() {
            self.finish_branch(&mut scope);
            self.scopes.push(scope);
        }
    }

    fn enter(&mut self, stmt: Node, children: &[Node]) {
        let mut scope = Scope {
            conditional: stmt.ty() != b"do_statement",
            branches: (stmt.ty() == b"if_statement").then(|| Branches {
                continuing: usize::from(
                    stmt.has_error() || !children.iter().any(|c| c.ty() == b"if_else"),
                ),
                ..Default::default()
            }),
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
                            joined: Join {
                                value: possible,
                                paths: 0,
                            },
                        },
                    );
                }
            }
        }
        self.scopes.push(scope);
    }

    fn leave(&mut self) -> Option<Node> {
        let mut scope = self.scopes.pop()?;
        self.finish_branch(&mut scope);
        if let Some(branches) = scope.branches {
            let paths = branches.continuing;
            if paths == 0 {
                self.mark_terminal();
                return None;
            }
            // An omitted write contributes the original value just once,
            // regardless of how many alternatives left that slot alone.
            for (name, write) in scope.writes {
                if write.joined.paths > 0 {
                    let value = write.joined.finish(paths, write.old.unwrap_or_default());
                    self.bind(name, value, false);
                }
            }
            // Merge possible receivers first so an omitted field write
            // still sees a computed alias from a sibling.
            for (table, value) in branches.computed {
                self.before_computed_change(table);
                self.tables[table].computed.include(Some(&value));
            }
            for ((table, key), joined) in branches.fields {
                let value = joined.finish(paths, self.tables[table].get(&key));
                self.member(table, key, value);
            }
            return None;
        }
        let mut repeat = scope
            .loop_node
            .filter(|_| scope.field_changed && !scope.terminal);
        if let Some(node) = repeat {
            self.loop_inputs.entry(node.start()).or_default();
        }
        if !scope.conditional && scope.terminal {
            self.mark_terminal();
        }
        for (name, old) in scope.shadows {
            self.restore(name, old);
        }
        for (name, write) in scope.writes {
            let current = self.names.remove(name).unwrap_or(Value::Unknown);
            let value = if scope.conditional {
                // A loop may skip its body entirely.
                let mut possible = write.joined.value;
                possible.include(write.old.as_ref());
                let grew = possible.include(Some(&current));
                // A write near the start can see an assignment at the end
                // of a previous iteration. Revisit only for new identities.
                if let Some(node) = scope.loop_node.filter(|_| !scope.terminal && grew) {
                    self.loop_inputs
                        .entry(node.start())
                        .or_default()
                        .insert(name, possible.clone());
                    repeat = Some(node);
                }
                possible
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

    fn literal_table(&mut self, expr: Node, row: Option<usize>) -> usize {
        if !self.conditional() {
            return self.table(row);
        }
        if let Some(&id) = self.conditional_tables.get(&expr.start()) {
            return id;
        }
        let id = self.table(None);
        self.conditional_tables.insert(expr.start(), id);
        id
    }

    // An otherwise unbound qualified declaration can define a global
    // module. A shadow or a write to an unknown value cannot revive it.
    fn receiver(&mut self, name: &'a [u8]) -> Value {
        match self.read(name) {
            Some(value) => value,
            None if !self.conditional() => {
                let table = self.table(None);
                self.bind(name, Value::Table(table), false);
                Value::Table(table)
            }
            _ => Value::Unknown,
        }
    }

    fn read(&self, name: &[u8]) -> Option<Value> {
        Some(match self.names.get(name)? {
            Value::Alias(table) => Value::Table(*table),
            Value::Uninitialized(_) => Value::Unknown,
            value => value.clone(),
        })
    }

    // Only fresh literals and the prefixes of known dotted declarations
    // create child tables. Aliases refer to them without copying their fields.
    fn child_table(&mut self, parent: usize, key: &[u8]) -> usize {
        let child = self.table(None);
        self.member(parent, FieldKey::named(key), Value::Table(child));
        child
    }

    fn insert_member(&mut self, parent: usize, key: FieldKey, value: Value) {
        let table = &mut self.tables[parent];
        table.take_field(&key);
        if matches!(value, Value::Unknown) && matches!(table.computed, Value::Unknown) {
            return;
        }
        if let Some(index) = &mut self.by_member {
            index.entry(key.clone()).or_default().push(parent);
        }
        table.index_field(&value);
        table.members.insert(key, value);
    }

    fn select(&self, mut value: Value, keys: &[Option<FieldKey>]) -> Value {
        for key in keys {
            if matches!(value, Value::TooMany) {
                return Value::TooMany;
            }
            if let (Value::Table(table), Some(key)) = (&value, key) {
                value = self.tables[*table].get(key);
                continue;
            }
            // A computed key or a conditional receiver can invalidate any
            // matching child, but cannot establish a definite export.
            let mut children = Value::Unknown;
            for &table in value.tables() {
                let table = &self.tables[table];
                if let Some(key) = key {
                    children.include(Some(&table.get(key)));
                } else {
                    children.include(Some(&table.children()));
                }
                if matches!(children, Value::TooMany) {
                    return Value::TooMany;
                }
            }
            value = children;
        }
        value
    }

    fn before_computed_change(&mut self, table: usize) {
        if let Some(branches) = self
            .scopes
            .iter_mut()
            .rev()
            .find_map(|s| s.branches.as_mut())
        {
            branches
                .original_computed
                .entry(table)
                .or_insert_with(|| self.tables[table].computed.clone());
        }
    }

    fn remember_invalidation(&mut self, table: usize, key: Option<&FieldKey>) {
        let fields = &self.tables[table];
        let mut branches = self
            .scopes
            .iter_mut()
            .rev()
            .find_map(|s| s.branches.as_mut());
        if self.remaining_undo.is_none() || (branches.is_none() && self.exits.is_none()) {
            return;
        }
        let mut save = |key: &FieldKey| {
            if let Some(branches) = &mut branches {
                // A short computed write can repeatedly select long keys.
                self.remaining_undo = self.remaining_undo.and_then(|n| n.checked_sub(key.size()));
                if self.remaining_undo.is_none() {
                    return false;
                }
                branches.remember(table, fields, key);
            }
            if let Some(exits) = &mut self.exits {
                exits.remember(table, fields, key);
            }
            true
        };
        if let Some(key) = key {
            save(key);
        } else {
            for key in fields.members.keys() {
                if !save(key) {
                    break;
                }
            }
            self.before_computed_change(table);
        }
    }

    fn invalidate(&mut self, table: usize, key: Option<&FieldKey>, incoming: &Value) {
        self.remember_invalidation(table, key);
        if self.tables[table].invalidate(key, incoming) {
            // As with names, the next iteration may use this field before
            // its first write. Only new table identities need another pass.
            for scope in &mut self.scopes {
                scope.field_changed = true;
            }
        }
    }

    fn member(&mut self, table: usize, key: FieldKey, value: Value) {
        if self.scopes.iter().any(|s| s.loop_node.is_some()) {
            self.invalidate(table, Some(&key), &value);
        } else {
            if let Some(branches) = self
                .scopes
                .iter_mut()
                .rev()
                .find_map(|s| s.branches.as_mut())
            {
                branches.remember(table, &self.tables[table], &key);
            }
            if let Some(exits) = &mut self.exits {
                exits.remember(table, &self.tables[table], &key);
            }
            self.insert_member(table, key, value);
        }
    }

    // The public export map stays flat. Walk only the returned table's
    // attached children, without recursing through unbounded dotted paths.
    fn exports(&self, table: usize) -> Exports {
        let mut exports = Exports::new();
        let mut path = String::new();
        // Several keys can alias one table. Cut cycles on the current
        // path and bound repeated traversal and path copies by input size,
        // without capping the number of explicit aliases of any one table.
        const MAX_EXPANSION: usize = 64;
        let sizes: Vec<_> = self
            .tables
            .iter()
            .map(|t| {
                t.members
                    .keys()
                    .map(|k| k.name().map_or(1, |name| name.len() + 1))
                    .sum::<usize>()
                    .max(1)
            })
            .collect();
        let mut remaining = sizes.iter().sum::<usize>().saturating_mul(MAX_EXPANSION);
        let mut active = vec![false; self.tables.len()];
        active[table] = true;
        let mut stack = vec![(table, 0, self.tables[table].members.iter())];
        while let Some((id, len, fields)) = stack.last_mut() {
            path.truncate(*len);
            let Some((key, value)) = fields.next() else {
                active[*id] = false;
                stack.pop();
                continue;
            };
            let Some(key) = key.name().and_then(|name| std::str::from_utf8(name).ok()) else {
                continue;
            };
            path.push_str(key);
            match value {
                Value::Function(end) => {
                    if *id != table {
                        let Some(left) = remaining.checked_sub(path.len()) else {
                            continue;
                        };
                        remaining = left;
                    }
                    exports.insert(path.clone(), *end);
                }
                Value::Table(child) => {
                    if active[*child] || sizes[*child] > remaining {
                        continue;
                    }
                    remaining -= sizes[*child];
                    active[*child] = true;
                    path.push('.');
                    stack.push((*child, path.len(), self.tables[*child].members.iter()));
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
        // An alias declaration keeps the table's identity. A later rebind
        // still updates exports, but does not move lexical ownership.
        if receiver.is_some_and(|name| {
            name != out.scope(Some(row)) && self.names.get(name) != Some(&Value::Alias(table))
        }) {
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
        rhs: &[Node],
        src: &[u8],
    ) -> Value {
        if let Some(n) = single(rhs).filter(|n| n.ty() == b"function") {
            if self.revisiting() {
                return Value::Unknown;
            }
            let row = self.promote(table, name, Some(n));
            if let (Some(out), Some(name)) = (&mut self.out, name) {
                // Keep the spelling at the declaration, even when the
                // table's owner has a different name.
                if let Some(owner) = row.filter(|&r| out.scope(Some(r)) == name) {
                    out.emit(n, Kind::Function, Some(owner), key, 0);
                } else {
                    out.emit(n, Kind::Function, None, &[name, key].join(&b'.'), 0);
                }
            }
            return Value::Function(n.end());
        }
        // Functions are copied by declaration, tables by identity. Neither
        // a copied function nor a table field reparents its source.
        let value = self.binding(rhs, src).unwrap_or(Value::Unknown);
        if matches!(value, Value::Function(_)) {
            self.promote(table, name, None);
        }
        value
    }

    fn fields(
        &mut self,
        expr: Node,
        src: &'a [u8],
        root: usize,
        name: Option<&[u8]>,
        writes: &mut Vec<(usize, Option<FieldKey>, Value)>,
    ) {
        // Record nested literals before their first write: an alias can be
        // saved before the function it will later overwrite is declared.
        let mut pending = vec![(expr, root)];
        while let Some((expr, table)) = pending.pop() {
            let Some(list) = expr.child(b"fieldlist") else {
                continue;
            };
            let mut computed = None;
            let mut position = 0u32;
            let mut slots = HashMap::<FieldKey, usize>::new();
            for field in list.children().into_iter().filter(|f| f.ty() == b"field") {
                let children = tokens(field);
                let (key, rhs) = if let Some(eq) = children.iter().position(|n| n.ty() == b"=") {
                    let key = match &children[..eq] {
                        [id] => {
                            let Some(key) = identifier(*id, src) else {
                                continue;
                            };
                            Some(FieldKey::named(key))
                        }
                        [left, expr @ .., right]
                            if left.ty() == b"field_left_bracket"
                                && right.ty() == b"field_right_bracket" =>
                        {
                            bracket_key(expr, src)
                        }
                        _ => continue,
                    };
                    (key, &children[eq + 1..])
                } else {
                    // Only positional fields advance the one-based index.
                    position += 1;
                    (
                        Some(FieldKey::number(f64::from(position))),
                        children.as_slice(),
                    )
                };
                let value = if let Some(literal) = self.constructor(rhs, src) {
                    let child = self.literal_table(literal, None);
                    pending.push((literal, child));
                    Value::Table(child)
                } else if let Some(key) = key
                    .as_ref()
                    .and_then(FieldKey::name)
                    .filter(|_| table == root && !self.conditional())
                {
                    self.field(table, name, key, rhs, src)
                } else {
                    self.binding(rhs, src).unwrap_or(Value::Unknown)
                };
                if let Some(key) = key {
                    // An explicit index can collide with a positional field.
                    // A later mutation must reach either possible receiver.
                    if key.name().is_none() {
                        if let Some(&at) = slots.get(&key) {
                            let slot = &mut writes[at].2;
                            let mut possible = Value::Unknown;
                            possible.include(Some(slot));
                            possible.include(Some(&value));
                            *slot = possible;
                            continue;
                        }
                        slots.insert(key.clone(), writes.len());
                    }
                    writes.push((table, Some(key), value));
                } else {
                    computed.get_or_insert(Value::Unknown).include(Some(&value));
                }
            }
            // Constructor assignments have no guaranteed order. Keep declarations
            // and ownership, but a computed key can replace any named export.
            if let Some(possible) = computed {
                writes.push((table, None, possible));
            }
        }
    }

    fn initialize(&mut self, writes: Vec<(usize, Option<FieldKey>, Value)>) {
        for (table, key, value) in writes {
            if self.conditional() && !self.revisiting() {
                // The first initialization cannot affect an earlier read.
                // An escaping receiver will itself trigger a loop revisit.
                self.tables[table].invalidate(key.as_ref(), &value);
            } else if let Some(key) = key {
                self.member(table, key, value);
            } else {
                self.invalidate(table, None, &value);
            }
        }
    }

    fn binding(&self, nodes: &[Node], src: &[u8]) -> Option<Value> {
        let first = single(nodes).and_then(|n| self.table_argument(n, src));
        let nodes = first.as_deref().unwrap_or(nodes);
        // Parentheses can surround the whole expression or just a receiver.
        let groups = nodes.iter().take_while(|n| n.ty() == b"left_paren").count();
        let (base, rest) = nodes[groups..].split_first()?;
        let value = self.read(identifier(*base, src)?)?;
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
        let mut keys = selectors(parts, src, None)?;
        let key = keys.pop()?;
        Some(MemberTarget {
            parent: self.select(receiver, &keys),
            key,
            direct_name: keys.is_empty().then_some(name),
        })
    }

    // The receiver is uncertain, but a literal key still rules out other
    // fields. Drain matching entries so repeated writes cannot rescan all
    // tables. A later definite assignment records a fresh entry.
    fn invalidate_any_receiver(&mut self, key: Option<&FieldKey>) {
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
                self.invalidate(table, Some(key), &Value::Unknown);
            }
        } else {
            for (key, tables) in std::mem::take(index) {
                for table in tables {
                    self.invalidate(table, Some(&key), &Value::Unknown);
                }
            }
        }
    }

    fn invalidate_target(&mut self, target: MemberTarget, value: &Value) {
        if matches!(target.parent, Value::TooMany) {
            return self.invalidate_any_receiver(target.key.as_ref());
        }
        for &table in target.parent.tables() {
            self.invalidate(table, target.key.as_ref(), value);
        }
    }

    fn member_value(
        &mut self,
        target: &MemberTarget,
        rhs: &[Node],
        src: &'a [u8],
        fields: &mut Vec<(usize, Option<FieldKey>, Value)>,
    ) -> Value {
        if let Some(literal) = self.constructor(rhs, src) {
            let child = self.literal_table(literal, None);
            self.fields(literal, src, child, None, fields);
            return Value::Table(child);
        }
        if let (Value::Table(table), Some(key), Some(name)) = (
            &target.parent,
            target.key.as_ref().and_then(FieldKey::name),
            target.direct_name,
        ) {
            self.field(*table, Some(name), key, rhs, src)
        } else {
            self.binding(rhs, src).unwrap_or(Value::Unknown)
        }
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
        if let Some(receiver) = self.read(name) {
            path.reverse();
            path.extend_from_slice(suffix);
            if let Some(target) = self.member_target(receiver, name, &path, src) {
                self.invalidate_target(target, &Value::Unknown);
            }
        }
    }

    fn assignment(&mut self, stmt: Node, src: &'a [u8]) {
        let children = tokens(stmt);
        let local = children.first().is_some_and(|c| c.ty() == b"local");
        let mut sides = children.splitn(2, |c| c.ty() == b"=");
        let targets = sides.next().unwrap_or_default();
        let multiple = targets.iter().any(|c| c.ty() == b",");
        let initializers = sides.next();
        let mut values = initializers.unwrap_or_default().split(|c| c.ty() == b",");
        // Both receivers and right-hand sides see the old bindings.
        let mut writes = Vec::new();
        let mut member_writes = Vec::new();
        let mut fields = Vec::new();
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
                let node = if multiple { *target } else { stmt };
                let pending = match self.names.get(name) {
                    Some(Value::Uninitialized(row)) if !local => Some(*row),
                    _ => None,
                };
                let file_local = local && self.scopes.is_empty();
                if file_local && initializers.is_none() && !stmt.has_error() {
                    // Reserve the declaration span, but expose no symbol
                    // until a definite initializer and a use prove it.
                    let binding = self.out.as_mut().map_or(Value::Unknown, |out| {
                        Value::Uninitialized(out.emit(
                            node,
                            Kind::Module,
                            None,
                            name,
                            SCOPE_ONLY | LOCAL,
                        ))
                    });
                    writes.push((name, binding));
                    continue;
                }
                let binding = match single(rhs) {
                    Some(expr) if expr.ty() == b"tableconstructor" => {
                        let row = if file_local {
                            self.out.as_mut().map(|out| {
                                out.emit(node, Kind::Module, None, name, SCOPE_ONLY | LOCAL)
                            })
                        } else {
                            pending
                        };
                        let table = self.literal_table(expr, row);
                        self.fields(expr, src, table, Some(name), &mut fields);
                        if self.conditional() {
                            Value::Possible(Rc::from([table]))
                        } else {
                            Value::Table(table)
                        }
                    }
                    Some(expr) if expr.ty() == b"function_call" && !self.conditional() => {
                        Value::Table(self.table(None))
                    }
                    // Copy the value at assignment time, including a function's
                    // declaration identity or the selected child table.
                    _ => match self.binding(rhs, src) {
                        Some(Value::Table(table)) if local || pending.is_some() => {
                            Value::Alias(table)
                        }
                        other => other.unwrap_or(Value::Unknown),
                    },
                };
                writes.push((name, binding));
            } else {
                let receiver = self.receiver(name);
                if let Some(target) = self.member_target(receiver, name, &path[1..], src) {
                    let value = self.member_value(&target, rhs, src, &mut fields);
                    member_writes.push((target, value));
                }
            }
        }
        // In M.sub, M.sub.ping = {}, send the second write belongs to
        // the original child, even after the first one detaches it.
        for (target, value) in member_writes {
            if let (Value::Table(table), Some(key)) = (&target.parent, &target.key) {
                self.member(*table, key.clone(), value);
            } else {
                self.invalidate_target(target, &value);
            }
        }
        // No left-hand side can refer to a fresh right-hand table, even
        // through an oversized receiver set. Populate those tables after
        // invalidating old members, using the values read before any write.
        self.initialize(fields);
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
        let mut receiver = self.receiver(id);
        let mut parts = key.split(|&c| c == b'.');
        let Some(leaf) = parts.next_back() else {
            return;
        };
        for part in parts {
            let next = self.select(receiver.clone(), &[Some(FieldKey::named(part))]);
            receiver = match (receiver, next) {
                // A dotted declaration may be the first evidence of a
                // subtable. Never invent a child over an uncertain alias.
                (Value::Table(parent), Value::Unknown) if !self.conditional() => {
                    Value::Table(self.child_table(parent, part))
                }
                (_, next) => next,
            };
        }
        let leaf = FieldKey::named(leaf);
        if let Value::Table(table) = receiver {
            if path.len() == 2 {
                // The ordinary walk already emitted the declaration.
                self.promote(table, Some(id), Some(stmt));
            }
            self.member(table, leaf, Value::Function(stmt.end()));
        } else if matches!(receiver, Value::TooMany) {
            self.invalidate_any_receiver(Some(&leaf));
        } else {
            for &table in receiver.tables() {
                self.invalidate(table, Some(&leaf), &Value::Unknown);
            }
        }
    }

    fn constructor(&self, rhs: &[Node], src: &[u8]) -> Option<Node> {
        let expr = single(rhs)?;
        if expr.ty() == b"tableconstructor" {
            return Some(expr);
        }
        single(&self.table_argument(expr, src)?).filter(|n| n.ty() == b"tableconstructor")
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

    fn result(&mut self, nodes: &[Node], src: &'a [u8]) -> Option<usize> {
        let first = single(nodes).and_then(|expr| self.table_argument(expr, src));
        let nodes = first.as_deref().unwrap_or(nodes);
        if let Some(expr) = single(nodes).filter(|expr| expr.ty() == b"tableconstructor") {
            let table = self.table(None);
            let mut fields = Vec::new();
            self.fields(expr, src, table, None, &mut fields);
            self.initialize(fields);
            return Some(table);
        }
        // A returned selector has the same binding as a local alias.
        // Only a definite table can supply exports to a caller.
        match self.binding(nodes, src)? {
            Value::Table(table) => Some(table),
            _ => None,
        }
    }

    fn returned(&mut self, stmt: Node, src: &'a [u8]) {
        if self.terminal || self.scopes.iter().any(|scope| scope.terminal) {
            return;
        }
        let children = tokens(stmt);
        let mut first = None;
        if let Some((_, values)) = children.split_first().filter(|_| !stmt.has_error()) {
            for (index, part) in values.split(|c| c.ty() == b",").enumerate() {
                if let Some(table) = self.result(part, src) {
                    self.promote(table, None, None);
                    if index == 0 {
                        first = Some(table);
                    }
                }
            }
        }
        self.mark_terminal();
        let Some(exits) = &mut self.exits else {
            self.exits = Some(Exits {
                table: first,
                ..Default::default()
            });
            return;
        };
        if exits.table != first {
            exits.table = None;
        }
        for (slot, old) in std::mem::take(&mut exits.changed) {
            if self.tables[slot.0].get(&slot.1) != old {
                exits.conflicts.insert(slot);
            }
        }
    }

    fn returned_exports(&mut self, incomplete: bool) -> Exports {
        let Some(exits) = self.exits.take().filter(|_| self.terminal) else {
            return Exports::new();
        };
        let Some(table) = exits.table else {
            return Exports::new();
        };
        if let (Some(out), Some(row)) = (&mut self.out, self.tables[table].row) {
            out.rows[row].flags &= !LOCAL;
        }
        // A partial loop or branch restoration cannot prove a target.
        if incomplete || self.remaining_undo.is_none() {
            return Exports::new();
        }
        // Restore the last reachable exit after the final arm unwinds.
        // Only slots that disagreed at an earlier return are excluded.
        for ((table, key), old) in exits.changed {
            self.insert_member(table, key, old);
        }
        for (table, key) in exits.conflicts {
            self.tables[table].take_field(&key);
        }
        self.exports(table)
    }
}

// Both sides use the same parsed selectors. A read may close groups
// around a receiver. Only a write can contain a recovered string argument.
fn selectors(
    mut parts: &[Node],
    src: &[u8],
    groups: Option<usize>,
) -> Option<Vec<Option<FieldKey>>> {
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
                (Some(FieldKey::named(key)), rest)
            }
            [open, rest @ ..] if open.ty() == b"[" => {
                let (expr, rest) = bracket_contents(rest)?;
                (bracket_key(expr, src), rest)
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

// Lua flattens the argument into sibling tokens. Accept only a single
// dotted path rooted at script, with no calls, indices or extra arguments.
pub(in crate::syntax) fn instance_path(args: Node, src: &[u8], file: &str) -> Option<String> {
    let (stem, ext) = file.rsplit_once('.')?;
    if !ext.eq_ignore_ascii_case("luau") || args.ty() != b"function_arguments" || args.has_error() {
        return None;
    }
    let parts = tokens(args);
    let (root, mut rest) = parts.split_first()?;
    if identifier(*root, src)? != b"script" {
        return None;
    }
    // Rojo's module, server and client initializers represent their
    // directory. Other scripts start one level below it.
    let mut path = Vec::new();
    let module = stem.rsplit('/').next()?;
    if !matches!(module, "init" | "init.server" | "init.client") {
        path.push(module);
    }
    while let [dot, id, tail @ ..] = rest {
        if !matches!(dot.ty(), b"." | b"table_dot") {
            return None;
        }
        let name = std::str::from_utf8(identifier(*id, src)?).ok()?;
        if name == "Parent" {
            if path.is_empty() || path.last() == Some(&"..") {
                path.push("..");
            } else {
                path.pop();
            }
        } else {
            path.push(name);
            if tail.is_empty() {
                return Some(format!("./{}", path.join("/")));
            }
        }
        rest = tail;
    }
    None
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
    // Direct assignments cost one saved slot each. Indirect writes can
    // revisit a table's entire key set on each arm. Limit their combined
    // replay to a constant multiple of the source, as for loop revisits.
    const MAX_INDIRECT_REPLAYS: usize = 16;
    let mut bindings = Bindings {
        out,
        remaining_undo: Some(src.len().saturating_mul(MAX_INDIRECT_REPLAYS)),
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
    let exports = bindings.returned_exports(incomplete);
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
    fn lua_computed_writes_bound_repeated_branch_restores() {
        let mut bindings = Bindings {
            remaining_undo: Some(8),
            ..Default::default()
        };
        let root = bindings.table(None);
        let key = FieldKey::named(b"ping");
        bindings.insert_member(root, key.clone(), Value::Function(1));
        bindings.scopes.push(Scope {
            branches: Some(Branches::default()),
            ..Default::default()
        });
        for _ in 0..2 {
            bindings.invalidate(root, None, &Value::Unknown);
            bindings.next_branch();
            assert!(matches!(
                bindings.tables[root].get(&key),
                Value::Function(1)
            ));
        }
        bindings.invalidate(root, None, &Value::Unknown);
        bindings.next_branch();
        assert!(bindings.remaining_undo.is_none());
        assert!(bindings.tables[root].members.is_empty());
        // A partly restored state must never establish a call.
        bindings.insert_member(root, key, Value::Function(1));
        bindings.exits = Some(Exits {
            table: Some(root),
            ..Default::default()
        });
        bindings.terminal = true;
        assert!(bindings.returned_exports(false).is_empty());
    }

    #[test]
    fn lua_computed_reads_only_join_distinct_table_receivers() {
        let mut bindings = Bindings::default();
        let root = bindings.table(None);
        let child = bindings.table(None);
        for i in 0..128 {
            bindings.insert_member(
                root,
                FieldKey::named(format!("f{i}").as_bytes()),
                Value::Function(i),
            );
            bindings.insert_member(
                root,
                FieldKey::named(format!("a{i}").as_bytes()),
                Value::Table(child),
            );
        }
        INCLUSIONS.with(|count| count.set(0));
        for _ in 0..16 {
            let value = bindings.select(Value::Table(root), &[None]);
            assert!(matches!(value, Value::Possible(_)));
            assert_eq!(value.tables(), &[child]);
        }
        let visits = INCLUSIONS.with(|count| count.get());
        assert!(visits <= 32, "{visits} joins for 16 computed reads");
        assert_eq!(bindings.tables[root].child_refs.len(), 1);
        bindings.invalidate(root, None, &Value::Unknown);
        for i in 0..128 {
            assert_eq!(bindings.tables[root].children().tables(), &[child]);
            bindings.insert_member(
                root,
                FieldKey::named(format!("a{i}").as_bytes()),
                Value::Unknown,
            );
        }
        assert!(matches!(bindings.tables[root].children(), Value::Unknown));
    }

    #[test]
    fn lua_computed_receivers_recover_after_oversized_fields_are_replaced() {
        let mut bindings = Bindings::default();
        let root = bindings.table(None);
        for i in 0..=MAX_RECEIVERS {
            let child = bindings.table(None);
            bindings.insert_member(
                root,
                FieldKey::named(format!("a{i}").as_bytes()),
                Value::Table(child),
            );
            bindings.invalidate(
                root,
                Some(&FieldKey::named(b"choice")),
                &Value::Table(child),
            );
        }
        assert!(matches!(bindings.tables[root].children(), Value::TooMany));
        bindings.insert_member(root, FieldKey::named(b"a0"), Value::Unknown);
        assert!(matches!(bindings.tables[root].children(), Value::TooMany));
        bindings.insert_member(root, FieldKey::named(b"choice"), Value::Function(1));
        assert_eq!(
            bindings.tables[root].children().tables().len(),
            MAX_RECEIVERS
        );
        bindings.invalidate(root, None, &Value::Table(1));
        assert!(matches!(bindings.tables[root].children(), Value::TooMany));
    }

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

#[cfg(test)]
thread_local! {
    static INCLUSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
