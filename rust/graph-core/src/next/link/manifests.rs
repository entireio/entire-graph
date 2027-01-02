//! Declared dependencies of package manifests and the imports they serve.
//!
//! `package.json`, `Cargo.toml`, `pyproject.toml`, `pom.xml` and `go.mod`
//! each yield one `dependency` record per declared dependency, carrying the
//! manifest, the section and the version constraint as written. Every format
//! is read by its own parser (serde_json, the `toml` crate, quick-xml and a
//! go.mod tokenizer); a manifest the parser rejects yields no records.
//!
//! [`Links`] then connects imports to those records. It watches the IMPORTS
//! relations other passes emit and, after them, adds one IMPORTS relation from
//! the importing file to the dependency record of the manifest that declares
//! the imported package. It never changes how an import binds, and where the
//! declaring record cannot be determined it emits nothing. Registries and
//! lockfiles are not read.
use crate::model::{hash, normalize, Entity, Evidence, File, Inventory, Relation};
use std::collections::{HashMap, HashSet};

pub(crate) const KIND: &str = "dependency";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Ecosystem {
    Npm,
    Cargo,
    Python,
    Maven,
    Go,
}

impl Ecosystem {
    fn of_manifest(path: &str) -> Option<Self> {
        match path.rsplit('/').next()? {
            "package.json" => Some(Self::Npm),
            "Cargo.toml" => Some(Self::Cargo),
            "pyproject.toml" => Some(Self::Python),
            "pom.xml" => Some(Self::Maven),
            "go.mod" => Some(Self::Go),
            _ => None,
        }
    }

    fn of_source(language: &str) -> Option<Self> {
        match language {
            "JavaScript" | "TypeScript" | "Vue" | "Svelte" | "Astro" => Some(Self::Npm),
            "Rust" => Some(Self::Cargo),
            "Python" => Some(Self::Python),
            "Java" | "Kotlin" | "Scala" | "Groovy" => Some(Self::Maven),
            "Go" => Some(Self::Go),
            _ => None,
        }
    }

    fn manifest(self) -> &'static str {
        match self {
            Self::Npm => "package.json",
            Self::Cargo => "Cargo.toml",
            Self::Python => "pyproject.toml",
            Self::Maven => "pom.xml",
            Self::Go => "go.mod",
        }
    }
}

/// One declared dependency, as written in its manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Dependency {
    /// The table, object or element that declares it, such as
    /// `devDependencies`, `target.'cfg(unix)'.dependencies` or `require`.
    pub section: String,
    /// The name code refers to: the npm, Cargo or Python key, the Maven
    /// artifactId or the Go module path.
    pub name: String,
    /// Maven groupId.
    pub group: String,
    /// Cargo `package = "..."`: the crate behind a renamed key.
    pub package: String,
    /// The version constraint as written, or the source when there is none
    /// (`workspace`, `path ../core`, `git <url>`).
    pub constraint: String,
    /// Maven scope, Go `// indirect`.
    pub note: String,
    /// The directory of a local path dependency, as written: Cargo and
    /// Poetry `path`, a `[tool.uv.sources]` `path`, npm `file:` and `link:`,
    /// and a go.mod `replace` with a local directory.
    pub local_path: String,
    /// Cargo `[workspace.dependencies]`: a template members inherit, which
    /// code cannot import directly.
    pub template: bool,
    pub start_line: usize,
    pub end_line: usize,
}

impl Dependency {
    fn signature(&self) -> String {
        let mut out = format!("{}: ", self.section);
        if !self.group.is_empty() {
            out.push_str(&self.group);
            out.push(':');
        }
        out.push_str(&self.name);
        if !self.package.is_empty() && self.package != self.name {
            out.push_str(&format!(" (package {})", self.package));
        }
        if !self.constraint.is_empty() {
            out.push(' ');
            // The constraint of a git or URL dependency may carry a token.
            // An npm alias (`npm:name@range`) has the shape of a DSN but
            // names a package.
            let alias = self
                .constraint
                .strip_prefix("npm:")
                .is_some_and(|rest| !rest.contains(':'));
            if !alias && crate::syntax::secrets::secret_text(self.constraint.as_bytes()) {
                out.push_str(crate::syntax::secrets::REDACTED);
            } else {
                out.push_str(&self.constraint);
            }
        }
        if !self.note.is_empty() {
            out.push_str(&format!(" ({})", self.note));
        }
        normalize(&out)
    }
}

/// A parsed manifest: its declared dependencies and, for Maven, where its
/// parent POM is, whose dependencies it inherits.
#[derive(Debug, Default)]
pub(crate) struct Manifest {
    pub dependencies: Vec<Dependency>,
    /// Maven `<parent>`: its `<relativePath>`, `../pom.xml` when the element
    /// is absent, and empty when `<relativePath/>` turns local lookup off.
    pub parent: Option<String>,
    /// Maven: the module's own groupId (or its parent's) and artifactId.
    pub coordinates: Option<(String, String)>,
    /// Maven: the groupId of the `<parent>` element.
    pub parent_group: String,
    /// Maven: the `<properties>` the POM defines.
    pub properties: HashMap<String, String>,
}

/// Parses a manifest by its file name. Any other file yields nothing; a
/// manifest its parser rejects is an error naming what it is not.
pub(crate) fn parse(path: &str, src: &[u8]) -> Result<Manifest, &'static str> {
    let Some(ecosystem) = Ecosystem::of_manifest(path) else {
        return Ok(Manifest::default());
    };
    let Ok(text) = std::str::from_utf8(src) else {
        return Err("manifest is not UTF-8 text");
    };
    // A byte-order mark is not part of any of these grammars.
    let (skip, text) = match text.strip_prefix('\u{feff}') {
        Some(rest) => ('\u{feff}'.len_utf8(), rest),
        None => (0, text),
    };
    let lines = Lines::new(skip, src);
    let mut manifest = match ecosystem {
        Ecosystem::Npm => npm(text, &lines),
        Ecosystem::Cargo => cargo(text, &lines),
        Ecosystem::Python => python(text, &lines),
        Ecosystem::Maven => maven(text, &lines),
        Ecosystem::Go => go(text, &lines),
    }
    .ok_or(match ecosystem {
        Ecosystem::Npm => "package.json is not valid JSON",
        Ecosystem::Cargo | Ecosystem::Python => "manifest is not valid TOML",
        Ecosystem::Maven => "pom.xml is not well-formed XML without a document type",
        Ecosystem::Go => "go.mod is not valid go.mod syntax",
    })?;
    manifest.dependencies.retain(|d| !d.name.is_empty());
    manifest.dependencies.sort_by(|a, b| {
        (a.start_line, &a.section, &a.name).cmp(&(b.start_line, &b.section, &b.name))
    });
    Ok(manifest)
}

pub(crate) fn supported(path: &str) -> bool {
    Ecosystem::of_manifest(path).is_some()
}

/// Use the same parsed dependencies for published declarations and binding.
pub(crate) fn entities(manifest: &Manifest, src: &[u8]) -> Vec<Entity> {
    if manifest.dependencies.is_empty() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(src);
    let lines: Vec<&str> = text.split('\n').collect();
    manifest
        .dependencies
        .iter()
        .map(|d| {
            let block = lines
                .get(d.start_line - 1..d.end_line.min(lines.len()))
                .map(|l| l.join("\n"))
                .unwrap_or_default();
            let mut e = Entity {
                kind: KIND.into(),
                // A name declared twice is told apart by where it is
                // declared, never by its version, so a version bump keeps
                // the ID.
                id_signature: Some(format!("{} {}", d.section, d.group).into()),
                signature: d.signature(),
                start_line: d.start_line,
                end_line: d.end_line,
                body_hash: hash(&normalize(&block)),
                // Package names are kept verbatim: `@types/node`,
                // `golang.org/x/sync` and `jackson-databind` are names.
                name: d.name.clone(),
                ..Default::default()
            };
            e.fingerprint = crate::syntax::fingerprint(&e, &block);
            e
        })
        .collect()
}

/// The file-scoped partial failure of a manifest its parser rejected.
pub(crate) fn failure(path: &str, language: &str, detail: &str) -> crate::model::Diagnostic {
    crate::model::Diagnostic {
        code: "E_PARSE_ERROR".into(),
        severity: "warning".into(),
        effect_scope: "file".into(),
        file_path: path.into(),
        language: language.into(),
        effect_on_semantic_completeness:
            "manifest did not parse; its dependency records and the import links to them are missing"
                .into(),
        detail: detail.into(),
    }
}

/// Byte offset to one-based line, measured in the file as stored.
struct Lines {
    starts: Vec<usize>,
    skip: usize,
}

impl Lines {
    fn new(skip: usize, src: &[u8]) -> Self {
        let starts = std::iter::once(0)
            .chain(
                src.iter()
                    .enumerate()
                    .filter(|(_, &b)| b == b'\n')
                    .map(|(i, _)| i + 1),
            )
            .collect();
        Self { starts, skip }
    }

    /// The line of a byte offset into the text after any byte-order mark.
    fn line(&self, offset: usize) -> usize {
        match self.starts.binary_search(&(offset + self.skip)) {
            Ok(i) => i + 1,
            Err(i) => i,
        }
    }
}

type TomlTable<'i> = toml::de::DeTable<'i>;
type TomlValue<'i> = toml::de::DeValue<'i>;
type Spanned<T> = toml::Spanned<T>;

fn toml_table<'a, 'i>(table: &'a TomlTable<'i>, key: &str) -> Option<&'a TomlTable<'i>> {
    match table.get(key).map(Spanned::get_ref) {
        Some(TomlValue::Table(t)) => Some(t),
        _ => None,
    }
}

fn toml_str<'a>(table: &'a TomlTable<'_>, key: &str) -> Option<&'a str> {
    match table.get(key).map(Spanned::get_ref) {
        Some(TomlValue::String(s)) => Some(s),
        _ => None,
    }
}

/// Lines of a table entry: from its key to the end of its value. A dotted
/// key (`serde.workspace = true`) or a `[dependencies.serde]` header gives
/// its implicit table a span that need not follow the key.
fn toml_lines(
    lines: &Lines,
    key: &Spanned<toml::de::DeString<'_>>,
    value: &Spanned<TomlValue<'_>>,
) -> (usize, usize) {
    let start = key.span().start;
    let end = value.span().end.max(key.span().end);
    let first = lines.line(start);
    let last = lines.line(end.saturating_sub(1).max(start));
    (first, last.max(first))
}

// ----------------------------------------------------------------------- links

/// Evidence kinds of resolved IMPORTS relations whose detail is the import
/// as written, naming a workspace package or a renamed or inherited crate.
const RESOLVED_PACKAGE_IMPORTS: [&str; 6] = [
    "package_workspace_import",
    "package_workspace_exports_import",
    "package_exports_import",
    "package_json_import",
    "cargo_package_import",
    "go_mod_import",
];

/// The package an import names, in the form its manifest declares it.
fn package_of(ecosystem: Ecosystem, spec: &str) -> Option<&str> {
    let spec = spec.trim();
    match ecosystem {
        Ecosystem::Npm => {
            if spec.starts_with(['.', '/', '#', '~']) || spec.contains(':') || spec.is_empty() {
                return None;
            }
            let mut parts = spec.splitn(3, '/');
            let first = parts.next()?;
            if first.starts_with('@') {
                let second = parts.next().filter(|s| !s.is_empty())?;
                Some(&spec[..first.len() + 1 + second.len()])
            } else {
                Some(first)
            }
        }
        Ecosystem::Cargo => {
            let spec = spec.strip_prefix("::").unwrap_or(spec);
            let krate = spec.split("::").next()?.trim();
            (!krate.is_empty() && !matches!(krate, "crate" | "self" | "super")).then_some(krate)
        }
        Ecosystem::Python => {
            let top = spec.split('.').next()?.trim();
            (!top.is_empty()).then_some(top)
        }
        Ecosystem::Maven | Ecosystem::Go => (!spec.is_empty()).then_some(spec),
    }
}

/// Whether `prefix` is `path` or a whole-segment prefix of it.
fn segment_prefix(path: &str, prefix: &str, separator: char) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(separator))
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Declared {
    path: String,
    /// The repository path of the parent POM, when it is local.
    parent: Option<String>,
    /// Maven: the module's own groupId and artifactId.
    coordinates: Option<(String, String)>,
    /// Maven: the groupId of its `<parent>`.
    parent_group: String,
    /// Maven: the `<properties>` it defines.
    properties: HashMap<String, String>,
    /// (dependency, symbol ID)
    records: Vec<(Dependency, String)>,
}

struct Pending {
    from: u32,
    spec: String,
    /// A JVM or Python import resolved to a file of this repository, which
    /// needs that ecosystem's own lookup rule.
    module: bool,
    /// Any import resolved to a file of this repository: that file's ID.
    target: Option<u32>,
    evidence: Box<[Evidence]>,
}

/// Evidence kinds of JVM imports resolved to a class of this repository.
const RESOLVED_JVM_IMPORTS: [&str; 2] = ["jvm_package_import", "jvm_manifest_package_import"];

/// Evidence kinds of Python imports resolved to a module of this
/// repository, whose detail is the import as written.
const RESOLVED_PYTHON_IMPORTS: [&str; 3] = [
    "python_module_import",
    "python_namespace_import",
    "python_project_import",
];

/// Connects imports to the dependency records of the manifests that declare
/// them. Observe every relation of the snapshot, then call `finish`.
pub(crate) struct Links {
    // Without a manifest there is nothing to link to, and nothing to keep.
    files: HashMap<String, u32>,
    pending: Vec<Pending>,
}

impl Links {
    pub(crate) fn new(inv: &Inventory) -> Self {
        Self {
            files: if inv.files.iter().any(|f| supported(&f.path)) {
                inv.files
                    .iter()
                    .enumerate()
                    .map(|(i, f)| (f.id.clone(), i as u32))
                    .collect()
            } else {
                HashMap::new()
            },
            pending: Vec::new(),
        }
    }

    pub(crate) fn observe(&mut self, r: &Relation) {
        if self.files.is_empty() || r.kind != "IMPORTS" {
            return;
        }
        let Some(&from) = self.files.get(&r.from_id) else {
            return;
        };
        let mut module = false;
        let spec = if let Some(value) = r.to_id.strip_prefix("external:import:") {
            value
        } else if r.target_kind == "file" {
            if let Some(e) = r
                .evidence
                .iter()
                .find(|e| RESOLVED_PACKAGE_IMPORTS.contains(&e.kind.as_str()))
            {
                e.detail.as_str()
            } else if r
                .evidence
                .iter()
                .any(|e| RESOLVED_JVM_IMPORTS.contains(&e.kind.as_str()))
            {
                module = true;
                ""
            } else if let Some(e) = r
                .evidence
                .iter()
                .find(|e| RESOLVED_PYTHON_IMPORTS.contains(&e.kind.as_str()))
            {
                module = true;
                e.detail.as_str()
            } else {
                return;
            }
        } else {
            return;
        };
        let target = (r.target_kind == "file")
            .then(|| self.files.get(&r.to_id).copied())
            .flatten();
        self.pending.push(Pending {
            from,
            spec: spec.to_owned(),
            module,
            target,
            evidence: r.evidence.clone().into_boxed_slice(),
        });
    }

    pub(crate) fn finish(self, inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
        if self.pending.is_empty() {
            return;
        }
        // A skipped input may still delimit a package. It has no published
        // dependency symbols but can provide local Maven coordinates.
        let missing: Vec<_> = inv
            .files
            .iter()
            .filter(|f| f.manifest.is_none() && supported(&f.path))
            .map(|f| declared(f, parse(&f.path, &f.content).unwrap_or_default()))
            .collect();
        let manifests: HashMap<_, _> = inv
            .files
            .iter()
            .filter_map(|f| f.manifest.as_deref())
            .chain(&missing)
            .map(|m| (m.path.as_str(), m))
            .collect();
        if manifests.is_empty() {
            return;
        }
        drop(self.files);
        let mut seen = HashSet::new();
        for p in self.pending {
            let file = &inv.files[p.from as usize];
            let target = p.target.map(|i| &inv.files[i as usize]);
            let Some(ecosystem) = Ecosystem::of_source(&file.language) else {
                continue;
            };
            let links = match p.module {
                true => match target {
                    Some(target) if ecosystem == Ecosystem::Maven => {
                        resolve_module(&manifests, &file.path, &target.path)
                    }
                    // A local module answers to a declaration only when that
                    // declaration is a path dependency containing it.
                    Some(_) if ecosystem == Ecosystem::Python => {
                        let Some(package) = package_of(ecosystem, &p.spec) else {
                            continue;
                        };
                        resolve(&manifests, ecosystem, &file.path, package)
                            .into_iter()
                            .filter(|(_, d, _)| !d.local_path.is_empty())
                            .collect()
                    }
                    _ => continue,
                },
                false => match package_of(ecosystem, &p.spec) {
                    Some(package) => resolve(&manifests, ecosystem, &file.path, package),
                    None => continue,
                },
            };
            let target = target.map(|f| f.path.as_str());
            // A local path dependency serves the package at that path: the
            // path must hold the ecosystem's manifest, and a resolved import
            // must land inside it. Otherwise there is no link.
            let links = links.into_iter().filter(|(manifest, d, _)| {
                d.local_path.is_empty()
                    || at_path(&manifests, ecosystem, manifest, &d.local_path, target)
            });
            for (manifest, dependency, id) in links {
                if !seen.insert((p.from, id)) {
                    continue;
                }
                let mut evidence = p.evidence.to_vec();
                evidence.push(Evidence::new(
                    "manifest_dependency",
                    manifest,
                    dependency.start_line,
                    dependency.end_line,
                    &dependency.signature(),
                ));
                emit(Relation {
                    record_type: "relation",
                    from_id: file.id.clone(),
                    to_id: id.to_owned(),
                    kind: "IMPORTS".into(),
                    confidence: 0.85,
                    reason: "package import linked to the manifest dependency that declares it"
                        .into(),
                    relation_scope: "module".into(),
                    resolution: "import_resolved".into(),
                    target_kind: "symbol".into(),
                    evidence,
                    ..Default::default()
                });
            }
        }
    }
}

/// The dependency records of one manifest file, keyed to their symbols.
/// Records that share a line and a name are paired in order, as their
/// symbol IDs are.
pub(crate) fn declared(f: &File, mut manifest: Manifest) -> Declared {
    let coordinates = manifest.coordinates;
    let dir = f.path.rsplit_once('/').map_or("", |p| p.0);
    let parent = manifest
        .parent
        .as_deref()
        .filter(|rel| !rel.is_empty())
        .and_then(|rel| join(dir, rel))
        .map(|path| {
            if path.ends_with(".xml") {
                path
            } else if path.is_empty() {
                "pom.xml".to_owned()
            } else {
                format!("{path}/pom.xml")
            }
        });
    let mut ids: HashMap<(usize, &str), Vec<&str>> = HashMap::new();
    for s in f.symbols.iter().filter(|s| s.kind == KIND) {
        ids.entry((s.start_line, s.name.as_str()))
            .or_default()
            .push(s.id.as_str());
    }
    let mut used: HashMap<(usize, String), usize> = HashMap::new();
    let mut records = Vec::new();
    for d in std::mem::take(&mut manifest.dependencies) {
        let n = used.entry((d.start_line, d.name.clone())).or_default();
        let id = ids
            .get(&(d.start_line, d.name.as_str()))
            .and_then(|v| v.get(*n))
            .map(|id| (*id).to_owned());
        if let Some(id) = id {
            *n += 1;
            records.push((d, id));
        }
    }
    Declared {
        path: f.path.clone(),
        parent,
        coordinates,
        parent_group: manifest.parent_group,
        properties: manifest.properties,
        records,
    }
}

/// The manifests named `name` that enclose `file`, nearest first.
fn enclosing<'a>(
    manifests: &'a HashMap<&str, &Declared>,
    file: &str,
    name: &'static str,
) -> impl Iterator<Item = &'a Declared> + 'a {
    // A file at the repository root has the root as its directory.
    let mut dir = Some(file.rsplit_once('/').map_or("", |p| p.0).to_owned());
    std::iter::from_fn(move || loop {
        let current = dir.take()?;
        let path = if current.is_empty() {
            name.to_owned()
        } else {
            format!("{current}/{name}")
        };
        if !current.is_empty() {
            dir = Some(current.rsplit_once('/').map_or("", |p| p.0).to_owned());
        }
        if let Some(&m) = manifests.get(path.as_str()) {
            return Some(m);
        }
    })
}

/// The records an import of `package` from `source` resolves to: those of
/// the nearest manifest that declares it under its ecosystem's rules.
fn resolve<'a>(
    manifests: &'a HashMap<&str, &Declared>,
    ecosystem: Ecosystem,
    source: &str,
    package: &str,
) -> Vec<(&'a str, &'a Dependency, &'a str)> {
    let found = |scope: &[&'a Declared]| -> Vec<_> {
        let m = scope[0];
        matches(m, ecosystem, package, scope)
            .into_iter()
            .map(|(d, id)| (m.path.as_str(), d, id))
            .collect()
    };
    let candidates: Vec<&Declared> = match ecosystem {
        // A Maven module inherits from the parent POM it names, which need
        // not be in an enclosing directory.
        Ecosystem::Maven => maven_chain(manifests, source),
        // npm resolves a package from any enclosing node_modules, so an
        // enclosing manifest may declare it for a whole workspace.
        Ecosystem::Npm => enclosing(manifests, source, ecosystem.manifest()).collect(),
        // A crate, a Python project and a Go module declare their own.
        _ => enclosing(manifests, source, ecosystem.manifest())
            .take(1)
            .collect(),
    };
    // References in a POM read that POM and the parents it inherits from.
    (0..candidates.len())
        .map(|i| found(&candidates[i..]))
        .find(|links| !links.is_empty())
        .unwrap_or_default()
}

/// Whether the local path dependency `rel`, declared in `manifest`, names a
/// directory of this repository that holds the ecosystem's manifest and, for
/// an import resolved to a file, contains that file.
fn at_path(
    manifests: &HashMap<&str, &Declared>,
    ecosystem: Ecosystem,
    manifest: &str,
    rel: &str,
    target: Option<&str>,
) -> bool {
    let dir = manifest.rsplit_once('/').map_or("", |p| p.0);
    let rel = rel.trim_end_matches('/');
    let Some(root) = join(dir, rel) else {
        return false;
    };
    let marker = if root.is_empty() {
        ecosystem.manifest().to_owned()
    } else {
        format!("{root}/{}", ecosystem.manifest())
    };
    manifests.contains_key(marker.as_str())
        && target.is_none_or(|t| root.is_empty() || t.starts_with(&format!("{root}/")))
}

/// `rel` resolved against the repository directory `dir`, or nothing when it
/// is absolute or leaves the repository.
fn join(dir: &str, rel: &str) -> Option<String> {
    if rel.starts_with('/') || rel.contains('\\') || rel.contains(':') {
        return None;
    }
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for part in rel.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// `scope` is the manifest and, for Maven, the parents it inherits from.
fn matches<'a>(
    m: &'a Declared,
    ecosystem: Ecosystem,
    package: &str,
    scope: &[&Declared],
) -> Vec<(&'a Dependency, &'a str)> {
    let records = m.records.iter().filter(|(d, _)| !d.template);
    match ecosystem {
        Ecosystem::Npm => records
            .filter(|(d, _)| d.name == package)
            .map(|(d, id)| (d, id.as_str()))
            .collect(),
        // Code names a crate by its key, with `-` read as `_`.
        Ecosystem::Cargo => records
            .filter(|(d, _)| d.name.replace('-', "_") == package)
            .map(|(d, id)| (d, id.as_str()))
            .collect(),
        Ecosystem::Python => {
            let module = python_name(package);
            records
                .filter(|(d, _)| python_name(&d.name) == module)
                .map(|(d, id)| (d, id.as_str()))
                .collect()
        }
        // The longest module path that is the import path or a prefix of it.
        Ecosystem::Go => {
            let candidates: Vec<_> = records
                .filter(|(d, _)| segment_prefix(package, &d.name, '/'))
                .collect();
            let Some(longest) = candidates.iter().map(|(d, _)| d.name.len()).max() else {
                return Vec::new();
            };
            candidates
                .into_iter()
                .filter(|(d, _)| d.name.len() == longest)
                .map(|(d, id)| (d, id.as_str()))
                .collect()
        }
        // A JVM import names a package, not an artifact. Only a groupId that
        // prefixes the import narrows it down, and only to one artifact: the
        // longest such groupId, then the artifact whose name holds the next
        // package segment. `${...}` references are read first; one that
        // cannot be read matches nothing. Anything less is no link.
        Ecosystem::Maven => {
            let candidates: Vec<_> = records
                .filter_map(|(d, id)| {
                    let group = expand(&d.group, scope)?;
                    let name = expand(&d.name, scope)?;
                    (!group.is_empty() && segment_prefix(package, &group, '.')).then_some((
                        group,
                        name,
                        d,
                        id.as_str(),
                    ))
                })
                .collect();
            let Some(longest) = candidates.iter().map(|c| c.0.len()).max() else {
                return Vec::new();
            };
            let mut best: Vec<_> = candidates
                .into_iter()
                .filter(|c| c.0.len() == longest)
                .collect();
            let artifacts: HashSet<_> = best.iter().map(|c| (c.0.clone(), c.1.clone())).collect();
            if artifacts.len() > 1 {
                let next = package[longest..]
                    .trim_start_matches('.')
                    .split('.')
                    .next()
                    .unwrap_or("");
                best.retain(|c| c.1.split(['-', '.', '_']).any(|t| t == next));
                let artifacts: HashSet<_> =
                    best.iter().map(|c| (c.0.clone(), c.1.clone())).collect();
                if artifacts.len() != 1 {
                    return Vec::new();
                }
            }
            best.into_iter().map(|c| (c.2, c.3)).collect()
        }
    }
}

#[path = "../lang/javascript/manifest.rs"]
mod javascript_manifest;
use self::javascript_manifest::npm;

#[path = "../lang/rust/manifest.rs"]
mod rust_manifest;
use self::rust_manifest::cargo;

#[path = "../lang/python/manifest.rs"]
mod python_manifest;
use self::python_manifest::{python, python_name};
#[cfg(test)]
use python_manifest::pep508;

#[path = "../lang/jvm/manifest.rs"]
mod jvm_manifest;
use self::jvm_manifest::{expand, maven, maven_chain, resolve_module};

#[path = "../lang/go/manifest.rs"]
mod go_manifest;
use self::go_manifest::go;

#[cfg(test)]
#[path = "../../manifests/tests.rs"]
mod tests;
