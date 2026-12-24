// The Cargo source root, not the basename of a Rust file, determines
// its module. Workspaces may contain many crates with identical module names.
use super::*;

#[derive(Default)]
pub(super) struct Registry {
    crates: HashSet<String>,
    roots: Vec<(String, String)>,
    default_crate: String,
    modules: HashMap<String, usize>,
    aliases: HashMap<String, String>,
    // Out-of-line `mod name;` declarations per declaring file. In Rust 2018
    // a use path may start with such a child module instead of `self::`.
    // Keyed by file: src/lib.rs and src/main.rs share a module key but are
    // separate crates, and a library's child is not in the binary's scope.
    children: HashMap<String, HashSet<String>>,
    // Crate root files (lib.rs, main.rs) by path. Both map to the package's
    // module key, but `crate` in each names its own root.
    crate_roots: HashMap<String, usize>,
    // Byte spans of inline `mod name { ... }` blocks per file. Items there
    // belong to that module, and relative paths in them start from it.
    inline: HashMap<String, Vec<std::ops::Range<usize>>>,
    // Module names declared by `mod name;` inside a brace of a file.
    nested_children: HashMap<String, Vec<(std::ops::Range<usize>, String)>>,
    // Every file-level `mod name;`, including names that are ambiguous for
    // the line-based use scan and so left out of `children`.
    top_modules: HashMap<String, HashSet<String>>,
    // Child names that a `use` inside an inline module also spells.
    ambiguous_uses: HashMap<String, HashSet<String>>,
    // Per crate: dependency name used in code -> package name.
    renames: HashMap<String, HashMap<String, String>>,
}

fn join(base: &str, rest: &str) -> String {
    match (base.trim_matches(':'), rest.trim_matches(':')) {
        ("", s) | (s, "") => s.into(),
        (a, b) => format!("{a}::{b}"),
    }
}

fn crate_name(name: &str) -> String {
    name.trim()
        .trim_matches(['"', '\''])
        .to_lowercase()
        .replace('-', "_")
}

#[derive(Default)]
struct Manifest {
    package: String,
    lib: String,
    // Dependency key used in code -> package name, where they differ.
    renames: HashMap<String, String>,
    // The same for [workspace.dependencies], which members inherit.
    workspace_renames: HashMap<String, String>,
    // Keys declared `name.workspace = true` or `name = { workspace = true }`.
    inherited: HashSet<String>,
}

// The package name, the [lib] path, and renamed dependencies: a key that
// differs from its `package = "..."` is the name the crate's code uses.
fn manifest(content: &str) -> Manifest {
    let mut section = "";
    let mut m = Manifest::default();
    for line in content.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') && line.ends_with(']') {
            section = line;
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let table = section.trim_matches(['[', ']']).trim();
        let dependencies = |name: &str| {
            name == "dependencies"
                || name.ends_with("-dependencies")
                || (name.starts_with("target.") && name.ends_with(".dependencies"))
        };
        let workspace = |name: &str| name == "workspace.dependencies";
        if dependencies(table) || workspace(table) {
            let renames = if workspace(table) {
                &mut m.workspace_renames
            } else {
                &mut m.renames
            };
            // nick = { package = "real", ... }
            if let Some(c) = re!(r#"\bpackage\s*=\s*["']([^"']+)["']"#).captures(value) {
                renames.insert(crate_name(key), crate_name(&c[1]));
            }
            // nick.workspace = true, or nick = { workspace = true }
            let key = key.trim();
            let inline = re!(r"\bworkspace\s*=\s*true\b").is_match(value);
            let dotted = key.strip_suffix(".workspace").map(str::trim);
            if let Some(name) = dotted.filter(|_| value.trim() == "true") {
                m.inherited.insert(crate_name(name));
            } else if inline && dependencies(table) {
                m.inherited.insert(crate_name(key));
            }
            continue;
        }
        // [dependencies.nick] workspace = true
        if key.trim() == "workspace" && value.trim() == "true" {
            if let Some((parent, name)) = table.rsplit_once('.') {
                if dependencies(parent) {
                    m.inherited.insert(crate_name(name));
                    continue;
                }
            }
        }
        if key.trim() == "package" {
            // [dependencies.nick] package = "real"
            if let Some((parent, name)) = table.rsplit_once('.') {
                if dependencies(parent) {
                    m.renames.insert(crate_name(name), crate_name(value));
                    continue;
                }
                if workspace(parent) {
                    m.workspace_renames
                        .insert(crate_name(name), crate_name(value));
                    continue;
                }
            }
        }
        let value = value.trim().trim_matches(['"', '\'']);
        if section == "[package]" && key.trim().eq_ignore_ascii_case("name") && m.package.is_empty()
        {
            m.package = value.to_lowercase().replace('-', "_");
        } else if section == "[lib]" && key.trim().eq_ignore_ascii_case("path") && m.lib.is_empty()
        {
            m.lib = value.to_owned();
        }
    }
    m.renames.retain(|alias, real| alias != real);
    m.workspace_renames.retain(|alias, real| alias != real);
    m
}

fn normalize(spec: &str) -> &str {
    let spec = spec.trim();
    let spec = spec.split_once(" as ").map_or(spec, |p| p.0);
    let spec = spec.split_once("::{").map_or(spec, |p| p.0);
    spec.trim_matches(['{', '}', ' ']).trim_matches(':')
}

// CALLS uses complete use statements, unlike the line-based IMPORTS scanner.
// Track prefix lengths so nested groups require no recursive descent.
pub(in crate::edges) fn rust_bindings(content: &str, bind: &mut dyn FnMut(&str, &str)) {
    if !content.contains("use ") {
        return;
    }
    let masked = resolver::masked(content);
    for cap in
        re!(r"(?m)^[ \t]*(?:pub(?:\((?:crate|super|self)\))? )?use ([^;]+);").captures_iter(&masked)
    {
        let expr = cap[1].trim();
        if expr.contains('*') || expr.matches('{').count() != expr.matches('}').count() {
            continue;
        }
        let mut prefix = String::new();
        let mut lengths = vec![];
        let mut start = 0;
        for (i, ch) in expr
            .match_indices(['{', '}', ','])
            .chain(std::iter::once((expr.len(), "")))
        {
            let item = expr[start..i].trim();
            if ch == "{" {
                lengths.push(prefix.len());
                let part = item.trim_matches(':');
                if !part.is_empty() {
                    if !prefix.is_empty() {
                        prefix.push_str("::");
                    }
                    prefix.push_str(part);
                }
            } else {
                if !item.is_empty() {
                    let (item, alias) = item.rsplit_once(" as ").unwrap_or((item, ""));
                    let mut path = join(&prefix, item.trim());
                    // Keep the root of `use ::name::...`: it names an extern
                    // crate, never a child module of the same name.
                    if expr.starts_with("::") {
                        path.insert_str(0, "::");
                    }
                    let path = path.strip_suffix("::self").unwrap_or(&path);
                    let local = if alias.trim().is_empty() {
                        path.rsplit("::").next().unwrap()
                    } else {
                        alias.trim()
                    };
                    if !matches!(local, "_" | "") && path != "self" {
                        bind(local, path);
                    }
                }
                if ch == "}" {
                    let Some(len) = lengths.pop() else { break };
                    prefix.truncate(len);
                }
            }
            start = i + 1;
        }
    }
}

fn relative(current: &str, mut spec: &str) -> String {
    let mut parent = current;
    while let Some(tail) = spec.strip_prefix("super::") {
        spec = tail;
        parent = parent.rsplit_once("::").map_or("", |p| p.0);
    }
    join(parent, spec.strip_prefix("self::").unwrap_or(spec))
}

impl Registry {
    pub fn new(inv: &Inventory) -> Self {
        let mut this = Self::default();
        let manifests: Vec<_> = manifest_sources(inv)
            .filter(|(path, _)| *path == "Cargo.toml" || path.ends_with("/Cargo.toml"))
            .map(|(path, content)| (path, manifest(&String::from_utf8_lossy(content))))
            .collect();
        // A member inherits a renamed key from the nearest enclosing
        // workspace manifest that declares it.
        let workspace_rename = |dir: &str, name: &str| {
            manifests
                .iter()
                .filter(|(path, m)| {
                    let root = directory(path);
                    !m.workspace_renames.is_empty()
                        && (root.is_empty()
                            || dir == root
                            || dir.strip_prefix(root).is_some_and(|r| r.starts_with('/')))
                })
                .max_by_key(|(path, _)| path.len())
                .and_then(|(_, m)| m.workspace_renames.get(name).cloned())
        };
        for (path, m) in &manifests {
            let Manifest {
                package,
                lib,
                renames,
                inherited,
                ..
            } = m;
            if package.is_empty() {
                continue;
            }
            let dir = directory(path);
            let mut renames = renames.clone();
            for name in inherited {
                if let Some(real) = workspace_rename(dir, name) {
                    renames.entry(name.clone()).or_insert(real);
                }
            }
            if !renames.is_empty() {
                this.renames.insert(package.clone(), renames);
            }
            let root = if lib.is_empty() {
                clean(dir, "src")
            } else {
                directory(&clean(dir, lib)).to_owned()
            };
            if dir.is_empty() {
                this.default_crate = package.clone();
            }
            this.crates.insert(package.clone());
            this.roots.push((format!("{root}/"), package.clone()));
        }
        this.roots.sort_by_key(|r| std::cmp::Reverse(r.0.len()));
        // Inventory paths are sorted. When both lib.rs and main.rs declare
        // the crate, take the first file as the module's canonical target.
        for (i, file) in inv.files.iter().enumerate() {
            if !file.path.ends_with(".rs") {
                continue;
            }
            let (current, package) = this.context(&file.path);
            let package = package.to_owned();
            if !current.is_empty() {
                this.modules.entry(current.clone()).or_insert(i);
            }
            // A binary, test, example or bench target is its own crate.
            if current == package || this.separate_target(&file.path) {
                this.crate_roots.insert(file.path.clone(), i);
            }
            let source = String::from_utf8_lossy(&file.content);
            // A file outside every source root has no module path to extend.
            let rooted = file.path.starts_with("src/")
                || this
                    .roots
                    .iter()
                    .any(|(root, _)| file.path.starts_with(root));
            let masked = (rooted && source.contains("mod ")).then(|| resolver::masked(&source));
            // Only a file-level `mod name;` is a child of this module. A name
            // an inline `mod outer { mod name; }` also declares is ambiguous
            // without the use statement's lexical module, so it stays unresolved.
            let mut top = HashSet::new();
            let mut nested = HashSet::new();
            // Each open brace: its start, whether it opens an inline module,
            // and the modules declared directly inside it.
            let mut blocks: Vec<(usize, bool, Vec<String>)> = vec![];
            let mut inline_top = HashSet::new();
            let mut spans = vec![];
            let mut scoped = vec![];
            for c in re!(r"\bmod\s+([A-Za-z_][A-Za-z0-9_]*)\s*([;{])|[{}]")
                .captures_iter(masked.as_deref().unwrap_or_default())
            {
                // Only a declaration outside every brace is file-level; one
                // inside a function or an inline module is local to it.
                let at = c.get(0).unwrap();
                match (c.get(1), &c[0]) {
                    (Some(name), _) if &c[2] == ";" => match blocks.last_mut() {
                        Some((_, _, names)) => {
                            nested.insert(name.as_str());
                            names.push(name.as_str().to_owned());
                        }
                        None => {
                            top.insert(name.as_str());
                        }
                    },
                    (Some(name), _) => {
                        // An inline `mod name { }` is a module of that name in
                        // the enclosing scope, too.
                        match blocks.last_mut() {
                            Some((_, _, names)) => names.push(name.as_str().to_owned()),
                            None => {
                                inline_top.insert(name.as_str());
                            }
                        }
                        blocks.push((at.start(), true, vec![]));
                    }
                    (None, "{") => blocks.push((at.start(), false, vec![])),
                    _ => {
                        if let Some((start, inline, names)) = blocks.pop() {
                            if inline {
                                spans.push(start..at.end());
                            }
                            scoped.extend(names.into_iter().map(|n| (start..at.end(), n)));
                        }
                    }
                }
            }
            // A `use name::...` inside an inline module names that module's
            // scope, where the file's children are not visible. The use scan
            // has no position, so such a name resolves nowhere in this file.
            for c in
                re!(r"(?m)^[ \t]*(?:pub(?:\([^)\n]*\))?[ \t]+)?use[ \t]+([A-Za-z_][A-Za-z0-9_]*)")
                    .captures_iter(masked.as_deref().unwrap_or_default())
            {
                let at = c.get(0).unwrap().start();
                if top.contains(&c[1])
                    && spans
                        .iter()
                        .any(|span: &std::ops::Range<usize>| span.contains(&at))
                {
                    this.ambiguous_uses
                        .entry(file.path.clone())
                        .or_default()
                        .insert(c[1].to_owned());
                }
            }
            if !spans.is_empty() {
                this.inline.insert(file.path.clone(), spans);
            }
            if !scoped.is_empty() {
                this.nested_children.insert(file.path.clone(), scoped);
            }
            if !top.is_empty() || !inline_top.is_empty() {
                this.top_modules.insert(
                    file.path.clone(),
                    top.union(&inline_top).map(|n| (*n).to_owned()).collect(),
                );
            }
            for name in top.difference(&nested) {
                this.children
                    .entry(file.path.clone())
                    .or_default()
                    .insert((*name).to_owned());
            }
            for c in re!(r#"#\s*\[\s*path\s*=\s*"([^"]+)"\s*\]\s*(?:pub\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;"#).captures_iter(&source) {
                let (target,_) = this.context(&clean(directory(&file.path),&c[1]));
                if !target.is_empty() { this.aliases.insert(join(&current,&c[2]),target); }
            }
            for c in re!(r"(?m)^\s*pub\s+use\s+([^;]+);").captures_iter(&source) {
                let spec = c[1].trim();
                if spec.contains(['*', '{', '}']) {
                    continue;
                }
                let (spec, alias) = spec.rsplit_once(" as ").unwrap_or((spec, ""));
                let spec = normalize(spec);
                let target = match spec.strip_prefix("crate::") {
                    Some(rest) => join(&package, rest),
                    None => relative(&current, spec),
                };
                if !target.is_empty() {
                    let name = if alias.trim().is_empty() {
                        target.rsplit("::").next().unwrap()
                    } else {
                        alias.trim()
                    };
                    this.aliases.insert(join(&current, name), target);
                }
            }
        }
        this
    }

    // A file outside every library source root (tests/, examples/, benches/)
    // or a binary root under src/bin/ is the root of its own crate.
    fn separate_target(&self, path: &str) -> bool {
        let rooted = path.starts_with("src/")
            || self
                .roots
                .iter()
                .any(|(root, _)| path.starts_with(root.as_str()));
        !rooted || re!(r"(?:^|/)src/bin/(?:[^/]+\.rs|[^/]+/main\.rs)$").is_match(path)
    }

    fn context(&self, path: &str) -> (String, &str) {
        let Some((rel, package)) = self
            .roots
            .iter()
            .find_map(|(prefix, package)| path.strip_prefix(prefix).map(|p| (p, package.as_str())))
            .or_else(|| path.strip_prefix("src/").map(|p| (p, "")))
        else {
            return (String::new(), &self.default_crate);
        };
        let Some(stem) = rel.strip_suffix(".rs") else {
            return (String::new(), package);
        };
        let module = match stem {
            "lib" | "main" => String::new(),
            _ => stem.strip_suffix("/mod").unwrap_or(stem).replace('/', "::"),
        };
        (
            join(package, &module),
            if package.is_empty() {
                &self.default_crate
            } else {
                package
            },
        )
    }

    // How many inline `mod` blocks enclose `offset` in `path`.
    pub fn inline_depth(&self, path: &str, offset: usize) -> usize {
        self.inline.get(path).map_or(0, |spans| {
            spans.iter().filter(|span| span.contains(&offset)).count()
        })
    }

    // Whether a module of this name is in scope at `offset`: declared at
    // file level, or inside a brace that encloses `offset`.
    pub fn is_child(&self, path: &str, head: &str, offset: usize) -> bool {
        self.top_modules
            .get(path)
            .is_some_and(|children| children.contains(head))
            || self.nested_children.get(path).is_some_and(|scoped| {
                scoped
                    .iter()
                    .any(|(span, name)| name == head && span.contains(&offset))
            })
    }

    // Whether a block enclosing `offset` declares a module of this name.
    pub fn is_scoped(&self, path: &str, head: &str, offset: usize) -> bool {
        self.nested_children.get(path).is_some_and(|scoped| {
            scoped
                .iter()
                .any(|(span, name)| name == head && span.contains(&offset))
        })
    }

    pub fn resolve(&self, path: &str, spec: &str) -> Option<usize> {
        self.lookup(path, spec, false)
    }

    // The file of the module a path names, without dropping trailing
    // segments: a missing module never falls back to an ancestor.
    pub fn module(&self, path: &str, spec: &str) -> Option<usize> {
        self.lookup(path, spec, true)
    }

    fn lookup(&self, path: &str, spec: &str, exact: bool) -> Option<usize> {
        if self.modules.is_empty() {
            return None;
        }
        // `::name` is an extern crate in Rust 2018, never a child module.
        let absolute = spec.trim_start().starts_with("::");
        let spec = normalize(spec);
        let (current, package) = self.context(path);
        let (head, rest) = spec.split_once("::").unwrap_or((spec, ""));
        // A declared child module is local, ahead of any crate name. A
        // dependency key that renames a package means only that package.
        let renamed = self.renames.get(package).and_then(|r| r.get(head));
        let mut key = match head {
            // In a separate target `crate` is that file; its submodules are
            // not mapped, so an exact lookup below it has no answer.
            "crate" if exact && self.separate_target(path) => {
                return if rest.is_empty() {
                    self.crate_roots.get(path).copied()
                } else {
                    None
                };
            }
            "crate" => join(package, rest),
            "self" if rest.is_empty() => current.clone(),
            "super" if rest.is_empty() => current.rsplit_once("::").map_or("", |p| p.0).to_owned(),
            "self" | "super" if spec.contains("::") => relative(&current, spec),
            _ if !exact
                && !absolute
                && self
                    .ambiguous_uses
                    .get(path)
                    .is_some_and(|names| names.contains(head)) =>
            {
                return None
            }
            _ if !absolute
                && self
                    .children
                    .get(path)
                    .is_some_and(|children| children.contains(head)) =>
            {
                join(&current, spec)
            }
            // A file-level module of this name that is also declared inside a
            // block is ambiguous here, but it still is not a crate.
            _ if !absolute
                && self
                    .top_modules
                    .get(path)
                    .is_some_and(|names| names.contains(head)) =>
            {
                return None
            }
            _ if renamed.is_some() => {
                let real = renamed?;
                if !self.crates.contains(real) {
                    return None;
                }
                join(real, rest)
            }
            _ if self.crates.contains(head) => spec.to_owned(),
            _ => return None,
        };
        let mut seen = HashSet::new();
        // Try the exact module, then rewrite the longest re-exported
        // prefix, finally remove an item name and try its enclosing module.
        for _ in 0..256 {
            if let Some(&i) = self.modules.get(&key) {
                // Only `crate`, `self` or `super` name the importing root; the
                // package name from main.rs is the library crate.
                if key == package && matches!(head, "crate" | "self" | "super") {
                    if let Some(&own) = self.crate_roots.get(path) {
                        return Some(own);
                    }
                }
                return Some(i);
            }
            if key.is_empty() || !seen.insert(key.clone()) {
                break;
            }
            let mut probe = key.as_str();
            let mut expanded = None;
            while !probe.is_empty() {
                if let Some(target) = self.aliases.get(probe) {
                    expanded = Some(join(target, &key[probe.len()..]));
                    break;
                }
                probe = probe.rsplit_once("::").map_or("", |p| p.0);
            }
            if let Some(next) = expanded.filter(|next| *next != key) {
                key = next;
            } else if exact {
                return None;
            } else {
                let (parent, _) = key.rsplit_once("::")?;
                key.truncate(parent.len());
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rust_item_bindings_expand_complete_statements() {
        let source = "pub(crate) use crate::{\n util::trace::{self, blocking_task}, runtime::Id as TaskId,\n};\n// use fake::x;\nuse core::*;";
        let mut names = vec![];
        rust_bindings(source, &mut |local, path| {
            names.push(format!("{local}={path}"))
        });
        assert_eq!(
            names,
            [
                "trace=crate::util::trace",
                "blocking_task=crate::util::trace::blocking_task",
                "TaskId=crate::runtime::Id"
            ]
        );
    }
    #[test]
    fn import_edges_follow_production_line_scanning() {
        let inv = Inventory::default();
        let modules = Modules::new(&inv);
        let file = File {
            path: "drivers/block/example.rs".into(),
            language: "Rust".into(),
            ..Default::default()
        };
        let mut edges = vec![];
        imports::scan(
            &file,
            "use kernel::{\n    block,\n    error,\n};\nuse core::{fmt, mem};",
            &modules,
            &mut |r| edges.push(r.to_id),
        );
        assert_eq!(edges, ["external:import:core::{fmt, mem}"]);
    }

    #[test]
    fn nearest_workspaces_aliases_and_use_trees() {
        let inputs = [
            ("Cargo.toml", "[package]\nname = \"app\""),
            (
                "core/Cargo.toml",
                "[package]\nname = 'my-core'\n[lib]\npath = 'lib.rs'",
            ),
            ("core/config.rs", "pub struct Config;"),
            ("core/lib.rs", "pub use crate::config::Config as Alias;"),
            ("src/config/mod.rs", "pub struct Config;"),
            ("src/generated/db.rs", "pub struct Data;"),
            (
                "src/lib.rs",
                "#[path = \"generated/db.rs\"]\npub mod storage;",
            ),
            ("src/tools/entry.rs", ""),
        ];
        let inv = Inventory {
            files: inputs
                .into_iter()
                .map(|(path, content)| File {
                    path: path.into(),
                    content: content.into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let registry = Registry::new(&inv);
        for (spec, expected) in [
            ("my_core::Alias", Some(2)),
            ("crate::config::{Config, Values}", Some(4)),
            ("super::super::config::Config", Some(4)),
            ("crate::storage::Data as D", Some(5)),
            ("std::sync::Mutex", None),
        ] {
            assert_eq!(
                registry.resolve("src/tools/entry.rs", spec),
                expected,
                "{spec}"
            );
        }
        assert_eq!(
            registry.resolve("core/lib.rs", "crate::config::Config"),
            Some(2)
        );
    }
}

/// Procedural macro token templates describe generated code. Their bodies
/// cannot contribute calls to the surrounding function or module.
pub(in crate::edges) fn mask_codegen(block: &str) -> Option<String> {
    if !block.contains("quote") || !block.contains('!') {
        return None;
    }
    let masked = resolver::masked(block);
    let bytes = masked.as_bytes();
    let mut result = None;
    let mut next = 0;
    for m in
        re!(r"\b(?:quote|quote_block|quote_spanned|parse_quote|parse_quote_spanned)\s*!\s*[\[({]")
            .find_iter(&masked)
    {
        if m.start() < next {
            continue;
        }
        let open = bytes[m.end() - 1];
        let close = match open {
            b'[' => b']',
            b'(' => b')',
            _ => b'}',
        };
        let mut depth = 1;
        for (i, &ch) in bytes.iter().enumerate().skip(m.end()) {
            if ch == open {
                depth += 1
            } else if ch == close {
                depth -= 1;
                if depth == 0 {
                    let output = result.get_or_insert_with(|| block.as_bytes().to_vec());
                    output[m.end()..i].fill(b' ');
                    next = i + 1;
                    break;
                }
            }
        }
    }
    result.and_then(|out| String::from_utf8(out).ok())
}

#[cfg(test)]
mod macro_tests {
    use super::*;
    #[test]
    fn codegen_templates_do_not_contribute_calls() {
        let block =
            r#"a(); quote_block! { "}" /* } */ if x { generated(); } } b(); quote![c()]; d();"#;
        let masked = mask_codegen(block).unwrap();
        assert_eq!(block.len(), masked.len());
        assert_eq!(block.find("b();"), masked.find("b();"));
        assert!(!masked.contains("generated"));
        assert!(!masked.contains("c()"));
        assert!(mask_codegen("parse_quote! { unclosed()").is_none());
    }
}
