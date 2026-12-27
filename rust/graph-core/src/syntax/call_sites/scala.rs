//! Facts from the same Scala tree as declarations, including cached restores.
use super::*;
use std::collections::HashMap;
use std::ops::RangeInclusive;

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Facts {
    pub direct: Vec<ScalaCall>,
    pub this_calls: Vec<ThisCall>,
    pub types: HashMap<usize, Declaration>,
    pub methods: HashMap<usize, Method>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Method {
    pub arity: RangeInclusive<usize>,
    pub private: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) struct ThisCall {
    pub owner: usize,
    pub method: Range<usize>,
    pub args: usize,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Declaration {
    pub path: String,
    pub in_package: bool,
    pub singleton: bool,
    // Unknown is different from a type with no explicit parents.
    pub parents: Option<Vec<String>>,
}

fn path(n: Node, src: &[u8]) -> Option<String> {
    let mut parts = Vec::new();
    let mut stack = vec![n];
    while let Some(node) = stack.pop() {
        match node.ty() {
            b"identifier" | b"type_identifier" => {
                parts.push(std::str::from_utf8(node.text(src)).ok()?);
            }
            b"package_identifier" | b"stable_identifier" | b"stable_type_identifier" => {
                stack.extend(node.children().into_iter().rev());
            }
            b"block_comment" | b"comment" => {}
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("."))
}

type Imports = HashMap<String, (usize, Option<String>)>;

fn parents(n: Node, src: &[u8], imports: &Imports) -> Option<Vec<String>> {
    let Some(clause) = n.field(b"extend") else {
        return Some(Vec::new());
    };
    if clause.has_error() {
        return None;
    }
    let mut names = Vec::new();
    for child in clause.children() {
        // Only immediate parent types participate. A constructor argument,
        // annotation or type argument can itself name another trait.
        let ty = match child.ty() {
            b"arguments" | b"block_comment" | b"comment" => continue,
            b"generic_type" => child.field(b"type")?,
            _ => child,
        };
        let name = path(ty, src)?;
        names.push(match imports.get(&name) {
            Some((at, imported)) if *at < n.start() => imported.clone()?,
            _ => name,
        });
    }
    (!names.is_empty()).then_some(names)
}

fn arity(params: Node) -> RangeInclusive<usize> {
    let mut required = 0;
    let mut total = 0;
    for param in params
        .children()
        .into_iter()
        .filter(|p| p.ty() == b"parameter")
    {
        if param
            .field(b"type")
            .is_some_and(|t| t.ty() == b"repeated_parameter_type")
        {
            return required..=usize::MAX;
        }
        total += 1;
        if param.field(b"default_value").is_none() {
            required += 1;
        }
    }
    required..=total
}

fn this_method(owner: usize, call: Node, src: &[u8]) -> Option<ThisCall> {
    let arguments = call.field(b"arguments")?;
    if arguments.ty() != b"arguments" || arguments.has_error() {
        return None;
    }
    let mut head = call.field(b"function")?;
    if head.ty() == b"generic_function" {
        head = head.field(b"function")?;
    }
    if head.ty() != b"field_expression" || head.has_error() {
        return None;
    }
    let receiver = head.field(b"value")?;
    let field = head.field(b"field")?;
    (receiver.ty() == b"identifier" && receiver.text(src) == b"this" && field.ty() == b"identifier")
        .then(|| ThisCall {
            owner,
            method: field.start()..field.end(),
            args: arguments
                .children()
                .iter()
                .filter(|n| !matches!(n.ty(), b"block_comment" | b"comment"))
                .count(),
        })
}

fn qualified(prefix: &str, name: String) -> String {
    if prefix.is_empty() {
        name
    } else {
        format!("{prefix}.{name}")
    }
}

pub(in crate::syntax) fn collect(root: Node, src: &[u8]) -> Exclusions {
    let mut facts = Facts::default();
    // A simple type import fixes the parent path even when its declaration
    // is absent. Never substitute another package's same-named trait.
    let mut imports = Imports::new();
    for item in root
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"import_declaration")
    {
        let Some(parts) = item
            .children()
            .into_iter()
            .map(|n| path(n, src))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        if let Some(name) = parts.last() {
            let target = parts.join(".");
            let (_, binding) = imports
                .entry(name.clone())
                .or_insert_with(|| (item.start(), Some(target.clone())));
            if binding.as_ref() != Some(&target) {
                *binding = None;
            }
        }
    }
    let mut packages = vec![String::new()];
    let mut todo = vec![(root, None, 0)];
    while let Some((n, mut owner, mut package)) = todo.pop() {
        let children = n.children();
        if let Some(name) = scala_callee(n, &children) {
            facts.direct.push(ScalaCall {
                name: name.start()..name.end(),
                infix: n.ty() == b"infix_expression",
            });
        }
        match n.ty() {
            b"class_definition" | b"trait_definition" | b"object_definition" => {
                let scope = owner
                    .and_then(|at| facts.types.get(&at))
                    .map_or(&packages[package], |ty| &ty.path);
                let name = n.field(b"name").and_then(|name| path(name, src));
                owner = name.map(|name| qualified(scope, name)).map(|path| {
                    facts.types.insert(
                        n.start(),
                        Declaration {
                            path,
                            in_package: package != 0,
                            singleton: n.ty() == b"object_definition",
                            parents: parents(n, src, &imports),
                        },
                    );
                    n.start()
                });
            }
            b"function_definition" if owner.is_some() => {
                let arity = n.field(b"parameters").map_or(0..=0, arity);
                let private = children
                    .iter()
                    .find(|n| n.ty() == b"modifiers")
                    .and_then(|m| m.child(b"access_modifier"))
                    .is_some_and(|a| matches!(a.text(src), b"private" | b"private[this]"));
                facts.methods.insert(n.start(), Method { arity, private });
            }
            b"call_expression" => {
                if let Some(site) = owner.and_then(|at| this_method(at, n, src)) {
                    facts.this_calls.push(site);
                }
            }
            _ => {}
        }
        // Recovery nodes can still contain complete invocation subtrees.
        for child in children {
            if child.ty() == b"package_clause" {
                if let Some(name) = child.field(b"name").and_then(|n| path(n, src)) {
                    packages.push(qualified(&packages[package], name));
                    if let Some(body) = child.field(b"body") {
                        todo.push((body, None, packages.len() - 1));
                    } else {
                        package = packages.len() - 1;
                    }
                    continue;
                }
            }
            // A new anonymous template introduces a different this.
            let nested = n.ty() == b"instance_expression" && child.ty() == b"template_body";
            todo.push((child, if nested { None } else { owner }, package));
        }
    }
    // Infix operators follow their left operand, which can itself be a
    // call. Both resolvers search by the callee's byte offset.
    facts.direct.sort_unstable_by_key(|site| site.name.start);
    facts
        .this_calls
        .sort_unstable_by_key(|site| site.method.start);
    Exclusions::ScalaCalls(Box::new(facts))
}
