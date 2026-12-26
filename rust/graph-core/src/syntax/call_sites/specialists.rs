//! Direct application heads from the original tree. The Haskell and OCaml
//! scanners shrink comments and strings, so offsets into their input cannot
//! be mapped to the source. Keep the written qualifier until resolution.
use super::*;
use std::collections::HashMap;

#[derive(Default, Debug, PartialEq)]
pub(crate) struct Index(HashMap<Vec<u8>, Vec<usize>>);

impl Index {
    pub(crate) fn offsets(&self, spelling: &str, range: Range<usize>) -> &[usize] {
        let Some(all) = self.0.get(spelling.as_bytes()) else {
            return &[];
        };
        &all[all.partition_point(|&i| i < range.start)..all.partition_point(|&i| i < range.end)]
    }

    fn insert(&mut self, spelling: &[u8], name: Node) {
        if let Some(offsets) = self.0.get_mut(spelling) {
            offsets.push(name.start());
        } else {
            self.0.insert(spelling.to_vec(), vec![name.start()]);
        }
    }

    fn remote(&mut self, node: Node, call: Node, src: &[u8]) {
        let Some(atom) = call.field(b"expr").filter(|n| n.ty() == b"atom") else {
            return;
        };
        let Some(module) = node.field(b"module").and_then(|m| m.field(b"module")) else {
            return;
        };
        if module.ty() == b"atom" {
            let mut key = module.text(src).to_vec();
            key.push(b':');
            key.extend_from_slice(atom.text(src));
            self.insert(&key, atom);
        } else if module.text(src) == b"?MODULE" {
            self.insert(atom.text(src), atom);
        }
    }

    pub(super) fn collect(
        &mut self,
        root: Node,
        src: &[u8],
        lang: Language,
        excluded: &[Range<usize>],
    ) {
        // Traverse in source order. A matching parameter shadows the outer
        // function only through the end of its declaring callable.
        let mut bound = HashMap::<&[u8], usize>::new();
        let mut stack = vec![(root, 0)];
        while let Some((node, mut scope_end)) = stack.pop() {
            let kind = node.ty();
            if kind == b"ERROR" || kind.ends_with(b"comment") || kind.ends_with(b"string_literal") {
                continue;
            }
            match (lang, kind) {
                (Language::Erlang, b"remote") => {
                    // Never visit the remote callee again as a local call.
                    if let Some(call) = node.field(b"fun").filter(|n| n.ty() == b"call") {
                        self.remote(node, call, src);
                        stack.extend(call.field(b"args").map(|args| (args, scope_end)));
                    }
                    continue;
                }
                (Language::Erlang, b"call") => {
                    if let Some(atom) = node.field(b"expr").filter(|n| n.ty() == b"atom") {
                        self.insert(atom.text(src), atom);
                    }
                }
                // Haskell's callback arguments and OCaml's callable value
                // references may share an edge with an application. Only
                // the function child of each application is a direct site.
                (Language::Haskell, b"apply") | (Language::OCaml, b"application_expression") => {
                    if let Some(function) = node.field(b"function") {
                        let name = match function.ty() {
                            b"variable" => Some(function),
                            b"qualified" => function.field(b"id"),
                            b"value_path" => function
                                .children()
                                .into_iter()
                                .find(|n| n.ty() == b"value_name"),
                            _ => None,
                        };
                        if let Some(name) = name {
                            let key = function.text(src);
                            // Use the same lexical exclusions as the native
                            // resolver, including within a mixed-scope edge.
                            if excluded
                                .binary_search_by_key(&function.start(), |r| r.start)
                                .is_err()
                            {
                                self.insert(key, name);
                            }
                        }
                    }
                }
                // Skip nested binding contexts where an outer name can be
                // rebound. Ordinary Haskell parameters are already excluded
                // by Imports::scan.
                (Language::Haskell, b"let_in" | b"lambda" | b"case" | b"do" | b"local_binds")
                | (
                    Language::Julia,
                    b"quote_statement"
                    | b"quote_expression"
                    | b"let_statement"
                    | b"arrow_function_expression"
                    | b"macrocall_expression",
                ) => continue,
                (Language::Julia, b"function_definition") => scope_end = node.end(),
                (Language::Julia, b"signature" | b"local_statement") => {
                    bind(node, src, scope_end, &mut bound);
                    continue;
                }
                (Language::Julia, b"assignment") => {
                    // The left-hand call of f(x) = ... declares a method.
                    let mut children = node.children().into_iter();
                    if let Some(lhs) = children.next() {
                        if lhs.ty() == b"call_expression" {
                            scope_end = node.end();
                        }
                        bind(lhs, src, scope_end, &mut bound);
                    }
                    stack.extend(children.rev().map(|n| (n, scope_end)));
                    continue;
                }
                (Language::Julia, b"call_expression") => {
                    if let Some(name) = node.children().first().filter(|n| n.ty() == b"identifier")
                    {
                        if !bound
                            .get(name.text(src))
                            .is_some_and(|&end| name.start() < end)
                        {
                            self.insert(name.text(src), *name);
                        }
                    }
                }
                _ => {}
            }
            stack.extend(node.children().into_iter().rev().map(|n| (n, scope_end)));
        }
    }
}

fn bind<'a>(pattern: Node, src: &'a [u8], end: usize, bound: &mut HashMap<&'a [u8], usize>) {
    let mut stack = vec![pattern];
    while let Some(n) = stack.pop() {
        if matches!(n.ty(), b"value_pattern" | b"identifier") {
            let previous = bound.entry(n.text(src)).or_default();
            *previous = (*previous).max(end);
        } else {
            stack.extend(n.children());
        }
    }
}
