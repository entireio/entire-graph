//! Collect static module references before the native tree is released.
//! Byte ranges keep call ownership precise even on shared lines.
#[path = "../lang/dart/fields.rs"]
mod dart;
use super::bash_scopes::{self, Base, Shell};
use super::*;
use std::{collections::HashMap, ops::Range};

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Sites {
    pub imports: Vec<Import>,
    // Full exported path to the corresponding function declaration end.
    pub lua_exports: extra::lua::Exports,
    // Dart library directives: re-exported libraries with their show/hide
    // combinators, part files, and the library a part belongs to.
    pub exports: Vec<Import>,
    pub parts: Vec<String>,
    // Class, field and unqualified declared type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dart_fields: Vec<(String, String, String)>,
    pub part_of: Option<String>,
    pub calls: Vec<Call>,
    pub locals: HashMap<String, Vec<Local>>,
    pub clauses: HashMap<usize, std::ops::RangeInclusive<usize>>,
    // The own-directory analysis of a shell script.
    pub shell: Option<Shell>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Local {
    pub scope: Range<usize>,
    // Only a local function has a declaration we can link to.
    pub function: Option<usize>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Import {
    pub spec: String,
    // Instance imports expose the leaf name, but resolve the whole path.
    pub instance_path: Option<String>,
    pub deferred: Option<import_context::Site>,
    pub filters: Vec<(bool, Vec<String>)>,
    pub alias: String,
    pub scope: Range<usize>,
    pub base: Base,
    // A function loaded in a child shell cannot supply a parent command.
    pub child_shell: bool,
    // The shell command that runs or sources the file, such as `python3`
    // or `source`: a shell function or alias of that name replaces it.
    pub runner: Option<String>,
}

impl Import {
    pub(crate) fn target(&self) -> &str {
        self.instance_path.as_deref().unwrap_or(&self.spec)
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Call {
    pub name: String,
    pub span: Range<usize>,
    pub line: usize,
    pub script: bool,
    // The language of a script run through an interpreter such as
    // `python3 tool.py`. Without one a script is in the caller's language.
    #[serde(deserialize_with = "script_language")]
    pub language: Option<ScriptLanguage>,
    pub arity: Option<usize>,
    pub awaited: bool,
    pub base: Base,
    pub runner: Option<String>,
}

pub(super) fn literal(s: &str) -> Option<&str> {
    let raw = match s.chars().next()? {
        quote @ ('\'' | '"') => s.strip_prefix(quote)?.strip_suffix(quote)?,
        _ => s,
    };
    (!raw.is_empty() && !raw.contains(['$', '`', '\\', '\n', '"', '\''])).then_some(raw)
}

pub(super) fn masked(lang: Language, src: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    match lang {
        Language::Bash => mask::bash(src).into(),
        Language::Zsh => mask::zsh(src).into(),
        Language::Dart => mask::dart(src).into(),
        _ => src.into(),
    }
}

/// The text a cold parse parses: the masks above, then the identifier
/// mask the grammar needs. Every byte offset is kept.
pub(super) fn parse_text(lang: Language, src: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    let mut text = masked(lang, src);
    if let Some(names) = mask::names_for(lang).filter(|_| !text.is_ascii()) {
        mask::identifiers(text.to_mut(), names);
    }
    text
}

fn supported(lang: Language) -> bool {
    matches!(
        lang,
        Language::Bash
            | Language::Zsh
            | Language::Dart
            | Language::Elixir
            | Language::Lua
            | Language::Perl
    )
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

// Defaults in the head introduce callable arities, nested operators do not.
pub(super) fn elixir_clause_arity(
    call: Node,
    src: &[u8],
) -> Option<std::ops::RangeInclusive<usize>> {
    let head = elixir_head(call, src)?;
    let arity = elixir_arity(head);
    let defaults = head.child(b"arguments").map_or(0, |args| {
        args.children()
            .iter()
            .filter(|arg| {
                arg.ty() == b"binary_operator"
                    && arg
                        .field(b"operator")
                        .is_some_and(|op| op.text(src) == br"\\")
            })
            .count()
    });
    Some((arity - defaults)..=arity)
}

// Lua and Dart expose comments as named siblings. Skip only trivia,
// keeping actual arguments, selectors and shadowing declarations intact.
fn code_sibling(mut node: Node, next: bool) -> Option<Node> {
    loop {
        node = node.sibling(next)?;
        if !matches!(node.ty(), b"comment" | b"documentation_comment") {
            return Some(node);
        }
    }
}

pub(super) fn collect(root: Node, src: &[u8], lang: Language) -> Option<Box<Sites>> {
    collect_with_lua_exports(root, src, lang, "", None)
}

// A fresh Lua parse already computed exports while assigning table owners.
pub(super) fn collect_with_lua_exports(
    root: Node,
    src: &[u8],
    lang: Language,
    file: &str,
    lua_exports: Option<extra::lua::Exports>,
) -> Option<Box<Sites>> {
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
    let shell = matches!(lang, Bash | Zsh);
    let analysis = shell.then(|| bash_scopes::analyze(root, src, lang));
    // A static path: a literal word, or one under the script's own
    // directory, spelled as the source spells it.
    let path = |node: Node| {
        if lang == Zsh && bash_scopes::process_substitution(node, src) {
            return None;
        }
        let literal = literal(text(node)).map(|spec| (spec.to_owned(), Base::Caller));
        literal.or_else(|| {
            let (path, site) = analysis.as_ref()?.path(node)?;
            Some((text(node).to_owned(), Base::OwnDir { path, site }))
        })
    };
    let mut stack = vec![(root, root, root.end(), 0, false)];
    while let Some((n, parent, end, depth, deferred)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        let scope_end = match (lang, n.ty()) {
            (Dart, node) if node.ends_with(b"_signature") => code_sibling(n, true)
                .or_else(|| code_sibling(parent, true))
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
            let body = matches!((lang, child.ty()), (Lua, b"function_body"))
                || shell
                    && n.ty() == b"function_definition"
                    && n.field(b"body")
                        .is_some_and(|body| body.start() == child.start());
            stack.push((child, n, branch_end, depth + 1, deferred || body));
        }
        let mut import = |spec: &str, alias: &str| {
            sites.imports.push(Import {
                spec: spec.to_owned(),
                instance_path: None,
                deferred: deferred.then(|| import_context::Site {
                    reason: import_context::Reason::Function,
                    line: unsafe { ts_node_start_point(n).row as usize + 1 },
                }),
                filters: Vec::new(),
                alias: alias.to_owned(),
                scope: if lang == Lua && parent.ty() == b"variable_declaration" {
                    parent.end()
                } else {
                    n.start()
                }..end,
                base: Base::Caller,
                child_shell: false,
                runner: None,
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
                language: None,
                base: Base::Caller,
                runner: None,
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
            (Dart, b"class_definition") => {
                dart::fields(n, src.as_bytes(), &mut sites);
            }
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
            (Dart, b"library_export") => {
                if let Some(spec) = n.find(&[b"string_literal"]).map(text).and_then(literal) {
                    let filters = n
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"combinator")
                        .map(|combinator| {
                            let names = combinator
                                .children()
                                .into_iter()
                                .filter(|c| c.ty() == b"identifier")
                                .map(|c| text(c).to_owned())
                                .collect();
                            (text(combinator).starts_with("show"), names)
                        })
                        .collect();
                    sites.exports.push(Import {
                        spec: spec.to_owned(),
                        instance_path: None,
                        deferred: None,
                        filters,
                        alias: String::new(),
                        scope: 0..0,
                        base: Base::Caller,
                        child_shell: false,
                        runner: None,
                    });
                }
            }
            (Dart, b"part_directive") => {
                if let Some(spec) = n.find(&[b"string_literal"]).map(text).and_then(literal) {
                    sites.parts.push(spec.to_owned());
                }
            }
            (Dart, b"part_of_directive") => {
                if let Some(spec) = n.find(&[b"string_literal"]).map(text).and_then(literal) {
                    sites.part_of = Some(spec.to_owned());
                }
            }
            (Dart, b"import_specification") => {
                if let Some(spec) = n.find(&[b"string_literal"]).map(text).and_then(literal) {
                    import(spec, n.child(b"identifier").map_or("", text));
                    let Some(binding) = sites.imports.last_mut() else {
                        continue;
                    };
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
                let mut name = String::new();
                for part in n.all_children() {
                    if part.start() >= span.end {
                        break;
                    }
                    if part.start() >= span.start
                        && !matches!(part.ty(), b"comment" | b"documentation_comment")
                    {
                        name.push_str(text(part));
                    }
                }
                call(name, span, false);
            }
            (Dart, b"selector") if n.child(b"argument_part").is_some() => {
                let Some(mut head) = code_sibling(n, false) else {
                    continue;
                };
                // The grammar represents super.m(args) without an
                // intervening selector wrapper around the member name.
                if head.ty() == b"unconditional_assignable_selector" {
                    if let (Some(id), Some(base)) = (
                        head.child(b"identifier"),
                        code_sibling(head, false).filter(|n| n.ty() == b"super"),
                    ) {
                        call(
                            format!("super.{}", text(id)),
                            base.start()..n.start(),
                            false,
                        );
                    }
                    continue;
                }
                // An alias, type and named constructor can span several
                // selectors. Read the actual identifiers, preserving the
                // original span (including comments) for call masking.
                let mut members = [None; 2];
                for member in &mut members {
                    if head.ty() != b"selector" {
                        break;
                    }
                    let Some(id) = head
                        .child(b"unconditional_assignable_selector")
                        .or_else(|| {
                            true.then(|| head.child(b"conditional_assignable_selector"))
                                .flatten()
                        })
                        .and_then(|selector| selector.child(b"identifier"))
                    else {
                        break;
                    };
                    *member = Some(text(id));
                    let Some(prev) = code_sibling(head, false) else {
                        break;
                    };
                    // A null assertion on the receiver preserves its nominal type.
                    head = if prev.ty() == b"selector" && text(prev) == "!" {
                        code_sibling(prev, false).unwrap_or(prev)
                    } else {
                        prev
                    };
                }
                if head.ty() == b"identifier" {
                    let mut name = text(head).to_owned();
                    for member in members.into_iter().rev().flatten() {
                        name.push('.');
                        name.push_str(member);
                    }
                    call(name, head.start()..n.start(), false);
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
                    if let Some(range) = elixir_clause_arity(n, src.as_bytes()) {
                        sites.clauses.insert(n.start(), range);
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
                                module.rsplit('.').next().unwrap_or_default()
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
                let next = code_sibling(first, true);
                if name == "require"
                    && next.is_some_and(|c| {
                        matches!(c.ty(), b"function_call_paren" | b"string_argument")
                    })
                {
                    let Some(arg) = n.field(b"args") else {
                        continue;
                    };
                    let instance = extra::lua::instance_path(arg, src.as_bytes(), file);
                    let spec = instance
                        .as_deref()
                        .and_then(|p| p.rsplit('/').next())
                        .or_else(|| {
                            literal(text(arg))
                                .filter(|_| matches!(text(arg).chars().next(), Some('\'' | '"')))
                        });
                    if let Some(spec) = spec {
                        let alias = parent
                            .field(b"name")
                            .filter(|_| parent.ty() == b"variable_declaration")
                            .map_or("", text);
                        // Local names enter scope after their initializer.
                        // Check the loader at the call, not at the binding.
                        lua_loaders.push(first.end() - name.len());
                        import(spec, alias);
                        if let Some(site) = sites.imports.last_mut() {
                            site.instance_path = instance;
                        }
                    }
                } else if let Some((path, end)) = extra::lua::call_path(n, src.as_bytes()) {
                    call(path, first.end() - name.len()..end, false);
                }
            }
            (Bash | Zsh, b"command") => {
                let Some(cmd) = n.field(b"name") else {
                    continue;
                };
                let arg = n.field(b"argument");
                let Some(name) = literal(text(cmd)) else {
                    if let Some(word) = bash_scopes::compound_command(text(cmd)) {
                        call(word, cmd.start()..cmd.end(), false);
                        continue;
                    }
                    if lang == Zsh {
                        continue;
                    }
                    // `"$here/b.sh"` runs a script under the script's own
                    // directory. Any other computed command stays unknown.
                    if let Some((spec, base)) = path(cmd) {
                        call(spec, cmd.start()..cmd.end(), true);
                        if let Some(script) = sites.calls.last_mut() {
                            script.base = base;
                        }
                    }
                    continue;
                };
                match name {
                    "source" | "." => {
                        if let Some(a) = arg {
                            let (spec, base) = match path(a) {
                                Some(path) => path,
                                // Keep its scope so a later call cannot resolve
                                // by name to an unrelated file.
                                None if lang == Zsh => (text(a).to_owned(), Base::Unknown),
                                None => continue,
                            };
                            import(&spec, "");
                            if let Some(sourced) = sites.imports.last_mut() {
                                sourced.base = base;
                                sourced.runner = Some(name.into());
                                if let Some(&end) = analysis
                                    .as_ref()
                                    .and_then(|a| a.child_sources.get(&n.start()))
                                {
                                    sourced.scope.end = sourced.scope.end.min(end);
                                    sourced.child_shell = true;
                                }
                            }
                        }
                    }
                    // Only Bash also resolves commands to executable scripts.
                    _ if lang == Zsh => call(name.into(), cmd.start()..cmd.end(), false),
                    _ if bash_scopes::interpreter(name).is_some() => {
                        // Keep the `python3` call so a shell function of that
                        // name still resolves; `bash` and `sh` never had one.
                        if !matches!(name, "bash" | "sh") {
                            call(name.into(), cmd.start()..cmd.end(), false);
                        }
                        if let Some((a, (spec, base))) = arg.and_then(|a| path(a).map(|p| (a, p))) {
                            call(spec, a.start()..a.end(), true);
                            if let Some(script) = sites.calls.last_mut() {
                                script.language = bash_scopes::interpreter(name).flatten();
                                script.base = base;
                                script.runner = Some(name.into());
                            }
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
        sites.lua_exports =
            lua_exports.unwrap_or_else(|| extra::lua::modules(root, src.as_bytes(), None).1);
        // Sweep the calls in source order so expired scopes are visited
        // once. Nested initializers can start scopes out of order.
        let shadowed = |name: &str| {
            let mut scopes: Vec<_> = sites
                .locals
                .get(name)
                .into_iter()
                .flatten()
                .map(|b| &b.scope)
                .collect();
            scopes.sort_unstable_by_key(|s| s.start);
            let mut scopes = scopes.into_iter().peekable();
            let mut shadow_end = 0;
            move |at| {
                while let Some(scope) = scopes.next_if(|s| s.start <= at) {
                    shadow_end = shadow_end.max(scope.end);
                }
                at < shadow_end
            }
        };
        let mut require = shadowed("require");
        let mut script = shadowed("script");
        let mut calls = lua_loaders.into_iter();
        sites.imports.retain(|site| {
            let Some(at) = calls.next() else {
                return false;
            };
            !require(at) && (site.instance_path.is_none() || !script(at))
        });
    }
    sites.shell = analysis.map(|a| a.shell);
    Some(Box::new(sites))
}

type ScriptLanguage = &'static str;

fn script_language<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<&'static str>, D::Error> {
    let name = <Option<String> as serde::Deserialize>::deserialize(d)?;
    name.map(|value| {
        ["Python", "JavaScript", "Ruby"]
            .into_iter()
            .find(|s| *s == value)
            .ok_or_else(|| serde::de::Error::custom("invalid cached script language"))
    })
    .transpose()
}

#[cfg(test)]
pub(crate) fn rebuild(f: &mut File) -> Option<Box<Sites>> {
    let (lang, grammar) = grammar_for(&f.language, &f.path, false, false)?;
    if !supported(lang) {
        return None;
    }
    let mut parser = Parser::new(grammar);
    // Parse what a cold parse parses: the identifier mask as well.
    let mut text = parse_text(lang, &f.content);
    let Some(tree) = super::dialect::parse(&mut parser, (lang, &f.path), &f.content, &mut text)
    else {
        f.failures.push(diagnostic(
            &f.path,
            "E_PARSE_TIMEOUT",
            "tree-sitter parse exceeded 5s while recovering module references".into(),
        ));
        return None;
    };
    // Match the declaration walk's position-preserving Luau projection.
    let src = if lang == Language::Lua {
        &*text
    } else {
        &f.content
    };
    collect_with_lua_exports(
        unsafe { ts_tree_root_node(tree.0) },
        src,
        lang,
        &f.path,
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_references_survive_comments_and_cache_rebuilds() {
        let cases = [
            (
                "main.luau",
                "Lua",
                "local r: any = require(script.Parent --[[comment]] .Tax.Rates)\nr.ping()",
                "Rates",
                "r.ping",
            ),
            (
                "main.lua",
                "Lua",
                "-- require('ghost')\nlocal s = \"require 'ghost'\"\nlocal r = require --[[α]] ('right')\nr --[[β]] .ping()",
                "right",
                "r.ping",
            ),
            (
                "main.lua",
                "Lua",
                "local r = require 'right'\nr: --[[γ]] ping()",
                "right",
                "r.ping",
            ),
            (
                "main.dart",
                "Dart",
                "// import 'ghost.dart';\nimport /*α*/ 'right.dart' as r;\nvoid f(){ print('r.ghost()'); r[0].ghost(); r /*β*/ . /*γ*/ ping /*δ*/ (); }",
                "right.dart",
                "r.ping",
            ),
            (
                "main.dart",
                "Dart",
                "import 'right.dart' as r;\nvoid f(){ new r. /* note */ Widget /*note*/ (); }",
                "right.dart",
                "r.Widget",
            ),
            (
                "main.dart",
                "Dart",
                "import 'right.dart' as r;\nvoid f(){ r /*a*/ .Widget. /*b*/ named (); }",
                "right.dart",
                "r.Widget.named",
            ),
            (
                "main.sh",
                "Bash",
                "abcé <<EOF| cat\nsource ./ghost.sh\nEOF\n# source ./ghost.sh\necho './ghost.sh'\nsource ./tool.sh\nbash ./live.sh\n",
                "./tool.sh",
                "./live.sh",
            ),
            (
                "main.ex",
                "Elixir",
                "# alias Ghost\nalias(\n # note\n Right)\nIO.puts(\"Right.ghost()\")\nRight.ping()\n",
                "Right",
                "Right.ping",
            ),
            (
                "main.pl",
                "Perl",
                "# use Wrong;\nuse Right;\nsub f { my $s = 'Wrong::ghost()'; Right::ping(); }\n",
                "Right",
                "Right.ping",
            ),
        ];
        for (path, language, src, spec, expected) in cases {
            let mut file = File {
                path: path.into(),
                language: language.into(),
                content: src.into(),
                ..Default::default()
            };
            let cold = crate::parse(&file);
            assert!(cold.failures.is_empty(), "{src}: {:?}", cold.failures);
            file.cached = true;
            for sites in [cold.module_sites.unwrap(), rebuild(&mut file).unwrap()] {
                let imports: Vec<_> = sites.imports.iter().map(|i| i.spec.as_str()).collect();
                assert_eq!(imports, [spec], "{src}");
                let count = sites.calls.iter().filter(|c| c.name == expected).count();
                assert_eq!(count, 1, "{src}: {sites:?}");
                for call in sites.calls {
                    assert!(src.get(call.span.clone()).is_some(), "{call:?}");
                    assert!(!call.name.contains("ghost"), "{call:?}");
                }
            }
            assert!(file.failures.is_empty(), "{src}: {:?}", file.failures);
        }
    }
}
