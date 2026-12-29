//! Swift receivers that need the structure of a declaration or a lexical scope.
//! Keep byte positions, never native nodes, after the file's tree is dropped.
use super::*;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

#[derive(Default)]
pub(crate) struct Facts {
    pub fields: HashMap<usize, (String, bool)>,
    pub results: HashMap<usize, ResultType>,
    pub fixed_arity: HashMap<usize, usize>,
    pub calls: BTreeMap<usize, Call>,
    bindings: HashMap<String, Vec<(Range<usize>, Value)>>,
}

pub(crate) enum ResultType {
    Single(String),
    Tuple(Vec<String>),
}

pub(crate) enum Value {
    Typed(String),
    Factory(String, Option<usize>),
    Alias(String, usize),
    Element(String, usize),
    Unknown,
}

pub(crate) struct Call {
    pub receiver: Range<usize>,
    pub method_end: usize,
    pub argument_count: usize,
}

impl Facts {
    pub fn binding(&self, name: &str, at: usize) -> Option<&Value> {
        self.bindings
            .get(name)?
            .iter()
            .rev()
            .find(|(span, _)| span.contains(&at))
            .map(|(_, v)| v)
    }

    fn bind(&mut self, name: &str, span: Range<usize>, value: Value) {
        if name != "_" && !span.is_empty() {
            self.bindings
                .entry(name.into())
                .or_default()
                .push((span, value));
        }
    }
}

fn child(n: Node, kind: &[u8]) -> Option<Node> {
    n.children().into_iter().find(|c| c.ty() == kind)
}

fn type_name(n: Node, src: &[u8]) -> String {
    n.text_str(src).trim_end_matches(['?', '!']).to_owned()
}

fn initializer(n: Node, src: &[u8]) -> Value {
    if let Some(annotation) = child(n, b"type_annotation").and_then(|a| a.field(b"name")) {
        return Value::Typed(type_name(annotation, src));
    }
    let Some(value) = n.field(b"value") else {
        return Value::Unknown;
    };
    if value.ty() == b"call_expression" {
        if let Some(callee) = value
            .children()
            .first()
            .filter(|c| c.ty() == b"simple_identifier")
        {
            let name = callee.text_str(src);
            return if crate::unicode::capitalised(name) {
                Value::Typed(name.into())
            } else {
                Value::Factory(name.into(), None)
            };
        }
    }
    Value::Unknown
}

fn property(facts: &mut Facts, n: Node, parent: Node, src: &[u8]) {
    let Some(pattern) = n.field(b"name") else {
        return;
    };
    let value = initializer(n, src);
    if matches!(parent.ty(), b"class_body" | b"enum_class_body") {
        if let Value::Typed(ty) = value {
            let static_member = child(n, b"modifiers").is_some_and(|m| {
                m.text_str(src)
                    .split_whitespace()
                    .any(|w| matches!(w, "static" | "class"))
            });
            facts.fields.insert(n.start(), (ty, static_member));
        }
    } else if parent.ty() == b"statements" {
        let span = n.end()..parent.end();
        if let Some(name) = pattern.field(b"bound_identifier") {
            facts.bind(name.text_str(src), span, value);
        } else if let Value::Factory(factory, _) = value {
            for (i, item) in pattern
                .children()
                .into_iter()
                .filter(|p| p.ty() == b"pattern")
                .enumerate()
            {
                if let Some(name) = child(item, b"simple_identifier") {
                    facts.bind(
                        name.text_str(src),
                        span.clone(),
                        Value::Factory(factory.clone(), Some(i)),
                    );
                }
            }
        }
    }
}

fn conditional(facts: &mut Facts, n: Node, parent: Node, src: &[u8]) {
    let children = n.children();
    let span = if n.ty() == b"guard_statement" {
        n.end()..parent.end()
    } else {
        let Some(body) = children
            .iter()
            .find(|c| matches!(c.ty(), b"statements" | b"else"))
            .filter(|c| c.ty() == b"statements")
        else {
            return;
        };
        body.start()..body.end()
    };
    for (i, binding) in children.iter().enumerate() {
        if binding.ty() != b"value_binding_pattern" {
            continue;
        }
        let Some(name) = children
            .get(i + 1)
            .filter(|c| c.ty() == b"simple_identifier")
        else {
            continue;
        };
        // Read the right side in the scope before the new binding.
        let value = match children.get(i + 2) {
            Some(ty) if ty.ty() == b"type_annotation" => {
                ty.field(b"name").map(|t| Value::Typed(type_name(t, src)))
            }
            Some(rhs) if rhs.ty() == b"simple_identifier" => {
                Some(Value::Alias(rhs.text_str(src).into(), rhs.start()))
            }
            Some(rhs) if rhs.ty() == b"navigation_expression" => rhs
                .text_str(src)
                .strip_prefix("self.")
                .map(|field| Value::Alias(field.into(), rhs.start())),
            _ => None,
        };
        if let Some(value) = value {
            facts.bind(name.text_str(src), span.clone(), value);
        }
    }
}

fn call(facts: &mut Facts, n: Node, src: &[u8]) {
    let Some(nav) = n
        .children()
        .first()
        .copied()
        .filter(|c| c.ty() == b"navigation_expression")
    else {
        return;
    };
    let Some(target) = nav.field(b"target") else {
        return;
    };
    let Some(method) = nav.field(b"suffix").and_then(|s| s.field(b"suffix")) else {
        return;
    };
    let Some(suffix) = child(n, b"call_suffix") else {
        return;
    };
    if method.text(src) == b"forEach" {
        if let Some(lambda) = child(suffix, b"lambda_literal") {
            let span = lambda.start()..lambda.end();
            let param = lambda
                .field(b"type")
                .and_then(|ty| child(ty, b"lambda_function_type_parameters"))
                .and_then(|params| child(params, b"lambda_parameter"));
            let name = param
                .and_then(|p| p.field(b"name"))
                .map_or("$0", |p| p.text_str(src));
            // The grammar also reads a one-element literal such as [stored] as an array type.
            let value = if let Some(ty) = param.and_then(|p| child(p, b"user_type")) {
                Value::Typed(type_name(ty, src))
            } else if matches!(target.ty(), b"array_literal" | b"array_type")
                && target.children().len() == 1
            {
                Value::Alias(target.children()[0].text_str(src).into(), target.start())
            } else if target.ty() == b"simple_identifier" {
                Value::Element(target.text_str(src).into(), target.start())
            } else {
                Value::Unknown
            };
            facts.bind(name, span, value);
        }
    }
    if matches!(target.ty(), b"simple_identifier" | b"navigation_expression") {
        facts.calls.insert(
            method.start(),
            Call {
                receiver: target.start()..target.end(),
                method_end: method.end(),
                argument_count: suffix
                    .children()
                    .into_iter()
                    .map(|node| match node.ty() {
                        b"value_arguments" => node
                            .children()
                            .iter()
                            .filter(|c| c.ty() == b"value_argument")
                            .count(),
                        b"lambda_literal" => 1,
                        _ => 0,
                    })
                    .sum(),
            },
        );
    }
}

pub(crate) fn read(file: &File, budget: Option<&(u64, String)>) -> Result<Facts, Diagnostic> {
    let source = String::from_utf8_lossy(&file.content);
    let tree = receiver_tree(file, &source, budget)?;
    let src = source.as_bytes();
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut facts = Facts::default();
    let mut stack = vec![(root, root)];
    while let Some((n, parent)) = stack.pop() {
        let children = n.children();
        match n.ty() {
            b"property_declaration" => property(&mut facts, n, parent, src),
            b"if_statement" | b"guard_statement" => conditional(&mut facts, n, parent, src),
            b"call_expression" => call(&mut facts, n, src),
            // An implicit parameter belongs to the innermost closure.
            b"lambda_literal"
                if n.field(b"type").is_none()
                    && !facts.bindings.get("$0").is_some_and(|v| {
                        v.last().is_some_and(|(range, _)| range.start == n.start())
                    }) =>
            {
                facts.bind("$0", n.start()..n.end(), Value::Unknown);
            }
            b"function_declaration" => {
                // A default or variadic argument makes a count alone inconclusive.
                let params = children.iter().filter(|c| c.ty() == b"parameter");
                if n.field(b"default_value").is_none()
                    && !params.clone().any(|p| p.text_str(src).contains("..."))
                {
                    facts.fixed_arity.insert(n.start(), params.count());
                }
                let tokens = n.all_children();
                if let Some(ty) = tokens
                    .windows(2)
                    .find(|pair| pair[0].ty() == b"->")
                    .map(|pair| pair[1])
                {
                    let result = if ty.ty() == b"tuple_type" {
                        ResultType::Tuple(
                            ty.children()
                                .into_iter()
                                .filter(|c| c.ty() == b"tuple_type_item")
                                .map(|item| {
                                    item.children()
                                        .last()
                                        .map_or(String::new(), |t| type_name(*t, src))
                                })
                                .collect(),
                        )
                    } else {
                        ResultType::Single(type_name(ty, src))
                    };
                    facts.results.insert(n.start(), result);
                }
            }
            _ => {}
        }
        stack.extend(children.into_iter().rev().map(|c| (c, n)));
    }
    Ok(facts)
}
