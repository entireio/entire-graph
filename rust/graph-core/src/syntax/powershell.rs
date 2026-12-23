//! Extract declarations and command positions from one PowerShell syntax tree.
//! A filter is a pipeline function. Keep its keyword in the signature.
use super::*;

#[derive(Debug)]
pub(crate) struct Command {
    pub owner: Option<usize>,
    pub line: usize,
    pub kind: Invocation,
}

#[derive(Debug)]
pub(crate) enum Invocation {
    Source(String),
    Module(String),
    Call(String),
}

fn invocation(node: Node, src: &[u8]) -> Option<Invocation> {
    let name = node.field(b"command_name")?;
    let text = std::str::from_utf8(name.text(src)).ok()?;
    if name.ty() == b"command_name_expr" {
        // Dot-sourcing changes the caller's scope. The call operator does not.
        return node
            .text(src)
            .starts_with(b".")
            .then(|| Invocation::Source(text.into()));
    }
    if !text.eq_ignore_ascii_case("Import-Module") {
        return Some(Invocation::Call(text.to_lowercase()));
    }
    let args = node.field(b"command_elements")?.children();
    let mut args = args
        .into_iter()
        .filter(|arg| arg.ty() != b"command_argument_sep");
    while let Some(arg) = args.next() {
        let token = std::str::from_utf8(arg.text(src)).ok()?;
        if arg.ty() != b"command_parameter" {
            return Some(Invocation::Module(token.into()));
        }
        if token.eq_ignore_ascii_case("-Name") {
            return Some(Invocation::Module(
                std::str::from_utf8(args.next()?.text(src)).ok()?.into(),
            ));
        }
        if ![
            "-Force",
            "-Verbose",
            "-Global",
            "-PassThru",
            "-DisableNameChecking",
        ]
        .iter()
        .any(|flag| token.eq_ignore_ascii_case(flag))
        {
            return None;
        }
    }
    None
}

pub(crate) fn parse(path: &str, src: &[u8]) -> Parsed {
    let mut parsed = Parsed::default();
    // 0.25.9 targets ABI 14, matching the shared, pinned native runtime.
    let grammar = unsafe { tree_sitter_powershell::LANGUAGE.into_raw()() };
    let mut parser = Parser::new(grammar.cast());
    // The grammar can split unquoted $PSScriptRoot paths into a variable
    // and an invalid expression. Parse these static command arguments as
    // bare words without changing byte offsets. Extract text from src.
    static ROOT_PATH: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
        regex::bytes::Regex::new(concat!(
            r"(?im)(?:^|[;{|])[ \t]*(?:\.|import-module(?:[ \t]+-[a-z]+)*)[ \t]+",
            r"(\$(?:psscriptroot|\{psscriptroot\}))[/\\]"
        ))
        .unwrap()
    });
    let mut masked = std::borrow::Cow::Borrowed(src);
    for captures in ROOT_PATH.captures_iter(src) {
        masked.to_mut()[captures.get(1).unwrap().range()].fill(b'_');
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
    let mut stack = vec![(root, 0, None)];
    while let Some((node, depth, mut owner)) = stack.pop() {
        if depth >= LIMIT {
            declarations.exceeded = true;
            continue;
        }
        let children = node.children();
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
                let flags = if kind == Kind::Function && owner.is_some() {
                    LOCAL
                } else {
                    0
                };
                owner = Some(declarations.emit(node, kind, owner, name.text(src), flags));
            }
        } else if node.ty() == b"command" {
            if let Some(kind) = invocation(node, src) {
                parsed.powershell.push(Command {
                    owner,
                    line: unsafe { ts_node_start_point(node).row as usize + 1 },
                    kind,
                });
            }
        }
        stack.extend(children.into_iter().rev().map(|n| (n, depth + 1, owner)));
    }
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
