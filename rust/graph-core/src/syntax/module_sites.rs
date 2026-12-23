//! Collect static module references before the native tree is released.
//! Byte ranges keep call ownership precise even on shared lines.
use super::*;
use std::{collections::HashMap, ops::Range};

#[derive(Debug, Default)]
pub(crate) struct Sites {
    pub imports: Vec<Import>,
    pub calls: Vec<Call>,
    pub locals: HashMap<String, Vec<Local>>,
    pub clauses: HashMap<usize, std::ops::RangeInclusive<usize>>,
}

#[derive(Debug)]
pub(crate) struct Local {
    pub scope: Range<usize>,
    // Only a local function has a declaration we can link to.
    pub function: Option<usize>,
}

#[derive(Debug)]
pub(crate) struct Import {
    pub spec: String,
    pub filters: Vec<(bool, Vec<String>)>,
    pub alias: String,
    pub scope: Range<usize>,
}

#[derive(Debug)]
pub(crate) struct Call {
    pub name: String,
    pub span: Range<usize>,
    pub line: usize,
    pub script: bool,
    pub arity: Option<usize>,
    pub awaited: bool,
}

fn literal(s: &str) -> Option<&str> {
    let raw = match s.chars().next()? {
        quote @ ('\'' | '"') => s.strip_prefix(quote)?.strip_suffix(quote)?,
        _ => s,
    };
    (!raw.is_empty() && !raw.contains(['$', '`', '\\', '\n', '"', '\''])).then_some(raw)
}

pub(super) fn masked(lang: Language, src: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    match lang {
        Language::Bash => mask::bash(src).into(),
        Language::Dart => mask::dart(src).into(),
        _ => src.into(),
    }
}

fn supported(lang: Language) -> bool {
    matches!(
        lang,
        Language::Bash | Language::Dart | Language::Elixir | Language::Lua | Language::Perl
    )
}

// Cache hits need only the syntax tree, not a second declaration walk,
// symbol reconstruction or another round of signature hashing.
pub(crate) fn rebuild(f: &mut File) -> Option<Box<Sites>> {
    let (lang, grammar) = grammar_for(&f.language, &f.path, false, false)?;
    if !supported(lang) {
        return None;
    }
    let mut parser = Parser::new(grammar);
    let Some(tree) = parser.parse(&masked(lang, &f.content)) else {
        f.failures.push(diagnostic(
            &f.path,
            "E_PARSE_TIMEOUT",
            "tree-sitter parse exceeded 5s while recovering module references".into(),
        ));
        return None;
    };
    collect(unsafe { ts_tree_root_node(tree.0) }, &f.content, lang)
}

// Declaration names and callable arities must use the same function head.
pub(super) fn elixir_head(call: Node, src: &[u8]) -> Option<Node> {
    let head = call
        .child(b"arguments")?
        .children()
        .into_iter()
        .find(|child| child.ty() != b"comment")?;
    if head.ty() == b"binary_operator" && head.field(b"operator")?.text(src) == b"when" {
        head.field(b"left")
    } else {
        Some(head)
    }
}

fn elixir_arity(call: Node) -> usize {
    call.child(b"arguments").map_or(0, |args| {
        args.children()
            .iter()
            .filter(|n| n.ty() != b"comment")
            .count()
    })
}

pub(super) fn collect(root: Node, src: &[u8], lang: Language) -> Option<Box<Sites>> {
    use Language::*;
    if !supported(lang) {
        return None;
    }
    let src = std::str::from_utf8(src).ok()?;
    // A heredoc mask can place a node boundary inside an original UTF-8
    // character. A split token is not a usable command or argument.
    let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
    let mut sites = Sites::default();
    let mut lua_loaders = Vec::new();
    let mut stack = vec![(root, root, root.end(), 0)];
    while let Some((n, parent, end, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        let scope_end = match (lang, n.ty()) {
            (Dart, node) if node.ends_with(b"_signature") => n
                .sibling(true)
                .or_else(|| parent.sibling(true))
                .filter(|s| s.ty() == b"function_body")
                .map_or(n.end(), Node::end),
            (Dart, b"block" | b"function_expression" | b"type_alias")
            | (
                Lua,
                b"do_statement" | b"if_statement" | b"while_statement" | b"for_statement"
                | b"repeat_statement",
            ) => n.end(),
            (_, b"do_block" | b"function_body" | b"function_definition") => n.end(),
            _ => end,
        };
        // Lua flattens the branches of an if statement. In reverse order,
        // each else/elseif token ends the preceding branch, including its
        // aliases and any locals that shadow outer imports.
        let mut branch_end = scope_end;
        for child in n.children().into_iter().rev() {
            if lang == Lua
                && n.ty() == b"if_statement"
                && matches!(child.ty(), b"if_else" | b"if_elseif")
            {
                branch_end = child.start();
            }
            stack.push((child, n, branch_end, depth + 1));
        }
        let mut import = |spec: &str, alias: &str| {
            sites.imports.push(Import {
                spec: spec.to_owned(),
                filters: Vec::new(),
                alias: alias.to_owned(),
                scope: if lang == Lua && parent.ty() == b"variable_declaration" {
                    parent.end()
                } else {
                    n.start()
                }..end,
            });
        };
        let mut call = |name: String, span: Range<usize>, script: bool| {
            let mut line = unsafe { ts_node_start_point(n).row as usize + 1 };
            // The Lua grammar can include a preceding newline in the
            // callee identifier immediately after an end keyword.
            if lang == Lua {
                line += src
                    .get(n.start()..span.start)
                    .unwrap_or_default()
                    .matches('\n')
                    .count();
            }
            sites.calls.push(Call {
                name,
                span,
                line,
                script,
                awaited: lang == Dart && parent.ty() == b"await_expression",
                arity: (lang == Elixir).then(|| {
                    let piped = parent.ty() == b"binary_operator"
                        && parent.field(b"operator").is_some_and(|op| text(op) == "|>")
                        && parent
                            .field(b"right")
                            .is_some_and(|rhs| rhs.start() == n.start());
                    // The trailing do/end block is one keyword-list argument.
                    // Inline do: syntax is already inside the arguments node.
                    elixir_arity(n)
                        + usize::from(piped)
                        + usize::from(n.child(b"do_block").is_some())
                }),
            });
        };
        match (lang, n.ty()) {
            (Dart, b"formal_parameter" | b"initialized_variable_definition") => {
                if let Some(id) = n.field(b"name") {
                    sites
                        .locals
                        .entry(text(id).into())
                        .or_default()
                        .push(Local {
                            scope: n.end()..end,
                            function: None,
                        });
                }
            }
            (Dart, b"local_function_declaration") => {
                if let Some(head) = n.find(&[b"function_signature"]) {
                    if let Some(id) = head.field(b"name") {
                        sites
                            .locals
                            .entry(text(id).into())
                            .or_default()
                            .push(Local {
                                scope: n.start()..end,
                                function: Some(head.start()),
                            });
                    }
                }
            }
            (Dart, b"import_specification") => {
                if let Some(spec) = n.find(&[b"string_literal"]).map(text).and_then(literal) {
                    import(spec, n.child(b"identifier").map_or("", text));
                    let binding = sites.imports.last_mut().unwrap();
                    for combinator in n.children().into_iter().filter(|c| c.ty() == b"combinator") {
                        let show = text(combinator).starts_with("show");
                        let names = combinator
                            .children()
                            .into_iter()
                            .filter(|c| c.ty() == b"identifier")
                            .map(|c| text(c).to_owned())
                            .collect();
                        binding.filters.push((show, names));
                    }
                }
            }
            (Dart, b"new_expression" | b"const_object_expression") => {
                let Some(first) = n.child(b"type_identifier") else {
                    continue;
                };
                let Some(args) = n.child(b"arguments") else {
                    continue;
                };
                let span = first.start()..args.start();
                if let Some(name) = src.get(span.clone()) {
                    call(name.split_whitespace().collect(), span, false);
                }
            }
            (Dart, b"selector") if n.child(b"argument_part").is_some() => {
                let Some(mut head) = n.sibling(false) else {
                    continue;
                };
                // A dotted invocation is a sequence of sibling selectors.
                for _ in 0..2 {
                    if head.ty() != b"selector"
                        || head.child(b"unconditional_assignable_selector").is_none()
                    {
                        break;
                    }
                    let Some(prev) = head.sibling(false) else {
                        break;
                    };
                    head = prev;
                }
                if head.ty() == b"identifier" {
                    let span = head.start()..n.start();
                    if let Some(name) = src.get(span.clone()) {
                        call(name.split_whitespace().collect(), span, false);
                    }
                }
            }
            (Elixir, b"call") => {
                let Some(target) = n.field(b"target") else {
                    continue;
                };
                if target.ty() == b"dot" {
                    if let (Some(module), Some(member)) = (
                        target.field(b"left").filter(|n| n.ty() == b"alias"),
                        target.field(b"right"),
                    ) {
                        call(
                            format!("{}.{}", text(module), text(member)),
                            target.start()..target.end(),
                            false,
                        );
                    }
                } else if text(target) == "def" {
                    // Only public definitions can be called through the module.
                    if let Some(head) = elixir_head(n, src.as_bytes()) {
                        let arity = elixir_arity(head);
                        // Only top-level default operators introduce extra callable
                        // arities. Nested expressions and guards are not parameters.
                        let defaults = head.child(b"arguments").map_or(0, |args| {
                            args.children()
                                .iter()
                                .filter(|arg| {
                                    arg.ty() == b"binary_operator"
                                        && arg
                                            .field(b"operator")
                                            .is_some_and(|op| text(op) == r"\\")
                                })
                                .count()
                        });
                        sites.clauses.insert(n.start(), (arity - defaults)..=arity);
                    }
                } else if matches!(text(target), "alias" | "import" | "require" | "use") {
                    let Some(args) = n.child(b"arguments") else {
                        continue;
                    };
                    let Some(module) = args.child(b"alias").map(text) else {
                        continue;
                    };
                    // Options to use are passed to the module's __using__
                    // macro. Only alias and require introduce an explicit alias.
                    let alias = args
                        .child(b"keywords")
                        .filter(|_| matches!(text(target), "alias" | "require"))
                        .and_then(|k| {
                            k.children()
                                .into_iter()
                                .find(|p| p.field(b"key").is_some_and(|k| text(k).trim() == "as:"))
                        })
                        .and_then(|p| p.field(b"value"))
                        .map(text)
                        .unwrap_or_else(|| {
                            if text(target) == "alias" {
                                module.rsplit('.').next().unwrap()
                            } else {
                                ""
                            }
                        });
                    import(module, alias);
                }
            }
            (Perl, b"use_statement") => {
                if let Some(module) = n.field(b"module").filter(|m| m.ty() == b"package") {
                    import(text(module), "");
                }
            }
            (Perl, b"function_call_expression") => {
                if let Some(f) = n.field(b"function") {
                    if let Some((package, member)) = text(f).rsplit_once("::") {
                        call(format!("{package}.{member}"), f.start()..f.end(), false);
                    }
                }
            }
            (Perl, b"method_call_expression") => {
                if let (Some(package), Some(member)) = (
                    n.field(b"invocant").filter(|c| c.ty() == b"bareword"),
                    n.field(b"method"),
                ) {
                    call(
                        format!("{}.{}", text(package), text(member)),
                        package.start()..member.end(),
                        false,
                    );
                }
            }
            (Lua, b"function_statement") if n.child(b"local").is_some() => {
                if let Some(id) = n.child(b"identifier") {
                    sites
                        .locals
                        .entry(text(id).trim().into())
                        .or_default()
                        .push(Local {
                            scope: n.start()..end,
                            function: Some(n.start()),
                        });
                }
            }
            (Lua, b"for_numeric" | b"for_generic") => {
                // The iterator expressions still see the enclosing bindings.
                let names = if n.ty() == b"for_numeric" {
                    n.child(b"identifier").into_iter().collect()
                } else {
                    n.child(b"identifier_list")
                        .map(Node::children)
                        .unwrap_or_default()
                };
                for id in names.into_iter().filter(|c| c.ty() == b"identifier") {
                    sites
                        .locals
                        .entry(text(id).trim().into())
                        .or_default()
                        .push(Local {
                            scope: n.end()..end,
                            function: None,
                        });
                }
            }
            (Lua, b"parameter_list" | b"variable_declarator") => {
                let scope = if n.ty() == b"parameter_list" {
                    n.end()..parent.end()
                } else {
                    parent.end()..end
                };
                for name in n.children().into_iter().filter(|c| c.ty() == b"identifier") {
                    sites
                        .locals
                        .entry(text(name).trim().into())
                        .or_default()
                        .push(Local {
                            scope: scope.clone(),
                            function: None,
                        });
                }
            }
            (Lua, b"function_call") => {
                let Some(first) = n.field(b"prefix").filter(|c| c.ty() == b"identifier") else {
                    continue;
                };
                let name = text(first).trim_start();
                if name == "require"
                    && first.sibling(true).is_some_and(|c| {
                        matches!(c.ty(), b"function_call_paren" | b"string_argument")
                    })
                {
                    let Some(arg) = n.field(b"args") else {
                        continue;
                    };
                    if let Some(spec) = literal(text(arg))
                        .filter(|_| matches!(text(arg).chars().next(), Some('\'' | '"')))
                    {
                        let alias = parent
                            .field(b"name")
                            .filter(|_| parent.ty() == b"variable_declaration")
                            .map_or("", text);
                        // Local names enter scope after their initializer.
                        // Check the loader at the call, not at the binding.
                        lua_loaders.push(first.end() - name.len());
                        import(spec, alias);
                    }
                } else if let Some(member) = first
                    .sibling(true)
                    .and_then(|s| {
                        if s.ty() == b"self_call_colon" {
                            s.sibling(true)
                        } else {
                            Some(s)
                        }
                    })
                    .filter(|s| s.ty() == b"identifier")
                {
                    call(
                        format!("{name}.{}", text(member).trim()),
                        first.end() - name.len()..member.end(),
                        false,
                    );
                }
            }
            (Bash, b"command") => {
                let Some(cmd) = n.field(b"name") else {
                    continue;
                };
                let Some(name) = literal(text(cmd)) else {
                    continue;
                };
                let arg = n
                    .field(b"argument")
                    .and_then(|a| literal(text(a)).map(|s| (a, s)));
                match name {
                    "source" | "." => {
                        if let Some((_, spec)) = arg {
                            import(spec, "")
                        }
                    }
                    "bash" | "sh" => {
                        if let Some((a, spec)) = arg {
                            call(spec.into(), a.start()..a.end(), true)
                        }
                    }
                    _ => call(
                        name.into(),
                        cmd.start()..cmd.end(),
                        name.contains('/') || name.ends_with(".sh"),
                    ),
                }
            }
            _ => {}
        }
    }
    if lang == Lua {
        if let Some(bindings) = sites.locals.get("require") {
            // Sweep the calls in source order so expired scopes are visited
            // once. Nested initializers can start scopes out of order.
            let mut scopes: Vec<_> = bindings.iter().map(|b| &b.scope).collect();
            scopes.sort_unstable_by_key(|s| s.start);
            let mut scopes = scopes.into_iter().peekable();
            let mut shadow_end = 0;
            let mut calls = lua_loaders.into_iter();
            sites.imports.retain(|_| {
                let at = calls.next().expect("each Lua import has one loader");
                while let Some(scope) = scopes.next_if(|s| s.start <= at) {
                    shadow_end = shadow_end.max(scope.end);
                }
                at >= shadow_end
            });
        }
    }
    Some(Box::new(sites))
}
