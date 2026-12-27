//! Facts from the same Scala tree as declarations, including cached restores.
use super::*;
use std::collections::HashMap;

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Facts {
    pub direct: Vec<ScalaCall>,
    pub this_calls: Vec<ThisCall>,
    pub types: HashMap<usize, Declaration>,
    pub methods: HashMap<usize, Method>,
    pub imports: Imports,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Parameter {
    pub name: String,
    pub ty: String,
    pub default: bool,
    pub repeated: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Method {
    pub params: Vec<Parameter>,
    pub private_to: Option<String>,
    pub abstract_decl: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Argument {
    pub name: Option<String>,
    pub literal: Option<&'static str>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Form {
    Selected,
    Infix,
    Bare,
    Shadowed,
}

#[derive(Debug, PartialEq)]
pub(crate) struct ThisCall {
    pub owner: usize,
    pub caller: Option<usize>,
    pub method: Range<usize>,
    pub args: Vec<Argument>,
    pub form: Form,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Declaration {
    pub path: String,
    pub start: usize,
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

// Only named imports have a definite target. Keep the lexical scope and
// source position until all nested type declarations have been indexed.
pub(crate) type Imports = HashMap<String, Vec<(usize, String)>>;

fn import(n: Node, scope: &str, src: &[u8], imports: &mut Imports) {
    let mut prefix = String::new();
    let mut bind = |name: String, target: String| {
        imports
            .entry(qualified(scope, name))
            .or_default()
            .push((n.start(), target));
    };
    for child in expressions(n) {
        if child.ty() == b"namespace_selectors" {
            for item in expressions(child) {
                let Some(name) = path(item.field(b"name").unwrap_or(item), src) else {
                    continue;
                };
                let alias = item
                    .field(b"alias")
                    .and_then(|v| path(v, src))
                    .unwrap_or_else(|| name.clone());
                bind(alias, qualified(&prefix, name));
            }
            return;
        }
        let Some(part) = path(child, src) else { return };
        prefix = qualified(&prefix, part);
    }
    if let Some((_, name)) = prefix.rsplit_once('.') {
        bind(name.to_owned(), prefix);
    }
}

fn parents(n: Node, src: &[u8]) -> Option<Vec<String>> {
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
        names.push(path(ty, src)?);
    }
    (!names.is_empty()).then_some(names)
}

// The keyword is an unnamed token. The qualifier and comments are named
// children, so whitespace and comments cannot change accessibility.
fn private_to(children: &[Node], src: &[u8]) -> Option<String> {
    let access = children
        .iter()
        .find(|n| n.ty() == b"modifiers")?
        .child(b"access_modifier")?;
    if !access.all_children().iter().any(|n| n.ty() == b"private") {
        return None;
    }
    Some(
        access
            .child(b"access_qualifier")
            .and_then(|q| q.child(b"identifier"))
            .and_then(|id| path(id, src))
            .unwrap_or_else(|| "this".into()),
    )
}

fn parameters(n: Node, src: &[u8]) -> Option<Vec<Parameter>> {
    let Some(params) = n.field(b"parameters") else {
        return Some(Vec::new());
    };
    params
        .children()
        .into_iter()
        .filter(|p| p.ty() == b"parameter")
        .map(|p| {
            let mut ty = p.field(b"type")?;
            let repeated = ty.ty() == b"repeated_parameter_type";
            if repeated {
                ty = ty.field(b"type")?;
            }
            let name = path(p.field(b"name")?, src)?;
            let written =
                path(ty, src).unwrap_or_else(|| String::from_utf8_lossy(ty.text(src)).into_owned());
            // A qualified built-in can override the same unqualified type.
            let ty = match written.strip_prefix("scala.") {
                Some(
                    builtin @ ("Int" | "Long" | "Boolean" | "Char" | "Double" | "Float" | "Short"
                    | "Byte" | "Any" | "Unit"),
                ) => builtin.to_owned(),
                _ => written,
            };
            Some(Parameter {
                name,
                ty,
                default: p.field(b"default_value").is_some(),
                repeated,
            })
        })
        .collect()
}

fn expressions(n: Node) -> impl Iterator<Item = Node> {
    n.children()
        .into_iter()
        .filter(|child| !matches!(child.ty(), b"block_comment" | b"comment"))
}

fn unwrap_parens(mut n: Node) -> Option<Node> {
    while n.ty() == b"parenthesized_expression" {
        let mut inner = expressions(n);
        n = inner.next()?;
        if inner.next().is_some() {
            return None;
        }
    }
    Some(n)
}

fn argument(mut value: Node, src: &[u8]) -> Option<Argument> {
    let mut name = None;
    if value.ty() == b"assignment_expression" {
        name = Some(path(value.field(b"left")?, src)?);
        value = value.field(b"right")?;
    }
    let value = unwrap_parens(value)?;
    let literal = match value.ty() {
        b"string" => Some("String"),
        b"boolean_literal" => Some("Boolean"),
        b"character_literal" => Some("Char"),
        b"integer_literal" => Some(if matches!(value.text(src).last(), Some(b'L' | b'l')) {
            "Long"
        } else {
            "Int"
        }),
        b"floating_point_literal" => Some(if matches!(value.text(src).last(), Some(b'F' | b'f')) {
            "Float"
        } else {
            "Double"
        }),
        _ => None,
    };
    Some(Argument { name, literal })
}

fn is_this(n: Node, src: &[u8]) -> bool {
    unwrap_parens(n).is_some_and(|v| v.ty() == b"identifier" && v.text(src) == b"this")
}

// In `this save(1).toInt` the selection belongs to the right operand.
// Follow only its receiver or callee, never the selection's arguments.
pub(super) fn infix_arguments(mut right: Node) -> Option<Node> {
    loop {
        right = match right.ty() {
            b"parenthesized_expression" | b"tuple_expression" | b"unit" => return Some(right),
            b"field_expression" => right.field(b"value")?,
            b"call_expression" | b"generic_function" => right.field(b"function")?,
            _ => return None,
        };
    }
}

fn this_method(owner: usize, caller: Option<usize>, call: Node, src: &[u8]) -> Option<ThisCall> {
    let (field, args, form) = if call.ty() == b"infix_expression" {
        if !is_this(call.field(b"left")?, src) {
            return None;
        }
        let op = call.field(b"operator")?;
        let right = call.field(b"right")?;
        let args = infix_arguments(right).map_or_else(|| vec![right], |n| expressions(n).collect());
        (op, args, Form::Infix)
    } else {
        let arguments = call.field(b"arguments")?;
        if arguments.ty() != b"arguments" || arguments.has_error() {
            return None;
        }
        let mut head = call.field(b"function")?;
        if head.ty() == b"generic_function" {
            head = head.field(b"function")?;
        }
        let (field, form) = match head.ty() {
            b"field_expression" if !head.has_error() && is_this(head.field(b"value")?, src) => {
                (head.field(b"field")?, Form::Selected)
            }
            b"identifier" => (head, Form::Bare),
            _ => return None,
        };
        (field, expressions(arguments).collect(), form)
    };
    if field.ty() != b"identifier" {
        return None;
    }
    Some(ThisCall {
        owner,
        caller,
        method: field.start()..field.end(),
        args: args
            .into_iter()
            .map(|a| argument(a, src))
            .collect::<Option<_>>()?,
        form,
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
    let mut packages = vec![String::new()];
    let mut shadows = HashMap::<usize, HashMap<String, bool>>::new();
    let mut todo = vec![(root, None, 0, None)];
    while let Some((n, mut owner, mut package, mut caller)) = todo.pop() {
        let children = n.children();
        if let Some(name) = scala_callee(n, &children) {
            facts.direct.push(ScalaCall {
                name: name.start()..name.end(),
                infix: n.ty() == b"infix_expression",
            });
        }
        let scope = owner
            .and_then(|at| facts.types.get(&at))
            .map_or(&packages[package], |ty| &ty.path);
        // An unqualified application can be a local function or parameter.
        // Keep direct calls to local functions, but do not resolve a call
        // through a parameter as a same-named method.
        if let Some(at) = caller {
            if matches!(
                n.ty(),
                b"function_definition" | b"parameter" | b"val_definition" | b"var_definition"
            ) {
                if let Some(name) = n
                    .field(b"name")
                    .or_else(|| n.field(b"pattern"))
                    .and_then(|v| path(v, src))
                {
                    shadows
                        .entry(at)
                        .or_default()
                        .insert(name, n.ty() == b"function_definition");
                }
            }
        }
        match n.ty() {
            b"import_declaration" if caller.is_none() => import(n, scope, src, &mut facts.imports),
            b"class_definition" | b"trait_definition" | b"object_definition" => {
                let name = n.field(b"name").and_then(|name| path(name, src));
                owner = name.map(|name| qualified(scope, name)).map(|path| {
                    facts.types.insert(
                        n.start(),
                        Declaration {
                            path,
                            start: n.start(),
                            in_package: package != 0,
                            singleton: n.ty() == b"object_definition",
                            parents: parents(n, src),
                        },
                    );
                    n.start()
                });
                caller = None;
            }
            b"function_definition" | b"function_declaration" if owner.is_some() => {
                if caller.is_none() {
                    if let Some(params) = parameters(n, src) {
                        facts.methods.insert(
                            n.start(),
                            Method {
                                params,
                                private_to: private_to(&children, src),
                                abstract_decl: n.ty() == b"function_declaration",
                            },
                        );
                    }
                }
                caller = Some(n.start());
            }
            b"call_expression" | b"infix_expression" => {
                if let Some(site) = owner.and_then(|at| this_method(at, caller, n, src)) {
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
                        todo.push((body, None, packages.len() - 1, None));
                    } else {
                        package = packages.len() - 1;
                    }
                    continue;
                }
            }
            // A new anonymous template introduces a different this.
            let nested = n.ty() == b"instance_expression" && child.ty() == b"template_body";
            todo.push((child, if nested { None } else { owner }, package, caller));
        }
    }
    facts.this_calls.retain_mut(|call| {
        if call.form != Form::Bare {
            return true;
        }
        let Some(locals) = call.caller.and_then(|at| shadows.get(&at)) else {
            return true;
        };
        let Some(local_function) = std::str::from_utf8(&src[call.method.clone()])
            .ok()
            .and_then(|name| locals.get(name))
        else {
            return true;
        };
        call.form = Form::Shadowed;
        !local_function
    });
    // Infix operators follow their left operand, which can itself be a
    // call. Both resolvers search by the callee's byte offset.
    facts.direct.sort_unstable_by_key(|site| site.name.start);
    facts
        .this_calls
        .sort_unstable_by_key(|site| site.method.start);
    Exclusions::ScalaCalls(Box::new(facts))
}
