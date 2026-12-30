//! OCaml places the pattern, parameters, optional result type and body in
//! the same binding. Keep the roles of type paths until resolution.
use super::*;
use std::collections::{BTreeMap, HashSet};

#[derive(Default, Debug)]
pub(crate) struct Role {
    pub parameter: bool,
    pub result: bool,
}

// An identical qualified spelling can denote different modules at
// different offsets. Bare names still share one role per binding.
type Bindings = HashMap<usize, BTreeMap<(String, Option<usize>), Role>>;

#[derive(Default, Debug)]
pub(crate) struct TypeSites {
    bindings: Bindings,
    interface: Option<Box<Modules>>,
    implementation: Option<Box<Implementation>>,
}

#[derive(Debug)]
pub(crate) struct Implementation {
    pub(crate) values: Modules,
    pub(crate) types: Modules,
    pub(crate) items: Vec<Range<usize>>,
}

// Interfaces need a synthetic signature wrapper. A clean unmasked .ml
// implementation supplies all three relation walks on the declaration tree.
pub(crate) fn project(file: &mut File, tree: &Tree, _: bool) {
    let src = file.content.as_slice();
    if file.path.ends_with(".mli") || module_sites::parse_text(Language::OCaml, src) != src {
        return;
    }
    let root = unsafe { ts_tree_root_node(tree.0) };
    let (Some(values), Some(types), Some(items)) = (
        modules_from(root, src, false),
        modules_from(root, src, true),
        extra::functional::top_level_from(root, src),
    ) else {
        return;
    };
    let mut sites = collect_from(file, root, src, 0);
    sites.implementation = Some(Box::new(Implementation {
        values,
        types,
        items,
    }));
    let _ = file.ocaml_types.set(Ok(Box::new(sites)));
}

pub(crate) fn implementation(file: &File) -> Option<&Implementation> {
    file.ocaml_types
        .get()?
        .as_ref()
        .ok()?
        .implementation
        .as_deref()
}

#[derive(Clone, Copy, PartialEq)]
enum Position {
    Binding,
    GroupedBody,
    Cases,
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
    Some(collect_from(
        file,
        unsafe { ts_tree_root_node(tree.0) },
        src,
        offset,
    ))
}

fn collect_from(file: &File, root: Node, src: &[u8], offset: usize) -> TypeSites {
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
                    // An application selects the functor's result. Its argument
                    // is not a child module in the qualifier (Make(X).t).
                    let mut parts: Vec<String> = Vec::new();
                    let mut pending = vec![Some(node)];
                    while let Some(next) = pending.pop() {
                        let Some(part) = next else {
                            if let Some(name) = parts.last_mut() {
                                name.push_str("()");
                            }
                            continue;
                        };
                        match part.ty() {
                            b"module_name" | b"type_constructor" | b"class_name" => {
                                parts.push(String::from_utf8_lossy(part.text(src)).into_owned());
                            }
                            b"comment" => {}
                            b"extended_module_path"
                                if part.all_children().iter().any(|c| c.ty() == b"(") =>
                            {
                                pending.push(None);
                                pending.push(part.child(b"extended_module_path"));
                            }
                            _ => pending.extend(part.children().into_iter().rev().map(Some)),
                        }
                    }
                    if parts.len() < 2 {
                        continue;
                    }
                    parts.join(".")
                };
                let site = path.contains('.').then_some(at - offset);
                let role = out
                    .bindings
                    .entry(start - offset)
                    .or_default()
                    .entry((path, site))
                    .or_default();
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
                (Cases, b"function_expression", b"match_case") => Cases,
                (Cases, b"match_case", _)
                    if node
                        .field(b"pattern")
                        .is_some_and(|p| p.start() == child.start()) =>
                {
                    Parameter
                }
                (Cases, _, _) => Body,
                // Only transparent wrappers preserve a binding's lambda.
                // A callback passed to an application is part of its body.
                _ if position == GroupedBody || Some(child.start()) == body => match child.ty() {
                    b"fun_expression" => Binding,
                    b"function_expression" => Cases,
                    b"parenthesized_expression" | b"typed_expression" | b"coercion_expression" => {
                        GroupedBody
                    }
                    _ => Body,
                },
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
    out
}
