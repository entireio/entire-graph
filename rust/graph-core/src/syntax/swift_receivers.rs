//! Swift receivers that need the structure of a declaration or a lexical scope.
//! Keep byte positions, never native nodes, after the file's tree is dropped.
use super::*;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

#[derive(Default)]
pub(crate) struct Facts {
    pub fields: HashMap<usize, (Value, bool)>,
    pub results: HashMap<usize, ResultType>,
    pub fixed_parameters: HashMap<usize, Vec<String>>,
    pub calls: BTreeMap<usize, Call>,
    bindings: HashMap<String, Vec<(Range<usize>, Value)>>,
}

pub(crate) enum ResultType {
    Single(String),
    Tuple(Vec<String>),
}

pub(crate) enum Value {
    Typed(String),
    Parameter(String),
    CasePayload(String),
    Property(String),
    Factory(String, Option<usize>),
    Alias(String, usize),
    Element(String, usize),
    Unknown,
}

pub(crate) struct Call {
    pub receiver: Range<usize>,
    pub method_end: usize,
    pub argument_labels: Vec<Option<String>>,
}

impl Facts {
    pub fn binding(&self, name: &str, at: usize) -> Option<&Value> {
        self.bindings
            .get(name)?
            .iter()
            .rev()
            .find(|(span, _)| span.contains(&at))
            .map(|(_, value)| value)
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
        if let Some(callee) = value.children().first() {
            let name = callee.text_str(src);
            if matches!(callee.ty(), b"simple_identifier" | b"navigation_expression")
                && name.split('.').all(crate::unicode::capitalised)
            {
                return Value::Typed(name.into());
            }
            if callee.ty() == b"simple_identifier" {
                return Value::Factory(name.into(), None);
            }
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
        let static_member = child(n, b"modifiers").is_some_and(|m| {
            m.text_str(src)
                .split_whitespace()
                .any(|w| matches!(w, "static" | "class"))
        });
        let value = match value {
            Value::Typed(_) => value,
            Value::Unknown if static_member => {
                let Some(nav) = n
                    .field(b"value")
                    .filter(|v| v.ty() == b"call_expression")
                    .and_then(|v| child(v, b"navigation_expression"))
                else {
                    return;
                };
                Value::Factory(nav.text_str(src).into(), None)
            }
            _ => return,
        };
        facts.fields.insert(n.start(), (value, static_member));
    } else if parent.ty() == b"statements" {
        let span = n.end()..parent.end();
        if let Some(name) = pattern.field(b"bound_identifier") {
            facts.bind(name.text_str(src), span, value);
        } else {
            for (i, item) in pattern
                .children()
                .into_iter()
                .filter(|p| p.ty() == b"pattern")
                .enumerate()
            {
                if let (Value::Factory(factory, _), Some(name)) =
                    (&value, child(item, b"simple_identifier"))
                {
                    facts.bind(
                        name.text_str(src),
                        span.clone(),
                        Value::Factory(factory.clone(), Some(i)),
                    );
                } else {
                    bind_pattern(facts, item, span.clone(), None, src);
                }
            }
        }
    }
}

// A pattern can bind names even when the initializer gives us no type.
// Walk nested tuples and enum payloads without treating the case name as a local.
fn bind_pattern(
    facts: &mut Facts,
    pattern: Node,
    span: Range<usize>,
    case: Option<Node>,
    src: &[u8],
) {
    let mut stack = vec![(pattern, case)];
    while let Some((p, case)) = stack.pop() {
        let children = p.children();
        if let Some(name) = p
            .field(b"bound_identifier")
            .or_else(|| match children.as_slice() {
                [name] if name.ty() == b"simple_identifier" => Some(*name),
                _ => None,
            })
        {
            let value = case.map_or(Value::Unknown, |c| {
                Value::CasePayload(c.text_str(src).into())
            });
            facts.bind(name.text_str(src), span.clone(), value);
        }
        let payload = child(p, b"simple_identifier");
        stack.extend(
            children
                .into_iter()
                .filter(|c| c.ty() == b"pattern")
                .map(|c| (c, payload)),
        );
    }
}

fn bind_parameter(facts: &mut Facts, param: Node, body: Node, src: &[u8]) {
    let Some(name) = param.field(b"name") else {
        return;
    };
    let value = param
        .children()
        .into_iter()
        .find(|p| matches!(p.ty(), b"user_type" | b"optional_type" | b"array_type"))
        .map_or(Value::Unknown, |ty| Value::Parameter(type_name(ty, src)));
    facts.bind(name.text_str(src), body.start()..body.end(), value);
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
        if binding.ty() == b"pattern" {
            let case = i
                .checked_sub(1)
                .map(|i| children[i])
                .filter(|c| c.ty() == b"simple_identifier");
            bind_pattern(facts, *binding, span.clone(), case, src);
        }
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
            Some(rhs) if rhs.ty() == b"pattern" => continue,
            Some(rhs) if rhs.ty() == b"navigation_expression" => rhs
                .text_str(src)
                .strip_prefix("self.")
                .map(|field| Value::Property(field.into())),
            Some(rhs) if matches!(rhs.ty(), b"statements" | b"else") => {
                Some(Value::Alias(name.text_str(src).into(), name.start()))
            }
            _ => None,
        };
        facts.bind(
            name.text_str(src),
            span.clone(),
            value.unwrap_or(Value::Unknown),
        );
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
        let mut argument_labels = Vec::new();
        for part in suffix.children() {
            match part.ty() {
                b"value_arguments" => {
                    for arg in part
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"value_argument")
                    {
                        let label = arg.field(b"name").map_or("_", |label| label.text_str(src));
                        argument_labels.push(Some(label.to_owned()));
                    }
                }
                // The first trailing closure omits its label.
                b"lambda_literal" => argument_labels.push(None),
                _ => {}
            }
        }
        facts.calls.insert(
            method.start(),
            Call {
                receiver: target.start()..target.end(),
                method_end: method.end(),
                argument_labels,
            },
        );
    }
}

pub(crate) fn read(
    file: &File,
    budget: Option<&(u64, String)>,
) -> Result<Option<Facts>, Diagnostic> {
    let Ok(source) = std::str::from_utf8(&file.content) else {
        return Ok(None);
    };
    let tree = receiver_tree(file, source, budget)?;
    let src = source.as_bytes();
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        return Ok(None);
    }
    let mut facts = Facts::default();
    let mut stack = vec![(root, root)];
    while let Some((n, parent)) = stack.pop() {
        let children = n.children();
        match n.ty() {
            b"enum_class_body" => {
                if let Some(owner) = parent.field(b"name") {
                    for entry in children.iter().filter(|c| c.ty() == b"enum_entry") {
                        facts
                            .fields
                            .insert(entry.start(), (Value::Typed(type_name(owner, src)), true));
                    }
                }
            }
            b"property_declaration" => property(&mut facts, n, parent, src),
            b"if_statement" | b"guard_statement" | b"while_statement" => {
                conditional(&mut facts, n, parent, src)
            }
            b"call_expression" => call(&mut facts, n, src),
            b"parameter" => {
                if let Some(body) = parent.field(b"body") {
                    bind_parameter(&mut facts, n, body, src);
                }
            }
            b"for_statement" | b"catch_block" | b"switch_entry" => {
                if let Some(body) = child(n, b"statements") {
                    let span = body.start()..body.end();
                    if n.ty() == b"catch_block" && n.field(b"error").is_none() {
                        facts.bind("error", span.clone(), Value::Unknown);
                    }
                    for pattern in children
                        .iter()
                        .filter(|p| matches!(p.ty(), b"pattern" | b"switch_pattern"))
                    {
                        bind_pattern(&mut facts, *pattern, span.clone(), None, src);
                    }
                }
            }
            b"lambda_literal" => {
                // call() has already inferred the first parameter of a forEach.
                let inferred = |facts: &Facts, name: &str| {
                    facts
                        .bindings
                        .get(name)
                        .and_then(|entries| entries.last())
                        .is_some_and(|(span, _)| span.start == n.start())
                };
                if let Some(params) = n
                    .field(b"type")
                    .and_then(|ty| child(ty, b"lambda_function_type_parameters"))
                {
                    for param in params
                        .children()
                        .into_iter()
                        .filter(|p| p.ty() == b"lambda_parameter")
                    {
                        if !param
                            .field(b"name")
                            .is_some_and(|name| inferred(&facts, name.text_str(src)))
                        {
                            bind_parameter(&mut facts, param, n, src);
                        }
                    }
                } else if !inferred(&facts, "$0") {
                    facts.bind("$0", n.start()..n.end(), Value::Unknown);
                }
            }
            b"function_declaration" => {
                // A default or variadic argument makes a count alone inconclusive.
                let params = children.iter().filter(|c| c.ty() == b"parameter");
                if n.field(b"default_value").is_none()
                    && !params.clone().any(|p| p.text_str(src).contains("..."))
                {
                    let labels = params
                        .map(|p| {
                            p.field(b"external_name")
                                .or_else(|| p.field(b"name"))
                                .map_or("_", |name| name.text_str(src))
                                .to_owned()
                        })
                        .collect();
                    facts.fixed_parameters.insert(n.start(), labels);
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
    Ok(Some(facts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_sources_have_no_offset_based_receiver_facts() {
        for suffix in [&b"\xff"[..], b"func broken("] {
            let mut file = File {
                language: "Swift".into(),
                ..File::default()
            };
            file.content.extend_from_slice(
                b"struct Caller { let field = Store(); func f() { field.save() } }\n",
            );
            file.content.extend_from_slice(suffix);
            let facts = read(&file, None).expect("receiver parse");
            assert!(facts.is_none());
        }
    }
}
