//! Only direct declarations contribute to a PHP class or method. In
//! particular, closures and anonymous classes have their own declarations.
use super::{tree_sitter_php, ts_tree_root_node, Node, Parser};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Scopes<'a> {
    pub(crate) classes: HashMap<usize, Class<'a>>,
    pub(crate) docs: HashMap<usize, Vec<&'a str>>,
}

#[derive(Default)]
pub(crate) struct Class<'a> {
    pub(crate) properties: Vec<&'a str>,
    pub(crate) traits: Vec<&'a str>,
}

fn adjacent(source: &str, previous: Option<Node>, decl: Node) -> Option<&str> {
    let prev = previous?;
    if prev.ty() != b"comment" || !source[prev.end()..decl.start()].trim().is_empty() {
        return None;
    }
    let text = &source[prev.start()..prev.end()];
    text.starts_with("/**").then_some(text)
}

impl<'a> Scopes<'a> {
    pub(crate) fn new(source: &'a str) -> Self {
        let mut result = Self::default();
        let mut parser = Parser::new(unsafe { tree_sitter_php() });
        let Some(tree) = parser.parse(source.as_bytes()) else {
            return result;
        };
        let mut pending = vec![unsafe { ts_tree_root_node(tree.0) }];
        while let Some(parent) = pending.pop() {
            let mut previous = None;
            for decl in parent.children() {
                let doc = adjacent(source, previous, decl);
                previous = Some(decl);
                match decl.ty() {
                    b"class_declaration" | b"trait_declaration" => {
                        let Some(body) = decl.field(b"body") else {
                            continue;
                        };
                        pending.push(body);
                        let class = result.classes.entry(decl.start()).or_default();
                        let mut prev = None;
                        for member in body.children() {
                            let text = &source[member.start()..member.end()];
                            match member.ty() {
                                b"use_declaration" => class.traits.push(text),
                                b"property_declaration" => {
                                    let start = if adjacent(source, prev, member).is_some() {
                                        prev.unwrap().start()
                                    } else {
                                        member.start()
                                    };
                                    class.properties.push(&source[start..member.end()]);
                                }
                                b"method_declaration"
                                    if member.field(b"name").is_some_and(|n| {
                                        n.text(source.as_bytes()) == b"__construct"
                                    }) =>
                                {
                                    // Preserve promoted constructor parameters and
                                    // direct assignments, not nested class bodies.
                                    if let Some(body) = member.field(b"body") {
                                        class
                                            .properties
                                            .push(&source[member.start()..body.start() + 1]);
                                        for stmt in body.children() {
                                            if stmt.ty() != b"expression_statement" {
                                                continue;
                                            }
                                            let assignment = &source[stmt.start()..stmt.end()];
                                            if assignment.starts_with("$this")
                                                && !assignment.contains('{')
                                            {
                                                class.properties.push(assignment);
                                            }
                                        }
                                        class.properties.push("}");
                                    }
                                }
                                _ => {}
                            }
                            prev = Some(member);
                        }
                    }
                    b"function_definition" | b"method_declaration" => {
                        if let Some(doc) = doc {
                            result.docs.entry(decl.start()).or_default().push(doc);
                        }
                        let Some(body) = decl.field(b"body") else {
                            continue;
                        };
                        let mut prev = None;
                        for stmt in body.children() {
                            if stmt.ty() == b"expression_statement" {
                                if let Some(doc) = adjacent(source, prev, stmt).filter(|doc| {
                                    // An inline annotation belongs to its own
                                    // variable, not an unrelated closure.
                                    let variable = source[stmt.start()..stmt.end()]
                                        .split(|c: char| {
                                            c != '$' && c != '_' && !c.is_alphanumeric()
                                        })
                                        .next()
                                        .unwrap_or("");
                                    variable.starts_with('$')
                                        && doc.contains("@var")
                                        && doc.split_whitespace().any(|word| word == variable)
                                }) {
                                    result.docs.entry(decl.start()).or_default().push(doc);
                                }
                            }
                            prev = Some(stmt);
                        }
                    }
                    b"namespace_definition" | b"compound_statement" => pending.push(decl),
                    _ => {}
                }
            }
        }
        result
    }
}
