//! The desktop bridge: a JavaScript or TypeScript `invoke("name", ...)` of
//! the bridge package calls the Rust function that carries the command
//! attribute and has that name. Both ends are read from the syntax tree, and
//! an edge is made only where literal text fixes the target: the command
//! name is a plain string literal, `invoke` is imported by name from the
//! bridge package and written nowhere else in the file but as the callee,
//! and exactly one command function of that name exists. A command renamed
//! by its attribute is known by the literal new name; a computed rename
//! makes the function no command at all.

use super::*;
use std::collections::BTreeMap;

const PACKAGES: [&[u8]; 2] = [b"@tauri-apps/api/core", b"@tauri-apps/api/tauri"];
const ATTRIBUTE: &[u8] = b"tauri::command";
const REASON: &str = "desktop bridge invoke resolved to the Rust command of that name";
/// Evidence kind of a CALLS relation from an `invoke` to its command.
pub(crate) const EVIDENCE: &str = "desktop_command_match";

#[derive(Debug, Default)]
pub(crate) struct Endpoints {
    plugin: bool,
    commands: Vec<(String, String, usize)>,
    calls: Vec<(String, usize)>,
}

fn bridge_script(file: &File) -> bool {
    matches!(file.language.as_str(), "JavaScript" | "TypeScript")
        && file.content.contains(&b'@')
        && contains(&file.content, b"@tauri-apps/api")
}

// Only clean source trees, including the same eligibility checks used by
// script scope projection, can supply these endpoints.
pub(super) fn project(file: &mut File, tree: &Tree) {
    let src = &file.content;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let endpoints = if file.language == "Rust" && contains(src, b"tauri") {
        let plugin = contains(src, b"plugin");
        let command = contains(src, ATTRIBUTE);
        if !plugin && !command {
            return;
        }
        Endpoints {
            plugin: plugin && plugin_from_tree(root, src),
            commands: if command {
                commands_from_tree(root, src)
            } else {
                Vec::new()
            },
            ..Default::default()
        }
    } else if bridge_script(file) {
        Endpoints {
            calls: invocations_from_tree(root, src),
            ..Default::default()
        }
    } else {
        return;
    };
    file.facts.get_or_insert_with(Default::default).desktop = Some(Box::new(endpoints));
}

fn projected(file: &File) -> Option<&Endpoints> {
    file.facts.as_ref()?.desktop.as_deref()
}

pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let files = || inv.files.iter().filter(|f| !f.skip);
    // No registrations are observable without a possible caller.
    if !files().any(|f| f.language == "Rust") || !files().any(bridge_script) {
        return;
    }
    // A crate that builds a plugin serves its commands under the plugin's
    // prefix, never to a bare `invoke("name")`: its directory, the one of
    // its manifest, is left out. A crate is the nearest directory above a
    // file that holds a manifest.
    let manifests: Vec<&str> = files()
        .filter_map(|f| {
            (f.path == "Cargo.toml")
                .then_some("")
                .or_else(|| f.path.strip_suffix("/Cargo.toml"))
        })
        .collect();
    let krate = |path: &str| {
        manifests
            .iter()
            .copied()
            .filter(|d| d.is_empty() || path.starts_with(&format!("{d}/")))
            .max_by_key(|d| d.len())
            .map(str::to_owned)
    };
    let plugins: std::collections::HashSet<String> = files()
        .filter(|f| f.language == "Rust" && contains(&f.content, b"plugin") && builds_plugin(f))
        .filter_map(|f| krate(&f.path))
        .collect();
    let mut commands = BTreeMap::<String, Vec<&Symbol>>::new();
    for f in files().filter(|f| {
        f.language == "Rust"
            && contains(&f.content, ATTRIBUTE)
            && krate(&f.path).is_none_or(|k| !plugins.contains(&k))
    }) {
        for (name, function, line) in rust_commands(f) {
            let Some(s) = symbol_at(f, line, |s| {
                matches!(s.kind.as_str(), "function" | "method") && s.name == function
            }) else {
                continue;
            };
            commands.entry(name).or_default().push(s);
        }
    }
    if commands.is_empty() {
        return;
    }
    for f in files().filter(|f| bridge_script(f)) {
        for (name, at) in invokes(f) {
            let line = f.content[..at.min(f.content.len())]
                .iter()
                .filter(|&&b| b == b'\n')
                .count()
                + 1;
            let Some([target]) = commands.get(&name).map(Vec::as_slice) else {
                continue;
            };
            // A call outside every declaration is the file's own, as the
            // engine records other top-level calls.
            let file = Symbol {
                id: f.id.clone(),
                ..Default::default()
            };
            // The innermost declaration whose source holds the call's bytes,
            // so two functions on one line are told apart.
            let caller = f
                .symbols
                .iter()
                .filter(|s| {
                    !matches!(s.kind.as_str(), "module" | "file" | "namespace")
                        && s.source_start_byte <= at
                        && at < s.source_end_byte
                })
                .min_by_key(|s| s.source_end_byte - s.source_start_byte)
                .unwrap_or(&file);
            let mut r =
                crate::edges::resolved_call(caller, target, 0.9, REASON, "workspace", "exact");
            r.evidence
                .push(Evidence::new(EVIDENCE, &f.path, line, line, &name));
            emit(r)
        }
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

// The innermost symbol of the file whose lines hold `line`.
fn symbol_at(f: &File, line: usize, keep: impl Fn(&Symbol) -> bool) -> Option<&Symbol> {
    f.symbols
        .iter()
        .filter(|s| s.start_line <= line && line <= s.end_line && keep(s))
        .min_by_key(|s| (s.end_line - s.start_line, std::cmp::Reverse(s.start_line)))
}

// Every node of the tree, depth first.
fn nodes(root: Node) -> Vec<Node> {
    let (mut out, mut stack) = (vec![], vec![root]);
    while let Some(n) = stack.pop() {
        out.push(n);
        stack.extend(n.children().into_iter().rev());
    }
    out
}

// A string literal's text when it is plain characters only: no escape and
// no substitution, so the source spells exactly the value.
fn literal(n: Node, src: &[u8], content: &[u8]) -> Option<String> {
    let parts = n.children();
    if parts.iter().any(|p| p.ty() != content) {
        return None;
    }
    let value: Vec<u8> = parts.iter().flat_map(|p| p.text(src)).copied().collect();
    (!value.is_empty())
        .then(|| String::from_utf8(value).ok())
        .flatten()
}

fn path(n: Node, src: &[u8]) -> Vec<u8> {
    n.text(src)
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect()
}

/// Whether the file's code, not a comment or a string, reaches the bridge
/// crate's plugin module: a `use` declaration (plain, grouped, renamed or
/// glob) or a path whose first segment is the bridge crate and that has a
/// segment `plugin`.
fn builds_plugin(f: &File) -> bool {
    if let Some(facts) = projected(f) {
        return facts.plugin;
    }
    let src = &f.content;
    let Some(tree) = Parser::new(unsafe { tree_sitter_rust() }).parse(src) else {
        return false;
    };
    plugin_from_tree(unsafe { ts_tree_root_node(tree.0) }, src)
}

fn plugin_from_tree(root: Node, src: &[u8]) -> bool {
    nodes(root).into_iter().any(|n| {
        let text = match n.ty() {
            b"use_declaration" => n.field(b"argument").map(|a| a.text(src)),
            b"scoped_identifier" | b"scoped_type_identifier" => Some(n.text(src)),
            _ => None,
        };
        text.is_some_and(|t| {
            let mut segments = t
                .split(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
                .filter(|s| !s.is_empty());
            let first = segments.next();
            matches!(first, Some(b"tauri")) && segments.any(|s| s == b"plugin")
        })
    })
}

/// The command name, function name and line of each Rust function carrying
/// the command attribute, written qualified or bare after a `use` of it at
/// the top level.
fn rust_commands(f: &File) -> Vec<(String, String, usize)> {
    if let Some(facts) = projected(f) {
        return facts.commands.clone();
    }
    let src = &f.content;
    let Some(tree) = Parser::new(unsafe { tree_sitter_rust() }).parse(src) else {
        return vec![];
    };
    commands_from_tree(unsafe { ts_tree_root_node(tree.0) }, src)
}
fn commands_from_tree(root: Node, src: &[u8]) -> Vec<(String, String, usize)> {
    let bare = root.children().into_iter().any(|n| {
        n.ty() == b"use_declaration"
            && n.field(b"argument")
                .is_some_and(|a| path(a, src) == ATTRIBUTE)
    });
    let mut out = vec![];
    for item in nodes(root)
        .into_iter()
        .filter(|n| n.ty() == b"function_item")
    {
        let Some(name) = item.field(b"name").map(|n| n.text(src)) else {
            continue;
        };
        let name = name.strip_prefix(b"r#").unwrap_or(name);
        let mut previous = item.sibling(false);
        let mut command = None;
        while let Some(p) = previous {
            match p.ty() {
                b"attribute_item" => {
                    if let Some(a) = p.child(b"attribute") {
                        if let Some(found) = command_name(a, src, bare, name) {
                            command = Some(found);
                        }
                    }
                }
                b"line_comment" | b"block_comment" => {}
                _ => break,
            }
            previous = p.sibling(false);
        }
        if let (Some(Some(command)), Ok(name)) = (command, std::str::from_utf8(name)) {
            out.push((command, name.to_owned(), line(item)));
        }
    }
    out
}

// For a command attribute, `Some` of its name: the function's own, or the
// literal of a `rename = "..."` argument; `Some(None)` when the rename is
// not a plain literal. `None` for another attribute.
fn command_name(a: Node, src: &[u8], bare: bool, own: &[u8]) -> Option<Option<String>> {
    let head = a.children().into_iter().next()?;
    let spelled = path(head, src);
    let spelled = spelled.strip_prefix(b"::").unwrap_or(&spelled);
    if spelled != ATTRIBUTE && !(bare && spelled == b"command") {
        return None;
    }
    let own = || String::from_utf8(own.to_vec()).ok();
    let Some(args) = a.field(b"arguments") else {
        return Some(own());
    };
    let tokens: Vec<Node> = args
        .all_children()
        .into_iter()
        .filter(|t| !matches!(t.ty(), b"line_comment" | b"block_comment"))
        .collect();
    for (i, t) in tokens.iter().enumerate() {
        if t.ty() == b"identifier" && t.text(src) == b"rename" {
            let value = match (tokens.get(i + 1), tokens.get(i + 2)) {
                (Some(eq), Some(v)) if eq.ty() == b"=" && v.ty() == b"string_literal" => {
                    literal(*v, src, b"string_content")
                }
                _ => None,
            };
            return Some(value);
        }
    }
    Some(own())
}

/// The command name and start byte of each `invoke("name", ...)` whose callee is
/// the bridge package's `invoke`, imported by name in this file.
fn invokes(f: &File) -> Vec<(String, usize)> {
    if let Some(facts) = projected(f) {
        return facts.calls.clone();
    }
    let src = &f.content;
    let Some(tree) = js_scopes::Scan::parse_tree(f, None) else {
        return vec![];
    };
    invocations_from_tree(unsafe { ts_tree_root_node(tree.0) }, src)
}
fn invocations_from_tree(root: Node, src: &[u8]) -> Vec<(String, usize)> {
    let mut locals = vec![];
    let mut specifiers = vec![];
    for import in root.children().into_iter().filter(|n| {
        n.ty() == b"import_statement"
            && !n.all_children().iter().any(|c| c.ty() == b"type")
            && n.field(b"source")
                .and_then(|s| literal(s, src, b"string_fragment"))
                .is_some_and(|s| PACKAGES.contains(&s.as_bytes()))
    }) {
        for spec in nodes(import)
            .into_iter()
            .filter(|n| n.ty() == b"import_specifier")
        {
            if spec.all_children().iter().any(|c| c.ty() == b"type") {
                continue;
            }
            let Some(name) = spec.field(b"name") else {
                continue;
            };
            if name.text(src) == b"invoke" {
                let local = spec.field(b"alias").unwrap_or(name);
                locals.push(local.text(src).to_vec());
                specifiers.push(local.start());
            }
        }
    }
    // Two imports under one name, or the name written anywhere but as an
    // import or a callee, may bind it to something else: no edge.
    if locals.len() != 1 {
        return vec![];
    }
    let local = &locals[0];
    let mut calls = vec![];
    for n in nodes(root) {
        match n.ty() {
            b"identifier"
            | b"shorthand_property_identifier"
            | b"shorthand_property_identifier_pattern"
                if n.text(src) == local.as_slice() =>
            {
                if !specifiers.contains(&n.start()) && !calls.contains(&n.start()) {
                    return vec![];
                }
            }
            b"call_expression" => {
                if let Some(callee) = n
                    .field(b"function")
                    .filter(|c| c.ty() == b"identifier" && c.text(src) == local.as_slice())
                {
                    calls.push(callee.start());
                }
            }
            _ => {}
        }
    }
    let mut out = vec![];
    for n in nodes(root).into_iter().filter(|n| {
        n.ty() == b"call_expression"
            && n.field(b"function")
                .is_some_and(|c| c.ty() == b"identifier" && c.text(src) == local.as_slice())
    }) {
        let first = n
            .field(b"arguments")
            .and_then(|a| a.children().into_iter().find(|c| c.ty() != b"comment"));
        if let Some(name) = first
            .filter(|a| a.ty() == b"string")
            .and_then(|a| literal(a, src, b"string_fragment"))
        {
            out.push((name, n.start()));
        }
    }
    out
}

fn line(node: Node) -> usize {
    unsafe { ts_node_start_point(node).row as usize + 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, language: &str, content: &str) -> File {
        File {
            path: path.into(),
            language: language.into(),
            content: content.as_bytes().to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn reads_commands_and_invokes_from_the_tree() {
        let rust = file(
            "src/lib.rs",
            "Rust",
            "use tauri::command;\n\
             #[tauri::command]\nfn greet() {}\n\
             #[command]\nfn bare() {}\n\
             #[tauri::command(rename = \"renamed\")]\nfn original() {}\n\
             #[tauri::command(rename = NAME)]\nfn computed() {}\n\
             #[other::command]\nfn other() {}\n\
             fn plain() {}\n",
        );
        let names: Vec<_> = rust_commands(&rust)
            .into_iter()
            .map(|(c, f, _)| format!("{c}={f}"))
            .collect();
        assert_eq!(names, ["greet=greet", "bare=bare", "renamed=original"]);

        let ts = file(
            "src/app.ts",
            "TypeScript",
            "import { invoke } from \"@tauri-apps/api/core\";\n\
             const name = \"greet\";\n\
             export function a() { invoke(\"greet\"); invoke(name); invoke(`greet`); invoke(\"gr\\x65et\"); }\n",
        );
        let names: Vec<_> = invokes(&ts).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["greet"]);

        let shadowed = file(
            "src/b.ts",
            "TypeScript",
            "import { invoke } from \"@tauri-apps/api/core\";\n\
             export function b(invoke: any) { invoke(\"greet\"); }\n",
        );
        assert!(invokes(&shadowed).is_empty());
        let foreign = file(
            "src/c.ts",
            "TypeScript",
            "import { invoke } from \"./local\";\nexport function c() { invoke(\"greet\"); }\n",
        );
        assert!(invokes(&foreign).is_empty());
        let aliased = file(
            "src/d.js",
            "JavaScript",
            "import { invoke as call } from \"@tauri-apps/api/core\";\nexport function d() { call(\"greet\"); }\n",
        );
        assert_eq!(invokes(&aliased).len(), 1);
    }
}
