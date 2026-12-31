//! Script declarations and one ordered pass over imported and local references.
use super::*;
use std::collections::HashMap;

#[path = "../../lang/scripting/game.rs"]
mod game;
#[path = "../../lang/lisp/forms.rs"]
mod lisp;
#[path = "../../lang/automation/robot.rs"]
mod robot;

#[path = "../../lang/scripting/gdscript_calls.rs"]
mod gdscript_calls;
#[path = "../../lang/lisp/package_calls.rs"]
mod package_calls;
#[path = "../../lang/automation/resource_calls.rs"]
mod resource_calls;
#[path = "../../lang/verilog/source_marker.rs"]
mod source_marker;
pub(crate) fn supports(lang: &str) -> bool {
    matches!(
        lang,
        "Common Lisp" | "Robot Framework" | "DreamMaker" | "GDScript"
    )
}

// These extensions have non-script uses. Require a source marker in the
// content before passing the candidate to snapshots, diffs or resolution.
pub(crate) fn unclassified(path: &str, lang: &str, data: &[u8]) -> bool {
    unclassified_input(path, lang, data, data.len())
}

// A retained prefix can end inside a license header. If no non-comment
// line was available, keep the candidate for the oversized-file diagnostic.
pub(crate) fn unclassified_input(path: &str, lang: &str, data: &[u8], size: usize) -> bool {
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    match lang {
        "Common Lisp" if ext.eq_ignore_ascii_case("cl") => package_calls::unclassified(data, size),
        "Robot Framework" if ext.eq_ignore_ascii_case("resource") => {
            resource_calls::unclassified(data, size)
        }
        "VHDL" if ext.eq_ignore_ascii_case("vhd") => source_marker::binary(data),
        _ => false,
    }
}

struct Declaration {
    kind: &'static str,
    name: String,
    signature: String,
    start: usize,
    end: usize,
}

// The caller of a reference outside every declaration: the file itself.
const FILE: usize = usize::MAX;

struct Reference {
    caller: usize,
    name: String,
    line: usize,
    parent: bool,
    // An import selected at the call site, before later bindings can shadow it.
    binding: Option<usize>,
    // For a call from the file, the package current at the call.
    package: String,
    // The class of a typed GDScript receiver, which owns the method in
    // place of the receiver variable and is resolved only as a class.
    class: Option<String>,
    // A GDScript receiver in a node path or read from another value,
    // which names no class or autoload singleton.
    foreign: bool,
}

// A GDScript signal connected to a method of the connecting object.
struct Connection {
    caller: usize,
    line: usize,
    // The line that closes the call, when its arguments span lines.
    end: usize,
    // A receiver that is no local, which may name an autoload singleton.
    receiver: Option<String>,
    // The class of a typed local or member receiver, which declares the
    // signal.
    class: Option<String>,
    // A script preloaded into a function variable that holds that class.
    binding: Option<usize>,
    signal: String,
    handler: String,
    // The connecting call as written, for evidence.
    text: String,
}

#[derive(Default)]
struct Scan {
    defs: Vec<Declaration>,
    references: Vec<Reference>,
    imports: Vec<(String, usize)>,
    // DreamMaker <...> names are relative to BYOND's library, never the source file.
    library_imports: Vec<(String, usize)>,
    resources: Vec<usize>, // Robot Resource entries in imports, excluding libraries
    aliases: HashMap<String, String>,
    // GDScript aliases declared with `var`, which another class may write.
    alias_vars: HashSet<String>,
    // A GDScript file that declares `class_name`, so its classes have
    // global names rather than the file stem.
    class_name: bool,
    connections: Vec<Connection>,
    // GDScript members by qualified name, which hide global names.
    members: HashSet<String>,
    error: Option<String>,
}

impl Scan {
    fn define(&mut self, kind: &'static str, name: &str, sig: &str, line: usize) -> usize {
        let idx = self.defs.len();
        self.defs.push(Declaration {
            kind,
            name: name.to_owned(),
            signature: normalize(sig),
            start: line,
            end: line,
        });
        idx
    }
    fn call(&mut self, caller: usize, name: &str, line: usize) {
        self.references.push(Reference {
            caller,
            name: name.into(),
            line,
            parent: false,
            binding: None,
            package: String::new(),
            class: None,
            foreign: false,
        });
    }
    fn extends(&mut self, caller: usize, name: &str, line: usize) {
        self.references.push(Reference {
            caller,
            name: name.into(),
            line,
            parent: true,
            binding: None,
            package: String::new(),
            class: None,
            foreign: false,
        });
    }
}

fn scan(path: &str, lang: &str, src: &str) -> Scan {
    let mut out = Scan::default();
    let src = src.trim_start_matches('\u{feff}');
    match lang {
        "Common Lisp" => lisp::scan(src, &mut out),
        "Robot Framework" => robot::scan(src, &mut out),
        "DreamMaker" => game::dreammaker(src, &mut out),
        "GDScript" => game::gdscript(path, src, &mut out),
        _ => unreachable!(),
    }
    out
}

pub(crate) fn parse(path: &str, lang: &str, src: &[u8]) -> Parsed {
    let mut parsed = Parsed::default();
    let source = String::from_utf8_lossy(src);
    let lines: Vec<_> = source.lines().collect();
    let scan = scan(path, lang, &source);
    for d in scan.defs {
        let block = lines[d.start - 1..d.end].join("\n");
        let mut entity = Entity {
            name: d.name,
            kind: d.kind.into(),
            signature: d.signature,
            start_line: d.start,
            end_line: d.end,
            body_hash: hash(&normalize(&block)),
            ..Default::default()
        };
        entity.fingerprint = crate::syntax::fingerprint(&entity, &block);
        parsed.entities.push(entity);
    }
    if let Some(detail) = scan.error {
        parsed.failures.push(Diagnostic {
            code: "E_PARSE_ERROR".into(),
            detail,
            file_path: path.into(),
            language: lang.into(),
            severity: "warning".into(),
            effect_scope: "file".into(),
            effect_on_semantic_completeness:
                "file parsed with syntax errors; semantic facts may be incomplete".into(),
        });
    }
    parsed
}

fn import_path(file: &str, target: &str) -> Option<String> {
    let target = target.replace('\\', "/");
    let path = if let Some(root) = target.strip_prefix("res://") {
        root.to_owned()
    } else if let Some((dir, _)) = file.rsplit_once('/') {
        format!("{dir}/{target}")
    } else {
        target
    };
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "." | "" => continue,
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn key(lang: &str, name: &str) -> String {
    match lang {
        "Robot Framework" => resource_calls::keyword(name),
        "Common Lisp" => name.to_lowercase(),
        _ => name.into(),
    }
}

fn import_edge(file: &File, name: &str, line: usize, target: Option<&File>) -> Relation {
    let lang = &file.language;
    let mut edge = Relation {
        record_type: "relation",
        kind: "IMPORTS".into(),
        from_id: file.id.clone(),
        provenance: "EXTRACTED".into(),
        reason: format!("{lang} dependency declaration"),
        evidence: vec![Evidence::new("import", &file.path, line, line, name)],
        ..Default::default()
    };
    if let Some(target) = target {
        edge.to_id = target.id.clone();
        edge.target_kind = "file".into();
        edge.confidence = 1.0;
        edge.relation_scope = "module".into();
        edge.resolution = "import_resolved".into();
    } else {
        edge.to_id = format!("external:import:{name}");
        edge.target_kind = "external".into();
        edge.confidence = 0.8;
        edge.relation_scope = "external".into();
        edge.resolution = "name_only".into();
    }

    edge
}

type Files<'a> = HashMap<&'a str, &'a File>;
type Index<'a> = HashMap<(&'a str, String), Vec<&'a Symbol>>;
// Prefer explicitly bound imports and receivers, then the enclosing type,
// same-file declarations, parents and other imports. Never break a tie by
// file order. A Lisp generic is the call target ahead of its implementations.
struct Scope<'a, 's> {
    file: &'a File,
    imported: HashSet<&'a str>,
    local: &'s dyn Fn(&str) -> Option<&'a File>,
}

impl<'a> Scope<'a, '_> {
    fn select(
        &self,
        options: &[&'a Symbol],
        r: &Reference,
        caller_owner: &str,
        owner: &str,
        alias: Option<&String>,
        parent: Option<&str>,
    ) -> Option<&'a Symbol> {
        let file = self.file;
        let lang = file.language.as_str();
        let local = self.local;
        let imported = &self.imported;
        let mut best = None;
        let mut priority = 0;
        for s in options {
            if r.parent != matches!(s.kind.as_str(), "type" | "class") {
                continue;
            }
            let container = s.qualified_name.rsplit_once('.').map_or("", |p| p.0);
            let same = s.file_path == file.path;
            let linked = imported.contains(s.file_path.as_str());
            let score = if let Some(path) = alias {
                if !local(path).is_some_and(|f| f.path == s.file_path) {
                    continue;
                }
                5
            } else if !owner.is_empty()
                && !matches!((lang, owner), ("GDScript", "self") | ("DreamMaker", "src"))
            {
                if lang == "Robot Framework" {
                    if !resource_calls::matches_owner(s, owner, linked) {
                        continue;
                    }
                } else if key(lang, container) != key(lang, owner) {
                    continue;
                }
                5
            } else if !r.parent
                && !container.is_empty()
                // Unnamed GDScript classes use the file stem, which is not
                // unique across directories.
                && (lang != "GDScript" || same)
                && key(lang, container) == key(lang, caller_owner)
            {
                5
            } else if same && (r.parent || lang != "GDScript") {
                4
            } else if !r.parent
                && parent.is_some_and(|base| {
                    base == container || gdscript_calls::parent_matches(base, container, s, self)
                })
            {
                3
            } else if !r.parent && lang == "GDScript" {
                // Loading a script does not place its methods in local scope.
                continue;
            } else if linked {
                2
            } else if lang == "Robot Framework" {
                continue;
            } else {
                1
            };
            let score = score * 2 + usize::from(s.kind == "generic");
            if score > priority {
                best = Some(*s);
                priority = score;
            } else if score == priority {
                best = None
            }
        }
        best
    }
}

pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let scripts = || {
        inv.files
            .iter()
            .filter(|f| !f.skip && supports(&f.language))
    };
    if scripts().next().is_none() {
        return;
    }
    let files: HashMap<_, _> = inv.files.iter().map(|f| (f.path.as_str(), f)).collect();

    let mut index = Index::new();
    // Discover Resource links and GDScript parents before resolving any
    // callers. Reuse the scan in the emission pass so each file is scanned
    // once, in any file order.
    let mut scans = HashMap::new();
    let mut links = HashMap::new();

    let mut catalog = gdscript_calls::Catalog::default();
    for file in scripts() {
        if matches!(file.language.as_str(), "GDScript" | "Robot Framework") {
            let path = file.path.as_str();
            let parsed = scan(
                path,
                &file.language,
                &String::from_utf8_lossy(&file.content),
            );

            if file.language == "GDScript" {
                catalog.register(file, &parsed);
            } else {
                links.insert(path, resource_calls::resources(file, &parsed, &files));
            }
            scans.insert(path, parsed);
        }
        for s in &file.symbols {
            if matches!(
                s.kind.as_str(),
                "function"
                    | "method"
                    | "generic"
                    | "macro"
                    | "keyword"
                    | "proc"
                    | "verb"
                    | "class"
                    | "type"
            ) {
                index
                    .entry((&file.language, key(&file.language, &s.name)))
                    .or_default()
                    .push(s);
            }
        }
    }

    let gd = catalog.finish(inv, &files, &index);
    for file in scripts() {
        let lang = file.language.as_str();
        let scan = scans
            .remove(file.path.as_str())
            .unwrap_or_else(|| scan(&file.path, lang, &String::from_utf8_lossy(&file.content)));
        let local = |name: &str| files.get(import_path(&file.path, name)?.as_str()).copied();
        let mut imported = if lang == "Robot Framework" && !scan.references.is_empty() {
            robot::visible(&file.path, &links)
        } else {
            HashSet::new()
        };

        for (name, line) in &scan.library_imports {
            emit(import_edge(file, name, *line, None));
        }
        for (name, line) in &scan.imports {
            let target = local(name);
            if let Some(f) = target.filter(|_| lang != "Robot Framework") {
                imported.insert(f.path.as_str());
            }
            emit(import_edge(file, name, *line, target));
        }
        let embedded: Vec<_> = if lang == "Robot Framework" {
            file.symbols
                .iter()
                .filter_map(robot::Embedded::new)
                .collect()
        } else {
            Vec::new()
        };
        let scope = Scope {
            file,
            imported,
            local: &local,
        };
        // GDScript parents were collected before resolution.
        let parents: HashMap<_, _> = scan
            .references
            .iter()
            .filter(|r| r.parent && lang != "GDScript")
            .filter_map(|r| {
                file.symbols
                    .get(r.caller)
                    .map(|s| (s.qualified_name.as_str(), r.name.as_str()))
            })
            .collect();
        let top = Symbol {
            id: file.id.clone(),
            file_path: file.path.as_str().into(),
            ..Default::default()
        };
        for r in &scan.references {
            if r.parent && !inv.full {
                continue;
            }
            let from = if r.caller == FILE && !r.parent {
                &top
            } else if let Some(from) = file.symbols.get(r.caller) {
                from
            } else {
                continue;
            };
            let caller_owner = if r.caller == FILE {
                r.package.as_str()
            } else {
                from.qualified_name.rsplit_once('.').map_or("", |p| p.0)
            };
            let class = r.class.as_deref();
            let (owner, name) = if lang == "Robot Framework"
                && index.contains_key(&(lang, key(lang, &r.name)))
            {
                ("", r.name.as_str())
            } else if !r.parent && matches!(lang, "GDScript" | "Robot Framework" | "DreamMaker") {
                let (owner, name) = r.name.rsplit_once('.').unwrap_or(("", &r.name));
                (class.unwrap_or(owner), name)
            } else if lang == "Common Lisp" {
                package_calls::split(r)
            } else {
                ("", r.name.as_str())
            };

            let target = if r.parent && name.ends_with(".gd") {
                local(name).and_then(|f| f.symbols.iter().find(|s| s.kind == "class"))
            } else if lang == "GDScript" {
                gd.target(&scope, &scan, r, caller_owner, owner, name)
            } else {
                let parent = parents.get(caller_owner).copied();
                let options = index.get(&(lang, key(lang, name)));
                let exact = options.and_then(|options| {
                    scope.select(options, r, caller_owner, owner, None, parent)
                });
                if lang == "Robot Framework"
                    && owner.is_empty()
                    && !options.is_some_and(|items| items.iter().any(|s| s.file_path == file.path))
                {
                    robot::Embedded::resolve(&embedded, name).or(exact)
                } else {
                    exact
                }
            };
            let (id, kind, relation_scope, resolution, confidence) = match target {
                Some(to) if r.parent && to.id == from.id => continue,
                Some(to) if from.file_path == to.file_path => {
                    (to.id.clone(), "symbol", "file", "exact", 0.95)
                }
                Some(to) if scope.imported.contains(to.file_path.as_str()) => {
                    (to.id.clone(), "symbol", "module", "import_resolved", 0.9)
                }
                Some(to)
                    if lang == "Common Lisp"
                        && package_calls::package_call(owner, caller_owner, to) =>
                {
                    (to.id.clone(), "symbol", "module", "package", 0.85)
                }
                Some(to) => (to.id.clone(), "symbol", "workspace", "name_only", 0.7),
                None if r.parent => (
                    format!("external:type:{name}"),
                    "external",
                    "external",
                    "name_only",
                    0.75,
                ),
                None => continue,
            };
            let mut edge = Relation {
                record_type: "relation",
                from_id: from.id.clone(),
                to_id: id,
                kind: if r.parent { "EXTENDS" } else { "CALLS" }.into(),
                confidence,
                reason: if kind == "external" {
                    format!("{lang} names a parent type")
                } else {
                    format!(
                        "{lang} {} resolved to a unique declaration",
                        if r.parent { "parent" } else { "call" }
                    )
                },
                relation_scope: relation_scope.into(),
                resolution: resolution.into(),
                target_kind: kind.into(),
                provenance: "EXTRACTED".into(),
                evidence: vec![Evidence::new(
                    if r.parent { "parent_type" } else { "call_site" },
                    &file.path,
                    r.line,
                    r.line,
                    &r.name,
                )],
                ..Default::default()
            };
            if r.caller == FILE {
                edge.evidence[0].kind = "top_level_call_site".into();
                edge.confidence = edge.confidence.min(0.8);
                edge.reason = "top-level call expression resolved to symbol".into();
            }
            if r.parent {
                emit(edge.clone());
                edge.kind = "INHERITS".into();
            }
            emit(edge);
        }

        if inv.full && lang == "GDScript" {
            gd.connections(file, &scan, emit);
        }
    }
}
