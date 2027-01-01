//! Java method-reference sites. Keep lexical bindings with their scopes so
//! an enhanced-for variable, for example, hides a type only inside its loop.
use super::{receiver_tree, ts_tree_root_node, Diagnostic, File, Node};
use std::collections::{HashMap, HashSet};

pub(crate) struct Use {
    pub(crate) name: String,
    pub(crate) at: usize,
    pub(crate) target: Target,
}

pub(crate) enum Target {
    Declared(usize),
    Path(String),
}

#[derive(Default)]
struct Scope<'a> {
    parent: Option<usize>,
    bound: HashMap<&'a str, usize>,
    methods: HashMap<&'a str, Option<usize>>,
    body: bool,
}

fn code(n: Node) -> impl DoubleEndedIterator<Item = Node> {
    n.children()
        .into_iter()
        .filter(|c| !matches!(c.ty(), b"comment" | b"line_comment" | b"block_comment"))
}

// Ignore comments and type arguments, but never flatten an expression
// such as a call, array access, or qualified this into a type name.
fn path(node: Node, source: &str) -> Option<String> {
    let mut names = Vec::new();
    let mut pending = vec![node];
    while let Some(n) = pending.pop() {
        match n.ty() {
            b"identifier" | b"type_identifier" => names.push(source.get(n.start()..n.end())?),
            b"field_access" | b"scoped_type_identifier" | b"generic_type" => {
                pending.extend(code(n).rev())
            }
            b"type_arguments" => (),
            _ => return None,
        }
    }
    (!names.is_empty()).then(|| names.join("."))
}

pub(crate) fn read(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
) -> Result<Vec<Use>, Diagnostic> {
    let tree = receiver_tree(file, source, budget)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let text = |n: Node| source.get(n.start()..n.end()).unwrap_or_default();
    let mut scopes = vec![Scope::default()];
    let mut refs = Vec::new();
    let mut pending = vec![(root, 0)];
    while let Some((n, mut i)) = pending.pop() {
        let body = matches!(
            n.ty(),
            b"class_body" | b"interface_body" | b"enum_body" | b"annotation_type_body"
        );
        if n.ty() == b"method_declaration" {
            if let Some(name) = n.field(b"name") {
                scopes[i]
                    .methods
                    .entry(text(name))
                    .and_modify(|m| *m = None)
                    .or_insert(Some(name.start()));
            }
        }
        if body
            || matches!(
                n.ty(),
                b"method_declaration"
                    | b"constructor_declaration"
                    | b"class_declaration"
                    | b"interface_declaration"
                    | b"record_declaration"
                    | b"enum_declaration"
                    | b"block"
                    | b"for_statement"
                    | b"enhanced_for_statement"
                    | b"catch_clause"
                    | b"try_with_resources_statement"
                    | b"lambda_expression"
                    | b"switch_rule"
                    | b"switch_block_statement_group"
            )
        {
            scopes.push(Scope {
                parent: Some(i),
                body,
                ..Default::default()
            });
            i = scopes.len() - 1;
        }
        let scope = &mut scopes[i];
        let mut bind = |name: Node| {
            let from = if scope.body { 0 } else { name.start() };
            scope.bound.entry(text(name)).or_insert(from);
        };
        match n.ty() {
            b"variable_declarator"
            | b"enhanced_for_statement"
            | b"annotation_type_declaration"
            | b"formal_parameter"
            | b"catch_formal_parameter"
            | b"resource"
            | b"enum_constant"
            | b"record_pattern_component"
            | b"instanceof_expression"
            | b"type_pattern" => {
                for name in n.field(b"name").into_iter().chain(
                    code(n)
                        .filter(|c| c.ty() == b"identifier")
                        .take(usize::from(matches!(
                            n.ty(),
                            b"type_pattern" | b"record_pattern_component"
                        ))),
                ) {
                    bind(name);
                }
            }
            b"type_parameter" => {
                // Annotations stand before the name and its bound after it.
                if let Some(name) =
                    code(n).find(|c| matches!(c.ty(), b"type_identifier" | b"identifier"))
                {
                    bind(name);
                }
            }
            b"inferred_parameters" => {
                for name in code(n) {
                    bind(name);
                }
            }
            b"lambda_expression" => {
                if let Some(name) = n.field(b"parameters").filter(|p| p.ty() == b"identifier") {
                    bind(name);
                }
            }
            b"method_reference" => {
                let parts: Vec<_> = code(n).collect();
                if let [receiver, .., name] = parts.as_slice() {
                    if name.ty() == b"identifier" {
                        refs.push((i, *receiver, *name));
                    }
                }
            }
            b"ERROR" => continue,
            _ => {}
        }
        pending.extend(n.children().into_iter().rev().map(|c| (c, i)));
    }
    let mut uses = Vec::new();
    for (i, receiver, name) in refs {
        let key = text(name);
        let mut enclosing =
            std::iter::successors(Some(i), |&j| scopes[j].parent).map(|j| &scopes[j]);
        let target = if receiver.ty() == b"this" {
            let Some(&Some(at)) = enclosing.find(|s| s.body).and_then(|s| s.methods.get(key))
            else {
                continue;
            };
            Target::Declared(at)
        } else {
            let Some(path) = path(receiver, source) else {
                continue;
            };
            let head = path.split('.').next().unwrap_or_default();
            if enclosing.any(|s| s.bound.get(head).is_some_and(|&at| at <= receiver.start())) {
                continue;
            }
            Target::Path(path)
        };
        uses.push(Use {
            name: key.to_owned(),
            at: name.start(),
            target,
        });
    }
    Ok(uses)
}

#[derive(Default)]
pub(crate) struct Members {
    pub(crate) fields: HashMap<usize, HashSet<String>>,
    pub(crate) parameters: HashMap<usize, Vec<String>>,
    pub(crate) overrides: HashSet<usize>,
}

/// Fields inherited from a repository base can hide a visible type.
/// Read direct fields only, never local variables or text in comments.
pub(crate) fn members(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
) -> Result<Members, Diagnostic> {
    let tree = receiver_tree(file, source, budget)?;
    let mut pending = vec![unsafe { ts_tree_root_node(tree.0) }];
    let mut found = Members::default();
    while let Some(n) = pending.pop() {
        if matches!(
            n.ty(),
            b"class_declaration"
                | b"interface_declaration"
                | b"enum_declaration"
                | b"record_declaration"
        ) {
            if let Some(body) = n.field(b"body") {
                let names = code(body)
                    .filter(|c| matches!(c.ty(), b"field_declaration" | b"constant_declaration"))
                    .flat_map(code)
                    .filter(|c| c.ty() == b"variable_declarator")
                    .filter_map(|c| c.field(b"name"))
                    .filter_map(|n| source.get(n.start()..n.end()))
                    .map(str::to_owned)
                    .collect();
                found.fields.insert(n.start(), names);
            }
        }
        if n.ty() == b"method_declaration" {
            let text = |n: Node| source.get(n.start()..n.end()).unwrap_or_default();
            if let Some(args) = n.field(b"parameters") {
                let types: Option<Vec<_>> = code(args)
                    .filter(|arg| arg.ty() != b"receiver_parameter")
                    .map(|arg| {
                        let ty = arg
                            .field(b"type")
                            .or_else(|| code(arg).find(|c| c.ty() != b"modifiers"))?;
                        let mut name: String = text(ty).split_whitespace().collect();
                        if arg.ty() == b"spread_parameter" {
                            name.push_str("[]");
                        }
                        if let Some(dims) = arg.field(b"dimensions") {
                            name.extend(text(dims).split_whitespace());
                        }
                        Some(name)
                    })
                    .collect();
                if let Some(types) = types {
                    found.parameters.insert(n.start(), types);
                }
            }
            let annotations = code(n).filter(|c| c.ty() == b"modifiers").flat_map(code);
            if annotations
                .filter_map(|a| a.field(b"name"))
                .any(|name| matches!(text(name), "Override" | "java.lang.Override"))
            {
                found.overrides.insert(n.start());
            }
        }
        pending.extend(n.children());
    }
    Ok(found)
}
