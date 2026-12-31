//! JS and TS package lookup, local exports and re-export chains.
use super::*;
use serde_json::Value;
// Scan masked source at statement boundaries. Re-exports with a following
// "from" cannot make a same-named private declaration visible.
pub(in crate::edges) fn local_export_lists(code: &str) -> impl Iterator<Item = &str> {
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

pub(super) struct Package {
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

#[derive(Clone, Copy)]
pub(in crate::edges) enum Conditions<'a> {
    TypeScript(Option<&'a [String]>, Mode),
    Legacy(&'a [String]),
}

// A selected but unusable mapping stops package lookup. An explicit
// TypeScript paths mapping has already had its chance by then.
pub(in crate::edges) enum Blocked {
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
pub(in crate::edges) fn active_target(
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

pub(in crate::edges) fn target<'a>(value: &'a Value, conditions: &[String]) -> Option<&'a str> {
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

impl<'a> Modules<'a> {
    pub(in crate::edges) fn has_export_map(&self, spec: &str) -> bool {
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

    pub(in crate::edges) fn local_export(&self, i: usize, name: &str) -> Option<&str> {
        self.local_exports
            .get(&i)?
            .get(name)
            .filter(|s| !s.is_empty())
            .map(String::as_str)
    }

    pub(in crate::edges) fn named_export(&self, i: usize, name: &str) -> Option<(usize, &str)> {
        let [(target, original)] = self.named_exports.get(&i)?.get(name)?.as_slice() else {
            return None;
        };
        Some((*target, original))
    }
    pub(in crate::edges) fn default_binding(&self, path: &str) -> Option<&str> {
        self.local_export(self.local.file(path)?, "default")
    }
    pub(in crate::edges) fn js_symbols(&self, path: &str) -> &'a [Symbol] {
        self.local
            .file(path)
            .map_or(&[], |i| self.inv.files[i].symbols.as_slice())
    }
    pub(in crate::edges) fn js_source(&self, path: &str) -> Option<&str> {
        // This path is already resolved. A stem may name a different sibling.
        self.local.file(path).map(|i| self.source(i))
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
impl<'a> Modules<'a> {
    pub(super) fn index_javascript_path(&mut self, i: usize, path: &'a str) {
        let f = &self.inv.files[i];
        if js(&f.language) {
            let key = if matches!(f.language.as_str(), "Vue" | "Svelte" | "Astro") {
                path
            } else {
                stem(path)
            };
            // Import maps can name the actual custom file even when its
            // extensionless name has a native match.
            if f.import_extension.is_some() {
                self.javascript.insert(&f.path, i);
            }
            for name in std::iter::once(key).chain(key.strip_suffix("/index")) {
                let selected = self.javascript.entry(name).or_insert(i);
                if self.inv.files[*selected].import_extension.is_some()
                    && f.import_extension.is_none()
                {
                    *selected = i;
                }
            }
        }
    }
    pub(super) fn index_javascript_package(&mut self, path: &str, content: &[u8]) {
        if path == "package.json" || path.ends_with("/package.json") {
            let mut v = serde_json::from_slice::<Value>(content).unwrap_or_default();
            let root = directory(path);
            if !root.is_empty() {
                self.js_maps.add_imports(root, &mut v);
            }
            if let Some(name) = v
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                self.packages.push(Package {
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
    pub(super) fn index_javascript_exports(&mut self) {
        let inv = self.inv;
        self.packages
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
                self.local_exports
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
                    self.local_exports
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
                                self.local_exports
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
                let Some(module) = cap.get(1) else { continue; };
                if !code
                    .get(module.range())
                    .is_some_and(|text| text == "export")
                {
                    continue;
                }
                self.reexports.entry(&file.path).or_default().push(cap[4].to_owned());
                let Some((to, ..)) = self.resolve(&file.path, &cap[4]) else {
                    continue;
                };
                let entries = self.exports.entry(i).or_default();
                if let Some(namespace)=cap.get(3) {
                    self.named_exports.entry(i).or_default().entry(namespace.as_str().into()).or_default().push((to,"*".into()));
                } else if let Some(names) = cap.get(2) {
                    let Some(names) = code.get(names.range()) else {
                        continue;
                    };
                    for item in names.split(',') {
                        let (original, local) = imports::names(item);
                        self.named_exports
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
    }
    pub(super) fn javascript_import(
        &self,
        path: &str,
        spec: &str,
        mode: Mode,
        importer: Option<&File>,
    ) -> Option<Resolution> {
        let different = |&i: &usize| self.inv.files[i].path != path;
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
}
