//! Java method-reference sites. Keep lexical bindings with their scopes so
//! an enhanced-for variable, for example, hides a type only inside the loop body.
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
    block: bool,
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
    // Use the same construct boundaries as receiver lookup. These
    // bindings do not necessarily last until the end of a lexical block.
    let mut ranges: HashMap<&str, Vec<std::ops::Range<usize>>> = HashMap::new();
    let mut parents = Vec::new();
    let mut pending = vec![(root, 0, 0)];
    while let Some((n, mut i, depth)) = pending.pop() {
        parents.truncate(depth);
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
        if scopes[i].block
            && matches!(
                n.ty(),
                b"class_declaration"
                    | b"interface_declaration"
                    | b"record_declaration"
                    | b"enum_declaration"
            )
        {
            if let Some(name) = n.field(b"name") {
                scopes[i].bound.insert(text(name), name.start());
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
                    | b"lambda_expression"
                    | b"switch_rule"
                    | b"switch_block_statement_group"
            )
        {
            scopes.push(Scope {
                parent: Some(i),
                body,
                block: n.ty() == b"block",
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
            b"enhanced_for_statement" => {
                if let (Some(name), Some(body)) = (n.field(b"name"), n.field(b"body")) {
                    ranges
                        .entry(text(name))
                        .or_default()
                        .push(body.start()..body.end());
                }
            }
            b"resource" => {
                if let Some((name, _, range)) = super::java_scopes::resource_binding(n, &parents) {
                    ranges.entry(text(name)).or_default().push(range);
                }
            }
            b"record_pattern_component" | b"instanceof_expression" | b"type_pattern" => {
                super::java_scopes::pattern_ranges(n, &parents, source, |name, _, range| {
                    ranges.entry(text(name)).or_default().push(range);
                });
            }
            b"variable_declarator"
            | b"annotation_type_declaration"
            | b"formal_parameter"
            | b"catch_formal_parameter"
            | b"enum_constant" => {
                if let Some(name) = n.field(b"name") {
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
        parents.push(n);
        pending.extend(n.children().into_iter().rev().map(|c| (c, i, depth + 1)));
    }
    // Prefix maxima let us check nested ranges in logarithmic time,
    // even when many methods reuse one pattern name.
    for ranges in ranges.values_mut() {
        ranges.sort_unstable_by_key(|span| span.start);
        let mut end = 0;
        for span in ranges {
            end = end.max(span.end);
            span.end = end;
        }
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
            if ranges.get(head).is_some_and(|ranges| {
                let at = receiver.start();
                let limit = ranges.partition_point(|span| span.start <= at);
                limit > 0 && at < ranges[limit - 1].end
            }) || enclosing.any(|s| s.bound.get(head).is_some_and(|&at| at <= receiver.start()))
            {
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
pub(crate) struct MethodAccess {
    private: bool,
    exported: bool,
    is_static: bool,
}

impl MethodAccess {
    pub(crate) fn inherited(&self, interface: bool, same_package: bool) -> bool {
        !self.private
            && if interface {
                !self.is_static
            } else {
                self.exported || same_package
            }
    }
}

#[derive(Default)]
pub(crate) struct Members {
    pub(crate) fields: HashMap<usize, HashSet<String>>,
    pub(crate) parameters: HashMap<usize, Vec<String>>,
    pub(crate) method_generics: HashMap<usize, String>,
    pub(crate) type_parameters: HashMap<usize, Vec<String>>,
    pub(crate) arguments: HashMap<(usize, String), Vec<String>>,
    pub(crate) access: HashMap<usize, MethodAccess>,
}

/// Read direct fields, declaration type parameters and base arguments,
/// method parameter types and access modifiers. These facts
/// distinguish field receivers and inherited overloads from overrides.
pub(crate) fn members(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
) -> Result<Members, Diagnostic> {
    let tree = receiver_tree(file, source, budget)?;
    let mut pending = vec![unsafe { ts_tree_root_node(tree.0) }];
    let mut found = Members::default();
    while let Some(n) = pending.pop() {
        let text = |n: Node| source.get(n.start()..n.end()).unwrap_or_default();
        if let Some(params) = n.field(b"type_parameters") {
            let names = code(params)
                .filter_map(|param| code(param).find(|c| c.ty() == b"type_identifier"))
                .map(|param| text(param).to_owned())
                .collect();
            found.type_parameters.insert(n.start(), names);
        }
        if matches!(
            n.ty(),
            b"class_declaration"
                | b"interface_declaration"
                | b"enum_declaration"
                | b"record_declaration"
        ) {
            for clause in code(n).filter(|c| {
                matches!(
                    c.ty(),
                    b"superclass" | b"super_interfaces" | b"extends_interfaces"
                )
            }) {
                let mut bases: Vec<_> = code(clause).collect();
                while let Some(base) = bases.pop() {
                    if base.ty() == b"type_list" {
                        bases.extend(code(base));
                        continue;
                    }
                    if base.ty() != b"generic_type" {
                        continue;
                    }
                    let Some(name) = code(base).next().and_then(|x| path(x, source)) else {
                        continue;
                    };
                    let args = code(base)
                        .filter(|c| c.ty() == b"type_arguments")
                        .flat_map(code)
                        .map(|a| text(a).split_whitespace().collect())
                        .collect();
                    found.arguments.insert(
                        (
                            n.start(),
                            name.rsplit('.').next().unwrap_or_default().to_owned(),
                        ),
                        args,
                    );
                }
            }
            if let Some(body) = n.field(b"body") {
                let mut names: HashSet<String> = code(body)
                    .chain(
                        code(body)
                            .filter(|n| n.ty() == b"enum_body_declarations")
                            .flat_map(code),
                    )
                    .filter(|c| matches!(c.ty(), b"field_declaration" | b"constant_declaration"))
                    .flat_map(code)
                    .filter(|c| c.ty() == b"variable_declarator")
                    .filter_map(|c| c.field(b"name"))
                    .filter_map(|n| source.get(n.start()..n.end()))
                    .map(str::to_owned)
                    .collect();
                names.extend(
                    code(body)
                        .filter(|n| n.ty() == b"enum_constant")
                        .filter_map(|c| c.field(b"name"))
                        .map(|n| text(n).to_owned()),
                );
                found.fields.insert(n.start(), names);
            }
        }
        if n.ty() == b"method_declaration" {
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
                    if let Some(params) = n.field(b"type_parameters") {
                        found
                            .method_generics
                            .insert(n.start(), text(params).to_owned());
                    }
                    found.parameters.insert(n.start(), types);
                }
            }
            let access = found.access.entry(n.start()).or_default();
            if let Some(modifiers) = code(n).find(|c| c.ty() == b"modifiers") {
                for modifier in modifiers.all_children() {
                    match modifier.ty() {
                        b"private" => access.private = true,
                        b"protected" | b"public" => access.exported = true,
                        b"static" => access.is_static = true,
                        _ => {}
                    }
                }
            }
        }
        pending.extend(n.children());
    }
    Ok(found)
}
