//! Iterative declaration walk with family-selected rules for names,
//! ownership, body scopes and source metadata.
use super::*;

#[path = "../lang/scripting/lua.rs"]
pub(super) mod lua;

extern "C" {
    fn ts_node_next_named_sibling(n: Node) -> Node;
    fn ts_node_prev_named_sibling(n: Node) -> Node;
    fn ts_node_parent(n: Node) -> Node;
}

impl Node {
    pub(super) fn parent(self) -> Option<Node> {
        // ts_node_parent searches down from the root; the scope table's
        // counting test asserts it never calls this.

        #[cfg(test)]
        PARENT_CALLS.with(|c| c.set(c.get() + 1));
        let n = unsafe { ts_node_parent(self) };
        (!n.id.is_null()).then_some(n)
    }
    pub(super) fn child(self, ty: &[u8]) -> Option<Node> {
        self.children().into_iter().find(|c| c.ty() == ty)
    }
    pub(super) fn sibling(self, next: bool) -> Option<Node> {
        let n = unsafe {
            if next {
                ts_node_next_named_sibling(self)
            } else {
                ts_node_prev_named_sibling(self)
            }
        };
        (!n.id.is_null()).then_some(n)
    }
    pub(super) fn find(self, types: &[&[u8]]) -> Option<Node> {
        let mut stack = vec![(self, 0)];
        while let Some((n, depth)) = stack.pop() {
            if depth >= LIMIT {
                continue;
            }
            if types.contains(&n.ty()) {
                return Some(n);
            }
            stack.extend(
                n.children()
                    .into_iter()
                    .rev()
                    .filter(|c| {
                        !matches!(c.ty(), b"modifiers" | b"annotation" | b"type_parameters")
                    })
                    .map(|child| (child, depth + 1)),
            );
        }
        None
    }
    fn ident(self, src: &[u8]) -> &[u8] {
        let field = self.field(b"name").or_else(|| self.field(b"property"));
        let n = field.unwrap_or(self);
        let id = n.find(&[
            b"alias",
            b"bare_key",
            b"class_name",
            b"constant",
            b"field_identifier",
            b"field_name",
            b"identifier",
            b"id_name",
            b"message_name",
            b"module_name",
            b"name",
            b"package_identifier",
            b"property_identifier",
            b"rpc_name",
            b"service_name",
            b"simple_identifier",
            b"template_literal",
            b"type_constructor",
            b"type_identifier",
            b"value_name",
            b"word",
        ]);
        id.or(field).map_or(b"", |c| trim(c.text(src)))
    }
}

#[path = "../lang/beam/nodes.rs"]
pub(super) mod beam;
#[path = "../lang/dart/nodes.rs"]
pub(super) mod dart;
#[path = "../lang/data/nodes.rs"]
pub(super) mod data;
#[path = "../lang/dotnet/nodes.rs"]
pub(super) mod dotnet;
#[path = "../lang/functional/nodes.rs"]
pub(super) mod functional;
#[path = "../lang/hcl/nodes.rs"]
pub(super) mod hcl;
#[path = "../lang/javascript/nodes.rs"]
pub(super) mod javascript;
#[path = "../lang/jvm/nodes.rs"]
pub(super) mod jvm;
#[path = "../lang/lisp/nodes.rs"]
pub(super) mod lisp;
#[path = "../lang/php/nodes.rs"]
pub(super) mod php;
#[path = "../lang/scientific/nodes.rs"]
pub(super) mod scientific;
#[path = "../lang/scripting/nodes.rs"]
pub(super) mod scripting;
#[path = "../lang/swift/nodes.rs"]
pub(super) mod swift;
#[path = "../lang/zig/nodes.rs"]
pub(super) mod zig;
pub(crate) use functional::ocaml_top_level;

// Refine a class-like node by the first non-modifier word of its
// original source. Directives between an annotation and the declaration
// therefore keep the class kind even when the AST contains "struct".
fn class_kind(mut source: &[u8]) -> Kind {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    loop {
        source = source.trim_ascii_start();
        if let Some(annotation) = source.strip_prefix(b"@") {
            let end = annotation
                .iter()
                .position(|&b| !word(b) && b != b'.')
                .unwrap_or(annotation.len());
            source = annotation[end..].trim_ascii_start();
            if source.starts_with(b"(") {
                let mut depth = 0;
                let mut quote = None;
                let mut escaped = false;
                let Some(close) = source.iter().position(|&b| {
                    if escaped {
                        escaped = false;
                    } else if let Some(q) = quote {
                        if b == q {
                            quote = None;
                        } else if b == b'\\' {
                            escaped = true;
                        }
                    } else {
                        match b {
                            b'(' => depth += 1,
                            b')' => depth -= 1,
                            34 | 39 | 96 => quote = Some(b),
                            _ => {}
                        }
                    }
                    depth == 0
                }) else {
                    return Kind::Class;
                };
                source = &source[close + 1..];
            }
            continue;
        }
        let end = source
            .iter()
            .position(|&b| !word(b))
            .unwrap_or(source.len());
        let (token, rest) = source.split_at(end);
        match token {
            b"public" | b"private" | b"protected" | b"internal" | b"abstract" | b"final"
            | b"open" | b"sealed" | b"static" | b"inner" | b"data" | b"value" | b"expect"
            | b"actual" | b"external" | b"partial" | b"fun" | b"export" | b"default" => {}
            b"interface" if rest.trim_ascii_start().starts_with(b"class ") => {}
            b"interface" | b"protocol" => return Kind::Interface,
            b"struct" => return Kind::Struct,
            b"enum" => return Kind::Enum,
            _ => return Kind::Class,
        }
        source = rest;
    }
}

fn declaration(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    use Kind::*;
    let kind = match n.ty() {
        b"class_declaration"
        | b"class_definition"
        | b"abstract_class_declaration"
        | b"object_definition" => class_kind(n.text(src)),
        b"interface_declaration" | b"interface_definition" => Interface,
        b"struct_declaration" | b"struct_definition" => Struct,
        b"enum_declaration" => Enum,
        b"trait_definition" | b"trait_declaration" => Trait,
        b"type_definition"
        | b"type_alias_declaration"
        | b"data_type"
        | b"newtype"
        | b"type_synomym"
        | b"abstract_definition"
        | b"primitive_definition" => Type,
        b"module_definition" | b"module_attribute" => Module,
        b"method_declaration" | b"method_definition" => Method,
        b"function_declaration" | b"value_definition" => Function,
        b"function_definition" => Function,
        _ => return None,
    };
    Some((kind, n.ident(src)))
}
fn fields(n: Node, src: &[u8]) -> Vec<&[u8]> {
    let declaration = n.child(b"variable_declaration").unwrap_or(n);
    declaration
        .children()
        .into_iter()
        .filter(|c| c.ty() == b"variable_declarator")
        .map(|c| c.ident(src))
        .filter(|s| !s.is_empty())
        .collect()
}
fn entries(n: Node, src: &[u8], limit: usize) -> Vec<&[u8]> {
    n.children()
        .into_iter()
        .filter(|c| c.ty() == b"simple_identifier")
        .map(|c| c.text(src))
        .take(limit)
        .collect()
}
fn property(n: Node, src: &[u8]) -> Vec<&[u8]> {
    let name = n.field(b"name").or_else(|| {
        n.child(b"variable_declaration")?
            .child(b"simple_identifier")
    });
    if let Some(name) = name {
        return vec![trim(name.text(src))];
    }
    vec![]
}
#[derive(Clone, Copy, Default)]
struct Context {
    owner: Option<usize>,
    callable: bool,
    local: bool,
    initializer: bool,
    nested_let: bool,
}

enum Enter {
    Continue,
    Children,
    Skip,
}

type Chains = std::collections::HashMap<(usize, usize), Option<(Kind, u32)>>;
type Chain = for<'a> fn(Node, &'a [u8], &mut Chains) -> Option<(Kind, &'a [u8])>;

pub(super) struct Rules {
    declare: fn(Node, &[u8], bool) -> Option<(Kind, &[u8])>,
    fields: Option<fn(Node, &[u8], bool) -> Vec<&[u8]>>,
    enter: Option<fn(Node, &[u8], &mut Context, &mut Declarations) -> Enter>,
    child: Option<fn(Node, &mut Context)>,
    chain: Option<(&'static [u8], Chain)>,
    owned: Option<fn(Node, &[u8]) -> Option<(Kind, Vec<u8>)>>,
    qualify: Option<fn(Node, &[u8], &[u8]) -> Vec<u8>>,
    metadata: fn(&Row, &[u8], Entity) -> Entity,
    flags: fn(Node, bool, bool) -> u32,
    members: &'static [&'static [u8]],
    skip_owner: Option<&'static [u8]>,
    initializer_type: fn(Node) -> bool,
    split_fields: Option<fn(Node, &[u8], &Context, &mut Declarations) -> bool>,
    binding_metadata: Option<fn(&Row, &[u8], Entity, Option<(usize, usize, usize)>) -> Entity>,
    enum_scope: bool,
    annotation_scope: bool,
    nested: fn(Node, Kind, &Context, &Declarations) -> bool,
    nested_callables: bool,
    body_scopes: bool,
    own_functions: bool,
    qualified: bool,
    elements: bool,
}

fn flags(_: Node, callable: bool, local: bool) -> u32 {
    if callable && local {
        LOCAL
    } else {
        0
    }
}

impl Rules {
    pub(super) const DEFAULT: Self = Self {
        declare: declaration,
        fields: None,
        enter: None,
        child: None,
        chain: None,
        owned: None,
        qualify: None,
        metadata: |_, _, e| e,
        flags,
        members: &[],
        skip_owner: None,
        initializer_type: |_| false,
        split_fields: None,
        binding_metadata: None,
        enum_scope: false,
        annotation_scope: false,
        nested: |_, _, _, _| false,
        nested_callables: false,
        body_scopes: false,
        own_functions: true,
        qualified: false,
        elements: false,
    };

    pub(super) fn adjust(
        &self,
        row: &Row,
        src: &[u8],
        mut e: Entity,
        element: Option<(usize, usize, usize)>,
    ) -> Entity {
        if self.elements && row.flags & ELEMENT != 0 {
            // A PHP constant includes the value the mask blanked. An OCaml
            // binding includes its keyword and ends before the next member.
            let Some((start, end, line)) = element else {
                return e;
            };
            let text = &src[start..end];
            let block = String::from_utf8_lossy(text);
            e.start_line = line;
            e.end_line = e.start_line + text.iter().filter(|&&b| b == b'\n').count();
            e.source_start_byte = start;
            e.source_end_byte = end;
            e.signature = normalize(&block).trim().to_owned();
            e.body_hash = hash(&normalize(&block));
            e.fingerprint = fingerprint(&e, &block);
            return e;
        }
        if let Some(metadata) = self.binding_metadata {
            return metadata(row, src, e, element);
        }
        (self.metadata)(row, src, e)
    }
}

fn field_metadata(
    row: &Row,
    src: &[u8],
    mut e: Entity,
    body: impl FnOnce(&mut Entity, &str),
) -> Entity {
    if row.kind != Kind::Field {
        return e;
    }
    let n = row.node;
    let decl = n.child(b"variable_declaration").unwrap_or(n);
    if let Some(ty) = decl.field(b"type").or_else(|| {
        decl.children()
            .into_iter()
            .find(|c| matches!(c.ty(), b"user_type" | b"nullable_type"))
    }) {
        let ty = String::from_utf8_lossy(trim(ty.text(src)));
        e.signature = format!("{} {}", e.name.rsplit('.').next().unwrap_or_default(), ty);
        body(&mut e, &ty);
        e.fingerprint = hash(&normalize(&e.signature));
    }
    e
}

pub(super) fn walk(
    root: Node,
    src: &[u8],
    rules: &Rules,
    mut observe: Option<&mut dyn FnMut(Node)>,
) -> Declarations {
    use Kind::*;
    let mut out = Declarations::default();
    let mut chains = Chains::new();
    let mut stack = vec![(root, 0, Context::default())];
    let resets = rules.nested_callables;
    while let Some((n, depth, mut ctx)) = stack.pop() {
        if depth >= LIMIT {
            out.exceeded = true;
            continue;
        }
        if let Some(observe) = observe.as_mut() {
            observe(n);
        }
        // Only enter type bodies inside field initializers. Keep
        // the field's owner but give anonymous-class members local visibility.
        if ctx.initializer {
            if !(rules.initializer_type)(n)
                && !matches!(n.ty(), b"class_body" | b"interface_body" | b"enum_body")
            {
                stack.extend(n.children().into_iter().rev().map(|c| (c, depth + 1, ctx)));
                continue;
            }
            ctx.initializer = false;
        }

        if let Some(enter) = rules.enter {
            match enter(n, src, &mut ctx, &mut out) {
                Enter::Continue => {}
                Enter::Children => {
                    stack.extend(n.children().into_iter().rev().map(|c| (c, depth + 1, ctx)));
                    continue;
                }
                Enter::Skip => continue,
            }
        }
        if ctx.owner.is_some() {
            let names = rules
                .fields
                .map_or_else(Vec::new, |fields| fields(n, src, ctx.local));
            if !names.is_empty() {
                if !rules
                    .split_fields
                    .is_some_and(|split| split(n, src, &ctx, &mut out))
                {
                    for name in names.into_iter().filter(|s| !s.is_empty()) {
                        out.emit(n, Field, ctx.owner, name, 0);
                    }
                }
                ctx.initializer = true;
                ctx.local = true;
                stack.extend(n.children().into_iter().rev().map(|c| (c, depth + 1, ctx)));
                continue;
            }
        }

        let owned;
        let declared = if let Some(make) = rules.owned {
            owned = make(n, src);
            owned.as_ref().map(|(kind, name)| (*kind, name.as_slice()))
        } else if let Some((_, scan)) = rules.chain.filter(|(ty, _)| n.ty() == *ty) {
            scan(n, src, &mut chains)
        } else {
            (rules.declare)(n, src, ctx.local || ctx.nested_let)
        };
        if let Some((mut kind, name)) = declared.filter(|(_, name)| !name.is_empty()) {
            let qualified = rules
                .qualify
                .map(|qualify| qualify(n, src, name))
                .filter(|v| !v.is_empty());
            let name = qualified.as_deref().unwrap_or(name);
            let callable = matches!(kind, Method | Function);
            let scoped = callable
                && (rules.own_functions || kind != Function)
                && !(rules.qualified && name.contains(&b'.'));
            if scoped && ctx.owner.is_some() {
                if ctx.callable && resets {
                    kind = Function
                } else {
                    kind = Method
                }
            }
            let owner =
                if scoped || rules.members.contains(&n.ty()) || (rules.nested)(n, kind, &ctx, &out)
                {
                    ctx.owner
                } else {
                    None
                };
            let flags = (rules.flags)(n, callable, ctx.local);
            let id = out.emit(n, kind, owner, name, flags);
            // Constructor parameters are members of the enclosing class.
            if rules.skip_owner == Some(n.ty()) {
                stack.extend(n.children().into_iter().rev().map(|c| (c, depth + 1, ctx)));
                continue;
            }
            if matches!(
                kind,
                Class | Interface | Struct | Type | Trait | Module | Protocol
            ) || kind == Enum && rules.enum_scope
                || kind == Annotation && rules.annotation_scope
            {
                ctx.owner = Some(id);
                ctx.callable = false;
            }
            if callable {
                if !rules.body_scopes {
                    ctx.local = true
                }
                if resets && ctx.owner.is_some() {
                    ctx.owner = Some(id);
                    ctx.callable = true;
                }
            }
        }
        if let Some(child) = rules.child {
            child(n, &mut ctx);
        }
        stack.extend(n.children().into_iter().rev().map(|c| (c, depth + 1, ctx)));
    }
    drop_scope_only(&mut out);
    out
}
const SCOPE_ONLY: u32 = 1 << 31;

// Drop rows that only scope their children, keeping each element span on
// the row it belongs to as the indices shift.
fn drop_scope_only(out: &mut Declarations) {
    let mut kept = 0;
    let mut elements = std::collections::HashMap::with_capacity(out.elements.len());
    for (i, row) in out.rows.iter().enumerate() {
        if row.flags & SCOPE_ONLY == 0 {
            if let Some(&span) = out.elements.get(&i) {
                elements.insert(kept, span);
            }
            kept += 1;
        }
    }
    out.elements = elements;
    out.rows.retain(|r| r.flags & SCOPE_ONLY == 0);
}

fn extended(e: &mut Entity, last: Node, src: &[u8]) {
    e.end_line = unsafe { ts_node_end_point(last).row as usize + 1 };
    e.source_end_byte = last.end();
    e.body_hash = hash(&normalize(&String::from_utf8_lossy(
        &src[e.source_start_byte..last.end()],
    )));
}

fn finish_metadata(src: &[u8], mut e: Entity) -> Entity {
    e.fingerprint = fingerprint(
        &e,
        &String::from_utf8_lossy(&src[e.source_start_byte..e.source_end_byte]),
    );
    e
}

#[cfg(test)]
mod element_span_tests {
    use super::*;

    #[test]
    fn element_spans_follow_their_rows_past_scope_only_rows() {
        let mut parser = Parser::new(unsafe { tree_sitter_php() });
        let src = b"<?php\n";
        let tree = parser.parse(src).unwrap();
        let node = unsafe { ts_tree_root_node(tree.0) };
        let mut out = Declarations::default();
        out.emit(node, Kind::Class, None, b"Scope", SCOPE_ONLY);
        let first = out.emit(node, Kind::Variable, None, b"A", ELEMENT);
        out.emit(node, Kind::Class, None, b"Other", SCOPE_ONLY);
        let second = out.emit(node, Kind::Variable, None, b"B", ELEMENT);
        out.elements.insert(first, (1, 2, 3));
        out.elements.insert(second, (4, 5, 6));
        drop_scope_only(&mut out);
        assert_eq!(out.rows.len(), 2);
        assert_eq!(out.elements.get(&0), Some(&(1, 2, 3)));
        assert_eq!(out.elements.get(&1), Some(&(4, 5, 6)));
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static PARENT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
