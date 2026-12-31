//! Extract declarations and command positions from one PowerShell syntax tree.
//! A filter is a pipeline function. Keep its keyword in the signature.
use super::*;

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Script {
    pub commands: Vec<Command>,
    // One per declaration in entity order. A literal dot in a command
    // name is indistinguishable from nesting in the qualified name.
    pub owners: Vec<Option<usize>>,
    // Named declarations and anonymous blocks both introduce a scope.
    // Only named declarations change the owner of a CALLS edge.
    pub parents: Vec<Option<usize>>,
    pub body_scopes: Vec<usize>,
    // One per declaration in entity order: the scope modifier written on a
    // function's name. The name itself never carries it.
    pub modifiers: Vec<Scope>,
    pub root_module: Option<String>,
    pub default_prefix: String,
    // None means default exports. An explicit empty list exports nothing.
    #[serde(with = "patterns")]
    pub exports: Option<regex::RegexSet>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Command {
    pub scope: Option<usize>,
    pub owner: Option<usize>,
    pub line: usize,
    pub kind: Invocation,
    // The scope modifier written on a called command, as in `script:Get-X`.
    pub selector: Option<Scope>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Scope {
    #[default]
    Local,
    Private,
    Script,
    Global,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum Invocation {
    Source(String),
    Module(Box<ModuleImport>),
    Call(String),
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct ModuleImport {
    pub path: String,
    // Paths in a using directive are relative to the declaring script.
    pub using: bool,
    pub prefix: String,
    pub global: Option<bool>,
    // None means all functions. An empty set keeps only the IMPORTS edge.
    #[serde(with = "patterns")]
    pub functions: Option<regex::RegexSet>,
}

// A scope modifier selects where a function is defined or looked up. It is
// not part of the name: `function script:Get-X` declares `Get-X`, and
// `script:Get-X` calls it. Drive-qualified names such as `function:` are not
// scope modifiers. Returns the modifier and the bare name.
pub(crate) fn scope_modifier(name: &[u8]) -> Option<(Scope, &[u8])> {
    let colon = name.iter().position(|&b| b == b':')?;
    let (scope, bare) = (&name[..colon], &name[colon + 1..]);
    let scope = [
        (b"local".as_slice(), Scope::Local),
        (b"private", Scope::Private),
        (b"script", Scope::Script),
        (b"global", Scope::Global),
    ]
    .into_iter()
    .find(|(written, _)| scope.eq_ignore_ascii_case(written))?
    .1;
    (!bare.is_empty()).then_some((scope, bare))
}

// Export-ModuleMember commands are additive. Keep only static names and
// PowerShell wildcard patterns. Never interpret an expression as an export.
fn add_exports(value: &str, patterns: &mut Vec<String>) {
    let value = value.trim();
    let value = value
        .strip_prefix("@(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(value);
    for item in value.split([',', '\n', ';']) {
        let name = item.trim().trim_matches(['\'', '"']);
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || "_-.?*".contains(c))
        {
            continue;
        }
        let pattern = regex::escape(name).replace(r"\*", ".*").replace(r"\?", ".");
        patterns.push(format!("(?i)^{pattern}$"));
    }
}

fn manifest(body: Node, src: &[u8], script: &mut Script, exports: &mut Option<Vec<String>>) {
    for entry in body
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"hash_entry")
    {
        let mut fields = entry
            .children()
            .into_iter()
            .filter(|n| n.ty() != b"comment");
        let (Some(key), Some(value)) = (fields.next(), fields.next()) else {
            continue;
        };
        let key = String::from_utf8_lossy(key.text(src));
        let value = String::from_utf8_lossy(value.text(src));
        match key.trim_matches(['\'', '"']).to_ascii_lowercase().as_str() {
            "rootmodule" | "moduletoprocess" => script.root_module = Some(value.into_owned()),
            "defaultcommandprefix" => script.default_prefix = value.into_owned(),
            "functionstoexport" => add_exports(&value, exports.get_or_insert_with(Vec::new)),
            _ => {}
        }
    }
}

fn arguments(command: Node) -> impl Iterator<Item = Node> {
    command
        .field(b"command_elements")
        .into_iter()
        .flat_map(Node::children)
        .filter(|arg| !matches!(arg.ty(), b"command_argument_sep" | b"comment"))
}

// A single bare word or quoted string can name a module. A variable,
// splat, list, hashtable or computed expression cannot supply a static name.
fn module_path(arg: Node, src: &[u8]) -> Option<&str> {
    if arg.has_error() {
        return None;
    }
    match arg.ty() {
        b"generic_token" => {}
        b"array_literal_expression" => {
            let string = arg.child(b"unary_expression")?.child(b"string_literal")?;
            if string.start() != arg.start() || string.end() != arg.end() {
                return None;
            }
        }
        _ => return None,
    }
    std::str::from_utf8(arg.text(src)).ok()
}

// The grammar represents using directives as commands. Consume only the
// initial standalone directives in the file's statement list.
fn using_directives(statements: &[Node], src: &[u8], script: &mut Script) -> usize {
    for (i, &statement) in statements.iter().enumerate() {
        if matches!(statement.ty(), b"comment" | b"empty_statement") {
            continue;
        }
        if statement.ty() != b"pipeline" || statement.has_error() {
            return i;
        }
        let commands = statement.children();
        let [command] = commands.as_slice() else {
            return i;
        };
        if !command.field(b"command_name").is_some_and(|n| {
            n.ty() == b"command_name" && n.text(src).eq_ignore_ascii_case(b"using")
        }) {
            return i;
        }
        let mut args = arguments(*command);
        let Some(keyword) = args.next() else {
            return i;
        };
        let keyword = keyword.text(src);
        if keyword.eq_ignore_ascii_case(b"namespace") || keyword.eq_ignore_ascii_case(b"assembly") {
            continue;
        }
        if !keyword.eq_ignore_ascii_case(b"module") {
            return i;
        }
        let (Some(arg), None) = (args.next(), args.next()) else {
            continue;
        };
        let Some(path) = module_path(arg, src) else {
            continue;
        };
        // Directives run before variables are available. In quoted strings
        // the grammar distinguishes interpolation from a literal dollar.
        if path.contains('$')
            && (arg.ty() == b"generic_token"
                || arg.find(&[b"variable", b"sub_expression"]).is_some())
        {
            continue;
        }
        script.commands.push(Command {
            scope: None,
            owner: None,
            line: unsafe { ts_node_start_point(*command).row as usize + 1 },
            kind: Invocation::Module(Box::new(ModuleImport {
                path: path.into(),
                using: true,
                ..Default::default()
            })),
            selector: None,
        });
    }
    statements.len()
}

// The command name behind `&` or `.`, as written without quotes: a bare
// name, or a string with no variable, subexpression or escape. A name with
// a directory separator or a script extension is a path, not a command.
fn operand_name<'s>(expr: Node, src: &'s [u8]) -> Option<&'s str> {
    if expr.has_error() {
        return None;
    }
    let [operand] = expr.children()[..] else {
        return None;
    };
    let text = std::str::from_utf8(operand.text(src)).ok()?;
    // & ('Name') and . ("Name") evaluate a literal string. A bare
    // parenthesized word is instead a command whose output is evaluated.
    let name = if let Some(inner) = text.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        if !crate::next::use_family("PowerShell") {
            return None;
        }
        let inner = inner.trim();
        let q = inner.chars().next().filter(|q| matches!(q, '\'' | '"'))?;
        let value = inner.strip_prefix(q)?.strip_suffix(q)?;
        if value.contains(['$', '\r', '\n']) {
            return None;
        }
        value
    } else {
        match operand.ty() {
            b"command_name" => text,
            b"path_command_name"
                if operand
                    .children()
                    .iter()
                    .all(|n| n.ty() == b"path_command_name_token") =>
            {
                text
            }
            b"string_literal" => {
                let [string] = operand.children()[..] else {
                    return None;
                };
                match string.ty() {
                    b"verbatim_string_characters" => text.strip_prefix('\'')?.strip_suffix('\''),
                    b"expandable_string_literal"
                        if string.find(&[b"variable", b"sub_expression"]).is_none() =>
                    {
                        text.strip_prefix('"')?.strip_suffix('"')
                    }
                    _ => None,
                }?
            }
            _ => return None,
        }
    };
    // An escape or a doubled quote spells a name other than its text.
    // Defensive only: no function name can hold these characters, so the
    // raw text would bind nothing either.
    if name.contains(['`', '\'', '"']) {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    (!name.is_empty()
        && !name.contains(['/', '\\'])
        && !lower.ends_with(".ps1")
        && !lower.ends_with(".psm1"))
    .then_some(name)
}

// A scope modifier on a called command selects where it is looked up.
fn call(written: &str) -> (Invocation, Option<Scope>) {
    match scope_modifier(written.as_bytes()) {
        Some((scope, bare)) => (
            Invocation::Call(written[written.len() - bare.len()..].to_lowercase()),
            Some(scope),
        ),
        None => (Invocation::Call(written.to_lowercase()), None),
    }
}

fn invocation(
    node: Node,
    src: &[u8],
    exports: &mut Option<Vec<String>>,
) -> Option<(Invocation, Option<Scope>)> {
    let name = node.field(b"command_name")?;
    let text = std::str::from_utf8(name.text(src)).ok()?;
    if name.ty() == b"command_name_expr" {
        // Both operators run a literal command name. For a path or an
        // expression, dot-sourcing changes the caller's scope and the call
        // operator does not.
        if let Some(called) = operand_name(name, src) {
            return Some(call(called));
        }
        return node
            .text(src)
            .starts_with(b".")
            .then(|| (Invocation::Source(text.into()), None));
    }
    let export = text.eq_ignore_ascii_case("Export-ModuleMember");
    if !export && !text.eq_ignore_ascii_case("Import-Module") {
        return Some(call(text));
    }
    let args = arguments(node);
    if export {
        exports.get_or_insert_with(Vec::new);
        let mut functions = true;
        for arg in args {
            let token = std::str::from_utf8(arg.text(src)).ok()?;
            if token.starts_with('-') {
                functions = token.eq_ignore_ascii_case("-Function");
            } else if functions {
                add_exports(token, exports.as_mut()?);
            }
        }
        return None;
    }

    module_import(args, src).map(|module| (Invocation::Module(Box::new(module)), None))
}

// -Name and the positional module path can both precede binding options.
fn module_import(mut args: impl Iterator<Item = Node>, src: &[u8]) -> Option<ModuleImport> {
    let text = |arg: Node| std::str::from_utf8(arg.text(src)).ok();
    let mut path = None;
    let mut positional = true;
    let mut prefix = None;
    let mut functions = None;
    let mut bind = true;
    let mut global = None;
    while let Some(arg) = args.next() {
        let token = text(arg)?;
        match token.to_ascii_lowercase().as_str() {
            "-name" => path = Some(args.next()?),
            "-prefix" => {
                if prefix.replace(text(args.next()?)?).is_some() {
                    bind = false;
                }
            }
            "-function" => {
                let mut patterns = Vec::new();
                add_exports(text(args.next()?)?, &mut patterns);
                functions = Some(
                    regex::RegexSet::new(patterns).unwrap_or_else(|_| regex::RegexSet::empty()),
                );
            }
            // Specifying a member kind suppresses implicit function imports.
            "-cmdlet" | "-alias" | "-variable" => {
                args.next()?;
                functions.get_or_insert_with(regex::RegexSet::empty);
            }
            "-scope" | "-global" => {
                let requested = if token.eq_ignore_ascii_case("-global") {
                    true
                } else {
                    match text(args.next()?)?
                        .trim_matches(['\'', '"'])
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "global" => true,
                        "local" => false,
                        _ => {
                            bind = false;
                            false
                        }
                    }
                };
                if global.replace(requested).is_some() {
                    bind = false;
                }
            }
            "-erroraction" | "-warningaction" | "-informationaction" | "-minimumversion"
            | "-maximumversion" | "-requiredversion" => {
                args.next()?;
            }
            "-force" | "-verbose" | "-passthru" | "-disablenamechecking" => {}
            "-noclobber" => bind = false,
            other if other.starts_with('-') => {
                // Unknown options may consume a positional value. Retain
                // only a path already known or supplied explicitly by -Name.
                bind = false;
                positional = false;
            }
            _ if positional && path.is_none() => path = Some(arg),
            _ => bind = false,
        }
    }
    if !bind {
        functions = Some(regex::RegexSet::empty());
    }
    Some(ModuleImport {
        path: module_path(path?, src)?.into(),
        using: false,
        global,
        prefix: prefix.unwrap_or_default().into(),
        functions,
    })
}

pub(crate) fn parse(path: &str, src: &[u8]) -> Parsed {
    let mut parsed = Parsed::default();
    // 0.25.9 targets ABI 14, matching the shared, pinned native runtime.
    // SAFETY: LANGUAGE wraps the statically linked grammar entry point.
    // Parser::new checks its ABI through ts_parser_set_language.
    let grammar = unsafe { tree_sitter_powershell::LANGUAGE.into_raw()() };
    let mut parser = Parser::new(grammar.cast());
    // The grammar can split unquoted $PSScriptRoot paths into a variable
    // and an invalid expression. Parse these static command arguments as
    // bare words without changing byte offsets. Extract text from src.
    static ROOT_PATH: std::sync::LazyLock<crate::next::pattern::bytes::Regex> =
        std::sync::LazyLock::new(|| {
            crate::next::pattern::bytes::Regex::new(concat!(
                r"(?im)(?:^|[;{|])[ \t]*(?:\.|import-module(?:[ \t]+[^ \t\r\n;|{}]+)*)[ \t]+",
                r"(\$(?:psscriptroot|\{psscriptroot\}))[/\\]"
            ))
        });
    let mut masked = std::borrow::Cow::Borrowed(src);
    for captures in ROOT_PATH.captures_iter(src) {
        let Some(root) = captures.get(1) else {
            continue;
        };
        masked.to_mut()[root.range()].fill(b'_');
    }
    // The grammar also rejects comma-separated bare function lists.
    // Treat the list as one argument and split the original text above.
    static BARE_EXPORTS: std::sync::LazyLock<crate::next::pattern::bytes::Regex> =
        std::sync::LazyLock::new(|| {
            crate::next::pattern::bytes::Regex::new(concat!(
                r"(?im)(?:^|[;{|])[ \t]*(?:export-modulemember[ \t]+(?:-function[ \t]+)?",
                r"|import-module[ \t]+(?:[^\r\n;|{}]*?[ \t]+)?-function[ \t]+)",
                r"([a-z0-9_.?*-]+(?:[ \t]*,[ \t]*[a-z0-9_.?*-]+)+)"
            ))
        });
    for captures in BARE_EXPORTS.captures_iter(src) {
        let Some(exports) = captures.get(1) else {
            continue;
        };
        masked.to_mut()[exports.range()].fill(b'_');
    }
    // PowerShell's ScanIdentifier continues a command token through '-'
    // before testing for a keyword. The grammar instead starts a control
    // statement for e.g. Switch-Feed. Hide one byte of the verb only at
    // command boundaries. Invocation and metadata read the original bytes.
    static COMMAND_VERBS: std::sync::LazyLock<Result<regex::bytes::Regex, regex::Error>> =
        std::sync::LazyLock::new(|| {
            regex::bytes::Regex::new(concat!(
                r"(?im-u)(?:^|[;{|])[ \t]*(",
                r"switch|for|foreach|while|filter|class|enum|do|data|param|workflow|parallel|sequence",
                r")-[a-z_]"
            ))
        });
    if let Ok(verbs) = &*COMMAND_VERBS {
        for captures in verbs.captures_iter(src) {
            if let Some(verb) = captures.get(1) {
                masked.to_mut()[verb.start()] = b'x';
            }
        }
    }
    let Some(tree) = parser.parse(&masked) else {
        parsed.failures.push(diagnostic(
            path,
            "E_PARSE_TIMEOUT",
            "tree-sitter parse exceeded 5s".into(),
        ));
        return parsed;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        parsed.failures.push(diagnostic(
            path,
            "E_PARSE_ERROR",
            syntax_errors(root, src, 0),
        ));
    }
    let mut declarations = Declarations::default();
    let mut script = Script::default();
    let mut exports = None;
    let mut read_manifest = path.to_ascii_lowercase().ends_with(".psd1");
    let mut stack = vec![(root, 0, None, None, false)];
    while let Some((node, depth, mut owner, mut scope, mut in_block)) = stack.pop() {
        if node.ty() == b"script_block_expression" {
            in_block = true;
            script.parents.push(scope);
            scope = Some(script.parents.len() - 1);
        }
        if depth >= LIMIT {
            declarations.exceeded = true;
            continue;
        }
        let children = node.children();
        let directives = if depth == 1 && node.ty() == b"statement_list" {
            using_directives(&children, src, &mut script)
        } else {
            0
        };
        let declaration = match node.ty() {
            b"function_statement" => Some((Kind::Function, b"function_name".as_slice())),
            b"class_statement" => Some((Kind::Class, b"simple_name".as_slice())),
            b"class_method_definition" => Some((Kind::Method, b"simple_name".as_slice())),
            b"enum_statement" => Some((Kind::Enum, b"simple_name".as_slice())),
            _ => None,
        };
        if let Some((kind, name_type)) = declaration {
            if let Some(name) = children
                .iter()
                .find(|n| n.ty() == name_type && n.start() < n.end())
            {
                let flags = if kind == Kind::Function && (owner.is_some() || in_block) {
                    LOCAL
                } else {
                    0
                };
                script.body_scopes.push(script.parents.len());
                script.parents.push(scope);
                scope = Some(script.parents.len() - 1);
                in_block = false;
                script.owners.push(owner);
                // The signature keeps the written modifier; the name drops it.
                let mut name = name.text(src);
                let mut modifier = Scope::Local;
                if kind == Kind::Function {
                    if let Some((scope, bare)) = scope_modifier(name) {
                        (modifier, name) = (scope, bare);
                    }
                }
                script.modifiers.push(modifier);
                owner = Some(declarations.emit(node, kind, owner, name, flags));
            }
        } else if !in_block && read_manifest && node.ty() == b"hash_literal_body" && owner.is_none()
        {
            // Nested metadata tables (e.g. PrivateData) are not module keys.
            read_manifest = false;
            manifest(node, src, &mut script, &mut exports);
        } else if node.ty() == b"command" {
            let kind = if scope.is_none() {
                invocation(node, src, &mut exports)
            } else {
                invocation(node, src, &mut None)
            };
            // A script block may never execute. Retain its static calls
            // without installing imports or exports in the caller.
            if let Some((kind, selector)) =
                kind.filter(|(k, _)| !in_block || matches!(k, Invocation::Call(_)))
            {
                script.commands.push(Command {
                    scope,
                    owner,
                    line: unsafe { ts_node_start_point(node).row as usize + 1 },
                    kind,
                    selector,
                });
            }
        }
        stack.extend(
            children
                .into_iter()
                .skip(directives)
                .rev()
                .map(|n| (n, depth + 1, owner, scope, in_block)),
        );
    }
    script.exports = exports.map(|patterns| {
        regex::RegexSet::new(patterns).unwrap_or_else(|error| {
            parsed.failures.push(diagnostic(
                path,
                "E_PARSE_ERROR",
                format!("PowerShell export patterns: {error}"),
            ));
            regex::RegexSet::empty()
        })
    });
    parsed.powershell = Some(Box::new(script));
    if declarations.exceeded {
        parsed.failures.push(diagnostic(
            path,
            "E_PARSE_DEPTH_EXCEEDED",
            format!("AST nesting exceeded the {LIMIT}-level walk limit"),
        ));
    }
    // Keep declaration order so command owners map directly to symbol rows.
    for row in &declarations.rows {
        let mut entity = metadata(row, &declarations.names, src);
        if let Some(open) = row.node.all_children().iter().find(|n| n.ty() == b"{") {
            entity.signature = normalize(&String::from_utf8_lossy(
                &src[row.node.start()..open.start()],
            ));
        }
        parsed.entities.push(entity);
    }
    parsed
}

mod patterns {
    use regex::RegexSet;
    use serde::{Deserialize, Serialize};

    pub(super) fn serialize<S: serde::Serializer>(
        set: &Option<RegexSet>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        set.as_ref().map(RegexSet::patterns).serialize(s)
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Option<RegexSet>, D::Error> {
        Option::<Vec<String>>::deserialize(d)?
            .map(RegexSet::new)
            .transpose()
            .map_err(serde::de::Error::custom)
    }
}

#[test]
fn keyword_verbs_require_a_joined_noun_at_a_command_boundary() {
    let source = br#"function Switch-Feed { }
function Run {
    if ($enabled) { Switch-Feed -Source Public }
    switch -Wildcard ($name) { default { FoReAcH-Item } }
    # Filter-Comment
    'Do-String'
    Class-Object; While-Ready | Filter-Output
}
"#;
    let parsed = parse("sample.ps1", source);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let script = parsed.powershell.as_ref().unwrap();
    let calls: Vec<_> = script
        .commands
        .iter()
        .filter_map(|c| match &c.kind {
            Invocation::Call(name) => Some((c.line, name.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        calls,
        [
            (3, "switch-feed"),
            (4, "foreach-item"),
            (7, "class-object"),
            (7, "while-ready"),
            (7, "filter-output")
        ]
    );
}

#[test]
fn parenthesized_command_operand_requires_a_single_literal() {
    let src = br#"function Run {
  & ('Get-Item')
  . ("Get-Thing")
  & ("Get-$noun")
  & ('Get-' + 'Thing')
  & ($name)
}"#;
    let parsed = parse("command.ps1", src);
    let calls: Vec<_> = parsed
        .powershell
        .as_ref()
        .unwrap()
        .commands
        .iter()
        .filter_map(|c| match &c.kind {
            Invocation::Call(name) => Some((c.line, name.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(calls, [(2, "get-item"), (3, "get-thing")]);
}
