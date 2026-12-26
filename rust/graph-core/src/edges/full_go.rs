//! Go composite literals and full-profile calls and field accesses.
//! Keep each tier's insertion order. The stream keeps the first edge per key.
use super::*;
use std::collections::BTreeSet;

const INTERFACE_FANOUT_CAP: usize = 8;

// Go reads an initial capital as exported, which a caseless letter never is,
// so this resolver and its submodules widen `A-Z` to uppercase letters only.
macro_rules! re {
    ($pattern:literal) => {{
        static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(&crate::unicode::go_pattern($pattern)).unwrap()
        });
        &*RE
    }};
}

mod chains;
mod composites;
mod dispatch;
mod receivers;
mod signatures;
mod values;
type Members<'a> = HashMap<&'a str, HashMap<&'a str, &'a Symbol>>;
type Imports = HashMap<String, String>;
type SignatureCache<'a> = HashMap<(&'a str, &'a str), Option<String>>;

pub(super) struct Index<'a> {
    dispatch: crate::syntax::go_dispatch::Dispatch,
    files: HashMap<&'a str, &'a File>,
    names: ByName<'a>,
    function_fields: ByName<'a>,
    type_aliases: HashMap<String, Option<(&'a str, String)>>,
    signature_keys: std::cell::RefCell<SignatureCache<'a>>,
    budget_files: std::cell::RefCell<BTreeSet<&'a str>>,
    methods: Members<'a>,
    fields: Members<'a>,
    implementations: std::cell::RefCell<ByName<'a>>,
    packages: HashMap<&'a str, String>,
    modules: HashSet<&'a str>,
    imports: HashMap<&'a str, Imports>,
    pkg_vars: HashMap<&'a str, HashMap<String, (String, String)>>,
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct PackageFacts {
    imports: Imports,
    aliases: Vec<(String, String)>,
    variables: HashMap<String, (String, String)>,
}

// Only the scan is file-local. Merge in the current package and path order.
fn package_facts(f: &File) -> PackageFacts {
    let source = String::from_utf8_lossy(&f.content);
    let mut facts = PackageFacts {
        imports: aliases(&source),
        ..Default::default()
    };
    // Package-level var blocks have parentheses, while braces nest
    // functions and literals. Strip comments and strings before counting.
    let mut depth = 0isize;
    for line in resolver::masked(&source).lines() {
        if depth == 0 {
            if let Some(cap) = re!(r"^\s*type\s+([A-Za-z_]\w*)\s*=\s*((?u:[^;]+))").captures(line) {
                facts
                    .aliases
                    .push((cap[1].to_owned(), cap[2].trim().to_owned()));
            }
            if let Some(cap) =
                re!(r"^[ \t]*(?:var\s+)?([A-Za-z_]\w*)\s*=\s*&?([a-z]\w+)\.([A-Z]\w*)\s*\{")
                    .captures(line)
            {
                facts
                    .variables
                    .insert(cap[1].to_owned(), (cap[2].to_owned(), cap[3].to_owned()));
            }
        }
        depth = (depth + line.matches('{').count() as isize - line.matches('}').count() as isize)
            .max(0);
    }
    facts
}

fn aliases(source: &str) -> Imports {
    let mut imports = Imports::new();
    let mut group = false;
    for line in source.lines().map(str::trim) {
        let mut line = line;
        if let Some(rest) = line.strip_prefix("import (") {
            // A group can also open and close on one line: import (. "x").
            match rest.split_once(')') {
                Some((spec, _)) => line = spec.trim(),
                None if rest.trim().is_empty() => {
                    group = true;
                    continue;
                }
                None => {
                    group = true;
                    line = rest.trim();
                }
            }
        } else if group && line.starts_with(')') {
            group = false;
            continue;
        } else if let Some(spec) = line.strip_prefix("import ") {
            line = spec.trim();
        } else if !group {
            continue;
        }
        let spec = line;
        // An import path is an interpreted or a raw string literal.
        if let Some(c) = re!(r#"^(?:([A-Za-z0-9_]+|\.)\s+)?(?:"([^"]+)"|`([^`]+)`)"#).captures(spec)
        {
            let path = c.get(2).or_else(|| c.get(3)).unwrap().as_str();
            // A dot import is keyed so that it can never be an identifier.
            if c.get(1).is_some_and(|alias| alias.as_str() == ".") {
                imports.insert(format!(". {path}"), path.to_owned());
                continue;
            }
            let key = c.get(1).map_or_else(
                || {
                    path.trim_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap()
                        .trim_end_matches(".git")
                        .replace('-', "_")
                },
                |s| s.as_str().to_string(),
            );
            imports.insert(key, path.to_owned());
        }
    }
    imports
}
fn external_call(from: &Symbol, id: String, detail: &str) -> Relation {
    Relation {
        record_type: "relation",
        from_id: from.id.clone(),
        to_id: id,
        kind: "CALLS".into(),
        confidence: 0.78,
        reason: "call expression resolved to imported external symbol".into(),
        relation_scope: "external".into(),
        resolution: "import_external".into(),
        target_kind: "external".into(),
        evidence: vec![Evidence::symbol("imported_call_site", from, detail)],
        provenance: "AMBIGUOUS".into(),
        ..Default::default()
    }
}
fn distance(path: &str, site: &str) -> usize {
    if path == site {
        return 0;
    }
    let (a, b) = (directory(path), directory(site));
    if a == b {
        return 1;
    }
    let common = a
        .split('/')
        .zip(b.split('/'))
        .take_while(|(l, r)| l == r)
        .count();
    2 + a.split('/').count() + b.split('/').count() - 2 * common
}
fn unique<T>(mut iter: impl Iterator<Item = T>) -> Option<T> {
    let one = iter.next()?;
    iter.next().is_none().then_some(one)
}
fn scope(from: &Symbol, to: &Symbol) -> &'static str {
    if from.file_path == to.file_path {
        "file"
    } else {
        "module"
    }
}

impl<'a> Index<'a> {
    pub(super) fn failures(self) -> Vec<Diagnostic> {
        self.budget_files.into_inner().into_iter().map(|path| Diagnostic {
            code: "E_GO_SIGNATURE_BUDGET_EXCEEDED".into(),
            severity: "warning".into(),
            file_path: path.into(),
            effect_scope: "file".into(),
            effect_on_semantic_completeness: "Go signature evidence exceeded its work or key-size budget; inferred interface implementation calls omitted where signatures cannot be compared".into(),
            detail: "Signature evidence expansion exceeded the bounded type-node or aggregate key-byte limit".into(),
            ..Default::default()
        }).collect()
    }

    pub(super) fn new(inv: &'a Inventory) -> Self {
        let roots = modules::go_roots(inv);
        let mut this = Self {
            dispatch: Default::default(),
            files: HashMap::new(),
            names: HashMap::new(),
            function_fields: HashMap::new(),
            type_aliases: HashMap::new(),
            signature_keys: Default::default(),
            budget_files: Default::default(),
            methods: HashMap::new(),
            fields: HashMap::new(),
            implementations: Default::default(),
            packages: HashMap::new(),
            modules: roots.values().copied().collect(),
            imports: HashMap::new(),
            pkg_vars: HashMap::new(),
        };
        for f in inv.files.iter().filter(|f| f.language == "Go") {
            this.files.insert(&f.path, f);
            let dir = directory(&f.path);
            if !this.packages.contains_key(dir) {
                if let Some(package) = modules::go_package(&roots, dir) {
                    this.packages.insert(dir, package);
                }
            }
            if !inv.full {
                for s in f.symbols.iter().filter(|s| s.kind == "type") {
                    this.names.entry(&s.name).or_default().push(s);
                }
                continue;
            }
            let facts = match &f.resolution {
                Some(state) => state.package.get_or_init(|| package_facts(f)).clone(),
                None => package_facts(f),
            };
            this.imports.insert(&f.path, facts.imports);
            for (alias, target) in facts.aliases {
                let package = this.packages.get(dir).map_or(dir, String::as_str);
                this.type_aliases
                    .entry(format!("{package}.{alias}"))
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some((&f.path, target)));
            }
            if !facts.variables.is_empty() {
                this.pkg_vars
                    .entry(dir)
                    .or_default()
                    .extend(facts.variables);
            }
            for s in &f.symbols {
                if matches!(s.kind.as_str(), "function" | "method") || is_type(s) {
                    this.names.entry(&s.name).or_default().push(s);
                }
                if s.kind == "field" && s.signature.contains('(') {
                    this.function_fields.entry(&s.name).or_default().push(s);
                }
                if !s.container_id.is_empty() {
                    let members = match s.kind.as_str() {
                        "method" => &mut this.methods,
                        "field" => &mut this.fields,
                        _ => continue,
                    };
                    let slot = members.entry(&s.container_id).or_default().entry(&s.name);
                    slot.and_modify(|old| {
                        if s.kind == "field" || old.bodyless && !s.bodyless {
                            *old = s;
                        }
                    })
                    .or_insert(s);
                }
            }
        }
        this
    }
    fn named(&self, name: &str) -> &[&'a Symbol] {
        self.names.get(name).map_or(&[], Vec::as_slice)
    }
    fn method(&self, owner: &str, name: &str) -> Option<&'a Symbol> {
        self.methods.get(owner)?.get(name).copied()
    }
    fn nearest(&self, site: &str, name: &str, method: &str) -> Option<&'a Symbol> {
        self.named(name)
            .iter()
            .copied()
            .filter(|s| is_type(s))
            .min_by_key(|s| {
                (
                    !method.is_empty() && self.method(&s.id, method).is_none(),
                    distance(&s.file_path, site),
                )
            })
    }
    fn qualified(&self, file: &str, alias: &str, name: &str) -> Option<&'a Symbol> {
        let import = self.imports.get(file)?.get(alias);
        unique(self.named(name).iter().copied().filter(|s| {
            let dir = directory(&s.file_path);
            is_type(s)
                && match import {
                    Some(_) => self.packages.get(dir) == import,
                    None => dir.rsplit('/').next() == Some(alias),
                }
        }))
    }
    fn internal(&self, path: &str) -> bool {
        let mut next = path;
        while !next.is_empty() {
            if self.modules.contains(next) {
                return true;
            }
            next = directory(next);
        }
        false
    }
    fn direct(
        &self,
        f: &File,
        from: Option<&Symbol>,
        name: &str,
        methods: bool,
    ) -> Option<Relation> {
        let id = from.map_or(&f.id, |s| &s.id);
        let candidates = self.named(name).iter().copied().filter(|s| {
            (methods || s.kind != "method")
                && &s.id != id
                && (!s.local
                    || from.is_some_and(|p| {
                        s.file_path == f.path && (p.start_line..=p.end_line).contains(&s.start_line)
                    }))
        });
        let mut local = candidates.clone().filter(|s| s.file_path == f.path);
        let mut relation = if let Some(mut best) = local.next() {
            let line = from.map_or(0, |s| s.start_line);
            let mut n = 1;
            for other in local {
                n += 1;
                if other.start_line.abs_diff(line) < best.start_line.abs_diff(line) {
                    best = other;
                }
            }
            if n == 1 {
                (
                    best,
                    0.92,
                    "direct call expression resolved to same-file symbol".to_owned(),
                    "file",
                    "exact",
                )
            } else {
                (
                    best,
                    0.62,
                    format!("ambiguous same-file call: nearest candidate among {n} same-name declarations"),
                    "file",
                    "name_only",
                )
            }
        } else if let Some(module) = self
            .imports
            .get(f.path.as_str())
            .and_then(|imports| imports.get(name))
        {
            // An explicit import blocks unrelated workspace fallbacks.
            let mut binding = imports::Binding::default();
            binding.raw.push(module.clone());
            if let Some(to) = unique(candidates.filter(|s| {
                binding.matches(&f.path, &s.file_path)
                    || (!s.file_path.ends_with("_test.go")
                        && self.packages.get(directory(&s.file_path)) == Some(module))
            })) {
                (
                    to,
                    0.86,
                    "direct call expression resolved through import path".into(),
                    "module",
                    "import_resolved",
                )
            } else {
                if methods || module.starts_with('.') {
                    return None;
                }
                return Some(external_call(
                    from?,
                    format!("external:symbol:{}.{}", module.trim_end_matches('/'), name),
                    name,
                ));
            }
        } else if let Some(to) = unique(
            candidates
                .clone()
                .filter(|s| s.kind != "method" && directory(&s.file_path) == directory(&f.path)),
        ) {
            (
                to,
                0.8,
                "direct call expression resolved to same-package symbol".into(),
                "module",
                "package",
            )
        } else {
            // Another package is visible only through an import. A builtin
            // such as max, a parameter or a local never reaches one. A dot
            // import brings that package's names into scope.
            // Only exported names enter scope through a dot import.
            let imports = self.imports.get(f.path.as_str());
            let exported = name.chars().next().is_some_and(char::is_uppercase);
            (
                unique(candidates.filter(|s| {
                    exported
                        && self
                            .packages
                            .get(directory(&s.file_path))
                            .is_some_and(|package| {
                                imports.is_some_and(|i| i.contains_key(&format!(". {package}")))
                            })
                }))?,
                0.68,
                "direct call expression resolved through a dot import".into(),
                "module",
                "name_only",
            )
        };
        let evidence = if let Some(s) = from {
            Evidence::new("call_site", &f.path, s.start_line, s.end_line, name)
        } else {
            relation.1 = f64::min(relation.1, 0.8);
            relation.2 = "top-level call expression resolved to symbol".into();
            Evidence::new("top_level_call_site", &f.path, 0, 0, name)
        };
        let (to, confidence, reason, scope, resolution) = relation;
        Some(Relation {
            record_type: "relation",
            from_id: id.clone(),
            to_id: to.id.clone(),
            kind: if is_type(to) { "CONSTRUCTS" } else { "CALLS" }.into(),
            confidence,
            reason,
            relation_scope: scope.into(),
            resolution: resolution.into(),
            target_kind: "symbol".into(),
            evidence: vec![evidence],
            provenance: "EXTRACTED".into(),
            ..Default::default()
        })
    }
    pub(super) fn scan(
        &self,
        f: &File,
        from: Option<&Symbol>,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
        sites: Option<&scip::Sites<'_>>,
    ) {
        if from.is_some_and(is_type) {
            return;
        }
        let masked = resolver::masked(block);
        let mut tokens = sites.map(|_| scip::Tokens::default());
        let mut names =
            resolver::scan_names_with_sites(&masked, false, false, true, None, tokens.as_mut());
        // The shared scanner skips names of Go builtins such as len. A
        // package may redefine one, which then shadows the builtin; direct
        // resolution only reaches names in scope, so a builtin itself never
        // binds to another package's function.
        for cap in re!(
            r"(?:^|[^.\w])(append|cap|close|complex|copy|delete|imag|len|make|new|panic|print|println|real|recover)\s*\("
        )
        .captures_iter(&masked)
        {
            let name = cap.get(1).unwrap();
            names.entry(name.as_str()).or_insert(false);
            if let Some(tokens) = &mut tokens {
                tokens.push(name.as_str(), name.start());
            }
        }
        for name in names.keys().copied() {
            if from.is_some_and(|s| {
                s.name == name
                    || f.symbols
                        .iter()
                        .any(|c| c.name == name && c.container_id == s.id)
            }) {
                continue;
            }
            if let Some(r) = self.direct(f, from, name, false) {
                if let (Some(sites), Some(tokens)) = (sites, &tokens) {
                    sites.record(&r, name, offset, tokens);
                }
                emit(r);
            }
        }
        if let Some(s) = from {
            let mut async_tokens = sites.map(|_| scip::Tokens::default());
            let names: BTreeSet<_> = re!(r"\b(?:go|await)\s+([A-Za-z_]\w*)\s*\(")
                .captures_iter(&masked)
                .map(|cap| {
                    let name = cap.get(1).unwrap();
                    if let Some(tokens) = &mut async_tokens {
                        tokens.push(name.as_str(), name.start());
                    }
                    name.as_str()
                })
                .collect();
            for name in names {
                if s.name == name {
                    continue;
                }
                if let Some(mut r) = self
                    .direct(f, from, name, false)
                    .filter(|r| r.kind == "CALLS" && r.target_kind == "symbol")
                {
                    r.kind = "ASYNC_CALLS".into();
                    r.confidence = r.confidence.min(0.85);
                    r.reason = "async call site resolved to symbol".into();
                    r.evidence[0].kind = "async_call_site".into();
                    if let (Some(sites), Some(tokens)) = (sites, &async_tokens) {
                        sites.record(&r, name, offset, tokens);
                    }
                    emit(r);
                }
            }
        }
    }
    pub(super) fn targets(&self, from: &Symbol, name: &str) -> Vec<Relation> {
        self.files
            .get(from.file_path.as_str())
            .and_then(|f| self.direct(f, Some(from), name, true))
            .into_iter()
            .collect()
    }
}

#[cfg(test)]
mod tests;
