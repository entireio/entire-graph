// Shared AST walk for the Go, TS/TSX, and JS grammars. The caller must
// keep the native tree live until all declaration rows have been consumed.
use std::borrow::Cow;
use std::ffi::{c_char, c_void, CStr};

#[repr(C)]
#[derive(Clone, Copy)]
struct Node {
    context: [u32; 4],
    id: *const c_void,
    tree: *const c_void,
}

#[repr(C)]
struct Cursor {
    tree: *const c_void,
    id: *const c_void,
    context: [u32; 3],
}

extern "C" {
    fn ts_node_start_byte(n: Node) -> u32;
    fn ts_node_end_byte(n: Node) -> u32;
    fn ts_node_type(n: Node) -> *const c_char;
    fn ts_node_child_by_field_name(n: Node, field: *const c_char, len: u32) -> Node;
    fn ts_node_is_named(n: Node) -> bool;
    fn ts_node_named_child_count(n: Node) -> u32;
    fn ts_tree_cursor_new(n: Node) -> Cursor;
    fn ts_tree_cursor_current_node(cursor: *const Cursor) -> Node;
    fn ts_tree_cursor_goto_first_child(cursor: *mut Cursor) -> bool;
    fn ts_tree_cursor_goto_next_sibling(cursor: *mut Cursor) -> bool;
    fn ts_tree_cursor_delete(cursor: *mut Cursor);
}

// All nodes come from a live parser-owned tree. Grammar names point to
// static strings in the linked grammars. Child cursors never escape.
impl Node {
    fn ty(self) -> &'static [u8] {
        unsafe { CStr::from_ptr(ts_node_type(self)).to_bytes() }
    }
    fn text(self, src: &[u8]) -> &[u8] {
        unsafe { &src[ts_node_start_byte(self) as usize..ts_node_end_byte(self) as usize] }
    }
    fn field(self, field: &[u8]) -> Option<Node> {
        let n =
            unsafe { ts_node_child_by_field_name(self, field.as_ptr().cast(), field.len() as u32) };
        (!n.id.is_null()).then_some(n)
    }
    // A native cursor visits wide files linearly, including generated Go.
    fn children(self) -> Vec<Node> {
        unsafe {
            let count = ts_node_named_child_count(self);
            if count == 0 {
                return Vec::new();
            }
            let mut out = Vec::with_capacity(count as usize);
            let mut cursor = ts_tree_cursor_new(self);
            if ts_tree_cursor_goto_first_child(&mut cursor) {
                loop {
                    let child = ts_tree_cursor_current_node(&cursor);
                    if ts_node_is_named(child) {
                        out.push(child)
                    }
                    if !ts_tree_cursor_goto_next_sibling(&mut cursor) {
                        break;
                    }
                }
            }
            ts_tree_cursor_delete(&mut cursor);
            out
        }
    }
    fn function_value(self) -> Option<Node> {
        self.field(b"value").filter(|n| {
            matches!(
                n.ty(),
                b"arrow_function"
                    | b"function"
                    | b"function_definition"
                    | b"function_expression"
                    | b"generator_function"
                    | b"lambda"
            )
        })
    }
    fn name(self, src: &[u8], limit: u32) -> &[u8] {
        // Match nodeName and nameFromNode, including the fallback descent
        // for computed names, destructuring and grammar error recovery.
        for key in [&b"name"[..], b"property"] {
            if let Some(n) = self.field(key) {
                let found = n.first_name(src, limit);
                if !found.is_empty() {
                    return found;
                }
                let content = trim(n.text(src));
                if !content.is_empty() {
                    return content;
                }
            }
        }
        self.first_name(src, limit)
    }
    fn first_name(self, src: &[u8], limit: u32) -> &[u8] {
        let mut stack = vec![(self, 0)];
        while let Some((n, depth)) = stack.pop() {
            if depth >= limit {
                continue;
            }
            match n.ty() {
                b"field_identifier"
                | b"identifier"
                | b"package_identifier"
                | b"property_identifier"
                | b"template_literal"
                | b"type_identifier" => {
                    let value = trim(n.text(src));
                    if !value.is_empty() {
                        return value;
                    }
                }
                b"modifiers" | b"annotation" | b"type_parameters" if depth != 0 => {}
                _ => stack.extend(
                    n.children()
                        .into_iter()
                        .rev()
                        .map(|child| (child, depth + 1)),
                ),
            }
        }
        b""
    }
}

fn trim(s: &[u8]) -> &[u8] {
    std::str::from_utf8(s).map_or_else(|_| s.trim_ascii(), |v| v.trim().as_bytes())
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Class,
    Interface,
    Type,
    Enum,
    Function,
    Method,
    Variable,
    Field,
    Struct,
    Trait,
    Message,
    Service,
    Rpc,
    Module,
    Block,
    Setting,
    Protocol,
    Table,
    View,
    Index,
    Trigger,
    // A Java `@interface`. Search never ranks it; see the host's
    // searchExcludedKind.
    Annotation,
}
const BODYLESS: u32 = 1;
const LOCAL: u32 = 2;
const METHOD_FIELD: u32 = 4;
// One element of a multi-element declaration node: its own span is in
// `Declarations::elements`, so per-row metadata must not cost the whole node.
const ELEMENT: u32 = 1 << 30;

#[repr(C)]
struct Row {
    node: Node,
    name: usize,
    len: usize,
    unqualified: usize,
    kind: Kind,
    flags: u32,
}
#[derive(Default)]
struct Declarations {
    rows: Vec<Row>,
    names: Vec<u8>,
    exceeded: bool,
    // Source span and start line of each ELEMENT row, by row index.
    elements: std::collections::HashMap<usize, (usize, usize, usize)>,
}
impl Declarations {
    fn scope(&self, owner: Option<usize>) -> &[u8] {
        owner.map_or(b"", |i| {
            let r = &self.rows[i];
            &self.names[r.name..r.name + r.len]
        })
    }
    fn emit(
        &mut self,
        node: Node,
        kind: Kind,
        scope: Option<usize>,
        name: &[u8],
        flags: u32,
    ) -> usize {
        let start = self.names.len();
        if let Some(i) = scope {
            let s = self.scope(scope);
            if !s.is_empty()
                && !name.is_empty()
                && !name
                    .strip_prefix(s)
                    .is_some_and(|tail| tail.starts_with(b"."))
            {
                let r = &self.rows[i];
                self.names.extend_from_within(r.name..r.name + r.len);
                self.names.push(b'.');
            }
        }
        self.names.extend_from_slice(name);
        self.rows.push(Row {
            node,
            name: start,
            len: self.names.len() - start,
            unqualified: name.len(),
            kind,
            flags,
        });
        self.rows.len() - 1
    }
}

#[derive(Clone, Copy, Default)]
struct Context {
    depth: u32,
    scope: Option<usize>,
    callable: bool,
    local: bool,
    parent: &'static [u8],
    // isExportedTopLevelJSVariable requires this exact three-node chain.
    export_decl: bool,
    top_export: bool,
}

struct Candidate<'a> {
    kind: Kind,
    scope: Option<usize>,
    name: Cow<'a, [u8]>,
    flags: u32,
}

enum FieldWalk {
    Initializer,
    Callable(Node),
}

trait Primary {
    const NESTED: bool = false;
    fn child(_: Node, _: Context, _: &mut Context) {}
    fn anonymous(_: Node) -> bool {
        false
    }
    fn field(
        n: Node,
        children: &[Node],
        src: &[u8],
        next: &mut Context,
        out: &mut Declarations,
    ) -> Option<FieldWalk>;
    fn binding(
        n: Node,
        src: &[u8],
        ctx: Context,
        out: &mut Declarations,
        next: &mut Context,
    ) -> bool;
    fn candidate<'a>(
        n: Node,
        children: &[Node],
        src: &'a [u8],
        ctx: Context,
    ) -> Option<Candidate<'a>>;
}

fn visit<P: Primary>(root: Node, src: &[u8], inline: bool) -> Declarations {
    let mut out = Declarations::default();
    let mut stack = vec![(root, Context::default())];
    while let Some((n, ctx)) = stack.pop() {
        if ctx.depth >= LIMIT {
            out.exceeded = true;
            continue;
        }
        let mut next = Context {
            depth: ctx.depth + 1,
            parent: n.ty(),
            ..ctx
        };
        P::child(n, ctx, &mut next);
        let children = n.children();
        if ctx.scope.is_some() {
            if let Some(walk) = P::field(n, &children, src, &mut next, &mut out) {
                next.local = true;
                if let FieldWalk::Callable(value) = walk {
                    next.callable = true;
                    stack.push((value, next));
                    continue;
                }
                // Mirrors initializerTypeBodies. Only nested type bodies
                // restart a normal walk, at the field's depth plus one.
                let mut pending: Vec<_> = children.into_iter().map(|c| (c, next.depth)).collect();
                while let Some((c, d)) = pending.pop() {
                    if d >= LIMIT {
                        out.exceeded = true;
                        continue;
                    }
                    if matches!(c.ty(), b"class_body" | b"interface_body" | b"enum_body") {
                        stack.push((c, next))
                    } else {
                        pending.extend(c.children().into_iter().map(|ch| (ch, d + 1)))
                    }
                }
                continue;
            }
        }

        // Inline component passes supply their own binding names.
        if !inline && P::binding(n, src, ctx, &mut out, &mut next) {
            stack.extend(children.into_iter().rev().map(|c| (c, next)));
            continue;
        }
        if let Some(Candidate {
            kind,
            scope,
            name,
            mut flags,
        }) = P::candidate(n, &children, src, ctx).filter(|c| !c.name.is_empty())
        {
            let callable = matches!(kind, Kind::Function | Kind::Method);
            if callable && ctx.local {
                flags |= LOCAL
            }
            let id = out.emit(n, kind, scope, &name, flags);
            if matches!(kind, Kind::Class | Kind::Type | Kind::Interface) {
                next.scope = Some(id);
                next.callable = false;
            }
            if callable {
                next.local = true;
                if P::NESTED && ctx.scope.is_some() {
                    if out
                        .scope(Some(id))
                        .strip_prefix(out.scope(ctx.scope))
                        .is_some_and(|tail| tail.starts_with(b"."))
                    {
                        next.scope = Some(id);
                    }
                    next.callable = true;
                }
            }
        } else if P::anonymous(n) {
            next.local = true;
            next.callable = true;
        }
        stack.extend(children.into_iter().rev().map(|c| (c, next)));
    }
    out
}
