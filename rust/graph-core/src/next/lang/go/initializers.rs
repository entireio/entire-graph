//! Package initializers and method arguments. Only carry text and positions
//! out of the native tree. Package and member lookup lives in full_go.
use super::*;
use std::collections::HashMap;

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Site {
    pub(crate) text: String,
    pub(crate) start: usize,
    pub(crate) end: usize,
    // The local tree is the only source of verified token positions.
    // A restored frame has no position and still needs a walk for SCIP.
    #[serde(skip)]
    pub(crate) byte_end: Option<std::num::NonZeroU32>,
    pub(crate) receiver: Option<Receiver>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Receiver {
    pub(crate) offset: usize,
    pub(crate) typ: String,
    pub(crate) field: Option<String>,
    pub(crate) method: String,
}

pub(crate) fn collect(src: &str) -> Option<Vec<Site>> {
    let mut sites = Vec::new();
    scan(src, |site, _| sites.push(site))?;
    Some(sites)
}

pub(crate) fn scan(src: &str, emit: impl FnMut(Site, usize)) -> Option<()> {
    scan_view(src, None, emit)
}

/// The caller supplies the clean declaration tree for these exact bytes.
pub(crate) fn from_tree(src: &str, tree: &Tree) -> Option<Vec<Site>> {
    let mut sites = Vec::new();
    scan_view(src, Some(tree), |site, _| sites.push(site))?;
    Some(sites)
}

fn scan_view(src: &str, retained: Option<&Tree>, mut emit: impl FnMut(Site, usize)) -> Option<()> {
    static VAR: std::sync::LazyLock<crate::next::pattern::Regex> =
        std::sync::LazyLock::new(|| crate::next::pattern::Regex::new(r"(?:^|[;\n]|\*/)\s*var\b"));
    static ARG: std::sync::LazyLock<crate::next::pattern::Regex> = std::sync::LazyLock::new(|| {
        crate::next::pattern::Regex::new(
            r"(?:[,(]|\*/|//[^\n]*\n)\s*[\pL_][\pL\p{Nd}_]*\s*(?:\.\s*[\pL_][\pL\p{Nd}_]*\s*)?\.\s*(?:/[*/]|[\pL_][\pL\p{Nd}_]*\s*(?:[,)]|/[*/]))",
        )
    });
    if !VAR.is_match(src) && !ARG.is_match(src) {
        return Some(());
    }
    let parsed;
    let tree = if let Some(tree) = retained {
        tree
    } else {
        let mut parser = Parser::new(unsafe { tree_sitter_go() });
        let tree = parser.parse(src.as_bytes())?;
        // A valid Go 1.26 new(expr) must not hide other references in the
        // file. Retry only the grammar gap already recognized during parsing.
        parsed = if unsafe { ts_tree_root_node(tree.0) }.has_error() {
            go_gap::retry_new_expression(src.as_bytes())?
        } else {
            tree
        };
        &parsed
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let text = |n: Node| &src[n.start()..n.end()];
    let mut add = |n: Node, receiver| {
        let end = n.end();
        emit(
            Site {
                text: src[n.start()..end].into(),
                start: unsafe { ts_node_start_point(n).row } as usize + 1,
                end: unsafe { ts_node_end_point(n).row } as usize + 1,
                byte_end: u32::try_from(end).ok().and_then(std::num::NonZeroU32::new),
                receiver,
            },
            end,
        )
    };
    for decl in root.children() {
        if decl.ty() == b"var_declaration" {
            let mut todo = vec![decl];
            while let Some(n) = todo.pop() {
                match n.ty() {
                    b"var_spec" => todo.extend(n.field(b"value")),
                    b"func_literal" | b"function_type" | b"struct_type" | b"interface_type" => {}
                    b"call_expression" => {
                        // Skip callees but keep the type in (*Config)(nil).
                        if let Some(f) = n.field(b"function").filter(|f| {
                            text(*f)
                                .trim_start_matches('(')
                                .trim_start()
                                .starts_with('*')
                        }) {
                            todo.push(f)
                        }
                        todo.extend(n.field(b"arguments"))
                    }
                    b"keyed_element" => todo.extend(n.children().last().copied()),
                    b"selector_expression"
                    | b"qualified_type"
                    | b"identifier"
                    | b"type_identifier" => add(n, None),
                    _ => todo.extend(n.children().into_iter().rev()),
                }
            }
            continue;
        }
        if !matches!(decl.ty(), b"function_declaration" | b"method_declaration") {
            continue;
        }
        let Some(body) = decl.field(b"body").filter(|b| ARG.is_match(text(*b))) else {
            continue;
        };
        let mut types = HashMap::new();
        let mut bind = |id: Node, typ| {
            types.entry(text(id)).and_modify(|t| *t = "").or_insert(typ);
        };
        for list in [decl.field(b"receiver"), decl.field(b"parameters")]
            .into_iter()
            .flatten()
        {
            for param in list.children() {
                if let Some(typ) = param.field(b"type") {
                    for id in param
                        .children()
                        .into_iter()
                        .filter(|n| n.ty() == b"identifier")
                    {
                        bind(id, text(typ))
                    }
                }
            }
        }
        let mut todo = vec![body];
        let mut args = Vec::new();
        let mut shadowed_types = std::collections::HashSet::new();
        // Function parameters and receiver type arguments introduce type
        // names that shadow concrete package declarations.
        if let Some(params) = decl.field(b"type_parameters") {
            for param in params.children() {
                for id in param
                    .children()
                    .into_iter()
                    .filter(|n| n.ty() == b"identifier")
                {
                    shadowed_types.insert(text(id));
                }
            }
        }
        if let Some(receiver) = decl.field(b"receiver") {
            let mut pending = vec![receiver];
            while let Some(n) = pending.pop() {
                if n.ty() == b"type_arguments" {
                    shadowed_types.extend(n.children().into_iter().map(text));
                } else {
                    pending.extend(n.children());
                }
            }
        }
        while let Some(n) = todo.pop() {
            match n.ty() {
                b"func_literal" => continue,
                b"var_spec" => {
                    let typ = n.field(b"type").map_or("", text);
                    for id in n.children().into_iter().filter(|n| n.ty() == b"identifier") {
                        bind(id, typ)
                    }
                }
                b"type_spec" | b"type_alias" => {
                    if let Some(name) = n.field(b"name") {
                        shadowed_types.insert(text(name));
                    }
                }
                b"type_switch_statement" => {
                    if let Some(alias) = n.field(b"alias") {
                        for id in alias.children() {
                            bind(id, "");
                        }
                    }
                }
                // Range assignment keeps the previously declared receiver
                // type. Only a short declaration introduces a new binding.
                b"range_clause" if !n.all_children().iter().any(|c| c.ty() == b":=") => {}
                b"range_clause" | b"short_var_declaration" => {
                    if let Some(lhs) = n.field(b"left") {
                        let rhs = n.field(b"right").map(Node::children).unwrap_or_default();
                        let ids = lhs.children();
                        let exact = ids.len() == rhs.len() && n.ty() == b"short_var_declaration";
                        for (i, id) in ids.into_iter().enumerate() {
                            let literal = rhs.get(i).copied().filter(|_| exact).and_then(|v| {
                                if v.ty() == b"unary_expression" && text(v).starts_with('&') {
                                    v.field(b"operand")
                                } else {
                                    Some(v)
                                }
                            });
                            let typ = literal
                                .filter(|v| v.ty() == b"composite_literal")
                                .and_then(|v| v.field(b"type"))
                                .map_or("", text);
                            bind(id, typ);
                        }
                    }
                }
                b"argument_list" => args.extend(
                    n.children()
                        .into_iter()
                        .filter(|v| v.ty() == b"selector_expression"),
                ),
                _ => {}
            }
            todo.extend(n.children().into_iter().rev());
        }
        for arg in args {
            // Extract names from the tree, preserving comments and whitespace
            // only in the original evidence, not in the lookup keys.
            let (Some(base), Some(method)) = (arg.field(b"operand"), arg.field(b"field")) else {
                continue;
            };
            let (base, field) = if base.ty() == b"selector_expression" {
                let (Some(operand), Some(field)) = (base.field(b"operand"), base.field(b"field"))
                else {
                    continue;
                };
                (operand, Some(text(field)))
            } else {
                (base, None)
            };
            if let Some(&typ) = types.get(text(base)).filter(|t| {
                !t.is_empty() && !shadowed_types.contains(t.strip_prefix('*').unwrap_or(t))
            }) {
                add(
                    arg,
                    Some(Receiver {
                        offset: decl.start(),
                        typ: typ.into(),
                        field: field.map(String::from),
                        method: text(method).into(),
                    }),
                );
            }
        }
    }
    Some(())
}
