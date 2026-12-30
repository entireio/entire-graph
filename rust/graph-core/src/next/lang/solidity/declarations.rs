//! Solidity declarations and file-local bindings. Keep byte offsets until the
//! symbol table has assigned compound IDs, including overload disambiguators.
use super::*;
use std::collections::HashMap;

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum RestrictedVisibility {
    Private,
    Internal,
}

#[derive(Default, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Facts {
    pub imports: Vec<Import>,
    pub sites: Vec<Site>,
    pub fields: HashMap<String, TypeRef>,
    // Per declaration offset, a duplicate member name has no unique type.
    pub structs: HashMap<usize, HashMap<String, Option<TypeRef>>>,
    pub restricted: HashMap<usize, RestrictedVisibility>,
    pub parameters: HashMap<usize, Vec<TypeRef>>,
}

#[derive(Default, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Import {
    pub path: String,
    pub line: usize,
    pub namespace: Option<String>,
    pub names: Vec<(String, String)>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Site {
    pub from: Option<usize>, // None for file-scoped using directives
    pub line: usize,
    pub name: String,
    pub kind: Kind,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum Kind {
    Base,
    Using(TypeRef),
    Modifier,
    Emit(usize),
    Call {
        local_type: Option<TypeRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        access: Option<ReceiverAccess>,
        args: usize,
        // Lexical root type and remaining static path of the first positional argument.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first_argument: Option<(TypeRef, String)>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        literal: Option<Literal>,
    },
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum Literal {
    String,
    Integer,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum ReceiverAccess {
    Conversion,
    Indexed(usize),
}

fn unwrap_expression(mut node: Node) -> Option<Node> {
    for _ in 0..MAX_PATH_MEMBERS {
        if !matches!(node.ty(), b"expression" | b"parenthesized_expression") {
            return Some(node);
        }
        node = node.children().into_iter().find(|n| n.ty() != b"comment")?;
    }
    None
}

fn single_literal(arg: Node, src: &[u8]) -> Option<Literal> {
    let expr = unwrap_expression(
        arg.children()
            .into_iter()
            .find(|n| n.ty() == b"expression")?,
    )?;
    match expr.ty() {
        b"string_literal" => Some(Literal::String),
        b"number_literal"
            if expr.text(src).iter().all(u8::is_ascii_digit)
                && std::str::from_utf8(expr.text(src))
                    .ok()?
                    .parse::<u64>()
                    .is_ok() =>
        {
            Some(Literal::Integer)
        }
        _ => None,
    }
}

// Peel a bounded path after a subscript, retaining the number of keys.
// The binder must prove the root is a mapping with exactly this depth.
fn indexed_member(target: Node, src: &[u8]) -> Option<(String, usize)> {
    let mut node = unwrap_expression(target)?;
    let mut parts = Vec::new();
    while node.ty() == b"member_expression" && parts.len() < MAX_PATH_MEMBERS {
        parts.push(text(node.field(b"property")?, src));
        node = unwrap_expression(node.field(b"object")?)?;
    }
    if parts.is_empty() {
        return None;
    }
    let mut keys = 0;
    while node.ty() == b"array_access" && keys < 16 {
        node.field(b"index")?;
        keys += 1;
        node = unwrap_expression(node.field(b"base")?)?;
    }
    if keys == 0 || node.ty() != b"identifier" {
        return None;
    }
    parts.push(text(node, src));
    parts.reverse();
    Some((parts.join("."), keys))
}

fn converted_member(target: Node, src: &[u8]) -> Option<(String, TypeRef)> {
    let member = unwrap_expression(target)?;
    if member.ty() != b"member_expression" {
        return None;
    }
    let object = unwrap_expression(member.field(b"object")?)?;
    let ty = match object.ty() {
        b"type_cast_expression" => object.child(b"primitive_type")?,
        b"call_expression" if argument_count(&object.children()) == 1 => {
            let callee = unwrap_expression(object.field(b"function")?)?;
            if callee.ty() != b"identifier" {
                return None;
            }
            callee
        }
        _ => return None,
    };
    let ty = text(ty, src);
    Some((
        format!("{}.{}", ty, text(member.field(b"property")?, src)),
        TypeRef::Single(ty),
    ))
}

// The result of (new C{salt: ...}()) is a C instance. Do not infer the
// receiver from an arbitrary factory or from a nested argument to it.
fn constructed_member(target: Node, src: &[u8]) -> Option<(String, TypeRef)> {
    let member = unwrap_expression(target)?;
    if member.ty() != b"member_expression" {
        return None;
    }
    let call = unwrap_expression(member.field(b"object")?)?;
    if call.ty() != b"call_expression" {
        return None;
    }
    let mut ctor = unwrap_expression(call.field(b"function")?)?;
    if ctor.ty() == b"struct_expression" {
        ctor = unwrap_expression(ctor.field(b"type")?)?;
    }
    if ctor.ty() != b"new_expression" {
        return None;
    }
    let ty = text(ctor.field(b"name")?, src);
    if ty.is_empty()
        || !ty
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
    {
        return None;
    }
    Some((
        format!("{}.{}", ty, text(member.field(b"property")?, src)),
        TypeRef::Single(ty),
    ))
}

// A nested mapping consists of an ordered list of keys and a final
// value type. Parameter and mapping-entry names do not affect identity.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum TypeRef {
    Single(String),
    Mapping(Vec<String>),
}

impl TypeRef {
    pub fn plain(&self) -> Option<&str> {
        match self {
            Self::Single(name) => Some(name),
            Self::Mapping(_) => None,
        }
    }

    pub fn parts(&self) -> &[String] {
        match self {
            Self::Single(name) => std::slice::from_ref(name),
            Self::Mapping(parts) => parts,
        }
    }
}

fn type_ref(mut node: Node, src: &[u8]) -> TypeRef {
    let mut parts = Vec::new();
    while let (Some(key), Some(value)) = (node.field(b"key_type"), node.field(b"value_type")) {
        if parts.len() == 16 {
            return TypeRef::Single(String::new());
        }
        parts.push(text(key, src));
        node = value;
    }
    let value = type_spelling(node, src);
    if parts.is_empty() {
        TypeRef::Single(value)
    } else {
        parts.push(value);
        TypeRef::Mapping(parts)
    }
}

// Array dimensions are compared in declarations, using-for targets and
// receivers, including imported aliases. Build their keys from syntax tokens
// once, leaving the original declaration text intact for signatures and IDs.
fn type_spelling(node: Node, src: &[u8]) -> String {
    if !node.text(src).contains(&b'[') {
        return text(node, src);
    }
    let mut key = String::new();
    let mut append = |piece: &[u8]| {
        if !piece.is_empty() {
            if !key.is_empty() && !key.ends_with('.') && piece != b"." {
                key.push(' ');
            }
            key.push_str(&String::from_utf8_lossy(piece));
        }
    };
    let mut stack = vec![node];
    let mut end = node.start();
    while let Some(token) = stack.pop() {
        if !matches!(
            token.ty(),
            b"string" | b"unicode_string_literal" | b"hex_string_literal"
        ) {
            let children = token.all_children();
            if !children.is_empty() {
                stack.extend(children.into_iter().rev());
                continue;
            }
        }
        // Some tokens are hidden by the grammar, e.g. the number before
        // a unit. Retain them even when a comment separates the two.
        append(trim(&src[end..token.start()]));
        if token.ty() != b"comment" {
            append(token.text(src));
        }
        end = token.end();
    }
    append(trim(&src[end..node.end()]));
    key
}

fn line(node: Node) -> usize {
    unsafe { ts_node_start_point(node).row as usize + 1 }
}

fn text(node: Node, src: &[u8]) -> String {
    String::from_utf8_lossy(node.text(src)).into_owned()
}

fn import(node: Node, src: &[u8]) -> Option<Import> {
    let mut result = Import {
        path: text(node.field(b"source")?, src)
            .trim_matches(['\'', '"'])
            .into(),
        line: line(node),
        ..Default::default()
    };
    let mut alias = false;
    for child in node.all_children() {
        match child.ty() {
            b"as" => alias = true,
            b"identifier" if alias => {
                let name = text(child, src);
                if let Some((local, _)) = result.names.last_mut() {
                    *local = name;
                } else {
                    result.namespace = Some(name);
                }
                alias = false;
            }
            b"identifier" => {
                let name = text(child, src);
                result.names.push((name.clone(), name));
            }
            _ => {}
        }
    }
    Some(result)
}

fn declaration(node: Node, src: &[u8], owner: &str) -> Option<Entity> {
    let kind = match node.ty() {
        b"contract_declaration" => "contract",
        b"interface_declaration" => "interface",
        b"library_declaration" => "library",
        b"struct_declaration" => "struct",
        b"enum_declaration" => "enum",
        b"event_definition" => "event",
        b"error_declaration" => "error",
        b"modifier_definition" => "modifier",
        b"state_variable_declaration" => "field",
        b"constant_variable_declaration" => "variable",
        b"user_defined_type_definition" => "type",
        b"function_definition" if owner.is_empty() => "function",
        b"function_definition" | b"constructor_definition" | b"fallback_receive_definition" => {
            "method"
        }
        _ => return None,
    };
    let id = match node.ty() {
        b"constructor_definition" | b"fallback_receive_definition" => {
            node.all_children().first().copied()?
        }
        _ => node.field(b"name")?,
    };
    let mut name = text(id, src);
    if name.is_empty() {
        return None;
    }
    if !owner.is_empty() {
        name = format!("{owner}.{name}");
    }
    let block = String::from_utf8_lossy(node.text(src));
    let mut entity = Entity {
        kind: kind.into(),
        name,
        signature: node.signature(src),
        start_line: line(node),
        name_line: line(id),
        end_line: unsafe { ts_node_end_point(node).row as usize + 1 },
        bodyless: matches!(kind, "method" | "function" | "modifier")
            && node.field(b"body").is_none(),
        source_start_byte: node.start(),
        source_end_byte: node.end(),
        body_hash: hash(&normalize(&block)),
        ..Default::default()
    };
    entity.fingerprint = fingerprint(&entity, &block);
    Some(entity)
}

fn struct_members(node: Node, src: &[u8], facts: &mut Facts) {
    let Some(body) = node.field(b"body") else {
        return;
    };
    let members = facts.structs.entry(node.start()).or_default();
    for field in body.children() {
        if let (Some(name), Some(ty)) = (field.field(b"name"), field.field(b"type")) {
            members
                .entry(text(name, src))
                .and_modify(|existing| *existing = None)
                .or_insert_with(|| Some(type_ref(ty, src)));
        }
    }
}

// Bound the static receiver walk and subsequent type lookups. Never copy
// each nested call's complete receiver expression in a dynamic chain.
const MAX_PATH_MEMBERS: usize = 16;
fn static_path(mut node: Node, src: &[u8], call_target: bool) -> Option<String> {
    let mut parts = Vec::new();
    loop {
        match node.ty() {
            b"expression" => {
                node = node.children().into_iter().find(|n| n.ty() != b"comment")?;
            }
            // The pinned grammar parses `a || b.check()` as a call
            // on the binary expression, and `!b.check()` analogously.
            // Member access binds first in Solidity. Only unwrap the
            // rightmost operand, never a parenthesized result or argument.
            b"binary_expression" | b"unary_expression"
                if call_target && !parts.is_empty() && crate::next::use_family("Solidity") =>
            {
                let operand = if node.ty() == b"binary_expression" {
                    node.field(b"right")?
                } else {
                    node.field(b"argument")?
                };
                if operand.end() != node.end() {
                    return None;
                }
                node = operand;
            }
            b"member_expression" if parts.len() < MAX_PATH_MEMBERS => {
                parts.push(text(node.field(b"property")?, src));
                node = node.field(b"object")?;
            }
            b"identifier" => {
                parts.push(text(node, src));
                parts.reverse();
                return Some(parts.join("."));
            }
            _ => return None,
        }
    }
}

// Named arguments share a single wrapper. Count only its direct
// fields, never the arguments of a nested function call.
fn argument_count(children: &[Node]) -> usize {
    children
        .iter()
        .filter(|n| n.ty() == b"call_argument")
        .map(|argument| {
            argument
                .children()
                .iter()
                .filter(|n| n.ty() == b"call_struct_argument")
                .count()
                .max(1)
        })
        .sum()
}

fn callable(node: Node, src: &[u8], facts: &mut Facts) {
    let children = node.children();
    facts.parameters.insert(
        node.start(),
        children
            .iter()
            .filter(|n| matches!(n.ty(), b"parameter" | b"event_parameter"))
            .map(|n| {
                n.field(b"type")
                    .map(|ty| type_ref(ty, src))
                    .unwrap_or_else(|| TypeRef::Single(String::new()))
            })
            .collect(),
    );
    collect_sites(node, node.start(), src, facts);
}

// An initializer belongs to the field, even if the contract has no explicit
// constructor. Use the declaring symbol's offset for all nested call sites.
fn collect_sites(node: Node, owner: usize, src: &[u8], facts: &mut Facts) {
    // Function-valued locals can hide methods at bare call sites. The map
    // keeps lookups constant-time on average. The stack restores shadowed
    // bindings when their scopes end.
    struct Binding<'a> {
        end: usize,
        id: &'a [u8],
        previous: Option<Node>,
    }
    let mut locals = HashMap::new();
    let mut bindings = Vec::<Binding>::new();
    let mut pending = vec![(node, node.end())];
    while let Some((n, end)) = pending.pop() {
        while bindings.last().is_some_and(|b| b.end <= n.start()) {
            let Some(binding) = bindings.pop() else { break };
            if let Some(ty) = binding.previous {
                locals.insert(binding.id, ty);
            } else {
                locals.remove(binding.id);
            }
        }
        let mut children = n.children();
        let end = match n.ty() {
            b"block_statement" | b"for_statement" | b"catch_clause" | b"type_name" => n.end(),
            // Success parameters cannot shadow names in catch handlers.
            b"try_statement" => n.field(b"body").unwrap_or(n).end(),
            // The new names are not in scope in their own initializer.
            b"variable_declaration_statement" => {
                if let Some(i) = children.iter().position(|c| c.ty() == b"expression") {
                    children[..=i].rotate_right(1);
                }
                end
            }
            _ => end,
        };
        pending.extend(children.iter().rev().map(|&c| (c, end)));
        let (name, kind) = match n.ty() {
            b"parameter" | b"variable_declaration" => {
                if let (Some(id), Some(ty)) = (n.field(b"name"), n.field(b"type")) {
                    let id = id.text(src);
                    let previous = locals.insert(id, ty);
                    bindings.push(Binding { end, id, previous });
                }
                continue;
            }
            b"modifier_invocation" => (
                children
                    .iter()
                    .filter(|n| n.ty() == b"identifier")
                    .map(|n| text(*n, src))
                    .collect::<Vec<_>>()
                    .join("."),
                Kind::Modifier,
            ),
            b"emit_statement" => {
                let Some(name) = n.field(b"name").and_then(|id| static_path(id, src, false)) else {
                    continue;
                };
                (name, Kind::Emit(argument_count(&children)))
            }
            b"call_expression" => {
                let Some(target) = n.field(b"function") else {
                    continue;
                };
                let mut access = None;
                let (name, local_type) = if let Some(name) = static_path(target, src, true) {
                    let ty = match name.split_once('.') {
                        Some((receiver, _)) => {
                            locals.get(receiver.as_bytes()).map(|ty| type_ref(*ty, src))
                        }
                        // A bare function pointer hides same-named declarations.
                        None if locals.contains_key(name.as_bytes()) => continue,
                        None => None,
                    };
                    (name, ty)
                } else if let Some((name, ty)) = constructed_member(target, src) {
                    (name, Some(ty))
                } else if let Some((name, ty)) = converted_member(target, src) {
                    if locals.contains_key(ty.plain().unwrap_or_default().as_bytes()) {
                        continue;
                    }
                    access = Some(ReceiverAccess::Conversion);
                    (name, Some(ty))
                } else if let Some((name, keys)) = indexed_member(target, src) {
                    let ty = name
                        .split_once('.')
                        .and_then(|(root, _)| locals.get(root.as_bytes()))
                        .map(|t| type_ref(*t, src));
                    access = Some(ReceiverAccess::Indexed(keys));
                    (name, ty)
                } else {
                    continue;
                };
                let args = argument_count(&children);
                let arg = if args > 0 && !name.contains('.') {
                    children
                        .iter()
                        .find(|child| child.ty() == b"call_argument")
                        .copied()
                } else {
                    None
                };
                let first_argument = arg.and_then(|a| {
                    let expr = a.children().into_iter().find(|n| n.ty() == b"expression")?;
                    let path = static_path(expr, src, false)?;
                    let (root, members) = path.split_once('.').unwrap_or((&path, ""));
                    Some((
                        type_ref(*locals.get(root.as_bytes())?, src),
                        members.to_owned(),
                    ))
                });
                let literal = arg
                    .filter(|_| args == 1)
                    .and_then(|a| single_literal(a, src));
                (
                    name,
                    Kind::Call {
                        local_type,
                        access,
                        args,
                        first_argument,
                        literal,
                    },
                )
            }
            _ => continue,
        };
        facts.sites.push(Site {
            from: Some(owner),
            line: line(n),
            name,
            kind,
        });
    }
}

fn using(node: Node, src: &[u8], from: Option<usize>, line_offset: usize) -> Option<Site> {
    let lib = node
        .children()
        .into_iter()
        .find(|c| c.ty() == b"type_alias")?;
    let ty = node.field(b"source")?;
    Some(Site {
        from,
        line: line(node) + line_offset,
        name: text(lib, src),
        kind: Kind::Using(type_ref(ty, src)),
    })
}

// The ABI 14 grammar accepts using-for only inside contracts. Reparse a
// top-level error as contract members, accepting it only when the entire
// region consists of valid using directives. Keep the source line mapping.
fn file_using(parser: &mut Parser, error: Node, src: &[u8]) -> Option<Vec<Site>> {
    let fragment = error.text(src);
    if !fragment.starts_with(b"using") {
        return None;
    }
    let wrapped = [b"contract File {".as_slice(), fragment, b"\n}"].concat();
    let tree = parser.parse(&wrapped)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        return None;
    }
    let nodes = root.children();
    let [contract] = nodes.as_slice() else {
        return None;
    };
    let mut directives = Vec::new();
    for n in contract.field(b"body")?.children() {
        match n.ty() {
            b"using_directive" => {
                let site = using(n, &wrapped, None, line(error) - 1)?;
                if matches!(&site.kind,Kind::Using(ty) if ty.plain() == Some("*")) {
                    return None;
                }
                directives.push(site);
            }
            b"comment" => {}
            _ => return None,
        }
    }
    (!directives.is_empty()).then_some(directives)
}

pub(crate) fn parse(path: &str, src: &[u8]) -> Parsed {
    let mut parsed = Parsed::default();
    let mut parser = Parser::new(unsafe { tree_sitter_solidity::LANGUAGE.into_raw()().cast() });
    let Some(tree) = parser.parse(src) else {
        parsed.failures.push(diagnostic(
            path,
            "E_PARSE_TIMEOUT",
            "tree-sitter parse exceeded 5s".into(),
        ));
        return parsed;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut facts = Box::<Facts>::default();
    let mut recovered = false;
    let mut invalid = false;
    for node in root.children() {
        if node.ty() == b"ERROR" {
            if let Some(directives) = file_using(&mut parser, node, src) {
                recovered = true;
                facts.sites.extend(directives);
                continue;
            }
        }
        invalid |= node.has_error();
        if node.ty() == b"import_directive" {
            facts.imports.extend(import(node, src));
            continue;
        }
        let Some(entity) = declaration(node, src, "") else {
            continue;
        };
        let owner = entity.name.clone();
        let container = matches!(entity.kind.as_str(), "contract" | "interface" | "library");
        parsed.entities.push(entity);
        if !container {
            match node.ty() {
                b"function_definition" | b"event_definition" => callable(node, src, &mut facts),
                b"struct_declaration" => struct_members(node, src, &mut facts),
                // A file-level constant's initializer belongs to the constant,
                // as a state variable's belongs to its field.
                b"constant_variable_declaration" => {
                    if let Some(value) = node.field(b"value") {
                        collect_sites(value, node.start(), src, &mut facts);
                    }
                }
                _ => {}
            }
            continue;
        }
        for specifier in node.children() {
            let Some(base) = specifier.field(b"ancestor") else {
                continue;
            };
            facts.sites.push(Site {
                from: Some(node.start()),
                line: line(base),
                name: text(base, src),
                kind: Kind::Base,
            });
            // Header arguments belong to the child. Base calls written in
            // an explicit constructor are scanned with that constructor.
            collect_sites(specifier, node.start(), src, &mut facts);
        }
        let Some(body) = node.field(b"body") else {
            continue;
        };
        for item in body.children() {
            if item.ty() == b"using_directive" {
                facts.sites.extend(using(item, src, Some(node.start()), 0));
                continue;
            }
            let Some(member) = declaration(item, src, &owner) else {
                continue;
            };
            // Visibility belongs to a declaration, not to the whole overload set.
            if matches!(member.kind.as_str(), "field" | "method") {
                if let Some(visibility) = item
                    .children()
                    .iter()
                    .find(|n| n.ty() == b"visibility")
                    .and_then(|n| match n.text(src) {
                        b"private" => Some(RestrictedVisibility::Private),
                        b"internal" => Some(RestrictedVisibility::Internal),
                        _ => None,
                    })
                {
                    facts.restricted.insert(item.start(), visibility);
                }
            }
            match member.kind.as_str() {
                "field" => {
                    if let Some(ty) = item.field(b"type") {
                        facts.fields.insert(member.name.clone(), type_ref(ty, src));
                    }
                    if let Some(value) = item.field(b"value") {
                        collect_sites(value, item.start(), src, &mut facts);
                    }
                }
                "method" | "modifier" | "event" => callable(item, src, &mut facts),
                "struct" => struct_members(item, src, &mut facts),
                _ => {}
            }
            parsed.entities.push(member);
        }
    }
    if root.has_error() && (!recovered || invalid) {
        parsed.failures.push(diagnostic(
            path,
            "E_PARSE_ERROR",
            syntax_errors(root, src, 0),
        ));
    }
    parsed.solidity = Some(facts);
    parsed
}
