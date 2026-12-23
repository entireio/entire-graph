//! Collect static module references before the native tree is released.
//! Byte ranges keep call ownership precise even on shared lines.
use super::*;
use std::ops::Range;

#[derive(Debug, Default)]
pub(crate) struct Sites {
    pub imports: Vec<Import>,
    pub calls: Vec<Call>,
}

#[derive(Debug)]
pub(crate) struct Import {
    pub spec: String,
    pub alias: String,
    pub scope: Range<usize>,
}

#[derive(Debug)]
pub(crate) struct Call {
    pub name: String,
    pub span: Range<usize>,
    pub line: usize,
    pub script: bool,
}

fn literal(s: &str) -> Option<&str> {
    let raw = match s.chars().next()? {
        quote @ ('\'' | '"') => s.strip_prefix(quote)?.strip_suffix(quote)?,
        _ => s,
    };
    (!raw.is_empty() && !raw.contains(['$', '`', '\\', '\n', '"', '\''])).then_some(raw)
}

pub(super) fn collect(root: Node, src: &[u8], lang: Language) -> Option<Box<Sites>> {
    use Language::*;
    if !matches!(lang, Bash | Dart | Elixir | Lua | Perl) {
        return None;
    }
    let src = std::str::from_utf8(src).ok()?;
    let text = |node: Node| &src[node.start()..node.end()];
    let mut sites = Sites::default();
    let mut stack = vec![(root, root, root.end(), 0)];
    while let Some((n, parent, end, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        let scope_end = match n.ty() {
            b"do_block" | b"function_body" | b"function_definition" => n.end(),
            _ => end,
        };
        stack.extend(
            n.children()
                .into_iter()
                .rev()
                .map(|child| (child, n, scope_end, depth + 1)),
        );
        let mut import = |spec: &str, alias: &str| {
            sites.imports.push(Import {
                spec: spec.to_owned(),
                alias: alias.to_owned(),
                scope: n.start()..end,
            });
        };
        let mut call = |name: String, span: Range<usize>, script: bool| {
            sites.calls.push(Call {
                name,
                span,
                line: unsafe { ts_node_start_point(n).row as usize + 1 },
                script,
            });
        };
        match (lang, n.ty()) {
            (Dart, b"import_specification") => {
                if let Some(spec) = n.find(&[b"string_literal"]).map(text).and_then(literal) {
                    import(spec, n.child(b"identifier").map_or("", text));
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
                call(src[span.clone()].split_whitespace().collect(), span, false);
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
                    call(src[span.clone()].split_whitespace().collect(), span, false);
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
                } else if matches!(text(target), "alias" | "import" | "require" | "use") {
                    let Some(args) = n.child(b"arguments") else {
                        continue;
                    };
                    let Some(module) = args.child(b"alias").map(text) else {
                        continue;
                    };
                    let alias = args
                        .child(b"keywords")
                        .and_then(|k| k.child(b"pair"))
                        .filter(|p| p.field(b"key").is_some_and(|k| text(k).trim() == "as:"))
                        .and_then(|p| p.field(b"value"))
                        .map(text)
                        .unwrap_or_else(|| module.rsplit('.').next().unwrap());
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
            (Lua, b"function_call") => {
                let Some(first) = n.field(b"prefix").filter(|c| c.ty() == b"identifier") else {
                    continue;
                };
                let name = text(first);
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
                        format!("{name}.{}", text(member)),
                        first.start()..member.end(),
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
    Some(Box::new(sites))
}
