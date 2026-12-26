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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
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

/// The `dependency` entities of a manifest, in source order, or why the
/// manifest was rejected.
pub(crate) fn entities(path: &str, src: &[u8]) -> Result<Vec<Entity>, &'static str> {
    let manifest = parse(path, src)?;
    if manifest.dependencies.is_empty() {
        return Ok(Vec::new());
    }
    let text = String::from_utf8_lossy(src);
    let lines: Vec<&str> = text.split('\n').collect();
    Ok(manifest
        .dependencies
        .into_iter()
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
                name: d.name,
                ..Default::default()
            };
            e.fingerprint = crate::syntax::fingerprint(&e, &block);
            e
        })
        .collect())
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

// ---------------------------------------------------------------- package.json

fn npm(text: &str, lines: &Lines) -> Option<Manifest> {
    use serde_json::value::RawValue;
    let base = text.as_ptr() as usize;
    let offset = |raw: &RawValue| raw.get().as_ptr() as usize - base;
    let root: HashMap<String, &RawValue> = serde_json::from_str(text).ok()?;
    let mut out = Manifest::default();
    for section in [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ] {
        let Some(raw) = root.get(section) else {
            continue;
        };
        // A section that is not an object declares nothing.
        let Ok(entries) = serde_json::from_str::<HashMap<String, &RawValue>>(raw.get()) else {
            continue;
        };
        for (name, value) in entries {
            // A version range, tag, path or URL; anything else is not a
            // declaration npm accepts.
            let Ok(constraint) = serde_json::from_str::<String>(value.get()) else {
                continue;
            };
            let start = offset(value);
            // A tarball (`file:pkg-1.0.0.tgz`) is a package file, not a
            // directory: it is linked by name like a registry package.
            let local_path = ["file:", "link:"]
                .iter()
                .find_map(|scheme| constraint.strip_prefix(scheme))
                .filter(|path| {
                    ![".tgz", ".tar.gz", ".tar"]
                        .iter()
                        .any(|ext| path.ends_with(ext))
                })
                .unwrap_or_default()
                .to_owned();
            out.dependencies.push(Dependency {
                section: section.into(),
                name,
                local_path,
                constraint,
                start_line: lines.line(start),
                end_line: lines.line(start + value.get().len()),
                ..Default::default()
            });
        }
    }
    Some(out)
}

// ------------------------------------------------------------------ Cargo.toml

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

fn cargo(text: &str, lines: &Lines) -> Option<Manifest> {
    let doc = toml::de::DeTable::parse(text).ok()?;
    let doc = doc.get_ref();
    let mut out = Manifest::default();
    let mut read = |section: String, table: &TomlTable<'_>, template: bool| {
        for (key, value) in table.iter() {
            let (start_line, end_line) = toml_lines(lines, key, value);
            let mut d = Dependency {
                section: section.clone(),
                name: key.get_ref().to_string(),
                template,
                start_line,
                end_line,
                ..Default::default()
            };
            match value.get_ref() {
                TomlValue::String(version) => d.constraint = version.to_string(),
                TomlValue::Table(spec) => {
                    d.package = toml_str(spec, "package").unwrap_or_default().into();
                    d.local_path = toml_str(spec, "path").unwrap_or_default().into();
                    let inherited = matches!(
                        spec.get("workspace").map(Spanned::get_ref),
                        Some(TomlValue::Boolean(true))
                    );
                    d.constraint = if let Some(version) = toml_str(spec, "version") {
                        version.into()
                    } else if inherited {
                        "workspace".into()
                    } else if let Some(path) = toml_str(spec, "path") {
                        format!("path {path}")
                    } else if let Some(url) = toml_str(spec, "git") {
                        let pin = ["rev", "tag", "branch"]
                            .into_iter()
                            .find_map(|k| toml_str(spec, k).map(|v| format!(" {k} {v}")))
                            .unwrap_or_default();
                        format!("git {url}{pin}")
                    } else {
                        String::new()
                    };
                    if inherited && d.constraint != "workspace" {
                        d.constraint = format!("workspace {}", d.constraint);
                    }
                }
                // Not a dependency specification Cargo accepts.
                _ => continue,
            }
            out.dependencies.push(d);
        }
    };
    const SECTIONS: [&str; 5] = [
        "dependencies",
        "dev-dependencies",
        "build-dependencies",
        "dev_dependencies",
        "build_dependencies",
    ];
    for section in SECTIONS {
        if let Some(table) = toml_table(doc, section) {
            read(section.into(), table, false);
        }
    }
    if let Some(targets) = toml_table(doc, "target") {
        for (cfg, target) in targets.iter() {
            let TomlValue::Table(target) = target.get_ref() else {
                continue;
            };
            for section in SECTIONS {
                if let Some(table) = toml_table(target, section) {
                    read(format!("target.{}.{section}", cfg.get_ref()), table, false);
                }
            }
        }
    }
    if let Some(table) = toml_table(doc, "workspace").and_then(|w| toml_table(w, "dependencies")) {
        read("workspace.dependencies".into(), table, true);
    }
    Some(out)
}

// -------------------------------------------------------------- pyproject.toml

/// The distribution name and the rest of a PEP 508 requirement: version
/// specifiers, a direct reference and environment markers. Extras are not
/// part of the name.
fn pep508(requirement: &str) -> Option<(&str, &str)> {
    let requirement = requirement.trim();
    let end = requirement
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
        .unwrap_or(requirement.len());
    let name = requirement[..end].trim_end_matches(['.', '_', '-']);
    if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return None;
    }
    let mut rest = requirement[name.len()..].trim_start();
    if let Some(tail) = rest.strip_prefix('[') {
        rest = tail.split_once(']')?.1.trim_start();
    }
    Some((name, rest))
}

/// PEP 503 name normalization, with `_` as the separator so that a
/// distribution name compares equal to the module it installs when they are
/// spelled alike (`typing-extensions` and `typing_extensions`).
fn python_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.') {
            if !out.ends_with('_') {
                out.push('_');
            }
        } else {
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}

fn python(text: &str, lines: &Lines) -> Option<Manifest> {
    let doc = toml::de::DeTable::parse(text).ok()?;
    let doc = doc.get_ref();
    let mut out = Manifest::default();
    let mut requirements = |section: String, items: &Spanned<TomlValue<'_>>| {
        let TomlValue::Array(items) = items.get_ref() else {
            return;
        };
        for item in items.iter() {
            // PEP 735 `{include-group = "..."}` names a group, not a package.
            let TomlValue::String(requirement) = item.get_ref() else {
                continue;
            };
            let Some((name, rest)) = pep508(requirement) else {
                continue;
            };
            let span = item.span();
            out.dependencies.push(Dependency {
                section: section.clone(),
                name: name.into(),
                constraint: rest.into(),
                start_line: lines.line(span.start),
                end_line: lines.line(span.end.saturating_sub(1).max(span.start)),
                ..Default::default()
            });
        }
    };
    if let Some(project) = toml_table(doc, "project") {
        if let Some(items) = project.get("dependencies") {
            requirements("project.dependencies".into(), items);
        }
        if let Some(extras) = toml_table(project, "optional-dependencies") {
            for (extra, items) in extras.iter() {
                requirements(
                    format!("project.optional-dependencies.{}", extra.get_ref()),
                    items,
                );
            }
        }
    }
    if let Some(groups) = toml_table(doc, "dependency-groups") {
        for (group, items) in groups.iter() {
            requirements(format!("dependency-groups.{}", group.get_ref()), items);
        }
    }
    // Poetry declares a table per section; `python` is the interpreter.
    let mut poetry = |section: String, table: &TomlTable<'_>| {
        for (key, value) in table.iter() {
            if key.get_ref().eq_ignore_ascii_case("python") {
                continue;
            }
            let constraint = match value.get_ref() {
                TomlValue::String(v) => v.to_string(),
                TomlValue::Table(spec) => ["version", "path", "git", "url"]
                    .into_iter()
                    .find_map(|k| {
                        toml_str(spec, k).map(|v| {
                            if k == "version" {
                                v.to_owned()
                            } else {
                                format!("{k} {v}")
                            }
                        })
                    })
                    .unwrap_or_default(),
                // Multiple-constraint arrays: one per environment.
                TomlValue::Array(_) => String::new(),
                _ => continue,
            };
            let local_path = match value.get_ref() {
                TomlValue::Table(spec) => toml_str(spec, "path").unwrap_or_default().to_owned(),
                _ => String::new(),
            };
            let (start_line, end_line) = toml_lines(lines, key, value);
            out.dependencies.push(Dependency {
                section: section.clone(),
                name: key.get_ref().to_string(),
                constraint,
                local_path,
                start_line,
                end_line,
                ..Default::default()
            });
        }
    };
    if let Some(tool) = toml_table(doc, "tool").and_then(|t| toml_table(t, "poetry")) {
        for section in ["dependencies", "dev-dependencies"] {
            if let Some(table) = toml_table(tool, section) {
                poetry(format!("tool.poetry.{section}"), table);
            }
        }
        if let Some(groups) = toml_table(tool, "group") {
            for (group, spec) in groups.iter() {
                if let TomlValue::Table(spec) = spec.get_ref() {
                    if let Some(table) = toml_table(spec, "dependencies") {
                        poetry(
                            format!("tool.poetry.group.{}.dependencies", group.get_ref()),
                            table,
                        );
                    }
                }
            }
        }
    }
    // uv names where a declared requirement comes from, by name.
    if let Some(sources) = toml_table(doc, "tool")
        .and_then(|t| toml_table(t, "uv"))
        .and_then(|t| toml_table(t, "sources"))
    {
        for (name, source) in sources.iter() {
            let TomlValue::Table(source) = source.get_ref() else {
                continue;
            };
            let Some(path) = toml_str(source, "path") else {
                continue;
            };
            let name = python_name(name.get_ref());
            for d in out
                .dependencies
                .iter_mut()
                .filter(|d| python_name(&d.name) == name)
            {
                d.local_path = path.to_owned();
            }
        }
    }
    Some(out)
}

// --------------------------------------------------------------------- pom.xml

/// The text a reference stands for: a character reference or one of XML's
/// predefined entities. Any other entity is unresolved, as quick-xml's
/// unescape treated it.
fn general_ref(r: &quick_xml::events::BytesRef<'_>) -> Option<String> {
    if let Some(c) = r.resolve_char_ref().ok()? {
        return Some(c.to_string());
    }
    let name = r.decode().ok()?;
    quick_xml::escape::resolve_predefined_entity(&name).map(str::to_owned)
}

fn maven(text: &str, lines: &Lines) -> Option<Manifest> {
    use quick_xml::events::Event;
    let mut xml = quick_xml::Reader::from_str(text);
    let mut out = Manifest::default();
    let mut path: Vec<String> = Vec::new();
    let mut current: Option<Dependency> = None;
    let (mut group, mut parent_group, mut artifact) = (String::new(), String::new(), String::new());
    // quick-xml reports each entity or character reference as its own event.
    // Join a run of text and references, as one text event carried it before,
    // and handle the run at the next markup event. A run holding a reference
    // that cannot be resolved is None: it rejects the document only where a
    // path reads it, as unescaping that text did.
    let mut run: Option<Option<String>> = None;
    loop {
        let before = usize::try_from(xml.buffer_position()).ok()?;
        let event = xml.read_event().ok()?;
        match &event {
            Event::Text(t) => {
                if let Some(text) = run.get_or_insert_with(|| Some(String::new())) {
                    text.push_str(&t.decode().ok()?);
                }
                continue;
            }
            Event::GeneralRef(r) => {
                let entry = run.get_or_insert_with(|| Some(String::new()));
                match (entry.as_mut(), general_ref(r)) {
                    (Some(text), Some(value)) => text.push_str(&value),
                    _ => *entry = None,
                }
                continue;
            }
            _ => {}
        }
        if let Some(text) = run.take() {
            'text: {
                if path == ["project", "parent", "relativePath"] {
                    out.parent = Some(text.as_deref()?.trim().to_owned());
                    break 'text;
                }
                if path.len() == 3 && path[0] == "project" && path[1] == "properties" {
                    let value = text.as_deref()?.trim().to_owned();
                    out.properties.insert(path[2].clone(), value);
                    break 'text;
                }
                let own = |field: &str| path == ["project", field];
                if own("groupId") || own("artifactId") || path == ["project", "parent", "groupId"] {
                    let value = text.as_deref()?.trim().to_owned();
                    match path.as_slice() {
                        [_, field] if field == "artifactId" => artifact = value,
                        [_, field] if field == "groupId" => group = value,
                        _ => parent_group = value,
                    }
                    break 'text;
                }
                let (Some(d), Some(field)) = (current.as_mut(), path.last()) else {
                    break 'text;
                };
                // Only the dependency's own children, not its exclusions.
                if path.len() < 2 || path[path.len() - 2] != "dependency" {
                    break 'text;
                }
                let value = text.as_deref()?.trim().to_owned();
                match field.as_str() {
                    "groupId" => d.group = value,
                    "artifactId" => d.name = value,
                    "version" => d.constraint = value,
                    "scope" => d.note = value,
                    _ => {}
                }
            }
        }
        match event {
            Event::Start(e) => {
                let name = std::str::from_utf8(e.local_name().as_ref())
                    .ok()?
                    .to_owned();
                path.push(name);
                let p: Vec<&str> = path.iter().map(String::as_str).collect();
                match p.as_slice() {
                    ["project", "parent"] => out.parent = Some("../pom.xml".into()),
                    ["project", "parent", "relativePath"] => out.parent = Some(String::new()),
                    ["project", "dependencies", "dependency"]
                    | ["project", "profiles", "profile", "dependencies", "dependency"] => {
                        current = Some(Dependency {
                            section: if p.len() == 3 {
                                "dependencies".into()
                            } else {
                                "profiles.dependencies".into()
                            },
                            start_line: lines.line(before),
                            ..Default::default()
                        });
                    }
                    _ => {}
                }
            }
            Event::Empty(e) => {
                if path == ["project", "parent"] && e.local_name().as_ref() == b"relativePath" {
                    out.parent = Some(String::new());
                }
            }
            Event::End(_) => {
                if path.last().map(String::as_str) == Some("dependency") {
                    if let Some(mut d) = current.take() {
                        d.end_line = lines.line(
                            usize::try_from(xml.buffer_position())
                                .ok()?
                                .saturating_sub(1),
                        );
                        out.dependencies.push(d);
                    }
                }
                path.pop()?;
            }
            // Entity declarations are not expanded; refuse the document.
            Event::DocType(_) => return None,
            Event::Eof => break,
            _ => {}
        }
    }
    out.parent_group = parent_group.clone();
    if group.is_empty() {
        group = parent_group;
    }
    if !group.is_empty() && !artifact.is_empty() {
        out.coordinates = Some((group, artifact));
    }
    path.is_empty().then_some(out)
}

// ---------------------------------------------------------------------- go.mod

#[derive(Debug, PartialEq)]
enum GoToken<'a> {
    Word(std::borrow::Cow<'a, str>),
    Open,
    Close,
    Comment(&'a str),
    Newline,
}

/// The lexical structure of go.mod (golang.org/x/mod/modfile): words,
/// interpreted and raw strings, parentheses, `//` comments and newlines.
fn go_tokens(text: &str) -> Option<Vec<(usize, GoToken<'_>)>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b'\n' => {
                out.push((i, GoToken::Newline));
                i += 1;
            }
            b' ' | b'\t' | b'\r' => i += 1,
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                let end = text[i..].find('\n').map_or(bytes.len(), |n| i + n);
                out.push((i, GoToken::Comment(text[i + 2..end].trim())));
                i = end;
            }
            b'(' => {
                out.push((i, GoToken::Open));
                i += 1;
            }
            b')' => {
                out.push((i, GoToken::Close));
                i += 1;
            }
            b'"' => {
                let mut value = String::new();
                let mut j = i + 1;
                loop {
                    match *bytes.get(j)? {
                        b'"' => break,
                        b'\n' => return None,
                        b'\\' => {
                            let next = text[j + 1..].chars().next()?;
                            match next {
                                '"' | '\\' => value.push(next),
                                'n' => value.push('\n'),
                                't' => value.push('\t'),
                                // Module paths and versions need no others.
                                _ => return None,
                            }
                            j += 1 + next.len_utf8();
                        }
                        _ => {
                            let ch = text[j..].chars().next()?;
                            value.push(ch);
                            j += ch.len_utf8();
                        }
                    }
                }
                out.push((i, GoToken::Word(value.into())));
                i = j + 1;
            }
            b'`' => {
                let end = text[i + 1..].find('`')? + i + 1;
                out.push((i, GoToken::Word(text[i + 1..end].into())));
                i = end + 1;
            }
            _ => {
                let mut j = i;
                while j < bytes.len()
                    && !matches!(
                        bytes[j],
                        b' ' | b'\t' | b'\r' | b'\n' | b'(' | b')' | b'"' | b'`'
                    )
                    && !(bytes[j] == b'/' && bytes.get(j + 1) == Some(&b'/'))
                {
                    j += 1;
                }
                out.push((i, GoToken::Word(text[i..j].into())));
                i = j;
            }
        }
    }
    Some(out)
}

fn go(text: &str, lines: &Lines) -> Option<Manifest> {
    let tokens = go_tokens(text)?;
    let mut out = Manifest::default();
    // The verb of the open `verb (` block, if any.
    let mut block: Option<String> = None;
    // `replace old [version] => new [version]`, as words.
    let mut replaces: Vec<Vec<&str>> = Vec::new();
    for row in tokens.split(|t| t.1 == GoToken::Newline) {
        let words: Vec<&str> = row
            .iter()
            .filter_map(|t| match &t.1 {
                GoToken::Word(w) => Some(w.as_ref()),
                _ => None,
            })
            .collect();
        let structure: Vec<&GoToken<'_>> = row
            .iter()
            .map(|t| &t.1)
            .filter(|t| !matches!(t, GoToken::Comment(_)))
            .collect();
        let Some(&first) = structure.first() else {
            continue;
        };
        let spec = match &block {
            Some(_) if *first == GoToken::Close => {
                block = None;
                continue;
            }
            Some(verb) if verb == "require" => &words[..],
            Some(verb) if verb == "replace" => {
                replaces.push(words.clone());
                continue;
            }
            Some(_) => continue,
            // `require ( path version )` on one line is a one-line block.
            None if matches!(structure.get(1), Some(GoToken::Open))
                && structure.len() > 2
                && structure.last() == Some(&&GoToken::Close) =>
            {
                match words.first() {
                    Some(&"require") => &words[1..],
                    Some(&"replace") => {
                        replaces.push(words[1..].to_vec());
                        continue;
                    }
                    _ => continue,
                }
            }
            None if matches!(structure.get(1), Some(GoToken::Open)) => {
                block = words.first().map(|w| w.to_string());
                continue;
            }
            None if words.first() == Some(&"require") => &words[1..],
            None if words.first() == Some(&"replace") => {
                replaces.push(words[1..].to_vec());
                continue;
            }
            None => continue,
        };
        let [path, version] = spec else {
            continue;
        };
        let indirect = row.iter().any(|t| {
            matches!(&t.1, GoToken::Comment(c) if *c == "indirect" || c.starts_with("indirect;"))
        });
        let line = lines.line(row.iter().find(|t| matches!(t.1, GoToken::Word(_)))?.0);
        out.dependencies.push(Dependency {
            section: "require".into(),
            name: (*path).into(),
            constraint: (*version).into(),
            note: if indirect {
                "indirect".into()
            } else {
                String::new()
            },
            start_line: line,
            end_line: line,
            ..Default::default()
        });
    }
    // A replacement by a local directory (`./` or `../`) serves the module
    // from this repository.
    for words in replaces {
        let Some(arrow) = words.iter().position(|w| *w == "=>") else {
            continue;
        };
        let (Some(old), Some(new)) = (words.first(), words.get(arrow + 1)) else {
            continue;
        };
        if !(new.starts_with("./") || new.starts_with("../")) {
            continue;
        }
        // `old v1.0.0 => ...` replaces that version only.
        let version = (arrow == 2).then(|| words[1]);
        for d in out
            .dependencies
            .iter_mut()
            .filter(|d| d.name == *old && version.is_none_or(|v| d.constraint == v))
        {
            d.local_path = (*new).to_owned();
        }
    }
    block.is_none().then_some(out)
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

struct Declared {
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
    from: String,
    spec: String,
    /// A JVM or Python import resolved to a file of this repository, which
    /// needs that ecosystem's own rule: that file's ID.
    module: Option<String>,
    /// Any import resolved to a file of this repository: that file's ID.
    target: Option<String>,
    evidence: Vec<Evidence>,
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
    enabled: bool,
    pending: Vec<Pending>,
}

impl Links {
    pub(crate) fn new(inv: &Inventory) -> Self {
        Self {
            enabled: inv
                .files
                .iter()
                .any(|f| Ecosystem::of_manifest(&f.path).is_some()),
            pending: Vec::new(),
        }
    }

    pub(crate) fn observe(&mut self, r: &Relation) {
        if !self.enabled || r.kind != "IMPORTS" {
            return;
        }
        let mut module = None;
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
                module = Some(r.to_id.clone());
                ""
            } else if let Some(e) = r
                .evidence
                .iter()
                .find(|e| RESOLVED_PYTHON_IMPORTS.contains(&e.kind.as_str()))
            {
                module = Some(r.to_id.clone());
                e.detail.as_str()
            } else {
                return;
            }
        } else {
            return;
        };
        let target = (r.target_kind == "file").then(|| r.to_id.clone());
        self.pending.push(Pending {
            from: r.from_id.clone(),
            spec: spec.to_owned(),
            module,
            target,
            evidence: r.evidence.clone(),
        });
    }

    pub(crate) fn finish(self, inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
        if self.pending.is_empty() {
            return;
        }
        let mut manifests: HashMap<&str, Declared> = HashMap::new();
        for f in inv
            .files
            .iter()
            .filter(|f| Ecosystem::of_manifest(&f.path).is_some())
        {
            manifests.insert(f.path.as_str(), declared(f));
        }
        if manifests.is_empty() {
            return;
        }
        let sources: HashMap<&str, &File> = inv.files.iter().map(|f| (f.id.as_str(), f)).collect();
        let mut seen = HashSet::new();
        for p in self.pending {
            let Some(file) = sources.get(p.from.as_str()) else {
                continue;
            };
            let Some(ecosystem) = Ecosystem::of_source(&file.language) else {
                continue;
            };
            let links = match &p.module {
                Some(target) => match sources.get(target.as_str()) {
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
                None => match package_of(ecosystem, &p.spec) {
                    Some(package) => resolve(&manifests, ecosystem, &file.path, package),
                    None => continue,
                },
            };
            let target = p
                .target
                .as_deref()
                .and_then(|t| sources.get(t))
                .map(|f| f.path.as_str());
            // A local path dependency serves the package at that path: the
            // path must hold the ecosystem's manifest, and a resolved import
            // must land inside it. Otherwise there is no link.
            let links = links.into_iter().filter(|(manifest, d, _)| {
                d.local_path.is_empty()
                    || at_path(&manifests, ecosystem, manifest, &d.local_path, target)
            });
            for (manifest, dependency, id) in links {
                if !seen.insert((p.from.clone(), id.to_owned())) {
                    continue;
                }
                let mut evidence = p.evidence.clone();
                evidence.push(Evidence::new(
                    "manifest_dependency",
                    manifest,
                    dependency.start_line,
                    dependency.end_line,
                    &dependency.signature(),
                ));
                emit(Relation {
                    record_type: "relation",
                    from_id: p.from.clone(),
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
fn declared(f: &File) -> Declared {
    let mut manifest = parse(&f.path, &f.content).unwrap_or_default();
    let coordinates = manifest.coordinates.clone();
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
    manifests: &'a HashMap<&str, Declared>,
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
        if let Some(m) = manifests.get(path.as_str()) {
            return Some(m);
        }
    })
}

/// The records an import of `package` from `source` resolves to: those of
/// the nearest manifest that declares it under its ecosystem's rules.
fn resolve<'a>(
    manifests: &'a HashMap<&str, Declared>,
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

/// The nearest Maven module of a file, and that module's parent chain.
fn maven_chain<'a>(manifests: &'a HashMap<&str, Declared>, file: &str) -> Vec<&'a Declared> {
    let Some(nearest) = enclosing(manifests, file, "pom.xml").next() else {
        return Vec::new();
    };
    let mut chain = vec![nearest];
    let mut seen = HashSet::from([nearest.path.as_str()]);
    let mut next = nearest.parent.as_deref();
    while let Some(parent) = next.and_then(|p| manifests.get(p)) {
        if !seen.insert(parent.path.as_str()) {
            break;
        }
        chain.push(parent);
        next = parent.parent.as_deref();
    }
    chain
}

/// A POM value with its `${...}` references replaced: the module's own and
/// parent coordinates, then `<properties>` of the module and the parents it
/// inherits from, nearest first. Nothing when a reference cannot be read.
fn expand(value: &str, chain: &[&Declared]) -> Option<String> {
    let module = chain.first()?;
    let mut out = value.to_owned();
    // A property may refer to another; a cycle ends at the bound.
    for _ in 0..8 {
        let Some(start) = out.find("${") else {
            return Some(out);
        };
        let end = start + out[start..].find('}')?;
        let key = &out[start + 2..end];
        let replacement = match key {
            "project.groupId" | "pom.groupId" | "groupId" => {
                module.coordinates.as_ref().map(|c| c.0.clone())
            }
            "project.artifactId" | "pom.artifactId" | "artifactId" => {
                module.coordinates.as_ref().map(|c| c.1.clone())
            }
            "project.parent.groupId" | "parent.groupId" => {
                Some(module.parent_group.clone()).filter(|g| !g.is_empty())
            }
            _ => chain.iter().find_map(|m| m.properties.get(key).cloned()),
        }?;
        out.replace_range(start..=end, &replacement);
    }
    None
}

/// The records an import of a class in another module of this repository
/// resolves to: those, in the importing module or the parents it inherits
/// from, that declare that module by its own groupId and artifactId. A
/// class in the importing module itself, or in a module without
/// coordinates, links to nothing.
fn resolve_module<'a>(
    manifests: &'a HashMap<&str, Declared>,
    source: &str,
    target: &str,
) -> Vec<(&'a str, &'a Dependency, &'a str)> {
    let Some(module) = maven_chain(manifests, target).first().copied() else {
        return Vec::new();
    };
    let Some((group, artifact)) = module.coordinates.as_ref() else {
        return Vec::new();
    };
    let chain = maven_chain(manifests, source);
    if chain.first().is_some_and(|m| std::ptr::eq(*m, module)) {
        return Vec::new();
    }
    for (i, m) in chain.iter().enumerate() {
        // References in a POM read that POM and the parents it inherits from.
        let scope = &chain[i..];
        let links: Vec<_> = m
            .records
            .iter()
            .filter(|(d, _)| {
                expand(&d.group, scope).as_ref() == Some(group)
                    && expand(&d.name, scope).as_ref() == Some(artifact)
            })
            .map(|(d, id)| (m.path.as_str(), d, id.as_str()))
            .collect();
        if !links.is_empty() {
            return links;
        }
    }
    Vec::new()
}

/// Whether the local path dependency `rel`, declared in `manifest`, names a
/// directory of this repository that holds the ecosystem's manifest and, for
/// an import resolved to a file, contains that file.
fn at_path(
    manifests: &HashMap<&str, Declared>,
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

#[cfg(test)]
mod tests;
