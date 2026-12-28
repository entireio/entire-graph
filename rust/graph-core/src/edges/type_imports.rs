//! Type lookup shared by signature, inheritance, constructor and receiver edges.
//! A constrained lookup that misses must not fall back to a workspace namesake.
use super::*;
pub(super) mod cpp;

#[derive(Default)]
pub(super) struct Index<'a> {
    pub(super) cpp: cpp::Files<'a>,
    scopes: HashMap<&'a str, Vec<Scope>>,
    owners: HashMap<&'a str, std::ops::Range<usize>>,
    names: HashMap<&'a str, String>,
    php_types: HashMap<String, Vec<&'a Symbol>>,
    python: HashMap<&'a str, PythonModule<'a>>,
    // Full paths of C# types, for nested types that hide a using alias.
    csharp_types: HashSet<String>,
    // Every namespace an F# file declares, with its parents, which a C#
    // type path may name.
    fsharp_namespaces: HashSet<String>,
    // The name paths of each Zig file, read from its syntax tree.
    zig: HashMap<&'a str, (&'a File, crate::syntax::zig_paths::Facts)>,
    // Whether the workspace holds a Zig file in a directory named `std`,
    // which may be part of a standard library of its own.
    zig_std: bool,
    // Each committed symlink to a Zig file of the workspace in the same
    // directory: link -> target.
    zig_links: HashMap<&'a str, &'a str>,
    // The Zig files a committed symlink in another directory names, which
    // may be compiled from there.
    zig_linked_away: HashSet<&'a str>,
    // The signature of each Zig declaration, by symbol id: its index in the
    // `signatures` of its file's name paths.
    zig_signatures: HashMap<&'a str, usize>,
    // Declarations that are not symbols: the names of Scala package objects,
    // and by type name what Swift extensions (`extension C: P`) and `where
    // Self: Base` clauses add to its bases.
    pub(super) swift_conformances: HashMap<String, Vec<String>>,
    pub(super) scala_package_objects: HashSet<String>,
    pub(super) stand_ins: StandIns<'a>,
    // The types C# `global using static` directives and the `<Using Static>`
    // items of project files name, for every file; whether one of them has
    // a form that is not read; and the aliases project files declare.
    pub(super) csharp_global_statics: HashSet<String>,
    pub(super) csharp_global_unread: bool,
    pub(super) csharp_project_aliases: HashSet<String>,
}

/// The names a repository declares for another type (an alias, a renaming
/// import, a macro, a Dart mixin application), by language and read on first
/// use. A name-level check: the text of a comment counts, and so does a
/// declaration the asking file cannot see.
#[derive(Default)]
pub(super) struct StandIns<'a> {
    files: &'a [File],
    names: std::sync::Mutex<HashMap<&'static str, std::sync::Arc<HashSet<String>>>>,
}

impl<'a> StandIns<'a> {
    pub(super) fn new(files: &'a [File]) -> Self {
        StandIns {
            files,
            names: Default::default(),
        }
    }

    pub(super) fn contains(&self, language: &str, name: &str) -> bool {
        let (language, pattern) = match language {
            "Kotlin" => (
                "Kotlin",
                re!(r"\btypealias\s+`?(\w+)|\bimport\s+[\w.`]+\s+as\s+`?(\w+)"),
            ),
            "Scala" => (
                "Scala",
                re!(
                    r"\btype\s+(\w+)\s*(?:\[[^=\n]*\]\s*)?(?:=|<:|>:)|=>\s*(\w+)\s*[,}]|\bas\s+(\w+)"
                ),
            ),
            "C#" => ("C#", re!(r"\busing\s+@?(\w+)\s*=")),
            "Swift" => ("Swift", re!(r"\b(?:typealias|associatedtype)\s+`?(\w+)")),
            "Dart augment" => (
                "Dart augment",
                re!(r"\baugment\s+(?:\w+\s+)*?(?:class|mixin|enum)\s+([\w$]+)"),
            ),
            "Swift macro" => ("Swift macro", re!(r"\bmacro\s+(\w+)")),
            "Groovy" => ("Groovy", re!(r"\bimport\s+[\w.]+\s+as\s+(\w+)")),
            "Dart" => (
                "Dart",
                re!(r"\btypedef\s+([\w$]+)|\bclass\s+([\w$]+)\s*(?:<[^={;]*>\s*)?="),
            ),
            // The name after a `}` ends a `typedef struct { ... } Name;`.
            "C++" | "C" | "Objective-C" => (
                "C++",
                re!(
                    r"\busing\s+(\w+)\s*(?:\[\[[^\]]*\]\]\s*)?=|#[ \t]*define[ \t]+(\w+)|\btypedef\s([^;{}]+);|\}([^;{}()=]+);"
                ),
            ),
            _ => return false,
        };
        let family = |file: &File| match file.language.as_str() {
            "C" | "Objective-C" => language == "C++",
            other => other == language.split(' ').next().unwrap_or(language),
        };
        let mut all = self.names.lock().unwrap_or_else(|e| e.into_inner());
        let names = all.entry(language).or_insert_with(|| {
            let mut names = HashSet::new();
            for file in self.files.iter().filter(|f| family(f)) {
                let source = String::from_utf8_lossy(&file.content);
                for c in pattern.captures_iter(&source) {
                    // A C typedef lists its declarators, `Base Root, *Ptr`.
                    for list in c.iter().skip(1).flatten() {
                        names.extend(list.as_str().split(',').filter_map(|item| {
                            let mut words = item
                                .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '$'));
                            words.rfind(|w| !w.is_empty()).map(str::to_owned)
                        }));
                    }
                }
            }
            std::sync::Arc::new(names)
        });
        names.contains(name)
    }
}

// The last name of a dotted spelling, without an attribute before it.
fn last_name(spelling: &str) -> &str {
    let spelling = spelling.split_whitespace().next_back().unwrap_or_default();
    spelling.rsplit('.').next().unwrap_or(spelling)
}

// The directory of `path`.
fn zig_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

// Whether `path` lies in a directory named `std`, as every file of a Zig
// standard library does (`std/std.zig`, `std/mem.zig`, `std/os/linux.zig`).
fn zig_std_file(path: &str) -> bool {
    path.starts_with("std/") || path.contains("/std/")
}

struct PythonModule<'a> {
    file: &'a File,
    classes: std::sync::OnceLock<HashMap<String, usize>>,
}

impl PythonModule<'_> {
    fn class_line(&self, member: &str) -> Option<usize> {
        self.classes
            .get_or_init(|| {
                crate::syntax::python_scopes::exported_classes(
                    &edge_source(self.file),
                    &self.file.symbols,
                )
            })
            .get(member)
            .copied()
    }
}

#[derive(Default)]
struct Scope {
    span: std::ops::Range<usize>,
    specs: Vec<String>,
    namespace: String,
    imports: HashMap<String, Vec<String>>,
    // A PHP import becomes visible after its declaration. Functions and
    // types have separate alias tables. Function entries index specs.
    php_functions: HashMap<String, (usize, usize)>,
    php_aliases: HashMap<String, Vec<(usize, String)>>,
    opened: HashSet<String>,
    relative_usings: HashMap<String, String>,
    // C# `using static T;` exposes the static members of T, and
    // `using A = N.T;` names a type or namespace without opening it.
    // Each target is kept with its directive text for IMPORTS evidence.
    csharp_static: Vec<(String, String)>,
    // The indexes in `csharp_static` of the `global using static` ones.
    csharp_global: Vec<usize>,
    csharp_aliases: HashMap<String, (String, String)>,
}

pub(super) enum Choice<'a> {
    Unconstrained,
    Bound(&'a Symbol),
    Blocked,
}

impl<'a> Choice<'a> {
    // A blocked import consumes the call too. Only an unconstrained name
    // can fall through to lexical and overload resolution.
    pub(super) fn emit_constructor(self, add: impl FnOnce(&'a Symbol, f64, &str, &str)) -> bool {
        match self {
            Self::Bound(to) => add(
                to,
                0.86,
                "direct call expression resolved through import path",
                "import_resolved",
            ),
            Self::Blocked => {}
            Self::Unconstrained => return false,
        }
        true
    }

    pub(super) fn or_else(
        self,
        otherwise: impl FnOnce() -> Option<&'a Symbol>,
    ) -> Option<&'a Symbol> {
        match self {
            Self::Bound(s) => Some(s),
            Self::Blocked => None,
            Self::Unconstrained => otherwise(),
        }
    }
}

// The PHP grammar accepts legacy whitespace and masked comments around
// namespace separators. Never join separate identifiers or empty segments.
pub(super) fn php_path(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let mut path = String::with_capacity(raw.len());
    for (i, segment) in raw.split('\\').enumerate() {
        if i == 0 && segment.is_empty() {
            continue;
        }
        let segment = segment.trim();
        if !re!(r"^[\p{L}_]\w*$").is_match(segment) {
            return None;
        }
        if i != 0 {
            path.push('\\');
        }
        path.push_str(segment);
    }
    (!path.is_empty()).then_some(path)
}

impl Scope {
    fn add_import(&mut self, raw: &str, open: bool, alias: Option<&str>) {
        self.specs.push(raw.to_owned());
        let path = raw.trim_start_matches('\\').replace('\\', ".");
        if open || path.ends_with(".*") {
            self.opened.insert(path.trim_end_matches(".*").to_owned());
        } else {
            let name = alias.unwrap_or_else(|| path.rsplit('.').next().unwrap());
            self.imports.entry(name.to_owned()).or_default().push(path);
        }
    }

    fn php_import(&mut self, import: &crate::syntax::namespaces::PhpImport) {
        let name = import.alias.as_deref().unwrap_or_else(|| {
            import
                .name
                .rsplit_once('\\')
                .map_or(&*import.name, |(_, name)| name)
        });
        if import.kind == "type" {
            self.specs.push(import.name.clone());
            self.php_aliases
                .entry(name.to_ascii_lowercase())
                .or_default()
                .push((
                    import.at,
                    import.name.trim_start_matches('\\').replace('\\', "."),
                ));
            return;
        }
        if import.kind == "function" {
            self.php_functions
                .insert(name.to_ascii_lowercase(), (import.at, self.specs.len()));
        }
        let mut spec = format!("{} {}", import.kind, import.name);
        if let Some(alias) = &import.alias {
            spec.push_str(" as ");
            spec.push_str(alias);
        }
        self.specs.push(spec);
    }

    fn csharp_using(&mut self, raw: &str) {
        let strip = |path: &str| path.trim().trim_start_matches("global::").to_owned();
        if let Some(rest) = raw.strip_prefix("static") {
            if rest.starts_with(char::is_whitespace) {
                self.csharp_static.push((strip(rest), raw.to_owned()));
                return;
            }
        }
        if let Some((alias, target)) = raw.split_once('=') {
            self.csharp_aliases
                .insert(alias.trim().to_owned(), (strip(target), raw.to_owned()));
            return;
        }
        self.specs.push(raw.to_owned());
    }

    // A using is relative to the namespace containing the directive, even
    // when its types are referenced from a more deeply nested scope.
    fn resolve_usings(&mut self, namespaces: &HashSet<String>, types: &HashSet<&str>) {
        // A `using static` or alias target is looked up from the containing
        // namespace outward before it is taken as written.
        let namespace = self.namespace.clone();
        let relative = |target: &mut String, written: &str| {
            if written.trim_start().starts_with("global::") {
                return;
            }
            let mut level = namespace.as_str();
            while !level.is_empty() {
                let path = format!("{level}.{target}");
                if types.contains(path.as_str()) || namespaces.contains(&path) {
                    *target = path;
                    return;
                }
                level = level.rsplit_once('.').map_or("", |(parent, _)| parent);
            }
        };
        for (target, raw) in &mut self.csharp_static {
            let written = raw["static".len()..].to_owned();
            relative(target, &written);
        }
        for (target, raw) in self.csharp_aliases.values_mut() {
            let written = raw.split_once('=').map_or("", |(_, t)| t).to_owned();
            relative(target, &written);
        }
        for spec in &self.specs {
            if let Some(absolute) = spec.strip_prefix("global::") {
                self.opened.insert(absolute.to_owned());
            } else {
                let mut level = self.namespace.as_str();
                while !level.is_empty() {
                    let path = format!("{level}.{spec}");
                    if namespaces.contains(&path) {
                        self.relative_usings.insert(spec.clone(), path);
                        break;
                    }
                    level = level.rsplit_once('.').map_or("", |(parent, _)| parent);
                }
                self.opened
                    .insert(self.relative_usings.get(spec).unwrap_or(spec).clone());
            }
        }
    }

    fn parse(file: &File) -> Vec<Self> {
        let mut root = Scope {
            span: 0..file.content.len() + 1,
            ..Default::default()
        };
        if file.language == "PHP" {
            let Some(sites) = crate::syntax::namespaces::sites(file) else {
                return vec![root];
            };
            return sites
                .php
                .iter()
                .map(|section| {
                    let mut scope = Scope {
                        namespace: section.name.clone(),
                        span: section.span.clone(),
                        ..Default::default()
                    };
                    for import in &section.imports {
                        scope.php_import(import);
                    }
                    scope
                })
                .collect();
        }
        let text = resolver::masked(&edge_source(file));
        if file.language == "C#" || extension(&file.path) == "cs" {
            let token = re!(
                r"\bnamespace\s+([\w.]+)\s*[;{]|\busing\s+((?:static\s+)?(?:[A-Za-z_]\w*\s*=\s*)?(?:global::)?[\w.]+)\s*;|[{}]"
            );
            let mut scopes = vec![root];
            let mut stack = vec![(0, 0)];
            let mut depth = 0usize;
            for c in token.captures_iter(&text) {
                let at = c.get(0).unwrap().start();
                let &(index, level) = stack.last().unwrap();
                if let Some(ns) = c.get(1) {
                    if level == 0 && index != 0 {
                        scopes[index].span.end = at;
                        stack.pop();
                    }
                    let parent = &scopes[stack.last().unwrap().0];
                    let mut namespace = ns.as_str().to_owned();
                    if !parent.namespace.is_empty() {
                        namespace = format!("{}.{namespace}", parent.namespace);
                    }
                    let scope = Scope {
                        namespace,
                        span: at..text.len() + 1,
                        ..Default::default()
                    };
                    if c[0].ends_with('{') {
                        depth += 1;
                    }
                    stack.push((scopes.len(), depth));
                    scopes.push(scope);
                } else if let Some(import) = c.get(2) {
                    if depth == level {
                        let raw = import.as_str().trim();
                        let known = scopes[index].csharp_static.len();
                        scopes[index].csharp_using(raw);
                        if scopes[index].csharp_static.len() > known
                            && text[..at].trim_end().ends_with("global")
                        {
                            scopes[index].csharp_global.push(known);
                        }
                    }
                } else if &c[0] == "{" {
                    depth += 1;
                } else {
                    if depth == level && level > 0 {
                        scopes[index].span.end = at;
                        stack.pop();
                    }
                    depth = depth.saturating_sub(1);
                }
            }
            return scopes;
        }
        if file.language == "Swift" {
            if let Some(target) = swift_target(&file.path) {
                root.namespace = target.to_owned();
            }
            for c in re!(r"(?m)^\s*(?:@testable\s+)?import\s+(\w+)").captures_iter(&text) {
                root.add_import(&c[1], true, None);
            }
        } else {
            if let Some(c) = re!(r"\bpackage\s+([\w.]+)").captures(&text) {
                root.namespace = c[1].to_owned();
            }
            if file.language == "Java" {
                for c in re!(r"\bimport\s+(?:static\s+)?([\w.]+(?:\.\*)?)\s*;").captures_iter(&text)
                {
                    root.add_import(&c[1], false, None);
                }
            }
            if file.language == "Kotlin" {
                // Only kotlin_type() reads these: Kotlin IMPORTS come from
                // the module bindings, so the specs stay empty.
                for (path, alias) in imports::kotlin_imports(&text) {
                    if let Some(package) = path.strip_suffix(".*") {
                        root.opened.insert(package.to_owned());
                    } else {
                        let name = alias.unwrap_or_else(|| path.rsplit('.').next().unwrap());
                        root.imports
                            .entry(name.to_owned())
                            .or_default()
                            .push(path.to_owned());
                    }
                }
            }
        }
        vec![root]
    }
}

// The type parameters listed directly after `name` as a whole word in a
// declaration, not inside a return type that merely contains the name.
fn type_parameters<'s>(signature: &'s str, name: &str) -> impl Iterator<Item = &'s str> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let list = signature.match_indices(name).find_map(|(at, _)| {
        let before = signature[..at].chars().next_back();
        let rest = &signature[at + name.len()..];
        if before.is_some_and(word) || rest.starts_with(word) {
            return None;
        }
        let rest = rest.trim_start().strip_prefix('<')?;
        Some(&rest[..rest.find('>')?])
    });
    list.into_iter()
        .flat_map(|list| list.split(','))
        .filter_map(|p| p.split_whitespace().last())
}

fn swift_target(path: &str) -> Option<&str> {
    let mut parts = directory(path).split('/');
    parts.find(|s| matches!(*s, "Sources" | "Tests"))?;
    parts.next()
}

fn scope_at(scopes: &[Scope], offset: usize) -> &Scope {
    // Scopes are in source order. Skip later namespaces in one lookup
    // before checking the enclosing scopes of a nested declaration.
    let end = scopes.partition_point(|s| s.span.start <= offset);
    scopes[..end]
        .iter()
        .rev()
        .find(|s| s.span.contains(&offset))
        .unwrap_or(&scopes[0])
}

impl<'a> Index<'a> {
    // Candidate indexes use the declaration name. Keep the source spelling
    // for choose(), which checks the entire import path in the caller's scope.
    pub(super) fn lookup_name<'s>(
        &'s self,
        file: &File,
        from: Option<&Symbol>,
        name: &'s str,
    ) -> &'s str {
        if file.language == "C#" {
            let (root, rest) = name.split_once('.').unwrap_or((name, ""));
            return match self.csharp_alias(file, from.map_or(0, |s| s.source_start_byte), root) {
                Some(target) if rest.is_empty() => target.rsplit('.').next().unwrap(),
                _ => name,
            };
        }
        if file.language != "PHP" {
            return name;
        }
        match self.php_type(file, from.map_or(0, |s| s.source_start_byte), name) {
            Choice::Bound(ty) => &ty.name,
            _ => name.rsplit('\\').next().unwrap(),
        }
    }

    /// Whether a Java or Kotlin file imports `name` by a path none of the
    /// types `ids` has.
    pub(super) fn imported_elsewhere<'i>(
        &self,
        file: &File,
        name: &str,
        mut ids: impl Iterator<Item = &'i str>,
    ) -> bool {
        let scopes = self.scopes.get(file.path.as_str());
        let paths = scopes
            .and_then(|s| s.first())
            .and_then(|s| s.imports.get(name));
        paths.is_some_and(|paths| {
            !ids.any(|id| self.names.get(id).is_some_and(|path| paths.contains(path)))
        })
    }

    /// The declaration name a Kotlin import gives `name`, as for
    /// `import a.Marker as M`, when the file imports it explicitly.
    pub(super) fn kotlin_imported_name(&self, file: &File, name: &str) -> Option<&str> {
        let paths = self
            .scopes
            .get(file.path.as_str())?
            .first()?
            .imports
            .get(name)?;
        let leaf = paths[0].rsplit('.').next().unwrap();
        paths
            .iter()
            .all(|p| p.rsplit('.').next() == Some(leaf))
            .then_some(leaf)
    }

    /// Resolve a Kotlin type spelling by visibility: a type nested in a
    /// declaration enclosing `from`, then an explicit import, aliases
    /// included, then the file's package, then star imports. `None`
    /// leaves the name unconstrained; `Some(None)` names a type imported from
    /// outside the repository, or a class and an interface that share it.
    ///
    /// Kotlin stays out of choose(): that resolver also binds Java, C# and
    /// Swift calls, and Kotlin call binding is resolved elsewhere. These
    /// steps follow Kotlin's own order, with aliases and star imports below
    /// the package.
    pub(super) fn kotlin_type<'s>(
        &self,
        file: &File,
        from: &Symbol,
        spelling: &str,
        candidates: impl Iterator<Item = &'s Symbol> + Clone,
    ) -> Option<Option<&'s Symbol>> {
        if let Some(found) = self.kotlin_enclosing(file, from, spelling, candidates.clone()) {
            return Some(found);
        }
        let scope = self.scopes.get(file.path.as_str())?.first()?;
        let (root, rest) = spelling
            .split_once('.')
            .map_or((spelling, ""), |(root, rest)| (root, rest));
        let join = |parts: &[&str]| {
            parts
                .iter()
                .chain([&rest])
                .filter(|p| !p.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(".")
        };
        let only = |names: &[String]| self.kotlin_only(file, names, candidates.clone());
        if let Some(paths) = scope.imports.get(root) {
            let names: Vec<_> = paths.iter().map(|p| join(&[p])).collect();
            return Some(only(&names).flatten());
        }
        if let Some(found) = only(&[join(&[&scope.namespace, root])]) {
            return Some(found);
        }
        let mut opened: Vec<_> = scope.opened.iter().map(|p| join(&[p, root])).collect();
        if !rest.is_empty() {
            // A qualified spelling may also name its package in full.
            opened.push(spelling.to_owned());
        }
        only(&opened)
    }

    /// The type a Kotlin spelling names among those nested in declarations
    /// enclosing `from`. A class's supertypes see the nested types of the
    /// declarations around it, not its own, and these hide imports.
    pub(super) fn kotlin_enclosing<'s>(
        &self,
        file: &File,
        from: &Symbol,
        spelling: &str,
        candidates: impl Iterator<Item = &'s Symbol> + Clone,
    ) -> Option<Option<&'s Symbol>> {
        let namespace = &self.scopes.get(file.path.as_str())?.first()?.namespace;
        let mut owner = self.names.get(from.id.as_str()).map(String::as_str);
        while let Some((outer, _)) = owner.and_then(|name| name.rsplit_once('.')) {
            if outer == namespace {
                break;
            }
            if let Some(found) =
                self.kotlin_only(file, &[format!("{outer}.{spelling}")], candidates.clone())
            {
                return Some(found);
            }
            owner = Some(outer);
        }
        None
    }

    /// The candidate with one of `names` as its qualified name; `Some(None)`
    /// when a class and an interface both have it.
    fn kotlin_only<'s>(
        &self,
        file: &File,
        names: &[String],
        candidates: impl Iterator<Item = &'s Symbol> + Clone,
    ) -> Option<Option<&'s Symbol>> {
        let mut found = candidates.filter(|s| {
            self.names
                .get(s.id.as_str())
                .is_some_and(|n| names.contains(n))
        });
        let first = found.next()?;
        if found.clone().next().is_none() {
            return Some(Some(first));
        }
        // A declaration in the class's own file is the visible one, even
        // when another language declares the name in the same (default)
        // package.
        let all: Vec<_> = std::iter::once(first).chain(found).collect();
        let mut local = all.iter().filter(|s| s.file_path == file.path);
        if let (Some(&one), None) = (local.next(), local.next()) {
            return Some(Some(one));
        }
        // Multiplatform expect and actual declarations, or one class per
        // source set, share a qualified name and a sort: any of them gives
        // the same relation. A class and an interface stay ambiguous.
        let interface = |s: &Symbol| matches!(s.kind.as_str(), "protocol" | "interface" | "trait");
        let agreed = all.iter().all(|s| interface(s) == interface(all[0]));
        Some(agreed.then(|| {
            all.into_iter()
                .min_by(|a, b| a.file_path.cmp(&b.file_path))
                .unwrap()
        }))
    }

    // PHP type names, namespace segments and type aliases ignore ASCII
    // case. Resolve the full path before consulting case-sensitive leaf
    // indexes, so case variants compete even when one is an exact match.
    pub(super) fn php_type(&self, file: &File, at: usize, spelling: &str) -> Choice<'a> {
        self.php_target(file, at, spelling, Choice::Blocked, |types| {
            best(&file.path, types.iter().copied())
        })
    }

    // A trait use requires one exact declaration. Neither directory proximity
    // nor a workspace-wide short name can resolve a conflicting composition.
    // A vendor trait can be absent from the inventory even for an explicit
    // import. Unconstrained means no indexed provider, never a leaf fallback.
    pub(super) fn php_trait(&self, file: &File, at: usize, spelling: &str) -> Choice<'a> {
        self.php_target(
            file,
            at,
            spelling,
            Choice::Unconstrained,
            |types| match types {
                [ty] if ty.kind == "trait" => Choice::Bound(ty),
                _ => Choice::Blocked,
            },
        )
    }

    fn php_target(
        &self,
        file: &File,
        at: usize,
        spelling: &str,
        missing_explicit: Choice<'a>,
        select: impl FnOnce(&[&'a Symbol]) -> Choice<'a>,
    ) -> Choice<'a> {
        use Choice::*;
        let Some(scopes) = self.scopes.get(file.path.as_str()) else {
            return Unconstrained;
        };
        let scope = scope_at(scopes, at);
        let mut full = spelling
            .trim_start_matches('\\')
            .replace('\\', ".")
            .to_ascii_lowercase();
        let (prefix, tail) = full.split_once('.').unwrap_or((&full, ""));
        let mut constrained = spelling.contains('\\');
        if !spelling.starts_with('\\') {
            let mut relative = true;
            if prefix == "namespace" && !tail.is_empty() {
                full = tail.to_owned();
            } else if let Some(paths) = scope.php_aliases.get(prefix) {
                let mut visible = paths.iter().take_while(|(pos, _)| *pos <= at);
                if let Some((_, first)) = visible.next() {
                    if visible.any(|(_, p)| !p.eq_ignore_ascii_case(first)) {
                        return Blocked;
                    }
                    constrained = true;
                    relative = false;
                    full.replace_range(..prefix.len(), &first.to_ascii_lowercase());
                }
            }
            if relative && !scope.namespace.is_empty() {
                full = format!("{}.{full}", scope.namespace.to_ascii_lowercase());
            }
        }
        match self.php_types.get(&full) {
            Some(types) => select(types),
            None if constrained => missing_explicit,
            None => Unconstrained,
        }
    }

    pub(super) fn php_sections(&self, path: &str, len: usize) -> Vec<std::ops::Range<usize>> {
        let Some(scopes) = self.scopes.get(path) else {
            return vec![0..len];
        };
        let mut sections = Vec::new();
        for scope in &scopes[usize::from(scopes.len() > 1)..] {
            let mut boundaries = vec![scope.span.start, scope.span.end.min(len)];
            boundaries.extend(scope.php_aliases.values().flatten().map(|(pos, _)| *pos));
            boundaries.sort_unstable();
            boundaries.dedup();
            sections.extend(boundaries.windows(2).map(|ends| ends[0]..ends[1]));
        }
        sections
    }

    pub(super) fn php_function_import(
        &self,
        path: &str,
        offset: usize,
        name: &str,
    ) -> Option<&str> {
        let scope = scope_at(self.scopes.get(path)?, offset);
        if scope.php_functions.is_empty() {
            return None;
        }
        let &(start, index) = scope.php_functions.get(&name.to_ascii_lowercase())?;
        (start <= offset).then(|| &*scope.specs[index])
    }

    pub(super) fn namespace(&self, path: &str, offset: usize) -> &str {
        self.scopes
            .get(path)
            .map_or("", |ss| &scope_at(ss, offset).namespace)
    }
    pub(super) fn namespaces(&self, path: &str) -> impl Iterator<Item = &str> {
        self.scopes
            .get(path)
            .into_iter()
            .flatten()
            .map(|s| s.namespace.as_str())
            .filter(|n| !n.is_empty())
    }
    // Keep both sides of each directive: identical source spellings can
    // bind different namespaces in separate blocks of the same file.
    pub(super) fn csharp_usings(&self, path: &str) -> impl Iterator<Item = (&str, &str)> {
        self.scopes
            .get(path)
            .into_iter()
            .flatten()
            .flat_map(|scope| {
                let opened = scope.specs.iter().map(move |spec| {
                    let target = spec
                        .strip_prefix("global::")
                        .unwrap_or_else(|| scope.relative_usings.get(spec).unwrap_or(spec));
                    (target, spec.as_str())
                });
                let named = scope
                    .csharp_static
                    .iter()
                    .chain(scope.csharp_aliases.values())
                    .map(|(target, raw)| (target.as_str(), raw.as_str()));
                opened.chain(named)
            })
    }

    // Innermost first: a nested namespace's directive hides an outer one.
    fn csharp_scopes<'s>(&'s self, path: &str, at: usize) -> impl Iterator<Item = &'s Scope> {
        self.scopes
            .get(path)
            .into_iter()
            .flat_map(move |scopes| scopes.iter().rev().filter(move |s| s.span.contains(&at)))
    }

    // The type or namespace a C# using alias names at this offset.
    pub(super) fn csharp_alias(&self, file: &File, at: usize, name: &str) -> Option<&str> {
        let enclosing = || {
            file.symbols
                .iter()
                .filter(move |s| s.source_start_byte <= at && at < s.source_end_byte)
        };
        // A type parameter of an enclosing type or method is found first.
        let generic =
            enclosing().any(|s| type_parameters(&s.signature, &s.name).any(|p| p == name));
        // Then a type nested in an enclosing type, in any partial part.
        let nested = enclosing()
            .filter(|s| is_type(s))
            .filter_map(|s| self.names.get(s.id.as_str()))
            .any(|owner| self.csharp_types.contains(&format!("{owner}.{name}")));
        if generic || nested {
            return None;
        }
        // Then, from the innermost namespace declaration outward, each
        // namespace's members before that declaration's aliases, and the
        // implicit parents of a dotted declaration before the next one out.
        let scopes: Vec<_> = self.csharp_scopes(&file.path, at).collect();
        let member = |level: &str| self.csharp_types.contains(&format!("{level}.{name}"));
        for (k, scope) in scopes.iter().enumerate() {
            if !scope.namespace.is_empty() && member(&scope.namespace) {
                return None;
            }
            if let Some((target, _)) = scope.csharp_aliases.get(name) {
                return Some(target.as_str());
            }
            let outer = scopes.get(k + 1).map_or("", |s| s.namespace.as_str());
            let mut level = scope
                .namespace
                .rsplit_once('.')
                .map_or("", |(parent, _)| parent);
            while level.len() > outer.len() {
                if member(level) {
                    return None;
                }
                level = level.rsplit_once('.').map_or("", |(parent, _)| parent);
            }
        }
        None
    }

    // Types whose static members `using static` makes callable unqualified.
    pub(super) fn csharp_static_types<'s>(
        &'s self,
        path: &str,
        at: usize,
    ) -> impl Iterator<Item = &'s str> {
        self.csharp_scopes(path, at)
            .flat_map(|s| s.csharp_static.iter().map(|(target, _)| target.as_str()))
    }

    /// Where a top-level Kotlin declaration `name` in `package` is visible
    /// from the file at `path`: 0 imported by name, 1 the file's own
    /// package, 2 a star import; `None` when it is not visible there.
    pub(super) fn kotlin_visibility(&self, path: &str, package: &str, name: &str) -> Option<u8> {
        let scope = self.scopes.get(path)?.first()?;
        let full = if package.is_empty() {
            name.to_owned()
        } else {
            format!("{package}.{name}")
        };
        if scope
            .imports
            .get(name)
            .is_some_and(|paths| paths.contains(&full))
        {
            Some(0)
        } else if scope.namespace == package {
            Some(1)
        } else if scope.opened.contains(package) {
            Some(2)
        } else {
            None
        }
    }

    pub(super) fn type_path(&self, id: &str) -> Option<&str> {
        self.names.get(id).map(String::as_str)
    }

    pub(super) fn specs(&self, path: &str) -> impl Iterator<Item = &String> {
        self.scopes
            .get(path)
            .into_iter()
            .flatten()
            .flat_map(|s| &s.specs)
    }

    // The `<Using>` items of an MSBuild project, which act as global usings.
    fn project_usings(&mut self, file: &File) {
        let source = String::from_utf8_lossy(&file.content);
        if !source.contains("<Using") {
            return;
        }
        for item in re!(r"<Using\b([^>]*)>").captures_iter(&source) {
            let attribute = |name: &str| {
                re!(r#"\b(\w+)\s*=\s*["']([^"']*)["']"#)
                    .captures_iter(&item[1])
                    .find(|c| c[1].eq_ignore_ascii_case(name))
                    .map(|c| c[2].trim().to_owned())
            };
            if let Some(alias) = attribute("Alias") {
                self.csharp_project_aliases.insert(alias);
            }
            if attribute("Static").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
                match attribute("Include") {
                    Some(path) if re!(r"^[\w.]+$").is_match(&path) => {
                        self.csharp_global_statics.insert(path);
                    }
                    _ => self.csharp_global_unread = true,
                }
            }
        }
    }

    // Record the declarations of a file that are not symbols.
    fn unrecorded(&mut self, file: &File) {
        if file.language == "Swift" {
            let source = String::from_utf8_lossy(&file.content);
            if source.contains("extension") || source.contains("Self") {
                let source = resolver::masked(&source);
                for c in re!(r"\b(extension|protocol)\s+([\w.]+)([^{}]*)\{").captures_iter(&source)
                {
                    let (list, clause) = re!(r"\bwhere\b")
                        .find(&c[3])
                        .map_or((&c[3], ""), |at| (&c[3][..at.start()], &c[3][at.end()..]));
                    // The protocol's own list is read with its declaration.
                    let list = list
                        .split_once(':')
                        .filter(|_| &c[1] == "extension")
                        .map_or("", |(_, list)| list);
                    let same = re!(r"^\s*Self\s*(?::|==)");
                    let bounds = clause
                        .split(',')
                        .filter_map(|item| same.find(item).map(|at| &item[at.end()..]));
                    let names: Vec<_> = list
                        .split(',')
                        .chain(bounds)
                        .flat_map(|item| item.split('&'))
                        .filter_map(|p| {
                            let p = last_name(p.trim().split('<').next()?);
                            (!p.is_empty()).then(|| p.to_owned())
                        })
                        .collect();
                    if !names.is_empty() {
                        self.swift_conformances
                            .entry(last_name(&c[2]).to_owned())
                            .or_default()
                            .extend(names);
                    }
                }
            }
            return;
        }
        if file.language == "C#" {
            self.csharp_global_unread |= re!(r"\bglobal\s+using\s+static\s+[^;]*<")
                .is_match(&String::from_utf8_lossy(&file.content));
        }
        if file.language != "Scala" {
            return;
        }
        let source = String::from_utf8_lossy(&file.content);
        if source.contains("package") {
            let source = resolver::masked(&source);
            self.scala_package_objects.extend(
                re!(r"\bpackage\s+object\s+(\w+)")
                    .captures_iter(&source)
                    .map(|c| c[1].to_owned()),
            );
        }
    }

    pub(super) fn new(inv: &'a Inventory) -> Self {
        let mut this = Self {
            stand_ins: StandIns::new(&inv.files),
            ..Self::default()
        };
        let mut namespaces = HashSet::new();
        let mut using_files = vec![];
        let mut register_namespace = |mut level: &str| {
            while !level.is_empty() && namespaces.insert(level.to_owned()) {
                level = level.rsplit_once('.').map_or("", |(parent, _)| parent);
            }
        };
        let csharp = inv.files.iter().any(|f| f.language == "C#");
        for file in &inv.files {
            if csharp && matches!(extension(&file.path), "csproj" | "props" | "targets") {
                this.project_usings(file);
                continue;
            }
            if file.language == "C++" {
                this.cpp.insert(file);
                continue;
            }
            if file.language == "Python" {
                this.python.insert(
                    &file.path,
                    PythonModule {
                        file,
                        classes: Default::default(),
                    },
                );
                continue;
            }
            if csharp && file.language == "F#" {
                let types = file.symbols.iter().filter(|s| is_type(s));
                if types.clone().next().is_some() {
                    fsharp::visit_scopes(file, types, |ty, namespace, mut path, _| {
                        register_namespace(namespace);
                        let mut level = namespace;
                        while !level.is_empty() && this.fsharp_namespaces.insert(level.to_owned()) {
                            level = level.rsplit_once('.').map_or("", |(parent, _)| parent);
                        }
                        if !path.is_empty() {
                            path.push('.');
                        }
                        path.push_str(&ty.name);
                        this.names.insert(&ty.id, path);
                    });
                }
                continue;
            }
            if file.language == "Zig" {
                this.zig_owners(file);
                continue;
            }
            if !matches!(
                file.language.as_str(),
                "Java" | "Kotlin" | "Groovy" | "Scala" | "Clojure" | "C#" | "PHP" | "Swift"
            ) && extension(&file.path) != "cs"
            {
                continue;
            }
            this.unrecorded(file);
            let scopes = Scope::parse(file);
            if file.language == "C#" || extension(&file.path) == "cs" {
                for scope in &scopes {
                    register_namespace(&scope.namespace);
                }
                if scopes.iter().any(|s| {
                    !s.specs.is_empty()
                        || !s.csharp_static.is_empty()
                        || !s.csharp_aliases.is_empty()
                }) {
                    using_files.push(file.path.as_str());
                }
            }
            // A nested class's emitted short name omits its outer type. Use
            // declaration spans, including when both are on the same line.
            // A Java annotation type resolves like a type for its annotations.
            let mut types: Vec<_> = file
                .symbols
                .iter()
                .filter(|s| is_type(s) || s.kind == "annotation")
                .collect();
            types.sort_unstable_by_key(|s| s.source_start_byte);
            let mut owners: Vec<(&Symbol, String)> = vec![];
            for ty in types {
                while owners
                    .last()
                    .is_some_and(|(owner, _)| owner.source_end_byte <= ty.source_start_byte)
                {
                    owners.pop();
                }
                if let Some((owner, _)) = owners.last() {
                    this.owners
                        .insert(&ty.id, owner.source_start_byte..owner.source_end_byte);
                }
                let scope = scope_at(&scopes, ty.source_start_byte);
                let prefix = owners.last().map_or(&scope.namespace, |(_, name)| name);
                let name = if prefix.is_empty() {
                    ty.name.clone()
                } else {
                    format!("{prefix}.{}", ty.name)
                };
                owners.push((ty, name.clone()));
                if file.language == "PHP" {
                    this.php_types
                        .entry(name.to_ascii_lowercase())
                        .or_default()
                        .push(ty);
                } else {
                    this.names.insert(&ty.id, name);
                }
            }
            this.scopes.insert(&file.path, scopes);
        }
        // Bind only after the complete namespace inventory is known.
        let types: HashSet<&str> = this.names.values().map(String::as_str).collect();
        for path in using_files {
            for scope in this.scopes.get_mut(path).unwrap() {
                scope.resolve_usings(&namespaces, &types);
                this.csharp_global_statics.extend(
                    scope
                        .csharp_global
                        .iter()
                        .map(|&i| scope.csharp_static[i].0.clone()),
                );
            }
        }
        if csharp {
            this.csharp_types = this.names.values().cloned().collect();
        }
        // A link in another directory than its target imports relative to
        // the link, so the target's own imports may name other files: only a
        // link beside its target names it.
        for (link, target) in &inv.aliases {
            if let Some(&(file, _)) = this.zig.get(target.as_str()) {
                this.zig_std |= zig_std_file(link);
                if zig_dir(link) == zig_dir(target) {
                    this.zig_links.insert(link, &file.path);
                } else {
                    this.zig_linked_away.insert(&file.path);
                }
            }
        }
        this
    }

    /// The namespaces of the F# files, with their parents.
    pub(super) fn fsharp_namespaces(&self) -> &HashSet<String> {
        &self.fsharp_namespaces
    }

    /// C#: the namespaces the directive scanner read in the file at `path`,
    /// which prefix the type paths of its types.
    pub(super) fn csharp_path_namespaces(&self, path: &str) -> HashSet<&str> {
        self.scopes
            .get(path)
            .into_iter()
            .flatten()
            .map(|s| s.namespace.as_str())
            .filter(|n| !n.is_empty())
            .collect()
    }

    /// C#: whether `path` is the full path of a type, as written.
    pub(super) fn csharp_type(&self, path: &str) -> bool {
        self.csharp_types.contains(path)
    }

    pub(super) fn partial_class<'s>(
        &self,
        mut candidates: impl Iterator<Item = &'s Symbol>,
    ) -> bool {
        let Some(first) = candidates.next() else {
            return false;
        };
        let path = self.names.get(first.id.as_str());
        path.is_some()
            && std::iter::once(first).chain(candidates).all(|s| {
                s.language == "C#"
                    && s.signature.split_whitespace().any(|word| word == "partial")
                    && self.names.get(s.id.as_str()) == path
            })
    }

    // Resolve the namespace before grouping partial declarations. A namesake
    // from an unrelated namespace must neither join nor split the group.
    fn scoped_target<'s>(
        &self,
        file: &File,
        candidates: impl Iterator<Item = &'s Symbol> + Clone,
    ) -> Choice<'s> {
        let result = best(&file.path, candidates.clone());
        if matches!(result, Choice::Blocked) && self.partial_class(candidates.clone()) {
            // Prefer the declaring part for local references. From another
            // file use a stable representative, independent of inventory order.
            return candidates
                .min_by_key(|s| (s.file_path != file.path, &s.file_path, &s.id))
                .map_or(Choice::Blocked, Choice::Bound);
        }
        result
    }

    // Resolve a class path against each possible module boundary. With
    // "from pkg import a", a.Outer.Base may start in pkg/__init__.py or
    // pkg/a.py. A matching file alone cannot identify its nested Base.
    pub(super) fn python_type<'s>(
        &self,
        modules: &modules::Modules<'_>,
        file: &File,
        from: &Symbol,
        module: &str,
        mut member: &str,
        candidates: impl Iterator<Item = &'s Symbol> + Clone,
    ) -> Choice<'s>
    where
        'a: 's,
    {
        let mut module = module.to_owned();
        loop {
            let root = member.split('.').next().unwrap();
            // Use the same initializer chain as calls. A package alias can
            // change the leaf name, so the original declaration need not
            // appear in the caller's candidate list.
            if let Some((path, original)) = modules.python_origin(&file.path, &module, root) {
                let Some(target) = self.python.get(path) else {
                    return Choice::Blocked;
                };
                let qualified = format!("{original}{}", &member[root.len()..]);
                let Some(line) = target.class_line(&qualified) else {
                    return Choice::Blocked;
                };
                return target
                    .file
                    .symbols
                    .iter()
                    .find(|s| is_type(s) && s.relation_start() == line && s.id != from.id)
                    .map_or(Choice::Blocked, Choice::Bound);
            }
            let binding = imports::Binding::python(&module, "");
            let matches = candidates.clone().filter(|s| {
                if !python_module_matches(file, &binding, s) {
                    return false;
                }
                let Some(target) = self.python.get(s.file_path.as_str()) else {
                    return member == s.name;
                };
                // Even a direct import requires a module-level class. A
                // nested or function-local namesake is not a package export.
                target.class_line(member) == Some(s.relation_start())
            });
            if matches.clone().next().is_some() {
                return best(&file.path, matches);
            }
            let Some((part, rest)) = member.split_once('.') else {
                return Choice::Blocked;
            };
            if !module.ends_with('.') {
                module.push('.');
            }
            module.push_str(part);
            member = rest;
        }
    }

    // A Zig declaration belongs to the innermost container (struct, enum,
    // union), function or test whose declaration span encloses it. Record
    // that span for each type; a type with no entry is declared at file level.
    // Tests come from the syntax tree, which also has those in a container.
    fn zig_owners(&mut self, file: &'a File) {
        self.zig_std |= zig_std_file(&file.path);
        // A file the inventory skipped has no syntax facts: what a path into
        // it names is unknown.
        if file.skip {
            return;
        }
        // The file's own bytes, which symbol byte ranges count.
        let facts = crate::syntax::zig_paths::read(&file.content);
        let tests = facts
            .iter()
            .flat_map(|f| &f.tests)
            .map(|t| (t.clone(), None));
        let mut scopes: Vec<_> = file
            .symbols
            .iter()
            .filter(|s| is_type(s) || matches!(s.kind.as_str(), "function" | "method" | "test"))
            .map(|s| (s.source_start_byte..s.source_end_byte, Some(s)))
            .chain(tests)
            .collect();
        scopes.sort_unstable_by_key(|(span, _)| (span.start, std::cmp::Reverse(span.end)));
        let mut open: Vec<std::ops::Range<usize>> = vec![];
        for (span, s) in scopes {
            while open.last().is_some_and(|owner| owner.end <= span.start) {
                open.pop();
            }
            if let (Some(owner), Some(s)) = (open.last(), s.filter(|s| is_type(s))) {
                self.owners.insert(&s.id, owner.clone());
            }
            open.push(span);
        }
        if let Some(facts) = facts {
            let mut spans: Vec<_> = file
                .symbols
                .iter()
                .map(|s| (s.id.as_str(), s.source_start_byte..s.source_end_byte))
                .collect();
            spans.sort_by_key(|(_, span)| span.start);
            self.zig_signatures
                .extend(facts.signature_table(&spans, &mut 0));
            self.zig.insert(&file.path, (file, facts));
        }
    }

    // The types the signature of the Zig declaration `s` names.
    pub(super) fn zig_signature(&self, s: &Symbol) -> Option<&[crate::syntax::zig_paths::TypeUse]> {
        let i = *self.zig_signatures.get(s.id.as_str())?;
        let (_, uses) = self.zig(&s.file_path)?.signatures.get(i)?;
        Some(uses)
    }

    // Whether the workspace may hold a standard library of its own, which
    // `@import("std")` may name: a call into it can bind only to a file the
    // workspace holds, so one in a directory named `std` decides.
    pub(super) fn zig_std(&self) -> bool {
        self.zig_std
    }

    // Whether a committed symlink in another directory names the Zig file at
    // `path`: compiled through it, the file's relative imports name files
    // beside the link.
    pub(super) fn zig_linked_away(&self, path: &str) -> bool {
        self.zig_linked_away.contains(path)
    }

    // The Zig file of the workspace with syntax facts that the path `path`
    // names: that file, or the target of a link beside it.
    pub(super) fn zig_source(&self, path: &str) -> Option<&'a str> {
        match self.zig.get(path) {
            Some((file, _)) => Some(&file.path),
            None => self.zig_links.get(path).copied(),
        }
    }

    // The name paths of a Zig file, read from its syntax tree.
    pub(super) fn zig(&self, path: &str) -> Option<&crate::syntax::zig_paths::Facts> {
        self.zig.get(path).map(|(_, facts)| facts)
    }

    // A Zig file of the workspace, with its name paths.
    pub(super) fn zig_file(
        &self,
        path: &str,
    ) -> Option<(&'a File, &crate::syntax::zig_paths::Facts)> {
        self.zig.get(path).map(|(file, facts)| (*file, facts))
    }

    // Whether a Zig type is declared at file level.
    pub(super) fn zig_top_level(&self, ty: &Symbol) -> bool {
        !self.owners.contains_key(ty.id.as_str())
    }

    // The declaration span that encloses a Zig type, `None` at file level.
    pub(super) fn zig_owner(&self, ty: &Symbol) -> Option<&std::ops::Range<usize>> {
        self.owners.get(ty.id.as_str())
    }

    // Whether a Zig type is in scope at byte `at` of its file.
    pub(super) fn zig_visible(&self, ty: &Symbol, at: usize) -> bool {
        self.owners
            .get(ty.id.as_str())
            .is_none_or(|owner| owner.contains(&at))
    }

    // A bare Zig type name is looked up from the innermost scope enclosing
    // the use outwards to the file level. A same-file namesake declared in a
    // scope that does not enclose the use is out of scope, so it can neither
    // be chosen nor hand the name to another file. Where scopes cannot tell
    // the candidates apart (one same-file declaration, or several in equally
    // deep scopes such as sibling blocks), the general lookup decides.
    fn zig_type<'s>(
        &self,
        file: &File,
        from: Option<&Symbol>,
        spelling: &str,
        candidates: impl Iterator<Item = &'s Symbol> + Clone,
    ) -> Choice<'s> {
        if spelling.contains('.') {
            return Choice::Unconstrained;
        }
        let mut count = 0;
        let mut best: Option<(usize, &'s Symbol)> = None;
        let mut tied = false;
        for s in candidates.filter(|s| s.file_path == file.path) {
            count += 1;
            // Code outside every declaration sees only file-level types.
            let span = match (self.owners.get(s.id.as_str()), from) {
                (None, _) => usize::MAX,
                (Some(owner), Some(from)) if owner.contains(&from.source_start_byte) => owner.len(),
                (Some(_), _) => continue,
            };
            match best {
                Some((inner, _)) if inner < span => {}
                Some((inner, _)) if inner == span => tied = true,
                _ => {
                    best = Some((span, s));
                    tied = false;
                }
            }
        }
        match best {
            Some((_, ty)) if !tied && count > 1 => Choice::Bound(ty),
            Some(_) => Choice::Unconstrained,
            None if count > 0 => Choice::Blocked,
            None => Choice::Unconstrained,
        }
    }

    pub(super) fn choose<'s>(
        &self,
        file: &File,
        from: Option<&Symbol>,
        spelling: &str,
        binding: Option<&imports::Binding<'_>>,
        candidates: impl Iterator<Item = &'s Symbol> + Clone,
    ) -> Choice<'s> {
        use Choice::*;
        let lang = file.language.as_str();
        if lang == "C++" {
            return cpp::choose(
                &self.cpp,
                file,
                from,
                from.map_or(0, |s| s.source_start_byte),
                spelling,
                candidates,
            );
        }
        if lang == "Zig" {
            return self.zig_type(file, from, spelling, candidates);
        }
        if !matches!(
            lang,
            "Java" | "C#" | "PHP" | "Swift" | "TypeScript" | "Python"
        ) {
            return Unconstrained;
        }
        let root = spelling.split('.').next().unwrap();
        if let Some(binding) = binding {
            if matches!(lang, "TypeScript" | "Python") {
                if binding.module && spelling == root {
                    return Blocked;
                }
                return best(
                    &file.path,
                    candidates.filter(|s| {
                        if lang == "TypeScript" {
                            // A bare npm specifier is not a local filename suffix.
                            return !binding.external_package()
                                && binding.matches_call(&file.path, &s.file_path);
                        }
                        python_module_matches(file, binding, s)
                    }),
                );
            }
        }
        if let Some(scopes) = self.scopes.get(file.path.as_str()) {
            let at = from.map_or(0, |s| s.source_start_byte);
            let scope = scope_at(scopes, at);
            let path = |s: &'s Symbol| self.names.get(s.id.as_str()).map(String::as_str);
            if lang == "C#" {
                if let Some(full) = spelling.strip_prefix("global::") {
                    return self.scoped_target(file, candidates.filter(|s| path(s) == Some(full)));
                }
                if let Some(target) = self.csharp_alias(file, at, root) {
                    let full = format!("{target}{}", &spelling[root.len()..]);
                    return self.scoped_target(
                        file,
                        candidates.filter(|s| path(s) == Some(full.as_str())),
                    );
                }
            }
            if lang == "PHP" {
                match self.php_type(file, at, spelling) {
                    Bound(ty) => {
                        let mut candidates = candidates;
                        return candidates.find(|s| s.id == ty.id).map_or(Blocked, Bound);
                    }
                    // An unqualified class is relative to this PHP namespace.
                    // A unique short name elsewhere is not an implicit import.
                    Blocked | Unconstrained => return Blocked,
                }
            }
            if matches!(lang, "Java" | "C#" | "Swift") && !spelling.contains('.') {
                let enclosing = candidates
                    .clone()
                    .filter(|s| s.file_path == file.path)
                    .filter_map(|s| {
                        self.owners
                            .get(s.id.as_str())
                            .filter(|r| r.contains(&at))
                            .map(|r| (r.len(), s))
                    })
                    .min_by_key(|(len, _)| *len);
                if let Some((_, ty)) = enclosing {
                    return Bound(ty);
                }
            }
            // A complete type name can include a nested type or a
            // relative namespace. Only a whole suffix can match.
            let in_ns = |s: &'s Symbol| {
                let prefix = path(s)?.strip_suffix(spelling)?;
                if prefix.is_empty() {
                    Some("")
                } else {
                    prefix.strip_suffix('.')
                }
            };
            // For Group.Item inside Outer, look for Outer.Group.Item
            // before Group.Item in a namespace or an import.
            // The owner path includes nested and partial declarations.
            if matches!(lang, "Java" | "C#" | "Swift") && spelling.contains('.') {
                let mut owner = from.and_then(|s| {
                    self.names
                        .get(s.container_id.as_str())
                        .map(String::as_str)
                        .or_else(|| {
                            self.names
                                .get(s.id.as_str())?
                                .rsplit_once('.')
                                .map(|(parent, _)| parent)
                        })
                });
                while let Some(prefix) = owner.filter(|p| *p != scope.namespace) {
                    let nested = candidates.clone().filter(|s| in_ns(s) == Some(prefix));
                    if nested.clone().next().is_some() {
                        return self.scoped_target(file, nested);
                    }
                    owner = prefix.rsplit_once('.').map(|(parent, _)| parent);
                }
            }
            if let Some(imports) = scope.imports.get(root) {
                if imports.iter().any(|i| i != &imports[0]) {
                    return Blocked;
                }
                return best(
                    &file.path,
                    candidates.filter(|s| {
                        path(s).is_some_and(|p| {
                            imports
                                .iter()
                                .any(|i| p.strip_prefix(i) == Some(&spelling[root.len()..]))
                        })
                    }),
                );
            }
            if lang != "C#" && spelling.contains('.') {
                // A Java nested constructor can omit its package (and even
                // the import in an incomplete example). Require one complete
                // owner suffix, never a unique leaf name.
                if lang == "Java" && crate::unicode::capitalised(root) && scope.opened.is_empty() {
                    let mut nested = candidates.clone().filter(|s| in_ns(s).is_some());
                    if let (Some(to), None) = (nested.next(), nested.next()) {
                        return Bound(to);
                    }
                }
                return best(
                    &file.path,
                    candidates.filter(|s| {
                        in_ns(s).is_some_and(|prefix| {
                            prefix.is_empty()
                                || prefix == scope.namespace
                                || scope.opened.contains(prefix)
                        })
                    }),
                );
            }
            let csharp = lang == "C#";
            if !scope.opened.is_empty()
                || !scope.namespace.is_empty()
                || csharp
                    && (spelling.contains('.')
                        || candidates.clone().nth(1).is_some()
                        || self.csharp_static_types(&file.path, at).next().is_some())
            {
                let mut active = scopes
                    .iter()
                    .rev()
                    .filter(|s| s.span.contains(&at))
                    .peekable();
                let mut namespace = scope.namespace.as_str();
                let mut shadowed = false;
                loop {
                    let same = candidates.clone().filter(|s| in_ns(s) == Some(namespace));
                    if same.clone().next().is_some() {
                        return self.scoped_target(file, same);
                    }
                    // Each C# namespace contributes its own usings *after*
                    // its declarations. A.B includes an implicit A scope,
                    // which has no directives unless lexically present.
                    if let Some(level) = active.next_if(|s| s.namespace == namespace) {
                        // `using static T;` also brings T's nested types.
                        let imported = candidates.clone().filter(|s| {
                            in_ns(s).is_some_and(|n| {
                                level.opened.contains(n)
                                    || level.csharp_static.iter().any(|(t, _)| t == n)
                            })
                        });
                        if let Some(first) = imported.clone().next() {
                            if imported.clone().any(|s| in_ns(s) != in_ns(first)) {
                                return Blocked;
                            }
                            return self.scoped_target(file, imported);
                        }
                        // If using B bound to A.B, a miss there cannot
                        // authorize a name-only fallback to global B.
                        if !level.relative_usings.is_empty() {
                            shadowed |= candidates.clone().any(|s| {
                                in_ns(s).is_some_and(|n| level.relative_usings.contains_key(n))
                            });
                        }
                    }
                    if !csharp || namespace.is_empty() {
                        break;
                    }
                    namespace = namespace.rsplit_once('.').map_or("", |(parent, _)| parent);
                }
                if shadowed || spelling.contains('.') {
                    return Blocked;
                }
            }
        }
        if candidates.clone().nth(1).is_some() {
            // In an incomplete C# file (for example, an omitted global
            // using), all parts of one class still denote a unique type.
            if lang == "C#" && self.partial_class(candidates.clone()) {
                return self.scoped_target(file, candidates);
            }
            let mut local = candidates.filter(|s| s.file_path == file.path);
            return match (local.next(), local.next()) {
                (Some(_), None) => Unconstrained,
                _ => Blocked,
            };
        }
        Unconstrained
    }
}

fn python_module_matches(file: &File, binding: &imports::Binding<'_>, s: &Symbol) -> bool {
    let base = stem(&s.file_path);
    let base = base.strip_suffix("/__init__").unwrap_or(base);
    binding.resolved.contains(s.file_path.as_str())
        || binding.raw.iter().any(|spec| {
            if spec.starts_with('.') {
                return binding.matches(&file.path, &s.file_path);
            }
            let suffix = spec.replace('.', "/");
            base.strip_suffix(&suffix)
                .is_some_and(|p| p.is_empty() || p.ends_with('/'))
        })
}

fn best<'s>(from: &str, candidates: impl Iterator<Item = &'s Symbol>) -> Choice<'s> {
    nearest(from, candidates.map(|s| (s.file_path.as_str(), s)))
        .map_or(Choice::Blocked, Choice::Bound)
}

// Apply the same proximity rule to a package initializer and its types.
// Only a strictly longer shared directory prefix can break a tie.
pub(super) fn nearest<'a, T>(
    from: &str,
    candidates: impl Iterator<Item = (&'a str, T)>,
) -> Option<T> {
    let mut result = None;
    let mut depth = None;
    for (path, candidate) in candidates {
        let common = directory(from)
            .split('/')
            .filter(|part| !part.is_empty())
            .zip(directory(path).split('/'))
            .take_while(|(a, b)| a == b)
            .count();
        if depth == Some(common) {
            result = None;
        } else if depth.is_none_or(|d| common > d) {
            depth = Some(common);
            result = Some(candidate);
        }
    }
    result
}

impl<'a> Calls<'a> {
    // Only constrain a constructor when the name actually denotes a type.
    // Function calls retain their lexical and overload rules in both profiles.
    pub(super) fn constructor(
        &self,
        from: Option<&Symbol>,
        name: &str,
        binding: Option<&imports::Binding<'_>>,
        eligible: impl Fn(&&Symbol) -> bool + Clone,
    ) -> Choice<'a> {
        // PHP's explicit new expressions are resolved separately. A Zig
        // type name in a call is a receiver, which the receiver pass binds.
        if matches!(self.source.language.as_str(), "PHP" | "Zig") {
            return Choice::Unconstrained;
        }
        // An alias names a type, but a callable of the alias's own spelling
        // keeps its precedence as a call.
        let lookup = self.type_imports.lookup_name(self.source, from, name);
        if lookup != name
            && (self
                .global
                .get(name)
                .into_iter()
                .flatten()
                .copied()
                .filter(eligible.clone())
                .any(|s| s.language == self.source.language && !is_type(s))
                || from.is_some_and(|f| self.csharp_scope_declares(f, name)))
        {
            return Choice::Unconstrained;
        }
        let candidates = self
            .global
            .get(lookup)
            .into_iter()
            .flatten()
            .copied()
            .filter(eligible)
            .filter(|s| {
                s.language == self.source.language || js(&s.language) && js(&self.source.language)
            });
        if candidates.clone().next().is_none() || candidates.clone().any(|s| !is_type(s)) {
            return Choice::Unconstrained;
        }
        self.type_imports
            .choose(self.source, from, name, binding, candidates)
    }
}

#[cfg(test)]
mod tests;
