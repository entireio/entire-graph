// Shared AST walk for the Go, TS/TSX, and JS grammars. The caller must
// keep the native tree live until all declaration rows have been consumed.
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};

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

// The receiver's type name from the syntax tree: `q *Queue[K, V]` names
// Queue, `b *pkg.Box` names Box. Comments are not types.
fn receiver_type(n: Node, src: &[u8]) -> Option<Vec<u8>> {
    let param = n
        .field(b"receiver")?
        .children()
        .into_iter()
        .find(|c| c.ty() == b"parameter_declaration")?;
    let mut t = param.field(b"type")?;
    loop {
        t = match t.ty() {
            b"pointer_type" | b"parenthesized_type" => t
                .children()
                .into_iter()
                .find(|c| c.ty() != b"comment")?,
            b"generic_type" => t.field(b"type")?,
            b"qualified_type" => t.field(b"name")?,
            b"type_identifier" => return Some(trim(t.text(src)).to_vec()),
            _ => return None,
        };
    }
}

fn receiver(n: Node, src: &[u8]) -> Vec<u8> {
    if let Some(name) = receiver_type(n, src) {
        return name;
    }
    // A receiver the tree does not spell out falls back to goReceiverName's
    // reading of the normalized signature before the body.
    let text = unsafe {
        let end = n
            .field(b"body")
            .map_or_else(|| ts_node_end_byte(n), |b| ts_node_start_byte(b));
        &src[ts_node_start_byte(n) as usize..end as usize]
    };
    let signature = String::from_utf8_lossy(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let Some((_, tail)) = signature.split_once("func (") else {
        return vec![];
    };
    let Some((raw, _)) = tail.split_once(')') else {
        return vec![];
    };
    // `q *Queue[K, V]` names Queue. Its type arguments are not the receiver.
    let spelling = raw
        .split('[')
        .next()
        .unwrap_or("")
        .split_whitespace()
        .next_back()
        .unwrap_or("")
        .trim_matches(['*', '(', ')']);
    spelling
        .rsplit('.')
        .next()
        .unwrap_or("")
        .as_bytes()
        .to_vec()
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
    #[cfg(feature = "standalone")]
    Struct,
    #[cfg(feature = "standalone")]
    Trait,
    #[cfg(feature = "standalone")]
    Message,
    #[cfg(feature = "standalone")]
    Service,
    #[cfg(feature = "standalone")]
    Rpc,
    #[cfg(feature = "standalone")]
    Module,
    #[cfg(feature = "standalone")]
    Block,
    #[cfg(feature = "standalone")]
    Setting,
    #[cfg(feature = "standalone")]
    Protocol,
    #[cfg(feature = "standalone")]
    Table,
    #[cfg(feature = "standalone")]
    View,
    #[cfg(feature = "standalone")]
    Index,
    #[cfg(feature = "standalone")]
    Trigger,
    // A Java `@interface`. Search never ranks it; see the host's
    // searchExcludedKind.
    #[cfg(feature = "standalone")]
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

fn visit(
    root: Node,
    src: &[u8],
    lang: u32,
    _inline_vue: bool,
    limit: u32,
    cancelled: &AtomicU32,
) -> Declarations {
    let mut out = Declarations::default();
    let mut stack = vec![(root, Context::default())];
    let js = lang != 0;
    while let Some((n, ctx)) = stack.pop() {
        if cancelled.load(Ordering::Relaxed) != 0 {
            break;
        }
        if ctx.depth >= limit {
            out.exceeded = true;
            continue;
        }
        let ty = n.ty();
        let mut next = Context {
            depth: ctx.depth + 1,
            parent: ty,
            top_export: ty == b"export_statement" && ctx.parent == b"program",
            export_decl: ctx.top_export
                && matches!(ty, b"lexical_declaration" | b"variable_declaration"),
            ..ctx
        };
        let children = n.children();
        if ctx.scope.is_some()
            && matches!(
                ty,
                b"field_declaration"
                    | b"public_field_definition"
                    | b"field_definition"
                    | b"property_signature"
            )
        {
            let mut fields = Vec::new();
            if ty == b"field_declaration" {
                fields.extend(
                    children
                        .iter()
                        .filter(|c| c.ty() == b"field_identifier")
                        .map(|c| c.text(src)),
                );
            } else if let Some(name) = n.field(b"name") {
                fields.push(name.text(src))
            } else if let Some(c) = children
                .iter()
                .find(|c| matches!(c.ty(), b"property_identifier" | b"field_identifier"))
            {
                if !c.text(src).is_empty() {
                    fields.push(c.text(src))
                }
            }
            if !fields.is_empty() {
                next.local = true;
                if matches!(ty, b"public_field_definition" | b"field_definition") {
                    if let Some(value) = n.function_value() {
                        next.scope =
                            Some(out.emit(n, Kind::Method, ctx.scope, fields[0], METHOD_FIELD));
                        next.callable = true;
                        stack.push((value, next));
                        continue;
                    }
                }
                for name in fields {
                    out.emit(n, Kind::Field, ctx.scope, name, 0);
                }
                // Mirrors initializerTypeBodies. Only nested type bodies
                // restart a normal walk, at the field's depth plus one.
                let mut pending: Vec<_> = children.into_iter().map(|c| (c, next.depth)).collect();
                while let Some((c, d)) = pending.pop() {
                    if d >= limit {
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
        #[cfg(feature = "standalone")]
        // The Vue pass supplies its own names and component ownership.
        if !_inline_vue && bindings::binding(n, src, lang, ctx, &mut out, &mut next) {
            stack.extend(children.into_iter().rev().map(|c| (c, next)));
            continue;
        }
        let mut flags = 0;
        let mut scope = None;
        let scoped = if ctx.scope.is_some() {
            Kind::Method
        } else {
            Kind::Function
        };
        let candidate = match ty {
            b"class" | b"class_declaration" | b"abstract_class_declaration" => Some(Kind::Class),
            b"interface_declaration" => Some(Kind::Interface),
            b"type_spec" | b"type_alias_declaration" => Some(Kind::Type),
            b"enum_declaration" => Some(Kind::Enum),
            b"abstract_method_signature" if lang == 1 => Some(Kind::Method),
            b"method_signature" if lang == 1 && ctx.parent == b"class_body" => {
                flags = BODYLESS;
                Some(Kind::Method)
            }
            b"function_signature" if lang == 1 => {
                flags = BODYLESS;
                Some(scoped)
            }
            b"function_declaration" => Some(scoped),
            b"method_elem" | b"method_spec" if !js && ctx.scope.is_some() => Some(Kind::Method),
            b"method_declaration" | b"method_definition" => Some(Kind::Method),
            b"variable_declarator" if n.function_value().is_some() => Some(Kind::Function),
            b"variable_declarator" if ctx.export_decl => Some(Kind::Variable),
            b"function_expression" | b"generator_function"
                if ctx.parent != b"variable_declarator" =>
            {
                Some(scoped)
            }
            _ => None,
        };
        let mut emitted = false;
        if let Some(mut kind) = candidate {
            let mut owned;
            let mut name = match ty {
                b"method_elem" | b"method_spec" => children
                    .iter()
                    .find(|c| c.ty() == b"field_identifier")
                    .map_or(&b""[..], |c| c.text(src)),
                b"function_expression" | b"generator_function" => {
                    n.field(b"name").map_or(&b""[..], |c| trim(c.text(src)))
                }
                _ => n.name(src, limit),
            };
            if !name.is_empty() {
                emitted = true;
                if kind == Kind::Method {
                    scope = ctx.scope;
                    if ty == b"method_declaration" {
                        owned = receiver(n, src);
                        if !owned.is_empty() {
                            scope = None;
                            if !name
                                .strip_prefix(owned.as_slice())
                                .is_some_and(|tail| tail.starts_with(b"."))
                            {
                                owned.push(b'.');
                                owned.extend_from_slice(name);
                                name = &owned;
                            }
                        }
                    }
                    if js
                        && ctx.callable
                        && matches!(
                            ty,
                            b"function_declaration"
                                | b"function_expression"
                                | b"generator_function"
                        )
                    {
                        kind = Kind::Function;
                    }
                }
                let callable = matches!(kind, Kind::Function | Kind::Method);
                if callable && ctx.local {
                    flags |= LOCAL
                }
                let id = out.emit(n, kind, scope, name, flags);
                if matches!(kind, Kind::Class | Kind::Type | Kind::Interface) {
                    next.scope = Some(id);
                    next.callable = false;
                }
                if callable {
                    next.local = true;
                    if js && ctx.scope.is_some() {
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
            }
        }
        if !emitted
            && js
            && matches!(
                ty,
                b"arrow_function" | b"function_expression" | b"generator_function"
            )
        {
            next.local = true;
            next.callable = true;
        }
        stack.extend(children.into_iter().rev().map(|c| (c, next)));
    }
    out
}

#[cfg(not(feature = "standalone"))]
#[repr(C)]
struct Output {
    rows: *const Row,
    count: usize,
    names: *const u8,
    exceeded: u32,
    owner: *mut Declarations,
}

// The caller lends the source and atomic flag for the duration of visit.
// A boxed owner retains the native arrays until Go has copied the data.
#[cfg(not(feature = "standalone"))]
#[no_mangle]
unsafe extern "C" fn rust_syntax_walk(
    node: Node,
    source: *const u8,
    len: usize,
    lang: u32,
    limit: u32,
    cancelled: *const AtomicU32,
) -> Output {
    let src = if len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(source, len) }
    };
    let result = Box::new(visit(node, src, lang, false, limit, unsafe { &*cancelled }));
    Output {
        rows: result.rows.as_ptr(),
        count: result.rows.len(),
        names: result.names.as_ptr(),
        exceeded: result.exceeded.into(),
        owner: Box::into_raw(result),
    }
}

#[cfg(not(feature = "standalone"))]
#[no_mangle]
unsafe extern "C" fn rust_syntax_free(owner: *mut Declarations) {
    drop(unsafe { Box::from_raw(owner) })
}
