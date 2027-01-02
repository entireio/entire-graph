//! Repo-local .NET resolution. Never open paths in solution or project files.
//! The resolver works from source and public symbols, including cached records.
use crate::model::*;
use std::collections::{HashMap, HashSet};

macro_rules! re {
    ($s:literal) => {{
        static RE: std::sync::LazyLock<crate::next::pattern::Regex> =
            std::sync::LazyLock::new(|| {
                crate::next::pattern::Regex::new(&crate::unicode::pattern($s))
            });
        &*RE
    }};
}
#[path = "markup.rs"]
mod markup;
pub(crate) use markup::csharp_inputs;
#[path = "vb.rs"]
mod vb;

const VB: &str = "Visual Basic .NET";
const MSBUILD: &str = "MSBuild Project";

pub(super) fn parse(path: &str, lang: &str, text: &str, result: &mut Parsed) {
    // Keep the existing inventory document and its compound ID.
    let outcome = match lang {
        VB => vb::declarations(text, &mut result.entities),
        MSBUILD => {
            let mut record = result.entities[0].clone();
            record.kind = if markup::solution(path) {
                "solution"
            } else {
                "project"
            }
            .into();
            record.signature = format!("{} {}", record.kind, record.name);
            record.fingerprint = crate::syntax::fingerprint(&record, text);
            result.entities.push(record);
            markup::scan(path, text, false).map(|_| ())
        }
        _ => markup::scan(path, text, true).map(|_| ()),
    };
    if let Err(detail) = outcome {
        result.failures.push(Diagnostic {
            code: "E_PARSE_ERROR".into(),
            severity: "warning".into(),
            effect_scope: "file".into(),
            file_path: path.into(),
            language: lang.into(),
            effect_on_semantic_completeness:
                "file parsed with syntax errors; semantic facts may be incomplete".into(),
            detail,
        });
    }
}

fn qualify(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}.{name}")
    }
}

// Interpolation expressions can themselves contain strings, comments,
// object initializers and nested interpolations. None delimit a namespace.
fn csharp_namespace_tokens(source: &str) -> impl Iterator<Item = regex::Captures<'_>> {
    let lexer = re!(r#"(?xs)
        //[^\n]* | /\*.*?\*/ | \$*"{3,} | (?:\$@? | @\$)" |
        @"(?:""|[^"])*" | "(?:\\.|[^"\\])*" | '(?:\\.|[^'\\])*' |
        \bnamespace\s+([\w.]+)\s*([;{]) | [}{]"#);
    let mut pos = 0;
    // Verbatim flag and expression brace depth. Zero means literal text.
    let mut strings: Vec<(bool, usize)> = Vec::new();
    std::iter::from_fn(move || loop {
        if let Some((verbatim, depth @ 0)) = strings.last_mut() {
            let delimiter = if *verbatim {
                re!(r#"""|\{\{|["{]"#)
            } else {
                re!(r#"\\.|\{\{|["{]"#)
            };
            let next = delimiter.find_at(source, pos)?;
            pos = next.end();
            match next.as_str() {
                "{" => *depth = 1,
                "\"" => {
                    strings.pop();
                }
                _ => (),
            }
            continue;
        }
        let token = lexer.captures_at(source, pos)?;
        pos = token.get(0)?.end();
        let text = &token[0];
        // A raw literal closes with a matching run of quotes.
        let quotes = text.trim_start_matches('$');
        if quotes.starts_with("\"\"\"") {
            pos += source[pos..].find(quotes)? + quotes.len();
        } else if matches!(text, "$\"" | "$@\"" | "@$\"") {
            strings.push((text.contains('@'), 0));
        } else if let Some((_, depth)) = strings.last_mut() {
            match text {
                "{" => *depth += 1,
                "}" => *depth -= 1,
                _ => (),
            }
        } else {
            return Some(token);
        }
    })
}

#[derive(Default)]
struct Index<'a> {
    // Collisions (including overloads) stay unresolved.
    names: HashMap<String, Option<&'a Symbol>>,
    imports: HashMap<String, Vec<&'a str>>,
    projects: HashMap<String, Option<&'a Symbol>>,
    vb_roots: HashMap<&'a str, String>,
}

impl<'a> Index<'a> {
    fn new(inv: &'a Inventory) -> Self {
        let mut idx = Self::default();
        // Group partial declarations only within the same language and
        // enclosing project. Multiple projects in one folder are ambiguous.
        let mut project_dirs = HashMap::new();
        let mut roots = HashMap::new();
        for f in inv
            .files
            .iter()
            .filter(|f| !f.skip && f.language == MSBUILD)
        {
            let lang = match markup::extension(&f.path).as_str() {
                "vbproj" => {
                    if let Ok(parsed) =
                        markup::scan(&f.path, &String::from_utf8_lossy(&f.content), false)
                    {
                        if !parsed.root_namespace.is_empty() {
                            roots.insert(f.path.as_str(), parsed.root_namespace);
                        }
                    }
                    VB
                }
                "csproj" => "C#",
                _ => continue,
            };
            let dir = std::path::Path::new(&f.path)
                .parent()
                .unwrap_or_else(|| std::path::Path::new(""));
            project_dirs
                .entry((dir, lang))
                .and_modify(|p| *p = None)
                .or_insert(Some(f.path.as_str()));
        }
        let mut partials = HashSet::new();
        let mut vb_types = HashMap::<_, Vec<&Symbol>>::new();
        let mut methods = HashMap::<_, Vec<(&Symbol, bool)>>::new();
        let needs_types = inv
            .files
            .iter()
            .any(|f| !f.skip && matches!(f.language.as_str(), VB | "XAML"));
        for file in inv.files.iter().filter(|f| !f.skip) {
            if file.language == MSBUILD {
                if let Some(p) = file.symbols.iter().find(|s| s.kind == "project") {
                    idx.projects
                        .entry(file.path.to_lowercase())
                        .and_modify(|x| *x = None)
                        .or_insert(Some(p));
                }
                continue;
            }
            if !needs_types || !matches!(file.language.as_str(), VB | "C#") {
                continue;
            }
            // Both source languages expose lexical names. Apply project or
            // namespace prefixes to private lookups only, never symbol IDs.
            let project = std::path::Path::new(&file.path)
                .ancestors()
                .skip(1)
                .find_map(|dir| project_dirs.get(&(dir, file.language.as_str())).copied())
                .unwrap_or(Some(""));
            let root = project
                .and_then(|p| roots.get(p))
                .map_or("", String::as_str);
            if !root.is_empty() {
                idx.vb_roots.insert(&file.path, root.to_owned());
            }
            let source = String::from_utf8_lossy(&file.content);
            // Track file-scoped and nested namespaces at each symbol's
            // byte offset. Braces in comments and literals do not end a scope.
            let mut tokens = csharp_namespace_tokens(&source).peekable();
            let mut prefix = String::new();
            let mut scopes = Vec::new();
            let mut modules = HashSet::new();
            for s in &file.symbols {
                if file.language == "C#" {
                    while let Some(token) = tokens.next_if(|m| {
                        m.get(0)
                            .is_some_and(|token| token.start() <= s.source_start_byte)
                    }) {
                        if let Some(namespace) = token.get(1) {
                            if &token[2] == "{" {
                                scopes.push(prefix.len());
                            }
                            if !prefix.is_empty() {
                                prefix.push('.');
                            }
                            prefix.push_str(namespace.as_str());
                        } else if &token[0] == "{" {
                            scopes.push(prefix.len());
                        } else if &token[0] == "}" {
                            prefix.truncate(scopes.pop().unwrap_or_default());
                        }
                    }
                }
                let key = if file.language == VB {
                    vb::compiled_name(root, &s.qualified_name)
                } else {
                    qualify(&prefix, &s.qualified_name).to_lowercase()
                };
                let owner = key.rsplit_once('.').map_or("", |p| p.0);
                match s.kind.as_str() {
                    "class" | "interface" | "struct" | "enum" | "module" => {
                        if s.kind == "module" {
                            modules.insert(key.clone());
                        }
                        for import in [owner, &key] {
                            if import.is_empty() {
                                continue;
                            }
                            let files = idx.imports.entry(import.into()).or_default();
                            if files.last() != Some(&file.id.as_str()) {
                                files.push(&file.id);
                            }
                        }
                    }
                    "method" => {
                        // VB modules export their members into the containing namespace.
                        if modules.contains(owner) {
                            let namespace = owner.rsplit_once('.').map_or("", |p| p.0);
                            idx.insert(qualify(namespace, &s.name.to_lowercase()), s);
                        }
                    }
                    _ => continue,
                }
                // VB allows just one declaration to carry Partial, even if
                // that declaration comes last. Decide after seeing all parts.
                if let Some(project) = project {
                    if file.language == VB
                        && matches!(s.kind.as_str(), "class" | "struct" | "interface")
                    {
                        vb_types
                            .entry((project, s.kind.as_str(), key))
                            .or_default()
                            .push(s);
                        continue;
                    }
                    // Only C# partial methods and VB methods can be a
                    // declaration/implementation pair. VB implementations
                    // omit the Partial modifier.
                    let partial = re!(r"(?i)\bpartial\b").is_match(&s.signature);
                    if s.kind == "method" && (file.language == VB || partial) {
                        let (name, declaration) = if file.language == VB {
                            (key, re!(r"(?i)\bpartial\b.*\bsub\b").is_match(&s.signature))
                        } else {
                            let body = source
                                .get(s.source_start_byte..s.source_end_byte)
                                .unwrap_or("");
                            (
                                qualify(&prefix, &s.qualified_name),
                                body.trim_end().ends_with(';') && !body.contains("=>"),
                            )
                        };
                        methods
                            .entry((project, file.language.as_str(), name))
                            .or_default()
                            .push((s, declaration));
                        continue;
                    }
                    if s.kind == "class"
                        && re!(r"(?i)\bpartial\b.*\bclass\b").is_match(&s.signature)
                        && !partials.insert((project, qualify(&prefix, &s.qualified_name)))
                    {
                        continue;
                    }
                }
                idx.insert(key, s);
            }
        }
        for ((_, language, name), parts) in methods {
            // Repeated names remain ambiguous unless there is exactly one
            // matching declaration and one implementation.
            let key = name.to_lowercase();
            if let [(a, first_decl), (b, second_decl)] = parts.as_slice() {
                let params = |s: &Symbol| {
                    let args = s
                        .signature
                        .split_once('(')
                        .map_or("", |(_, rest)| rest.split(')').next().unwrap_or(""));
                    args.split_whitespace().collect::<String>().to_lowercase()
                };
                let matching = if language == VB {
                    params(a) == params(b)
                } else {
                    a.signature_types.is_some() && a.signature_types == b.signature_types
                };
                if first_decl != second_decl && matching {
                    idx.insert(key, if *first_decl { b } else { a });
                    continue;
                }
            }
            for (part, _) in parts {
                idx.insert(key.clone(), part);
            }
        }
        for ((_, _, key), parts) in vb_types {
            if parts.len() > 1
                && !parts.iter().any(|s| {
                    re!(r"(?i)\bpartial\b.*\b(class|structure|interface)\b").is_match(&s.signature)
                })
            {
                idx.names.insert(key, None);
            } else {
                idx.insert(key, parts[0]);
            }
        }
        idx
    }

    fn insert(&mut self, key: String, s: &'a Symbol) {
        self.names
            .entry(key)
            .and_modify(|x| *x = None)
            .or_insert(Some(s));
    }

    fn get(&self, name: &str) -> Option<&'a Symbol> {
        self.names.get(name).copied().flatten()
    }
}

struct Edges<'a> {
    full: bool,
    file: &'a File,
    emit: &'a mut dyn FnMut(Relation),
    seen: HashSet<(&'static str, &'a str, &'a str)>,
}

impl<'a> Edges<'a> {
    fn add(
        &mut self,
        from: &'a str,
        to: &'a str,
        kind: &'static str,
        line: usize,
        detail: &str,
        reason: &str,
    ) {
        if !self.full && matches!(kind, "USES_TYPE" | "EXTENDS" | "IMPLEMENTS") {
            return;
        }
        if !self.seen.insert((kind, from, to)) {
            return;
        }
        let import = kind == "IMPORTS";
        (self.emit)(Relation {
            record_type: "relation",
            from_id: from.into(),
            to_id: to.into(),
            kind: kind.into(),
            confidence: 0.9,
            reason: reason.into(),
            relation_scope: "module".into(),
            resolution: if import { "import_resolved" } else { "exact" }.into(),
            target_kind: if from == self.file.id {
                "file"
            } else {
                "symbol"
            }
            .into(),
            provenance: "EXTRACTED".into(),
            evidence: vec![Evidence::new("source", &self.file.path, line, line, detail)],
            ..Default::default()
        });
    }
}

pub(super) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let mut files = inv
        .files
        .iter()
        .filter(|f| !f.skip && matches!(f.language.as_str(), VB | MSBUILD | "XAML"))
        .peekable();
    if files.peek().is_none() {
        return;
    }
    let idx = Index::new(inv);
    for file in files {
        let mut edges = Edges {
            full: inv.full,
            file,
            emit,
            seen: HashSet::new(),
        };
        let source = String::from_utf8_lossy(&file.content);
        if file.language == VB {
            vb::resolve(&idx, &mut edges, &source);
        } else {
            markup::resolve(&idx, &mut edges, &source);
        }
    }
}

#[cfg(test)]
#[path = "../../../dotnet/tests.rs"]
mod tests;
