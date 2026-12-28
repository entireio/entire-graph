//! OCaml places the pattern, parameters, optional result type and body in
//! the same binding. Keep the roles of type paths until resolution.
use super::*;
use std::collections::{BTreeMap, HashSet};

#[derive(Default, Debug)]
pub(crate) struct Role {
    pub at: usize,
    pub parameter: bool,
    pub result: bool,
}

type Bindings = HashMap<usize, BTreeMap<String, Role>>;

#[derive(Default, Debug)]
pub(crate) struct TypeSites {
    bindings: Bindings,
    interface: Option<Box<Modules>>,
    interface_owners: HashMap<usize, Vec<String>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Position {
    Binding,
    Signature,
    Parameter,
    Result,
    Body,
}

pub(crate) fn type_sites(file: &File) -> Option<&Bindings> {
    Some(&sites(file)?.bindings)
}

pub(crate) fn interface_modules(file: &File) -> Option<&Modules> {
    sites(file)?.interface.as_deref()
}

pub(crate) fn interface_type_owner(file: &File, at: usize) -> Option<&[String]> {
    sites(file)?.interface_owners.get(&at).map(Vec::as_slice)
}

fn sites(file: &File) -> Option<&TypeSites> {
    file.ocaml_types
        .get_or_init(|| {
            collect(file).map(Box::new).ok_or_else(|| {
                Box::new(diagnostic(
                    &file.path,
                    "E_PARSE_TIMEOUT",
                    "tree-sitter timed out recovering OCaml type positions".into(),
                ))
            })
        })
        .as_ref()
        .ok()
        .map(Box::as_ref)
}

// Only module specifications export a nested signature's declarations.
// A module type or a functor parameter does not add members to its parent.
fn interface_owner(mut item: Node, src: &[u8]) -> Option<Vec<String>> {
    let mut path = Vec::new();
    loop {
        let signature = item.parent().filter(|p| p.ty() == b"signature")?;
        let binding = signature.parent()?;
        if binding.start() == 0 && binding.ty() == b"module_type_definition" {
            // The outer signature is the synthetic compilation unit.
            path.reverse();
            return Some(path);
        }
        if path.len() >= NESTING || binding.ty() != b"module_binding" {
            return None;
        }
        let name = binding.field(b"name")?;
        path.push(std::str::from_utf8(name.text(src)).ok()?.to_owned());
        item = binding
            .parent()
            .filter(|p| p.ty() == b"module_definition")?;
    }
}

fn collect(file: &File) -> Option<TypeSites> {
    // The implementation grammar accepts interface items inside a signature.
    // The declaration mask replaces `val` with a dummy `let`, losing its type.
    let interface;
    let (src, offset) = if file.path.ends_with(".mli") {
        let prefix = b"module type Interface = sig\n";
        interface = [prefix.as_slice(), &file.content, b"\nend"].concat();
        (interface.as_slice(), prefix.len())
    } else {
        (file.content.as_slice(), 0)
    };
    let masked = module_sites::parse_text(Language::OCaml, src);
    let tree = Parser::new(unsafe { tree_sitter_ocaml() }).parse(&masked)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let owners: HashSet<_> = file
        .symbols
        .iter()
        .filter(|s| matches!(s.kind.as_str(), "function" | "method"))
        .map(|s| s.source_start_byte + offset)
        .collect();
    let mut out = TypeSites::default();
    if offset != 0 {
        if let Some(signature) = root
            .child(b"module_type_definition")
            .and_then(|m| m.field(b"body"))
        {
            let modules = declarations(signature, offset, |n| module_text(n, src), true);
            out.interface = Some(Box::new(indexed(modules)));
        }
    }
    let mut bound: Vec<(&[u8], usize)> = Vec::new();
    use Position::*;
    let mut stack = vec![(root, None, Body)];
    while let Some((node, mut owner, mut position)) = stack.pop() {
        let at = node.start();
        // The walk visits siblings in source order. Retire an earlier
        // binding before a new abstract type can cover it on the stack.
        while bound.last().is_some_and(|&(_, end)| end <= at) {
            bound.pop();
        }
        match node.ty() {
            b"type_definition" | b"class_definition" | b"class_type_definition" if offset != 0 => {
                if let Some(path) = interface_owner(node, src) {
                    out.interface_owners.insert(at - offset, path);
                }
            }
            b"value_definition" if owners.contains(&at) => {
                if let Some(StructureItem::Group(members)) =
                    node.parent().and_then(|p| structure_item(node, p, src))
                {
                    for member in members.into_iter().rev() {
                        stack.push((member.binding, Some(member.keyword.start()), Binding));
                    }
                    continue;
                }
                owner = Some(at);
                position = Binding;
            }
            b"method_definition" if owners.contains(&at) => {
                owner = Some(at);
                position = Binding;
            }
            b"value_specification" if owners.contains(&at) => {
                owner = Some(at);
                position = Signature;
            }
            b"type_constructor_path" | b"class_path" if !node.has_error() => {
                let Some(start) = owner else { continue };
                let Some(leaf) = node
                    .child(b"type_constructor")
                    .or_else(|| node.child(b"class_name"))
                else {
                    continue;
                };
                let name = leaf.text(src);
                if leaf.start() == at && bound.iter().any(|&(n, _)| n == name) {
                    continue;
                }
                let Ok(name) = std::str::from_utf8(name) else {
                    continue;
                };
                let path = if leaf.start() == at {
                    name.to_owned()
                } else {
                    // Never turn M.t into a bare t. Only ordinary paths have a
                    // directly identifiable module (a functor call does not).
                    let mut parts = Vec::new();
                    let mut pending = vec![node];
                    while let Some(part) = pending.pop() {
                        match part.ty() {
                            b"module_name" | b"type_constructor" | b"class_name" => {
                                parts.push(String::from_utf8_lossy(part.text(src)));
                            }
                            b"comment" => {}
                            _ => pending.extend(part.children().into_iter().rev()),
                        }
                    }
                    if parts.len() < 2 {
                        continue;
                    }
                    parts.join(".")
                };
                let role = out
                    .bindings
                    .entry(start - offset)
                    .or_default()
                    .entry(path)
                    .or_insert_with(|| Role {
                        at: at - offset,
                        ..Default::default()
                    });
                role.parameter |= position == Parameter;
                role.result |= matches!(position, Result | Signature);
                continue;
            }
            b"abstract_type" => {
                if let Some(parent) = node.parent() {
                    for id in node
                        .children()
                        .into_iter()
                        .filter(|id| id.ty() == b"type_constructor")
                    {
                        let scope = if parent.ty() == b"polymorphic_type" {
                            parent.parent().unwrap_or(parent)
                        } else {
                            parent
                        };
                        bound.push((id.text(src), scope.end()));
                    }
                }
                continue;
            }
            b"attribute" | b"item_attribute" | b"extension" => continue,
            _ => {}
        }
        let children = node.children();
        let body = (position == Binding)
            .then(|| node.field(b"body").map(Node::start))
            .flatten();
        let explicit = position == Binding && children.iter().any(|n| n.ty() == b"parameter");
        for child in children.into_iter().rev() {
            let next = match (position, node.ty(), child.ty()) {
                (Binding, b"value_definition", _) => Binding,
                (Binding, _, b"parameter") => Parameter,
                (Binding, _, b"fun_expression") if Some(child.start()) == body => Binding,
                (Binding, _, _) if Some(child.start()) == body => Body,
                (Binding, _, _) if explicit => Result,
                (Binding, _, _) => Signature,
                (Signature, b"function_type", _) if child.end() < node.end() => Parameter,
                (Signature, b"function_type", b"function_type") => Signature,
                (Signature, b"function_type", _) => Result,
                (Signature, b"constructed_type" | b"tuple_type", _) => Result,
                (Parameter, _, b"typed_expression" | b"coercion_expression") => Body,
                _ => position,
            };
            stack.push((child, owner, next));
        }
    }
    Some(out)
}
