use super::*;
use serde_json::Value;
use std::sync::Arc;

#[path = "csharp.rs"]
mod csharp;
pub(super) use csharp::namespace_changes as csharp_namespaces;
#[path = "module_calls.rs"]
mod module_calls;
#[path = "packages.rs"]
mod packages;
#[path = "rust_modules.rs"]
mod rust_modules;
pub(super) use rust_modules::{mask_codegen, rust_bindings};

// Scan masked source at statement boundaries. Re-exports with a following
// "from" cannot make a same-named private declaration visible.
pub(super) fn local_export_lists(code: &str) -> impl Iterator<Item = &str> {
    // Leave '}' available as the next statement's boundary.
    re!(r"(?m)(?:^|[;}])\s*export\s*\{([^}]+)")
        .captures_iter(code)
        .filter_map(|cap| {
            let tail = code[cap.get(0)?.end()..].strip_prefix('}')?;
            if re!(r"^\s*from\b").is_match(tail) {
                return None;
            }
            Some(cap.get(1)?.as_str())
        })
}

enum PythonBinding {
    Defined,
    OpaqueImport,
    Forward(usize, String),
    External(String, String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PythonOrigin<'a> {
    Local(usize, &'a str),
    External(&'a str, &'a str),
}

struct PythonExports {
    names: HashMap<String, (usize, PythonBinding)>,
    stars: Vec<(usize, usize)>,
    all: Option<Vec<String>>,
}

pub struct Modules<'a> {
    pub(super) type_imports: type_imports::Index<'a>,
    pub(super) ocaml_types: ocaml::QualifiedTypes<'a>,
    local: Arc<structure::Index>,
    declared: HashMap<(&'a str, &'a str), Option<usize>>,
    pubspecs: HashMap<&'a str, &'a str>,
    inv: &'a Inventory,
    go: HashMap<String, usize>,
    go_aliases: HashMap<&'a str, Vec<&'a str>>,
    packages_by_name: packages::Packages,
    python: python_modules::Registry,
    python_exports: HashMap<usize, std::sync::OnceLock<PythonExports>>,
    // Which own-directory paths of each shell file hold that directory, by
    // site, worked out when first needed.
    shell_sites: HashMap<usize, std::sync::OnceLock<Vec<bool>>>,
    // The functions and aliases each shell file and the files it sources
    // define, worked out when first needed.
    shell_defines: HashMap<usize, std::sync::OnceLock<HashSet<String>>>,
    #[cfg(test)]
    pub(super) shell_evaluations: std::sync::atomic::AtomicUsize,
    python_suffixes: HashSet<&'a str>,
    /// The Python modules and packages in a directory that is no package.
    python_tops: HashSet<&'a str>,
    csharp: csharp::Registry,
    rust: rust_modules::Registry,
    pub(super) js_maps: js_maps::Maps,
    javascript: HashMap<&'a str, usize>,
    packages: Vec<Package>,
    pub(super) reexports: HashMap<&'a str, Vec<String>>,
    exports: HashMap<usize, HashMap<String, Vec<usize>>>,
    local_exports: HashMap<usize, HashMap<String, String>>,
    named_exports: HashMap<usize, HashMap<String, Vec<(usize, String)>>>,
}

struct Package {
    root: String,
    name: String,
    exports: Option<Value>,
}

impl Package {
    fn subpath<'s>(&self, spec: &'s str) -> Option<&'s str> {
        spec.strip_prefix(&self.name)
            .filter(|rest| rest.is_empty() || rest.starts_with('/'))
    }

    fn resolution(&self, i: usize, export: bool) -> Resolution {
        match (self.root.is_empty(), export) {
            (true, true) => (
                i,
                0.92,
                "JS/TS package export resolved through package.json exports",
            ),
            (false, true) => (
                i,
                0.91,
                "JS/TS workspace package export resolved through nested package.json",
            ),
            (true, false) => (
                i,
                0.9,
                "JS/TS package self-import resolved through package.json",
            ),
            (false, false) => (
                i,
                0.89,
                "JS/TS workspace package import resolved through nested package.json",
            ),
        }
    }
}

pub(super) type Resolution = (usize, f64, &'static str);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Import,
    Require,
}

#[derive(Clone, Copy)]
pub(super) enum Conditions<'a> {
    TypeScript(Option<&'a [String]>, Mode),
    Legacy(&'a [String]),
}

// A selected but unusable mapping stops package lookup. An explicit
// TypeScript paths mapping has already had its chance by then.
pub(super) enum Blocked {
    Explicit,
    Unavailable,
}

fn enabled(key: &str, conditions: &[String], mode: Mode) -> bool {
    matches!(key, "node" | "default")
        || matches!(
            (key, mode),
            ("import", Mode::Import) | ("require", Mode::Require)
        )
        || conditions.iter().any(|c| c == key)
}

// An absent file can fall through to another active branch of this same
// mapping. A JSON null is a match and blocks later conditions.
pub(super) fn active_target(
    value: &Value,
    conditions: Option<&[String]>,
    mode: Mode,
    lookup: &dyn Fn(&str) -> Option<usize>,
) -> Option<Result<usize, Blocked>> {
    let select = |branch| active_target(branch, conditions, mode, lookup);
    match value {
        Value::Object(entries) => entries
            .iter()
            .filter(|(key, _)| enabled(key, conditions.unwrap_or_default(), mode))
            .find_map(|(_, branch)| select(branch))
            .or_else(|| {
                // Prefer implementations to declarations. Preserve the known
                // package fallbacks for projects without customConditions,
                // but never revive an arbitrary inactive condition.
                ["module", "browser", "types"]
                    .iter()
                    .filter(|key| conditions.is_none() || **key == "types")
                    .filter_map(|key| entries.get(*key))
                    .find_map(select)
            }),
        Value::Array(entries) => {
            // An array may supply another alternative after null. If none
            // succeeds, distinguish an explicit block from absent files.
            let mut blocked = entries.is_empty();
            for entry in entries {
                match select(entry) {
                    Some(Ok(i)) => return Some(Ok(i)),
                    Some(Err(_)) => blocked = true,
                    None => {}
                }
            }
            blocked.then_some(Err(Blocked::Explicit))
        }
        Value::String(path) if !path.is_empty() => lookup(path).map(Ok),
        Value::Null | Value::String(_) => Some(Err(Blocked::Explicit)),
        _ => None,
    }
}

pub(super) fn target<'a>(value: &'a Value, conditions: &[String]) -> Option<&'a str> {
    match value {
        Value::String(s) => Some(s.trim()).filter(|s| !s.is_empty()),
        Value::Array(values) => values.iter().find_map(|v| target(v, conditions)),
        // Conditional exports and imports are ordered by the manifest.
        // customConditions only enables additional branches.
        Value::Object(m) => m
            .iter()
            .filter(|(key, _)| enabled(key, conditions, Mode::Import))
            .find_map(|(_, value)| target(value, conditions))
            .or_else(|| {
                ["module", "browser", "require"]
                    .iter()
                    .filter_map(|key| m.get(*key))
                    .find_map(|v| target(v, conditions))
            })
            // Declaration files describe types, not executable calls. Prefer
            // implementation targets and retain the existing last-resort
            // lookup for packages publishing only custom conditions.
            .or_else(|| {
                m.iter()
                    .filter(|(key, _)| *key != "types" && !key.starts_with('.'))
                    .find_map(|(_, v)| target(v, conditions))
            })
            .or_else(|| m.get("types").and_then(|v| target(v, conditions))),
        _ => None,
    }
}

fn lookup_export(
    exports: &Value,
    key: &str,
    conditions: Conditions<'_>,
    lookup: impl Fn(&str) -> Option<usize>,
) -> Result<Option<usize>, Blocked> {
    if exports
        .as_object()
        .is_some_and(|m| m.keys().any(|k| k.starts_with('.')))
    {
        js_maps::mapped(exports, key, conditions, lookup)
    } else if key == "." {
        match conditions {
            Conditions::Legacy(keys) => Ok(target(exports, keys).and_then(lookup)),
            Conditions::TypeScript(keys, mode) => {
                active_target(exports, keys, mode, &lookup).transpose()
            }
        }
    } else {
        Ok(None)
    }
}

pub fn clean(root: &str, module: &str) -> String {
    let mut parts = Vec::new();
    for piece in root.split('/').chain(module.split('/')) {
        match piece {
            "" | "." => {}
            ".." if parts.last().is_some_and(|s| *s != "..") => {
                parts.pop();
            }
            _ => parts.push(piece),
        }
    }
    parts.join("/")
}
// Keep file-level imports and the full call pass on the same module roots.
pub(super) fn go_roots(inv: &Inventory) -> HashMap<&str, &str> {
    inv.manifests
        .iter()
        .filter(|(path, _)| path.as_str() == "go.mod" || path.ends_with("/go.mod"))
        .filter_map(|(path, bytes)| {
            let (_, name) = crate::inventory::go_module(bytes)?;
            Some((directory(path), name))
        })
        .collect()
}

pub(super) fn go_package(roots: &HashMap<&str, &str>, dir: &str) -> Option<String> {
    let mut root = dir;
    loop {
        if let Some(module) = roots.get(root) {
            let sub = dir[root.len()..].trim_start_matches('/');
            return Some(if sub.is_empty() {
                module.to_string()
            } else {
                format!("{module}/{sub}")
            });
        }
        if root.is_empty() {
            return None;
        }
        root = directory(root);
    }
}

// Include both the line-based IMPORTS spelling and the expanded CALLS
// bindings. A crate item can bind to its enclosing module, including
// through a re-export. Tracking only the last path component misses that.
pub(crate) fn rust_import_names(content: &[u8]) -> std::collections::BTreeSet<String> {
    let text = String::from_utf8_lossy(content);
    let mut specs = std::collections::BTreeSet::new();
    for line in text.lines() {
        if let Some(c) = imports::rust_use_pattern().captures(line) {
            specs.insert(c[1].trim().to_owned());
        }
    }
    rust_bindings(&text, &mut |_, spec| {
        specs.insert(spec.to_owned());
    });
    specs
}

pub(crate) fn rust_targets<'a>(inv: &'a Inventory) -> impl Fn(&str, &str) -> Option<&'a str> {
    let registry = rust_modules::Registry::new(inv);
    move |path, spec| {
        registry
            .resolve(path, spec)
            .map(|i| inv.files[i].path.as_str())
    }
}

// Prefer non-test files, then native files, then inventory order. Cache
// validation must use exactly the same representative as IMPORTS.
pub(crate) fn go_targets(inv: &Inventory) -> HashMap<String, usize> {
    let roots = go_roots(inv);
    let mut go = HashMap::new();
    let priority = |f: &File| {
        (
            stem(&f.path).ends_with("_test"),
            f.import_extension.is_some(),
        )
    };
    for (i, f) in inv.files.iter().enumerate() {
        if f.path.ends_with(".go") || f.import_extension.as_deref() == Some(".go") {
            if let Some(key) = go_package(&roots, directory(&f.path)) {
                let key = crate::unicode::nfc(&key).into_owned();
                let old = go.entry(key).or_insert(i);
                if priority(f) < priority(&inv.files[*old]) {
                    *old = i;
                }
            }
        }
    }
    go
}

// A selective inventory may omit a manifest while retaining sources whose
// imports depend on it. The host supplies these as validated side inputs.
// Iterate them only for configuration lookups, never as graph endpoints.
pub(super) fn manifest_sources(inv: &Inventory) -> impl Iterator<Item = (&str, &[u8])> {
    inv.files
        .iter()
        .map(|f| (f.path.as_str(), f.content.as_slice()))
        .chain(
            inv.manifests
                .iter()
                .map(|(p, b)| (p.as_str(), b.as_slice())),
        )
}

impl<'a> Modules<'a> {
    // Keep stub-only declarations, but do not let a duplicate stub
    // displace an implementation in the workspace call and type indexes.
    // Build one temporary set per paired stub, not a scan per declaration.
    pub(super) fn workspace_symbols(&self, file: &'a File) -> impl Iterator<Item = &'a Symbol> {
        let implemented = file
            .path
            .strip_suffix(".pyi")
            .and_then(|stem| self.file(&format!("{stem}.py")))
            .map(|source| {
                source
                    .symbols
                    .iter()
                    .filter(|s| !s.local)
                    .map(|s| (&s.qualified_name, &s.kind))
                    .collect::<HashSet<_>>()
            });
        file.symbols.iter().filter(move |s| {
            !implemented
                .as_ref()
                .is_some_and(|known| known.contains(&(&s.qualified_name, &s.kind)))
        })
    }

    pub(super) fn python_module_exists(&self, spec: &str) -> bool {
        self.python_suffixes
            .contains(spec.replace('.', "/").as_str())
    }

    /// Whether an absolute import of `spec` can mean a module of the
    /// repository. One inside a package, such as `redis/typing.py`, is never
    /// imported by its last name alone.
    pub(super) fn python_absolute_exists(&self, spec: &str) -> bool {
        self.python_module_exists(spec) && (spec.contains('.') || self.python_tops.contains(spec))
    }

    pub(super) fn full(&self) -> bool {
        self.inv.full
    }

    pub(super) fn scope_timeout_us(&self) -> Option<u64> {
        self.inv.scope_timeout.as_ref().map(|(micros, _)| *micros)
    }

    pub fn new(inv: &'a Inventory) -> Self {
        let mut local = structure::Index::default();
        let type_imports = type_imports::Index::new(inv);
        let mut this = Self {
            local: Default::default(),
            declared: HashMap::new(),
            pubspecs: HashMap::new(),
            inv,
            ocaml_types: Default::default(),
            go: go_targets(inv),
            go_aliases: HashMap::new(),
            packages_by_name: packages::Packages::new(inv, &type_imports),
            python: python_modules::Registry::new(inv),
            python_exports: HashMap::new(),
            shell_sites: HashMap::new(),
            shell_defines: HashMap::new(),
            #[cfg(test)]
            shell_evaluations: Default::default(),
            python_suffixes: HashSet::new(),
            python_tops: HashSet::new(),
            csharp: csharp::Registry::new(inv, &type_imports),
            type_imports,
            rust: rust_modules::Registry::new(inv),
            js_maps: js_maps::Maps::new(inv),
            javascript: HashMap::new(),
            packages: Vec::new(),
            exports: HashMap::new(),
            reexports: HashMap::new(),
            named_exports: HashMap::new(),
            local_exports: HashMap::new(),
        };
        for (i, f) in inv.files.iter().enumerate() {
            local.push_file(&f.path, i);
            if f.import_extension.as_deref() == Some(".go") && !stem(&f.path).ends_with("_test") {
                this.go_aliases
                    .entry(directory(&f.path))
                    .or_default()
                    .push(&f.path);
            }
            if f.module_sites.as_ref().is_some_and(|s| s.shell.is_some()) {
                this.shell_sites.insert(i, Default::default());
                this.shell_defines.insert(i, Default::default());
            }
            if f.language == "Python" && !f.skip {
                this.python_exports.insert(i, Default::default());
            }
            if matches!(f.language.as_str(), "Perl" | "Elixir") {
                for s in f.symbols.iter().filter(|s| s.kind == "module") {
                    this.declared
                        .entry((&f.language, &s.qualified_name))
                        .and_modify(|prev| {
                            if *prev != Some(i) {
                                *prev = None
                            }
                        })
                        .or_insert(Some(i));
                }
            }
            // Strict dotted Python calls accept any source root. Index
            // borrowed suffixes once instead of rescanning all repository
            // paths for each "from pkg import sub" binding.
            if let Some(path) = f.python_import_stem() {
                if f.import_extension.is_some() {
                    local.push_python_alias(path, i);
                }
                for mut key in std::iter::once(path).chain(path.strip_suffix("/__init__")) {
                    this.python_suffixes.insert(key);
                    while let Some((_, rest)) = key.split_once('/') {
                        this.python_suffixes.insert(rest);
                        key = rest;
                    }
                }
            }
            if js(&f.language) {
                // Import maps and tsconfig paths may name the actual custom
                // file, even when its extensionless name has a native match.
                if f.import_extension.is_some() {
                    this.javascript.insert(&f.path, i);
                }
                let key = if matches!(f.language.as_str(), "Vue" | "Svelte" | "Astro") {
                    f.path.as_str()
                } else {
                    stem(&f.path)
                };
                for name in std::iter::once(key).chain(key.strip_suffix("/index")) {
                    let selected = this.javascript.entry(name).or_insert(i);
                    if inv.files[*selected].import_extension.is_some()
                        && f.import_extension.is_none()
                    {
                        *selected = i;
                    }
                }
            }
        }
        for path in inv.files.iter().filter_map(|f| f.python_import_stem()) {
            let path = path.strip_suffix("/__init__").unwrap_or(path);
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            let package = format!("{dir}/__init__");
            if dir.is_empty() || !this.python_suffixes.contains(package.as_str()) {
                this.python_tops.insert(name);
            }
        }
        // A committed symlink to a listed file resolves to that file, so an
        // import through the link names the target. Links to anything else
        // were never sent.
        for (alias, target) in &inv.aliases {
            let Some(i) = local.file(target) else {
                continue;
            };
            local.push_file(alias, i);
            let f = &inv.files[i];
            if js(&f.language) {
                let key = if matches!(f.language.as_str(), "Vue" | "Svelte" | "Astro") {
                    alias.as_str()
                } else {
                    stem(alias)
                };
                this.javascript.entry(key).or_insert(i);
                if let Some(root) = key.strip_suffix("/index") {
                    this.javascript.entry(root).or_insert(i);
                }
            }
        }
        // Use the very same path and alias index for IMPORTS and for the
        // C++ using declarations made visible by each parsed include.
        this.local = Arc::new(local);
        this.type_imports
            .cpp
            .set_paths(&inv.files, this.local.clone());
        for (path, content) in manifest_sources(inv) {
            if path == "pubspec.yaml" || path.ends_with("/pubspec.yaml") {
                // A nested pubspec starts a new package even if its name
                // cannot be read. Never fall through to the parent's lib/.
                let name = std::str::from_utf8(content).ok().and_then(|text| {
                    re!(r#"(?m)^name:[ \t]*['"]?([a-zA-Z_][a-zA-Z_0-9]*)['"]?[ \t]*(?:#.*)?\r?$"#)
                        .captures(text)?.get(1).map(|v|v.as_str())
                }).unwrap_or("");
                this.pubspecs.insert(directory(path), name);
            }
            if path == "package.json" || path.ends_with("/package.json") {
                let mut v = serde_json::from_slice::<Value>(content).unwrap_or_default();
                let root = directory(path);
                if !root.is_empty() {
                    this.js_maps.add_imports(root, &mut v);
                }
                if let Some(name) = v
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    this.packages.push(Package {
                        root: root.to_owned(),
                        name: name.to_owned(),
                        // A null field supplies no export map. Null entries
                        // inside a map still block their selected targets.
                        exports: v
                            .get_mut("exports")
                            .filter(|v| !v.is_null())
                            .map(Value::take),
                    });
                }
            }
        }
        this.packages
            .sort_by(|a, b| (&a.name, &a.root).cmp(&(&b.name, &b.root)));
        for (i, file) in inv
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| js(&f.language))
        {
            let source = String::from_utf8_lossy(&file.content);
            if !source.contains("export") {
                continue;
            }
            let defaults = source.contains("default") || source.contains("module");
            let local_lists = defaults || source.contains(" as");
            if !local_lists && !source.contains("from") {
                continue;
            }
            // Use one byte-preserving mask for declarations, CommonJS
            // assignments and export lists. Quoted module paths still come
            // from the original source at the same offsets.
            let code = resolver::masked(&source);
            if let Some((name, _)) = crate::syntax::anonymous_default(&file.path, code.as_bytes()) {
                this.local_exports
                    .entry(i)
                    .or_default()
                    .insert("default".into(), name.to_owned());
            } else if defaults {
                let name = re!(
                    r"(?m)(?:^|[;}])\s*(?:export\s+default\s+|(?:module\s*\.\s*exports(?:\s*\.\s*default)?|exports\s*\.\s*default)\s*=\s*)(?:async\s+)?(?:function\s*\*?|class)\s+([A-Za-z_$][\w$]*)"
                ).captures(&code).and_then(|m| m.get(1)).or_else(|| {
                    // Only balanced parentheses around a single identifier are transparent.
                    let m = re!(
                        r"(?m)(?:^|[;}])\s*(?:export\s+default\b\s*|(?:module\s*\.\s*exports(?:\s*\.\s*default)?|exports\s*\.\s*default)\s*=\s*)((?:\(\s*)*)([A-Za-z_$][\w$]*)((?:\s*\))*)[ \t\r]*(?:;|$)"
                    ).captures(&code)?;
                    if m[1].matches('(').count() != m[3].matches(')').count() {
                        return None;
                    }
                    m.get(2)
                });
                if let Some(name) = name {
                    this.local_exports
                        .entry(i)
                        .or_default()
                        .insert("default".into(), name.as_str().to_owned());
                }
            }
            // Local lists map a public name to a declaration in the same file.
            if local_lists {
                for list in local_export_lists(&code) {
                    for item in list.split(',') {
                        let mut parts = item.split_whitespace();
                        if let (Some(local), Some("as"), Some(public), None) =
                            (parts.next(), parts.next(), parts.next(), parts.next())
                        {
                            if local != "type" {
                                this.local_exports
                                    .entry(i)
                                    .or_default()
                                    .entry(public.to_owned())
                                    .and_modify(String::clear)
                                    .or_insert_with(|| local.to_owned());
                            }
                        }
                    }
                }
            }
            for cap in
                re!(r#"(?m)(?:^|[;}])\s*(export)\s+(?:type\s+)?(?:\{([^}]*)\}|\*(?:\s+as\s+([A-Za-z_$][\w$]*))?)\s*from\s*['"]([^'"]+)['"]"#)
                    .captures_iter(&source)
            {
                if !code
                    .get(cap.get(1).unwrap().range())
                    .is_some_and(|text| text == "export")
                {
                    continue;
                }
                this.reexports.entry(&file.path).or_default().push(cap[4].to_owned());
                let Some((to, ..)) = this.resolve(&file.path, &cap[4]) else {
                    continue;
                };
                let entries = this.exports.entry(i).or_default();
                if let Some(namespace)=cap.get(3) {
                    this.named_exports.entry(i).or_default().entry(namespace.as_str().into()).or_default().push((to,"*".into()));
                } else if let Some(names) = cap.get(2) {
                    let Some(names) = code.get(names.range()) else {
                        continue;
                    };
                    for item in names.split(',') {
                        let (original, local) = imports::names(item);
                        this.named_exports
                            .entry(i)
                            .or_default()
                            .entry(local.to_owned())
                            .or_default()
                            .push((to, original.to_owned()));
                        for name in [original, local] {
                            if !name.is_empty() {
                                entries.entry(name.to_owned()).or_default().push(to);
                            }
                        }
                    }
                } else {
                    entries.entry("*".to_owned()).or_default().push(to);
                }
            }
        }
        this
    }

    pub(super) fn has_export_map(&self, spec: &str) -> bool {
        self.packages
            .iter()
            .any(|pkg| pkg.exports.is_some() && pkg.subpath(spec).is_some())
    }

    // Direct imports and private aliases use the same package exports.
    // Resolve only known package names here, without recursing into aliases.
    fn resolve_package(
        &self,
        conditions: Conditions<'_>,
        spec: &str,
        eligible: impl Fn(&usize) -> bool,
    ) -> Result<Option<Resolution>, Blocked> {
        for pkg in &self.packages {
            let Some(rest) = pkg.subpath(spec) else {
                continue;
            };
            let module = rest.strip_prefix('/').unwrap_or("index");
            if let Some(exports) = &pkg.exports {
                let key = format!(".{rest}");
                let project = matches!(conditions, Conditions::TypeScript(..));
                let resolve = |target: &str| {
                    if !project {
                        return self.javascript_target(pkg, target).filter(&eligible);
                    }
                    let relative = js_maps::package_relative(target)?;
                    let path = clean(&pkg.root, relative);
                    js_maps::package_file(
                        &path,
                        |file| self.local.file(file),
                        |name| self.javascript.get(name).copied(),
                    )
                };
                match lookup_export(exports, &key, conditions, resolve) {
                    Ok(Some(i)) => return Ok(Some(pkg.resolution(i, true))),
                    Err(Blocked::Explicit) => return Err(Blocked::Explicit),
                    _ if project => {
                        // Only an active export can admit the ordinary package
                        // entry. Keep the same precedence as a package without
                        // exports, after exhausting concrete targets.
                        let entry = self.javascript_target(pkg, module);
                        let fallback = |target: &str| {
                            entry.filter(|&i| {
                                self.js_maps.allows_package_entry(
                                    &pkg.root,
                                    rest,
                                    target,
                                    &self.inv.files[i].path,
                                    |path| self.local.file(path).is_some(),
                                )
                            })
                        };
                        if let Some(i) = lookup_export(exports, &key, conditions, fallback)? {
                            return Ok(Some(pkg.resolution(i, false)));
                        }
                        return Err(Blocked::Unavailable);
                    }
                    _ => {}
                }
            }
            if let Some(i) = self.javascript_target(pkg, module).filter(&eligible) {
                return Ok(Some(pkg.resolution(i, false)));
            }
        }
        Ok(None)
    }

    fn javascript_target(&self, pkg: &Package, module: &str) -> Option<usize> {
        let module = module.trim().strip_prefix("./").unwrap_or(module);
        if matches!(extension(module), "mjs" | "cjs" | "mts" | "cts") {
            let target = clean(&pkg.root, module);
            return self
                .local
                .file(&target)
                .or_else(|| match extension(module) {
                    "mjs" => self.local.file(&format!("{}.mts", stem(&target))),
                    "cjs" => self.local.file(&format!("{}.cts", stem(&target))),
                    _ => None,
                });
        }
        let module = if matches!(extension(module), "js" | "jsx" | "ts" | "tsx" | "ets") {
            stem(module)
        } else {
            module
        };
        self.javascript
            .get(clean(&pkg.root, module).as_str())
            .or_else(|| {
                if pkg.root.is_empty() {
                    None
                } else {
                    self.javascript
                        .get(clean(&pkg.root, &format!("src/{module}")).as_str())
                }
            })
            .copied()
    }

    // Whether a JVM file in this repository declares the package.
    pub fn jvm_package(&self, name: &str) -> bool {
        self.packages_by_name.jvm_package(name)
    }

    // PHP searches the include path, then the including file's directory.
    // Without a configured include path, try that directory, then the root.
    // A ./ or ../ path is relative to the including file only.
    fn php_include(&self, path: &str, spec: &str) -> Option<usize> {
        let spec = spec.trim();
        let lower = spec.to_ascii_lowercase();
        if !spec.contains('/')
            && ![".php", ".inc", ".phtml"]
                .iter()
                .any(|e| lower.ends_with(e))
        {
            return None;
        }
        if spec.contains("://") || spec.starts_with('/') {
            return None;
        }
        let near = self.local.file(&clean(directory(path), spec));
        if spec.starts_with("./") || spec.starts_with("../") {
            return near;
        }
        near.or_else(|| self.local.file(&clean("", spec)))
    }

    // The file declaring a C# type, else the namespace of that name.
    pub(super) fn csharp_type(&self, spec: &str) -> Option<(usize, f64, &'static str)> {
        self.csharp
            .resolve_type(spec)
            .or_else(|| self.csharp.resolve(spec))
    }

    // The local file of the Rust module that a whole path names, if any.
    pub(super) fn rust_module(&self, path: &str, spec: &str) -> Option<usize> {
        self.rust.module(path, spec)
    }

    // The crate and module path of a Rust file.
    pub(super) fn rust_place(&self, path: &str) -> Option<(String, Vec<String>)> {
        self.rust.place(path)
    }

    // The package of this repository a Rust path's first segment names.
    pub(super) fn rust_crate(&self, path: &str, head: &str) -> Option<String> {
        self.rust.crate_named(path, head)
    }

    // The Rust files of this repository.
    pub(super) fn rust_files(&self) -> impl Iterator<Item = &'a File> {
        self.inv.files.iter().filter(|f| f.language == "Rust")
    }

    // Whether a Rust path's first segment names a package of this
    // repository, even one several manifests declare.
    pub(super) fn rust_declares_crate(&self, path: &str, head: &str) -> bool {
        self.rust.declares_crate(path, head)
    }

    // Files a PHP source includes. Their functions are global once loaded.
    // Includes are followed transitively, with cycle detection and a bound,
    // so a namespaced function loaded through another file is not missed.
    pub(super) fn php_included(&self, f: &File) -> Vec<usize> {
        let mut found = vec![];
        let mut seen = HashSet::new();
        let mut queue = vec![(f.path.as_str(), f.content.as_slice())];
        while let Some((path, content)) = queue.pop() {
            if found.len() >= 256 {
                break;
            }
            for spec in imports::php_includes(&String::from_utf8_lossy(content)) {
                let Some(i) = self.php_include(path, &spec) else {
                    continue;
                };
                let file = &self.inv.files[i];
                if file.path != f.path && seen.insert(i) {
                    found.push(i);
                    queue.push((file.path.as_str(), file.content.as_slice()));
                }
            }
        }
        found.sort_unstable();
        found
    }

    pub fn resolve(&self, path: &str, spec: &str) -> Option<Resolution> {
        let suffix = self
            .file(path)
            .map_or_else(|| extension(path), File::import_suffix);
        self.resolve_in(path, spec, self.js_maps.static_mode(path, suffix))
    }

    pub(super) fn resolve_in(&self, path: &str, spec: &str, mode: Mode) -> Option<Resolution> {
        let importer = self.local.file(path).map(|i| &self.inv.files[i]);
        let alias = importer.and_then(|f| f.import_extension.as_deref());
        let ext = alias
            .and_then(|s| s.strip_prefix('.'))
            .unwrap_or_else(|| extension(path));
        if ext.eq_ignore_ascii_case("razor") || ext.eq_ignore_ascii_case("cshtml") {
            return self.csharp.resolve(spec);
        }
        if let Some(f) = importer.filter(|f| f.module_sites.is_some()) {
            return self
                .module_file(f, spec)
                .filter(|&i| self.inv.files[i].path != path)
                .map(|i| (i, 0.9, "module reference resolved to local file"));
        }
        if let Some(i) = self.local.import_as(path, spec, alias) {
            return Some((i, 0.95, "relative import resolved to local file"));
        }
        // Match extensionless imports of an aliased script only after the
        // standard resolver has tried every native candidate.
        if js_import_extension(ext) && (spec.starts_with("./") || spec.starts_with("../")) {
            let key = clean(directory(path), spec);
            if let Some(&i) = self.javascript.get(key.as_str()) {
                if self.inv.files[i].import_extension.is_some() {
                    return Some((i, 0.95, "relative import resolved to local file"));
                }
            }
        }
        let different = |&i: &usize| self.inv.files[i].path != path;
        if ext == "php" {
            if let Some(i) = self.php_include(path, spec).filter(different) {
                return Some((i, 0.9, "PHP include resolved to local file"));
            }
        }
        match ext {
            "java" | "kt" | "kts" | "scala" | "sc" | "php" => self
                .packages_by_name
                .resolve(ext, spec)
                .filter(|(i, _, _)| different(i)),
            "py" | "pyi" if !spec.starts_with('.') => self
                .python
                .resolve(self.inv, path, spec)
                .or_else(|| {
                    if self.in_python_package(path) {
                        return None;
                    }
                    let sibling = clean(directory(path), &spec.replace('.', "/"));
                    self.python
                        .resolve(self.inv, path, &sibling.replace('/', "."))
                })
                .filter(|(i, _, _)| different(i)),
            "cs" => self.csharp.resolve(spec).filter(|(i, _, _)| different(i)),
            "rs" => self.rust.resolve(path, spec).filter(different).map(|i| {
                (
                    i,
                    0.88,
                    "Rust crate import resolved through local module files",
                )
            }),
            "go" => self
                .go
                .get(crate::unicode::nfc(spec.trim()).as_ref())
                .copied()
                .filter(different)
                .map(|i| (i, 0.93, "Go module import resolved through go.mod")),
            _ if js_import_extension(ext) && !spec.starts_with('.') => {
                // Other importers retain the repository-root package settings.
                let project = importer
                    .filter(|f| f.language == "TypeScript")
                    .map(|_| mode);
                // A TypeScript self-target ends selection, including through a
                // private alias. Only legacy lookups skip it as a candidate.
                let eligible = |i: &usize| project.is_some() || different(i);
                let selected = self.js_maps.resolve(
                    path,
                    project,
                    spec,
                    |key| {
                        self.javascript
                            .get(key)
                            .or_else(|| self.javascript.get(format!("{key}.vue").as_str()))
                            .copied()
                            .filter(eligible)
                    },
                    |file| self.local.file(file).filter(eligible),
                    |name, conditions| self.resolve_package(conditions, name, eligible),
                );
                selected.filter(|(i, ..)| different(i))
            }
            _ => None,
        }
    }

    pub(super) fn in_python_package(&self, path: &str) -> bool {
        let dir = directory(path);
        ["__init__.py", "__init__.pyi"]
            .iter()
            .any(|name| self.local.file(&clean(dir, name)).is_some())
    }

    fn scan_python_module(
        &self,
        i: usize,
        sites: bool,
    ) -> (PythonExports, crate::syntax::python_scopes::Scopes) {
        let file = &self.inv.files[i];
        let mut exports = HashMap::new();
        let content = String::from_utf8_lossy(&file.content);
        let mut scopes = crate::syntax::python_scopes::Scopes::with_module_bindings(
            &content,
            &file.symbols,
            sites,
            |public, at, binding| {
                use crate::syntax::python_scopes::Binding;
                let target = match binding {
                    Binding::Module(_) => PythonBinding::OpaqueImport,
                    // "from . import util" exposes the submodule itself.
                    Binding::Import((member, ".")) if public == member => return,
                    Binding::Import((member, module)) => match self.resolve(&file.path, module) {
                        Some((to, ..)) => PythonBinding::Forward(to, member.to_owned()),
                        // A local suffix with multiple possible roots is
                        // unresolved, but it is not a third-party export.
                        None if !module.starts_with('.') && !self.python_module_exists(module) => {
                            PythonBinding::External(module.to_owned(), member.to_owned())
                        }
                        None => PythonBinding::OpaqueImport,
                    },
                    _ => PythonBinding::Defined,
                };
                exports.insert(public.to_owned(), (at, target));
            },
        );
        let stars = scopes
            .stars
            .drain(..)
            .filter_map(|(at, spec)| self.resolve(&file.path, &spec).map(|r| (at, r.0)))
            .collect();
        (
            PythonExports {
                names: exports,
                stars,
                all: scopes.all.take(),
            },
            scopes,
        )
    }

    // Call resolution consumes each scope when it reaches the file. Other
    // indexes (notably signatures) only need exports for queried modules.
    pub(super) fn python_initializers(
        &self,
        sites: bool,
    ) -> HashMap<usize, crate::syntax::python_scopes::Scopes> {
        let mut initializers = HashMap::new();
        for (&i, slot) in &self.python_exports {
            // Ordinary modules are queried lazily. Do not hold the call
            // scopes of every Python file in memory at the same time.
            if !stem(self.path(i)).ends_with("/__init__") {
                continue;
            }
            slot.get_or_init(|| {
                let (exports, scopes) = self.scan_python_module(i, sites);
                initializers.insert(i, scopes);
                exports
            });
        }
        initializers
    }

    fn python_bindings(&self, i: usize) -> Option<&PythonExports> {
        Some(
            self.python_exports
                .get(&i)?
                .get_or_init(|| self.scan_python_module(i, false).0),
        )
    }

    pub(super) fn python_attribute(&self, i: usize, name: &str) -> bool {
        // Only a package initializer can shadow an importable child module.
        stem(self.path(i)).ends_with("/__init__")
            && self
                .python_bindings(i)
                .is_some_and(|exports| exports.names.contains_key(name))
    }

    // Follow explicit imports and package re-exports, then require the
    // module's final binding to be the function declaration itself.
    pub(super) fn python_function(
        &self,
        path: &str,
        module: &str,
        member: &str,
    ) -> Option<&'a Symbol> {
        let (start, ..) = self.resolve(path, module)?;
        let PythonOrigin::Local(target, name) = self.python_export(start, member)? else {
            return None;
        };
        let (at, _) = self.python_bindings(target)?.names.get(name)?;
        self.inv.files[target].symbols.iter().find(|s| {
            s.kind == "function"
                && s.name == name
                && !s.local
                && s.container_id.is_empty()
                && (s.source_start_byte..s.source_end_byte).contains(at)
        })
    }

    pub(super) fn python_origin(
        &self,
        path: &str,
        module: &str,
        name: &str,
    ) -> Option<(&'a str, &str)> {
        let (start, ..) = self.resolve(path, module)?;
        match self.python_export(start, name)? {
            PythonOrigin::Local(target, member) if target != start || member != name => {
                Some((self.path(target), member))
            }
            _ => None,
        }
    }

    // An absent name in a local module is not an external call. An explicit
    // import of a third-party name, however, carries its upstream spelling.
    pub(super) fn python_external<'s>(
        &'s self,
        path: &str,
        module: &'s str,
        name: &'s str,
    ) -> Option<(&'s str, &'s str)> {
        let Some((start, ..)) = self.resolve(path, module) else {
            return Some((module, name));
        };
        match self.python_export(start, name)? {
            PythonOrigin::External(module, member) => Some((module, member)),
            _ => None,
        }
    }

    // A wildcard can expose a renamed constant from any module along
    // the chain. Collect candidate spellings once per file. python_export
    // still checks visibility, ambiguity and binding order at each use.
    pub(super) fn python_constant_aliases(&self, path: &str) -> HashSet<String> {
        let mut aliases = HashSet::new();
        let mut seen = HashSet::new();
        let mut pending = Vec::from_iter(self.local.file(path));
        while let Some(i) = pending.pop() {
            if !seen.insert(i) {
                continue;
            }
            let Some(exports) = self.python_bindings(i) else {
                continue;
            };
            for (name, (_, binding)) in &exports.names {
                if matches!(binding, PythonBinding::Forward(..)) {
                    aliases.insert(name.clone());
                }
            }
            pending.extend(exports.stars.iter().map(|&(_, target)| target));
        }
        aliases
    }

    // The import scanner identifies the module, but a later assignment
    // or declaration may have replaced the receiver in the module frame.
    pub(super) fn python_receiver_rebound(&self, path: &str, name: &str) -> bool {
        self.local
            .file(path)
            .and_then(|i| self.python_bindings(i))
            .and_then(|exports| exports.names.get(name))
            .is_some_and(|(_, binding)| matches!(binding, PythonBinding::Defined))
    }

    // A read in a function sees the final module binding, even when an
    // import and an assignment in that module have the same spelling.
    pub(super) fn python_value(&self, path: &str, name: &str) -> Option<(&'a str, &str)> {
        match self.python_export(self.local.file(path)?, name)? {
            PythonOrigin::Local(target, member) => Some((self.path(target), member)),
            PythonOrigin::External(..) => None,
        }
    }

    fn python_export(&self, start: usize, name: &str) -> Option<PythonOrigin<'_>> {
        let first = self.python_bindings(start)?;
        if first.stars.is_empty() {
            let (key, (_, binding)) = first.names.get_key_value(name)?;
            if matches!(binding, PythonBinding::OpaqueImport) {
                return None;
            }
            if matches!(binding, PythonBinding::Defined) {
                return Some(PythonOrigin::Local(start, key));
            }
        }
        // Postorder without recursion. A pending entry breaks cycles, and
        // completed entries let diamond branches reuse the same result.
        let mut work = vec![(start, name, false)];
        let mut results = HashMap::new();
        while let Some((i, member, finish)) = work.pop() {
            let Some(exports) = self.python_bindings(i) else {
                continue;
            };
            let binding = exports.names.get_key_value(member);
            let stars = exports.stars.iter().filter_map(|&(at, to)| {
                if binding.is_some_and(|(_, (explicit, _))| *explicit >= at) {
                    return None;
                }
                let source = self.python_bindings(to)?;
                source
                    .all
                    .as_ref()
                    .map_or_else(
                        || !member.starts_with('_'),
                        |all| all.iter().any(|s| s == member),
                    )
                    .then_some(to)
            });
            if !finish {
                if results.contains_key(&(i, member)) {
                    continue;
                }
                results.insert((i, member), None);
                work.push((i, member, true));
                if let Some((_, (_, PythonBinding::Forward(to, original)))) = binding {
                    work.push((*to, original.as_str(), false));
                }
                work.extend(stars.map(|to| (to, member, false)));
                continue;
            }
            // Later wildcard imports replace an explicit name only if they
            // export it. Do not guess between competing wildcard providers.
            let mut result = None;
            for to in stars {
                if let Some(target) = results.get(&(to, member)).copied().flatten() {
                    if result.replace(target).is_some_and(|prev| prev != target) {
                        return None;
                    }
                }
            }
            let origin = result.or_else(|| match binding? {
                (_, (_, PythonBinding::OpaqueImport)) => None,
                (key, (_, PythonBinding::Defined)) => Some(PythonOrigin::Local(i, key.as_str())),
                (_, (_, PythonBinding::Forward(to, original))) => {
                    results.get(&(*to, original.as_str())).copied().flatten()
                }
                (_, (_, PythonBinding::External(module, original))) => {
                    Some(PythonOrigin::External(module, original))
                }
            });
            results.insert((i, member), origin);
        }
        results.remove(&(start, name)).flatten()
    }

    pub(super) fn local_export(&self, i: usize, name: &str) -> Option<&str> {
        self.local_exports
            .get(&i)?
            .get(name)
            .filter(|s| !s.is_empty())
            .map(String::as_str)
    }

    pub(super) fn named_export(&self, i: usize, name: &str) -> Option<(usize, &str)> {
        let [(target, original)] = self.named_exports.get(&i)?.get(name)?.as_slice() else {
            return None;
        };
        Some((*target, original))
    }
    pub(super) fn default_binding(&self, path: &str) -> Option<&str> {
        self.local_export(self.local.file(path)?, "default")
    }
    pub(super) fn js_symbols(&self, path: &str) -> &'a [Symbol] {
        self.local
            .file(path)
            .map_or(&[], |i| self.inv.files[i].symbols.as_slice())
    }
    pub(super) fn js_source(&self, path: &str) -> Option<&str> {
        // This path is already resolved. A stem may name a different sibling.
        self.local.file(path).map(|i| self.source(i))
    }
    pub(super) fn index(&self, path: &str) -> Option<usize> {
        self.local.file(path)
    }
    pub(super) fn file(&self, path: &str) -> Option<&'a File> {
        self.inv.files.get(self.local.file(path)?)
    }
    pub(super) fn source(&self, i: usize) -> &str {
        std::str::from_utf8(&self.inv.files[i].content).unwrap_or_default()
    }
    pub(super) fn php_function(&self, spec: &str) -> Option<&'a Symbol> {
        let (file, symbol) = self.packages_by_name.php_function(spec)?;
        Some(&self.inv.files[file].symbols[symbol])
    }
    pub(super) fn php_bare_function(&self, namespace: &str, name: &str) -> Option<&'a Symbol> {
        let (file, symbol) = self.packages_by_name.php_bare_function(namespace, name)?;
        Some(&self.inv.files[file].symbols[symbol])
    }
    pub fn path(&self, i: usize) -> &'a str {
        &self.inv.files[i].path
    }
    pub fn id(&self, i: usize) -> &'a str {
        &self.inv.files[i].id
    }
    pub fn follow(&self, i: usize, name: &str, depth: usize, seen: &mut HashSet<&'a str>) {
        if depth > 8 || !seen.insert(self.path(i)) {
            return;
        }
        // The package representative supplies the IMPORTS edge. Native
        // siblings match by .go suffix, aliased siblings by their real paths.
        if !self.go_aliases.is_empty() && self.inv.files[i].import_suffix() == "go" {
            if let Some(paths) = self.go_aliases.get(directory(self.path(i))) {
                seen.extend(paths);
            }
        }
        let Some(exports) = self.exports.get(&i) else {
            return;
        };
        if let Some(list) = exports.get(name) {
            for &j in list {
                self.follow(j, name, depth + 1, seen);
            }
        }
        if name != "*" {
            if let Some(list) = exports.get("*") {
                for &j in list {
                    self.follow(j, "*", 1, seen);
                }
            }
        }
    }
}

#[test]
fn python_exports_only_scan_requested_packages_outside_call_resolution() {
    let inv = Inventory {
        files: ["pkg/__init__.py", "other/__init__.pyi"]
            .into_iter()
            .map(|path| File {
                path: path.into(),
                language: "Python".into(),
                content: b"value = 1\n".to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let modules = Modules::new(&inv);
    assert!(modules
        .python_exports
        .values()
        .all(|slot| slot.get().is_none()));
    assert!(modules.python_attribute(0, "value"));
    assert!(modules.python_exports[&0].get().is_some());
    assert!(modules.python_exports[&1].get().is_none());

    let calls = Modules::new(&inv);
    assert_eq!(calls.python_initializers(false).len(), 2);
    assert!(calls
        .python_exports
        .values()
        .all(|slot| slot.get().is_some()));
}

#[cfg(test)]
mod alias_tests {
    use crate::model::*;

    fn imports(aliases: &[(&str, &str)]) -> Vec<String> {
        let mut inv = Inventory::default();
        for (path, src) in [
            (
                "app.ts",
                "import { target } from \"./pkg/link\";\nexport function use() { return target() }\n",
            ),
            ("src/real.ts", "export function target() { return 1 }\n"),
        ] {
            inv.files.push(File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "TypeScript".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        inv.aliases = aliases
            .iter()
            .map(|(link, target)| (link.to_string(), target.to_string()))
            .collect();
        crate::populate_with_options(&mut inv, 1, false);
        let mut out = vec![];
        super::super::resolve(&inv, &mut |r| {
            if r.kind == "IMPORTS" {
                out.push(r.to_id)
            }
        });
        out
    }

    #[test]
    fn symlink_alias_keeps_c_include_suffix_unambiguous() {
        let mut inv = Inventory::default();
        for (path, language, src) in [
            ("src/include/foo.h", "C", "int foo(void);\n"),
            (
                "main.c",
                "C",
                "#include <include/foo.h>\nint main(void) { return foo(); }\n",
            ),
        ] {
            inv.files.push(File {
                id: format!("file:{path}"),
                path: path.into(),
                language: language.into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        inv.aliases
            .insert("mirror/include/foo.h".into(), "src/include/foo.h".into());
        crate::populate_with_options(&mut inv, 1, false);
        let mut out = vec![];
        super::super::resolve(&inv, &mut |r| {
            if r.kind == "IMPORTS" {
                out.push(r.to_id)
            }
        });
        assert_eq!(out, ["file:src/include/foo.h"]);
    }

    #[test]
    fn symlink_alias_resolves_import_to_target() {
        assert_eq!(
            imports(&[("pkg/link.ts", "src/real.ts")]),
            ["file:src/real.ts"]
        );
        // Control: without the alias the import names no file.
        assert_eq!(imports(&[]), ["external:import:./pkg/link"]);
        // An alias to a file that was not sent resolves nothing.
        assert_eq!(
            imports(&[("pkg/link.ts", "src/missing.ts")]),
            ["external:import:./pkg/link"]
        );
    }
}
