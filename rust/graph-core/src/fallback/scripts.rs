//! Structural parsers for the Rust preview. The resolver repeats the lightweight
//! scan to recover use sites even when the host supplied cached definitions.
use super::*;
use std::collections::HashMap;

mod game;
mod lisp;
mod robot;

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
        "Common Lisp" if ext.eq_ignore_ascii_case("cl") => {
            // An OpenCL kernel also has parentheses, but its first source
            // line is a C declaration, directive or comment.
            let source = String::from_utf8_lossy(data);
            let first = source
                .trim_start_matches('\u{feff}')
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty() && !line.starts_with(';'));
            first.map_or(data.len() == size, |line| {
                !(line.starts_with('(')
                    || line.starts_with("#|")
                    || line.starts_with("#+")
                    || line.starts_with("#-"))
            })
        }
        "Robot Framework" if ext.eq_ignore_ascii_case("resource") => {
            let source = String::from_utf8_lossy(data);
            let source = source.trim_start_matches('\u{feff}');
            let section = re!(r"(?im)^[ \t]*\|?[ \t]*\*{3,}[ \t]*(?:settings?|variables?|keywords?|comments?|test cases?|tasks?)[ \t]*\*{3,}[ \t]*(?:\||#|\r?$)").is_match(source);
            !section
                && (data.len() == size
                    || source
                        .lines()
                        .map(str::trim)
                        .any(|line| !line.is_empty() && !line.starts_with('#')))
        }
        // A Virtual Hard Disk image shares .vhd; source text holds no NUL byte.
        "VHDL" if ext.eq_ignore_ascii_case("vhd") => data[..data.len().min(8000)].contains(&0),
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

pub(super) fn parse(path: &str, lang: &str, src: &[u8]) -> Parsed {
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
        "Robot Framework" => name
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '_')
            .collect::<String>()
            .to_lowercase(),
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

// Prefer explicitly bound imports and receivers, then the enclosing type,
// same-file declarations, parents and other imports. Never break a tie by
// file order. A Lisp generic is the call target ahead of its implementations.
struct Scope<'a> {
    file: &'a File,
    imported: HashSet<&'a str>,
    local: &'a dyn Fn(&str) -> Option<&'a File>,
}

impl<'a> Scope<'a> {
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
                    let base = s.file_path.rsplit('/').next().unwrap_or_default();
                    let stem = base.rsplit_once('.').map_or(base, |p| p.0);
                    if !linked || key(lang, stem) != key(lang, owner) {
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
                    base == container
                        || (base.ends_with(".gd")
                            && local(base).is_some_and(|f| {
                                f.path == s.file_path
                                    && f.symbols
                                        .first()
                                        .is_some_and(|class| class.qualified_name == container)
                            }))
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

// GDScript classes across the inventory, for receivers of known class.
struct ScriptClasses<'a, 'm> {
    files: &'m HashMap<&'a str, &'a File>,
    index: &'m HashMap<(&'a str, String), Vec<&'a Symbol>>,
    // A class, by file and qualified name, to its parent as written.
    parents: &'m HashMap<(&'a str, &'a str), String>,
    // Files that declare `class_name`, whose classes have global names.
    named: &'m HashSet<&'a str>,
    // Declared signals by name.
    signals: &'m HashMap<&'a str, Vec<&'a Symbol>>,
    // Autoload singletons by project file, then by name.
    projects: &'m HashMap<&'a str, HashMap<String, String>>,
    // Class members by file and qualified name, which hide global names.
    members: &'m HashSet<(&'a str, String)>,
    // Members that preload a script, by file and qualified name, to its
    // path and whether the member is a `var` rather than a `const`.
    aliases: &'m HashMap<(&'a str, String), (String, bool)>,
}

// What the leading name of a class name binds to where it is written.
enum Lead<'p> {
    // Nothing in scope: a global or inner class.
    Free,
    // A member, of the calling class, one enclosing it or one it inherits,
    // that preloads the script at this path, written in this file.
    Script(&'p str, &'p str),
    // Any other member, which may hold any value.
    Hidden,
}

impl<'a> ScriptClasses<'a, '_> {
    // The class of a receiver built as `name`, named through the script
    // its binding or the calling class's alias names.
    fn built(
        &self,
        name: &str,
        binding: Option<usize>,
        scan: &Scan,
        from: &str,
        scope: &str,
    ) -> Option<&'a Symbol> {
        let path = binding
            .and_then(|idx| scan.imports.get(idx))
            .map(|i| &i.0)
            .or_else(|| scan.aliases.get(&format!("{scope}.{name}")));
        self.class(path.map_or(name, String::as_str), from, scope)
    }

    // The class a name denotes in a file, seen from the class `scope`: a
    // script path names that script's class; otherwise a member that its
    // leading name finds decides (see `lead`), and else an inner class of
    // `scope` or of a class enclosing it, then a class whose script declares
    // `class_name`. A name must denote exactly one class.
    fn class(&self, name: &str, from: &str, scope: &str) -> Option<&'a Symbol> {
        if name.ends_with(".gd") {
            let f = self.files.get(import_path(from, name)?.as_str())?;
            return f
                .symbols
                .first()
                .filter(|s| f.language == "GDScript" && !f.skip && s.kind == "class");
        }
        match self.lead(name, from, scope) {
            Lead::Free => self.declared(name, from, scope),
            // An alias names its script's class; an inner class read
            // through it is not decided.
            Lead::Script(path, file) if !name.contains('.') => self.class(path, file, ""),
            Lead::Script(..) | Lead::Hidden => None,
        }
    }

    // The class a name that no member hides denotes: an inner class of
    // `scope` or of a class enclosing it, then a class whose script declares
    // `class_name`.
    fn declared(&self, name: &str, from: &str, scope: &str) -> Option<&'a Symbol> {
        let short = name.rsplit('.').next().unwrap_or(name);
        let options = self.index.get(&("GDScript", short.to_owned()))?;
        let unique = |found: &mut dyn Iterator<Item = &&'a Symbol>| {
            let class = found.next()?;
            found.next().is_none().then_some(*class)
        };
        let mut outer = Some(scope).filter(|s| !s.is_empty());
        while let Some(prefix) = outer {
            let qualified = format!("{prefix}.{name}");
            let mut inner = options.iter().filter(|s| {
                s.kind == "class" && s.file_path == from && s.qualified_name == qualified
            });
            if let Some(class) = unique(&mut inner) {
                return Some(class);
            }
            outer = prefix.rsplit_once('.').map(|p| p.0);
        }
        unique(&mut options.iter().filter(|s| {
            s.kind == "class"
                && s.qualified_name == name
                && self.named.contains(s.file_path.as_str())
        }))
    }

    // The one reader of the leading name `A` of `A(.B)*` among members: the
    // first member named `A` of the class `scope` or a class it inherits
    // from, then of each class enclosing it and its parents, nearest first. A member that
    // preloads a script names that script; any other hides every global
    // name `A` starts, as a function's variable does where the line is read.
    // A `var` that preloads a script names it only in its own class, whose
    // writes the scan has read; in any other class it hides the name.
    // Parents are named without this check, so the walk never recurses.
    fn lead(&self, name: &str, from: &'a str, scope: &str) -> Lead<'_> {
        let lead = name.split('.').next().unwrap_or_default();
        let at = |file: &'a str, class: &str| {
            let key = (file, format!("{class}.{lead}"));
            match self.aliases.get(&key) {
                Some((path, var)) if !*var || (file == from && class == scope) => {
                    Some(Lead::Script(path.as_str(), file))
                }
                Some(_) => Some(Lead::Hidden),
                None => self.members.contains(&key).then_some(Lead::Hidden),
            }
        };
        // A class's own and inherited members come before those of the
        // classes enclosing it.
        let mut outer = Some(scope).filter(|s| !s.is_empty());
        while let Some(prefix) = outer {
            if let Some(found) = at(from, prefix) {
                return found;
            }
            let mut class = self.files.get(from).and_then(|f| {
                f.symbols
                    .iter()
                    .find(|s| s.kind == "class" && s.qualified_name == prefix)
            });
            let mut seen = HashSet::new();
            while let Some(c) = class.filter(|c| seen.insert(c.id.as_str())) {
                let path = c.file_path.as_str();
                let outer = c.qualified_name.rsplit_once('.').map_or("", |p| p.0);
                class = self
                    .parents
                    .get(&(path, c.qualified_name.as_str()))
                    .and_then(|parent| match parent.ends_with(".gd") {
                        true => self.class(parent, path, outer),
                        false => self.declared(parent, path, outer),
                    });
                if let Some(found) = class.and_then(|p| at(p.file_path.as_str(), &p.qualified_name))
                {
                    return found;
                }
            }
            outer = prefix.rsplit_once('.').map(|p| p.0);
        }
        Lead::Free
    }

    // A method of a class, inherited from the nearest parent that declares
    // it. A missing parent, a cycle or a tie gives no target.
    fn method(&self, class: &'a Symbol, name: &str) -> Option<&'a Symbol> {
        let options = self.index.get(&("GDScript", name.to_owned()))?;
        self.member(class, options, "function")
    }

    // A signal of a class or of its nearest parent that declares it.
    fn signal(&self, class: &'a Symbol, name: &str) -> Option<&'a Symbol> {
        self.member(class, self.signals.get(name)?, "signal")
    }

    fn member(
        &self,
        mut class: &'a Symbol,
        options: &[&'a Symbol],
        kind: &str,
    ) -> Option<&'a Symbol> {
        let mut seen = HashSet::new();
        while seen.insert(class.id.as_str()) {
            let mut methods = options.iter().filter(|s| {
                s.kind == kind
                    && s.file_path == class.file_path
                    && s.qualified_name.rsplit_once('.').map_or("", |p| p.0) == class.qualified_name
            });
            if let Some(method) = methods.next() {
                return methods.next().is_none().then_some(*method);
            }
            let parent = self
                .parents
                .get(&(class.file_path.as_str(), class.qualified_name.as_str()))?;
            let scope = class.qualified_name.rsplit_once('.').map_or("", |p| p.0);
            class = self.class(parent, &class.file_path, scope)?;
        }
        None
    }

    // The script class of an autoload singleton named in the nearest
    // `project.godot` above the file. Only an enabled singleton (`*`) has a
    // global name; a scene, a missing script or a path that leaves the
    // project gives none. A class that GDScript code could name the same
    // way, a member the calling class declares or inherits from a parent
    // script, or an alias hides the singleton.
    fn autoload(&self, name: &str, from: &str, scope: &str) -> Option<&'a Symbol> {
        if self.projects.is_empty()
            || name.is_empty()
            || name.contains('.')
            || matches!(name, "self" | "super")
        {
            return None;
        }
        // A member or alias of the calling class, one enclosing it or one it
        // inherits hides the name.
        if !matches!(self.lead(name, from, scope), Lead::Free) {
            return None;
        }
        let classes = self.index.get(&("GDScript", name.to_owned()));
        if classes.is_some_and(|options| {
            options.iter().any(|s| {
                s.kind == "class"
                    && (s.qualified_name == name && self.named.contains(s.file_path.as_str())
                        || s.file_path == from && s.qualified_name.ends_with(&format!(".{name}")))
            })
        }) {
            return None;
        }
        let mut dir = from.rsplit_once('/').map_or("", |p| p.0);
        let project = loop {
            let project = if dir.is_empty() {
                "project.godot".to_owned()
            } else {
                format!("{dir}/project.godot")
            };
            if self.projects.contains_key(project.as_str()) {
                break project;
            }
            if dir.is_empty() {
                return None;
            }
            dir = dir.rsplit_once('/').map_or("", |p| p.0);
        };
        let path = self.projects[project.as_str()]
            .get(name)?
            .strip_prefix('*')?
            .strip_prefix("res://")?;
        if !path.ends_with(".gd") || path.split('/').any(|p| p == "..") {
            return None;
        }
        let f = self.files.get(import_path(&project, path)?.as_str())?;
        f.symbols
            .first()
            .filter(|s| f.language == "GDScript" && !f.skip && s.kind == "class")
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
    let mut index = HashMap::<(&str, String), Vec<&Symbol>>::new();
    // Discover Resource links and GDScript parents before resolving any
    // callers. Reuse the scan in the emission pass so each file is scanned
    // once, in any file order.
    let mut scans = HashMap::new();
    let mut links = HashMap::new();
    // A GDScript class, by file and qualified name, to its parent as written.
    let mut gd_parents = HashMap::<(&str, &str), String>::new();
    let mut gd_named = HashSet::new();
    let mut gd_signals = HashMap::<&str, Vec<&Symbol>>::new();
    let mut gd_members = HashSet::new();
    let mut gd_aliases = HashMap::new();
    for file in scripts() {
        if file.language == "GDScript" {
            let path = file.path.as_str();
            let parsed = scan(
                path,
                &file.language,
                &String::from_utf8_lossy(&file.content),
            );
            for r in parsed.references.iter().filter(|r| r.parent) {
                if let Some(class) = file.symbols.get(r.caller) {
                    gd_parents.insert((path, class.qualified_name.as_str()), r.name.clone());
                }
            }
            if parsed.class_name {
                gd_named.insert(path);
            }
            for member in &parsed.members {
                gd_members.insert((path, member.clone()));
            }
            for (member, script) in &parsed.aliases {
                let var = parsed.alias_vars.contains(member);
                gd_aliases.insert((path, member.clone()), (script.clone(), var));
            }
            for s in file.symbols.iter().filter(|s| s.kind == "signal") {
                gd_signals.entry(s.name.as_str()).or_default().push(s);
            }
            scans.insert(path, parsed);
        } else if file.language == "Robot Framework" {
            let path = file.path.as_str();
            let parsed = scan(
                path,
                &file.language,
                &String::from_utf8_lossy(&file.content),
            );
            let resources = parsed
                .resources
                .iter()
                .filter_map(|&idx| {
                    let target = import_path(path, &parsed.imports[idx].0)?;
                    let resource = files.get(target.as_str())?;
                    (resource.language == file.language && !resource.skip)
                        .then_some(resource.path.as_str())
                })
                .collect();
            links.insert(path, resources);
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
    // The project file is configuration: it reaches the engine with the
    // manifests, which key cached resolution, so an edit re-resolves.
    let gd_projects: HashMap<_, _> = inv
        .manifests
        .iter()
        .filter(|(path, _)| path.rsplit('/').next() == Some("project.godot"))
        .map(|(path, data)| {
            (
                path.as_str(),
                game::autoloads(&String::from_utf8_lossy(data)),
            )
        })
        .collect();
    let gd = ScriptClasses {
        files: &files,
        index: &index,
        parents: &gd_parents,
        named: &gd_named,
        signals: &gd_signals,
        projects: &gd_projects,
        members: &gd_members,
        aliases: &gd_aliases,
    };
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
                r.name
                    .split_once(':')
                    .map_or(("", r.name.as_str()), |(pkg, name)| {
                        (pkg, name.trim_start_matches(':'))
                    })
            } else {
                ("", r.name.as_str())
            };
            let parent = if lang == "GDScript" {
                gd_parents
                    .get(&(file.path.as_str(), caller_owner))
                    .map(String::as_str)
            } else {
                parents.get(caller_owner).copied()
            };
            let alias = if lang == "GDScript" && !owner.is_empty() {
                r.binding
                    .map(|idx| &scan.imports[idx].0)
                    .or_else(|| scan.aliases.get(&format!("{caller_owner}.{owner}")))
            } else {
                None
            };
            let target = if r.parent && name.ends_with(".gd") {
                local(name).and_then(|f| f.symbols.iter().find(|s| s.kind == "class"))
            } else if lang == "GDScript" && class.is_none() && owner == "super" {
                // `super.name()` starts the lookup at the caller's parent,
                // which is named from the scope enclosing the caller's class.
                let outer = caller_owner.rsplit_once('.').map_or("", |p| p.0);
                parent
                    .and_then(|base| gd.class(base, &file.path, outer))
                    .and_then(|class| gd.method(class, name))
            } else if class.is_some() {
                // A typed receiver names a class, never an unnamed script's
                // stem, and binds only to that class or its parents.
                gd.built(owner, r.binding, &scan, &file.path, caller_owner)
                    .and_then(|class| gd.method(class, name))
            } else if lang == "GDScript" && r.foreign {
                // A node path or a field of another value names no
                // declaration by the receiver's name.
                None
            } else if let Some(lead) = (lang == "GDScript" && alias.is_none() && !owner.is_empty())
                .then(|| gd.lead(owner, &file.path, caller_owner))
                .filter(|lead| !matches!(lead, Lead::Free))
            {
                // A member of the receiver's name decides: an alias, in an
                // enclosing or parent class, names its script; any other
                // member hides the class its name denotes, and binds by its
                // name only where the name denotes no class.
                match lead {
                    Lead::Script(..) => gd
                        .class(owner, &file.path, caller_owner)
                        .and_then(|class| gd.method(class, name)),
                    _ if gd.declared(owner, &file.path, caller_owner).is_some() => None,
                    _ => index.get(&(lang, key(lang, name))).and_then(|options| {
                        scope.select(options, r, caller_owner, owner, alias, parent)
                    }),
                }
            } else {
                index
                    .get(&(lang, key(lang, name)))
                    .and_then(|options| {
                        scope.select(options, r, caller_owner, owner, alias, parent)
                    })
                    .or_else(|| {
                        // A class that does not declare the method inherits it.
                        if lang != "GDScript"
                            || r.parent
                            || r.foreign
                            || matches!(owner, "" | "self")
                        {
                            return None;
                        }
                        gd.class(
                            alias.map_or(owner, String::as_str),
                            &file.path,
                            caller_owner,
                        )
                        .or_else(|| {
                            // An autoload singleton calls its script's method.
                            if alias.is_some() {
                                return None;
                            }
                            gd.autoload(owner, &file.path, caller_owner)
                        })
                        .and_then(|class| gd.method(class, name))
                    })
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
                        && (!owner.is_empty()
                            || key(lang, caller_owner)
                                == key(
                                    lang,
                                    to.qualified_name.rsplit_once('.').map_or("", |p| p.0),
                                )) =>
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
        // A connected handler listens on the signal: the signal of the
        // caller's own class, of a typed receiver's class or of an autoload
        // singleton, and a method of the caller's own class.
        for c in scan.connections.iter().filter(|_| inv.full) {
            let Some(from) = file.symbols.get(c.caller) else {
                continue;
            };
            let caller_owner = from.qualified_name.rsplit_once('.').map_or("", |p| p.0);
            let own = file
                .symbols
                .iter()
                .find(|s| s.kind == "class" && s.qualified_name == caller_owner);
            let emitter = if let Some(class) = &c.class {
                gd.built(class, c.binding, &scan, &file.path, caller_owner)
            } else if let Some(receiver) = &c.receiver {
                gd.autoload(receiver, &file.path, caller_owner)
            } else {
                own
            };
            let Some(signal) = emitter.and_then(|class| gd.signal(class, &c.signal)) else {
                continue;
            };
            let Some(handler) = own.and_then(|class| gd.method(class, &c.handler)) else {
                continue;
            };
            let (relation_scope, resolution, confidence) = if handler.file_path == signal.file_path
            {
                ("file", "exact", 0.95)
            } else {
                ("workspace", "name_only", 0.7)
            };
            emit(Relation {
                record_type: "relation",
                from_id: handler.id.clone(),
                to_id: signal.id.clone(),
                kind: "LISTENS_ON".into(),
                confidence,
                reason: "GDScript signal connected to a method".into(),
                relation_scope: relation_scope.into(),
                resolution: resolution.into(),
                target_kind: "symbol".into(),
                provenance: "EXTRACTED".into(),
                evidence: vec![Evidence::new(
                    "signal_connection",
                    &file.path,
                    c.line,
                    c.end,
                    &c.text,
                )],
                ..Default::default()
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_script_classification_matches_host() {
        #[derive(serde::Deserialize)]
        struct Case {
            path: String,
            language: String,
            source: String,
            #[serde(default)]
            partial: bool,
            accept: bool,
        }
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("../../tests/data/shared-scripts.json")).unwrap();
        for case in cases {
            let data = case.source.as_bytes();
            let size = data.len() + usize::from(case.partial);
            assert_eq!(
                !unclassified_input(&case.path, &case.language, data, size),
                case.accept,
                "{}",
                case.path
            );
        }
    }

    fn edges(language: &str, sources: &[(&str, &str)]) -> Vec<(String, String, String)> {
        let (result, failures) = edges_and_failures(language, sources);
        assert!(failures.is_empty(), "{failures:?}");
        result
    }

    // The edges of the sources and the detail of each partial failure.
    fn edges_and_failures(
        language: &str,
        sources: &[(&str, &str)],
    ) -> (Vec<(String, String, String)>, Vec<String>) {
        let mut failures = Vec::new();
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        for &(path, source) in sources {
            if path.ends_with("project.godot") {
                inv.manifests
                    .insert(path.into(), source.as_bytes().to_vec());
                continue;
            }
            let parsed = parse(path, language, source.as_bytes());
            failures.extend(parsed.failures.into_iter().map(|d| d.detail));
            let mut f = File {
                language: language.into(),
                path: path.into(),
                id: path.into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            };
            f.symbols = crate::symbols::records("test", &f, parsed.entities);
            inv.files.push(f);
        }
        let names: HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| f.symbols.iter())
            .map(|s| (&s.id, &s.qualified_name))
            .collect();
        let mut result = Vec::new();
        resolve(&inv, &mut |e| {
            assert!(e.evidence[0].start_line > 0);
            let short = |id: &String| names.get(id).copied().unwrap_or(id).clone();
            result.push((short(&e.from_id), e.kind, short(&e.to_id)));
        });
        (result, failures)
    }

    #[test]
    fn executable_lisp_wrappers_keep_package_and_setter_names() {
        let source = "(in-package :home)
            (eval-when (:load-toplevel :execute)
                (progn (defun other:foo () nil)
                    (when '(defun ignored () nil)
                        (defclass c () ())
                        (defmethod (setf other::size) (v x) (other:foo))
                        (defun run () (other::foo)))
                    '(defun fake () nil)))
            (defun next () (run))";
        let names = scan("a.lisp", "Common Lisp", source)
            .defs
            .into_iter()
            .map(|d| d.name)
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "other.foo",
                "home.c",
                "other.setf size",
                "home.run",
                "home.next"
            ]
        );
        assert_eq!(
            edges("Common Lisp", &[("a.lisp", source)]),
            [
                ("other.setf size".into(), "CALLS".into(), "other.foo".into()),
                ("home.run".into(), "CALLS".into(), "other.foo".into()),
                ("home.next".into(), "CALLS".into(), "home.run".into()),
            ]
        );
    }

    #[test]
    fn indented_robot_settings_use_the_cell_after_the_setting() {
        let result = edges("Robot Framework", &[
            ("suite.robot","*** Settings ***\n    Resource    a.resource\n\tLibrary\tTools\n| | Resource | b.resource |\n*** Test Cases ***\nRun\n    Check"),
            ("a.resource","*** Keywords ***\nCheck\n    No Operation"),
            ("b.resource","*** Keywords ***\nOther\n    No Operation"),
        ]);
        assert_eq!(
            result,
            [
                ("suite.robot".into(), "IMPORTS".into(), "a.resource".into()),
                (
                    "suite.robot".into(),
                    "IMPORTS".into(),
                    "external:import:Tools".into()
                ),
                ("suite.robot".into(), "IMPORTS".into(), "b.resource".into()),
                ("Run".into(), "CALLS".into(), "Check".into()),
            ]
        );
    }

    #[test]
    fn angle_includes_and_annotated_inline_calls() {
        let result = edges(
            "DreamMaker",
            &[
                (
                    "game/main.dm",
                    "#include <code.dm>\n/mob/var/hp\n/proc/run()\n    helper()",
                ),
                ("game/code.dm", "/proc/helper()"),
                ("game/unused.dm", "/proc/helper()"),
            ],
        );
        assert_eq!(
            result,
            [(
                "game/main.dm".into(),
                "IMPORTS".into(),
                "external:import:code.dm".into()
            )]
        );
        let result = edges(
            "DreamMaker",
            &[
                (
                    "game/main.dm",
                    "#include \"code.dm\"\n/proc/run()\n    helper()",
                ),
                ("game/code.dm", "/proc/helper()"),
                ("game/unused.dm", "/proc/helper()"),
            ],
        );
        assert_eq!(
            result,
            [
                (
                    "game/main.dm".into(),
                    "IMPORTS".into(),
                    "game/code.dm".into()
                ),
                ("run".into(), "CALLS".into(), "helper".into()),
            ]
        );
        assert_eq!(
            edges(
                "GDScript",
                &[("a.gd", "func f() -> int: return g()\nfunc g(): return 1")]
            ),
            [("a.f".into(), "CALLS".into(), "a.g".into())]
        );
    }

    #[test]
    fn lisp_balances_lists_and_ignores_quoted_data() {
        let result=edges("Common Lisp",&[
            ("main.lisp","(defun run () '(helper) (quote (helper)) ; (helper)\n  \"(helper)\" #| (helper) |# (p::CALL 2))\n(defun helper () nil)"),
            ("src/util.lisp","(in-package #:p) (defun call (x) x)"),
            ("foo.asd",r#"(asdf:defsystem "foo" :components ((:module "src" :components ((:file "util")))))"#)
        ]);
        assert_eq!(
            result,
            [
                ("run".into(), "CALLS".into(), "p.call".into()),
                ("foo.asd".into(), "IMPORTS".into(), "src/util.lisp".into())
            ]
        );
    }

    #[test]
    fn unqualified_calls_require_an_unambiguous_target() {
        let result=edges("Robot Framework",&[
            ("suite.robot","*** Settings ***\nResource    a.resource\nResource    b.resource\n*** Test Cases ***\nCheck\n    Same Name\n    a.SAME_NAME"),
            ("a.resource","*** Keywords ***\nSame name\n    No Operation"),
            ("b.resource","*** Keywords ***\nSame name\n    No Operation"),
        ]);
        assert_eq!(result.len(), 3);
        assert_eq!(
            result[2],
            ("Check".into(), "CALLS".into(), "Same name".into())
        );
    }

    #[test]
    fn game_comments_and_strings_do_not_emit_calls() {
        for (language,path,source) in [
            ("DreamMaker","test.dm","/mob\n    proc/\n        helper()\n            return 1\n    verb/go()\n        world << \"helper()\" // helper()\n        /* helper() */\n        helper()"),
            ("GDScript","test.gd","class_name Player\nfunc helper():\n    pass\nfunc go():\n    print(\"helper()\") # helper()\n    self.helper()"),
        ] {
            let result=edges(language,&[(path,source)]);
            assert_eq!(result.len(),1,"{result:?}");
            assert!(result[0].0.ends_with(".go"));
            assert!(result[0].2.ends_with(".helper"));
        }
    }

    #[test]
    fn godot_class_names_distinguish_inherited_and_unbound_calls() {
        let result=edges("GDScript",&[
            ("base.gd","class_name Base\nfunc hello():\n    pass"),
            ("child.gd","extends Base\nconst Util = preload('util.gd')\nfunc run():\n    hello()\n    other()"),
            ("util.gd","func other():\n    pass"),
        ]);
        let calls: Vec<_> = result
            .iter()
            .filter(|e| e.1 == "CALLS")
            .map(|e| e.2.as_str())
            .collect();
        assert_eq!(calls, ["Base.hello"]);
    }

    #[test]
    fn malformed_sources_are_partial_failures() {
        for (language, src) in [
            ("Common Lisp", "(defun missing ()"),
            ("DreamMaker", "/*"),
            ("DreamMaker", "/mob/proc/foo("),
            ("Common Lisp", "(defun run)"),
            ("GDScript", "func invalid("),
            ("Robot Framework", "*** Settings ***\nResource"),
            ("GDScript", "func run():\n    print(\"broken)"),
        ] {
            let p = parse("sample", language, src.as_bytes());
            assert_eq!(p.failures[0].code, "E_PARSE_ERROR");
            assert_eq!(p.failures[0].file_path, "sample");
        }
    }

    #[test]
    fn lisp_comments_and_setf_accessors_preserve_declarations() {
        let source = r#"#| ; ignored |#
#| " #| ; nested |# ignored |#
(defun (setf price) (value item) value)
(defmethod (setf quantity) (value (item product)) value)
(defun run () (setf n 1))
"#;
        let parsed = parse("sample.lisp", "Common Lisp", source.as_bytes());
        assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
        let names: Vec<_> = parsed
            .entities
            .iter()
            .map(|e| (e.name.as_str(), e.start_line))
            .collect();
        assert_eq!(names, [("setf price", 3), ("setf quantity", 4), ("run", 5)]);
        assert!(edges("Common Lisp", &[("sample.lisp", source)]).is_empty());
    }

    #[test]
    fn gdscript_same_stem_does_not_make_another_files_methods_local() {
        let rows = edges(
            "GDScript",
            &[
                (
                    "a/state.gd",
                    "func helper(): pass\nfunc run(): helper()\nfunc missing(): remote()",
                ),
                ("b/state.gd", "func helper(): pass\nfunc remote(): pass"),
            ],
        );
        assert_eq!(
            rows,
            [("state.run".into(), "CALLS".into(), "state.helper".into())]
        );
    }

    #[test]
    fn gdscript_multiline_function_prefers_parent_over_nested_class() {
        let source = "class_name View\nextends Base\nclass Inner:\n    func helper():\n        pass\nfunc run(\n    x = str(1),\n):\n    helper()\n";
        let parsed = parse("view.gd", "GDScript", source.as_bytes());
        let run = parsed
            .entities
            .iter()
            .find(|e| e.name == "View.run")
            .unwrap();
        assert_eq!((run.start_line, run.end_line), (6, 9));
        assert!(run.signature.contains("x = str(1)"));
        let result = edges(
            "GDScript",
            &[
                ("view.gd", source),
                ("base.gd", "class_name Base\nfunc helper():\n    pass\n"),
            ],
        );
        let calls: Vec<_> = result
            .iter()
            .filter(|e| e.1 == "CALLS")
            .map(|e| e.2.as_str())
            .collect();
        assert_eq!(calls, ["Base.helper"]);
    }

    #[test]
    fn shared_extensions_require_source_markers() {
        assert!(unclassified(
            "add.CL",
            "Common Lisp",
            b"__kernel void add() { char c = ';'; }"
        ));
        assert!(unclassified(
            "meta.resource",
            "Robot Framework",
            b"<resources/>"
        ));
        assert!(!unclassified(
            "code.cl",
            "Common Lisp",
            b"; comment\r\n(defun f () nil)"
        ));
        assert!(!unclassified(
            "a.resource",
            "Robot Framework",
            b"| *** Keywords *** |\r\n"
        ));
    }

    #[test]
    fn lisp_qualified_names_override_the_current_package() {
        let source =
            "(in-package #:other) (defun ledger::add (x) x) (defun ledger:run () (ledger::add 1))";
        assert_eq!(
            edges("Common Lisp", &[("main.cl", source)]),
            [("ledger.run".into(), "CALLS".into(), "ledger.add".into())]
        );
    }

    #[test]
    fn lisp_binding_and_clause_heads_are_not_calls() {
        let source = "(defun run ()
            (let ((total (init))) (update total))
            (lambda (x) (use x))
            (destructuring-bind (a b) (pair) (combine a b))
            (cond ((ready) (start)) (total (stop)))
            (case (next) ((red green) (wait)))
            (labels ((looping (x) (looping x))) (looping 2))
            (flet ((update (x) (save x))) (update 1))
            (update 3))";
        let scan = scan("main.cl", "Common Lisp", source);
        let calls: Vec<_> = scan.references.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            calls,
            [
                "init", "update", "use", "pair", "combine", "ready", "start", "stop", "next",
                "wait", "save", "update"
            ]
        );
    }

    #[test]
    fn gdscript_parameters_shadow_script_imports() {
        let result = edges(
            "GDScript",
            &[
                (
                    "main.gd",
                    r#"class_name Runner
var util = preload("a.gd")
func run(util):
    util.helper()
func more(
    size = Vector2(0, 1),
    util: Node = null,
) -> void:
    util.helper()
func inline(util): util.helper()
func next(size = [1,2]): util.helper()
"#,
                ),
                ("a.gd", "class_name A\nstatic func helper():\n    pass"),
            ],
        );
        let calls: Vec<_> = result
            .iter()
            .filter(|e| e.1 == "CALLS")
            .map(|e| (e.0.as_str(), e.2.as_str()))
            .collect();
        assert_eq!(calls, [("Runner.next", "A.helper")]);
    }

    #[test]
    fn gdscript_local_imports_follow_the_enclosing_block() {
        let source = r#"class_name Runner
func first():
    var util = preload("res://one.gd")
    if ready:
        var util = preload("res://two.gd")
        util.helper()
    util.helper()
func second():
    var util = preload("res://two.gd")
    util.helper()
func third():
    util.helper()
"#;
        let result = edges(
            "GDScript",
            &[
                ("main.gd", source),
                ("one.gd", "class_name One\nstatic func helper():\n    pass"),
                ("two.gd", "class_name Two\nstatic func helper():\n    pass"),
            ],
        );
        let calls: Vec<_> = result
            .iter()
            .filter(|e| e.1 == "CALLS")
            .map(|e| (e.0.as_str(), e.2.as_str()))
            .collect();
        assert_eq!(
            calls,
            [
                ("Runner.first", "Two.helper"),
                ("Runner.first", "One.helper"),
                ("Runner.second", "Two.helper")
            ]
        );
    }

    fn gd_calls(sources: &[(&str, &str)]) -> Vec<(String, String)> {
        edges("GDScript", sources)
            .into_iter()
            .filter(|e| e.1 == "CALLS")
            .map(|e| (e.0, e.2))
            .collect()
    }

    const ENEMY: &str =
        "class_name Enemy\nextends Node\nfunc hurt():\n    pass\nfunc ping():\n    pass\n";

    #[test]
    fn gdscript_receivers_of_known_class_call_its_methods() {
        let source = r#"class_name Boss
extends Enemy
func typed(e: Enemy, n: int = 1):
    e.hurt()
func built():
    var e = Enemy.new()
    e.hurt()
func inferred():
    var e := Enemy.new(1, str(2))
    e = make()
    e.hurt()
func annotated():
    var e: Enemy = make()
    e = make()
    e.hurt()
func untyped(e):
    e.hurt()
func reassigned():
    var e = Enemy.new()
    e = make()
    e.hurt()
func chained():
    var e = Enemy.new().duplicate()
    e.hurt()
func container(list: Array[Enemy]):
    list.hurt()
func ping():
    super.ping()
    super()
"#;
        assert_eq!(
            gd_calls(&[("boss.gd", source), ("enemy.gd", ENEMY)]),
            [
                // A declared class holds whatever is assigned (`annotated`);
                // an inferred one reassigned with another kind of value
                // (`inferred`) holds no known class.
                ("Boss.typed".into(), "Enemy.hurt".into()),
                ("Boss.built".into(), "Enemy.hurt".into()),
                ("Boss.annotated".into(), "Enemy.hurt".into()),
                ("Boss.ping".into(), "Enemy.ping".into()),
            ]
        );
    }

    #[test]
    fn gdscript_inherited_methods_and_script_parents() {
        let boss = "class_name Boss\nextends \"res://enemy.gd\"\nfunc ping():\n    super.ping()\n";
        let elite = r#"class_name Elite
extends Boss
const E = preload("enemy.gd")
func ping():
    super.ping()
    super.hurt()
    super.missing()
func use(b: Boss, e: E):
    b.hurt()
    b.ping()
    e.hurt()
    var s = preload("boss.gd")
    var t = s.new()
    t.hurt()
"#;
        assert_eq!(
            gd_calls(&[("boss.gd", boss), ("elite.gd", elite), ("enemy.gd", ENEMY)]),
            [
                ("Boss.ping".into(), "Enemy.ping".into()),
                ("Elite.ping".into(), "Boss.ping".into()),
                ("Elite.ping".into(), "Enemy.hurt".into()),
                ("Elite.use".into(), "Enemy.hurt".into()),
                ("Elite.use".into(), "Boss.ping".into()),
                ("Elite.use".into(), "Enemy.hurt".into()),
                ("Elite.use".into(), "Enemy.hurt".into()),
            ]
        );
    }

    #[test]
    fn gdscript_unknown_or_unnamed_parents_give_no_edge() {
        // A script without `class_name` is named by its stem in the graph,
        // which GDScript code cannot refer to; an ambiguous class name is
        // not resolved either.
        let child = "class_name Child\nextends base\nfunc ping():\n    super.ping()\nfunc use(t: Twin):\n    t.ping()\n";
        assert_eq!(
            gd_calls(&[
                ("child.gd", child),
                ("base.gd", "func ping():\n    pass\n"),
                ("a/twin.gd", "class_name Twin\nextends Base\n"),
                ("b/twin.gd", "class_name Twin\nextends Base\n"),
                ("named.gd", "class_name Base\nfunc ping():\n    pass\n"),
            ]),
            []
        );
    }

    #[test]
    fn gdscript_assignments_and_lambdas_drop_the_receiver_class() {
        let source = r#"class_name Boss
func after_colon(c):
    var e = Enemy.new()
    if c: e = make()
    e.hurt()
func after_semicolon():
    var e = Enemy.new()
    pass; e = make()
    e.hurt()
func compared():
    var e = Enemy.new()
    if e == null or e != null or e <= null: pass
    e.ping()
func inline(e: Enemy):
    var cb = func(e): e.hurt()
    e.ping()
func block(e: Enemy):
    var cb = func(e):
        e.hurt()
    e.ping()
func typed_lambda():
    var cb = func(x: Enemy): x.hurt()
"#;
        assert_eq!(
            gd_calls(&[("boss.gd", source), ("enemy.gd", ENEMY)]),
            [
                ("Boss.compared".into(), "Enemy.ping".into()),
                ("Boss.inline".into(), "Enemy.ping".into()),
                ("Boss.block".into(), "Enemy.ping".into()),
                ("Boss.typed_lambda".into(), "Enemy.hurt".into()),
            ]
        );
    }

    #[test]
    fn gdscript_names_written_twice_carry_no_inferred_fact() {
        // Each fact is inferred from a declaration's initializer: a class
        // from `Class.new()` (also through `:=`), a preloaded script, and a
        // class built through a variable that preloads its script, whose
        // link `S` or receiver `e` may be written. Any second write of the
        // name in its scope, before or after the use, in a nested block or
        // in a lambda, leaves the name without the fact.
        let chain = "var S = preload(\"res://enemy.gd\")\n    var e = S.new()";
        let facts = [
            ("class", "var e = Enemy.new()", "e", "e.hurt()"),
            (
                "class, connected",
                "var e = Enemy.new()",
                "e",
                "e.died.connect(on_died)",
            ),
            (
                "typed by initializer",
                "var e := Enemy.new()",
                "e",
                "e.hurt()",
            ),
            (
                "preload",
                "var e = preload(\"res://enemy.gd\")",
                "e",
                "e.hurt()",
            ),
            (
                "preload, built",
                "var e = preload(\"res://enemy.gd\")",
                "e",
                "e.new().hurt()",
            ),
            ("alias chain, link", chain, "S", "e.hurt()"),
            ("alias chain, receiver", chain, "e", "e.hurt()"),
        ];
        let places = [
            ("before", "{write}\n    {use}"),
            ("after", "{use}\n    {write}"),
            ("nested block", "if ready:\n        {write}\n    {use}"),
            ("lambda", "var cb = func(): {write}\n    {use}"),
            ("returned lambda", "{use}\n    return func(): {write}"),
            (
                "lambda block",
                "var cb = func():\n        {write}\n    {use}",
            ),
        ];
        let writes = [
            "{name} = make()",
            "{name} += 1",
            "for {name} in []: pass",
            "match ready:\n        [var {name}]: pass",
        ];
        let enemy = "class_name Enemy\nsignal died\nfunc hurt():\n    pass\n";
        let found = |body: &str| {
            let boss = format!(
                "class_name Boss\nfunc run():\n    {body}\nfunc make():\n    pass\nfunc on_died():\n    pass\n"
            );
            let sources = [("boss.gd", boss.as_str()), ("enemy.gd", enemy)];
            let mut found = gd_calls(&sources);
            found.extend(gd_listeners(&sources));
            found.retain(|(_, to)| to.starts_with("Enemy."));
            found
        };
        for (fact, declaration, name, use_) in facts {
            let want = match use_.contains("connect") {
                true => ("Boss.on_died".to_owned(), "Enemy.died".to_owned()),
                false => ("Boss.run".to_owned(), "Enemy.hurt".to_owned()),
            };
            // Written once, by its declaration, the name keeps its edge.
            assert_eq!(
                found(&format!("{declaration}\n    {use_}")),
                [want],
                "{fact}"
            );
            for (place, shape) in places {
                for write in writes {
                    // A `match` takes lines of its own, which a lambda's
                    // one-line body has not.
                    if write.contains("match") && place.ends_with("lambda") {
                        continue;
                    }
                    let write = write.replace("{name}", name);
                    let write = match place {
                        "nested block" | "lambda block" => write.replace("\n    ", "\n        "),
                        _ => write,
                    };
                    let body = shape.replace("{write}", &write).replace("{use}", use_);
                    let body = format!("{declaration}\n    {body}");
                    assert_eq!(found(&body), [], "{fact}, {place}: {body}");
                }
            }
        }
    }

    #[test]
    fn gdscript_members_written_twice_carry_no_inferred_fact() {
        // A member is written once only by its declaration: a write in any
        // method of its class, bare or through `self`, leaves it without
        // the class or script its initializer gives. A `const` is never
        // written. A write at class level counts wherever it stands: in an
        // accessor's body, also after a header, or in an initializer's
        // lambda. A parent script's `var` names no script in its subclass,
        // whose writes are not read with it; its `const` does.
        let boss = |tail: &str| {
            format!(
                r#"class_name Boss
var m = Enemy.new()
var S = preload("res://enemy.gd")
const C = preload("res://enemy.gd")
func run():
    m.hurt()
    S.hurt()
    S.new().hurt()
    var e = S.new()
    e.hurt()
    C.new().hurt()
{tail}"#
            )
        };
        let calls = |tail: &str| {
            let boss = boss(tail);
            let mut found = gd_calls(&[("boss.gd", &boss), ("enemy.gd", ENEMY)]);
            found.retain(|(_, to)| to.starts_with("Enemy."));
            found
        };
        let run = |n: usize| vec![("Boss.run".to_owned(), "Enemy.hurt".to_owned()); n];
        let method = |write: &str| format!("func reset():\n    {write}\n");
        let accessor = "var hp: int:\n    set(v):\n        hp = v\n";
        assert_eq!(calls(&method("pass")), run(5));
        assert_eq!(calls(accessor), run(5));
        for write in [
            "m = null",
            "self.m = null",
            "m += 1",
            "for m in []: pass",
            "return func(): m = null",
        ] {
            assert_eq!(calls(&method(write)), run(4), "{write}");
        }
        for write in ["S = null", "self.S = null", "if ready: S = null"] {
            assert_eq!(calls(&method(write)), run(2), "{write}");
        }
        let class_level = [
            "{accessor}        if v <= 0: {name} = null\n",
            "var hp: int:\n    set(v): if v: {name} = null\n",
            "{accessor}        for {name} in []: pass\n",
            "{accessor}        match v:\n            [var {name}]: pass\n",
            "{accessor}        var {name} = Enemy.new()\n",
            "var cb = func(): {name} = null\n",
            "var cb = func(): self.{name} = null\n",
            "@onready var cb := func(): if ready: {name} += 1\n",
            "var cb = func():\n    {name} = null\n",
        ];
        for (name, left) in [("m", 4), ("S", 2)] {
            for shape in class_level {
                let tail = shape
                    .replace("{accessor}", accessor)
                    .replace("{name}", name);
                assert_eq!(calls(&tail), run(left), "{tail}");
            }
        }
        let base = "class_name Base\nvar S = preload(\"res://enemy.gd\")\nconst C = preload(\"res://enemy.gd\")\n";
        let kid = "class_name Kid\nextends Base\nfunc run():\n    S.new().hurt()\n    C.new().hurt()\n    S.hurt()\n    C.hurt()\n";
        let mut found = gd_calls(&[("base.gd", base), ("kid.gd", kid), ("enemy.gd", ENEMY)]);
        found.retain(|(_, to)| to.starts_with("Enemy."));
        assert_eq!(
            found,
            vec![("Kid.run".to_owned(), "Enemy.hurt".to_owned()); 2]
        );
    }

    #[test]
    fn gdscript_members_shadowed_by_parameters_and_locals_keep_their_facts() {
        // A function's or lambda's parameter, with or without a default, and
        // its `var` declare a local that hides the member of their name, on
        // the declaration's line as on the lines under it: they and the
        // writes of that local leave the member its class or script. A
        // write of the member itself still counts, inline as on its own
        // line, and so does one after the local's scope has ended.
        let calls = |tail: &str| {
            let boss = format!(
                "class_name Boss\nvar m = Enemy.new()\nvar S = preload(\"res://enemy.gd\")\n\
                 func run():\n    m.hurt()\n    S.hurt()\n{tail}func make():\n    pass\n"
            );
            let mut found = gd_calls(&[("boss.gd", &boss), ("enemy.gd", ENEMY)]);
            found.retain(|(_, to)| to.starts_with("Enemy."));
            found
        };
        let run = |n: usize| vec![("Boss.run".to_owned(), "Enemy.hurt".to_owned()); n];
        assert_eq!(calls(""), run(2));
        let shadows = [
            "func f({name} = null): pass\n",
            "func f({name}): pass\n",
            "static func f({name}: Node = null): pass\n",
            "func f({name} = null):\n    pass\n",
            "func f(\n    {name} = null\n): pass\n",
            "func f(): var {name} = 1\n",
            "func f():\n    var {name} = 1\n",
            "func f({name} = null): {name} = make()\n",
            "func f({name}):\n    {name} = make()\n",
            "func f(): var {name} = 1; {name} = make()\n",
            "func f():\n    var {name} = 1\n    {name} = make()\n",
            "func f():\n    make(func({name}): {name} = null)\n",
            "func f():\n    var cb = func({name} = null):\n        {name} = null\n",
            "var cb = func({name}): {name} = null\n",
            "var cb = func({name} = null): pass\n",
            "var cb = func(): var {name} = 1\n",
            "var cb = func({name}):\n    {name} = null\n",
            "var cb = func():\n    var {name} = 1\n    {name} = null\n",
            "var cb = func():\n    if ready:\n        var {name} = 1\n        {name} = null\n",
        ];
        let writes = [
            "func f(): {name} = make()\n",
            "func f():\n    {name} = make()\n",
            "func f(x = null): {name} = x\n",
            "func f({name}): pass\nfunc g(): {name} = null\n",
            "func f():\n    if ready:\n        var {name} = 1\n    {name} = null\n",
            "var cb = func(x): {name} = x\n",
            "var cb = func(x):\n    {name} = x\n",
            "var cb = func({name}):\n    pass\nvar hp: int:\n    set(v): {name} = v\n",
            "var cb = func({name}):\n    pass\nvar other = func(): {name} = null\n",
        ];
        for (name, left) in [("m", 1), ("S", 1)] {
            for shape in shadows {
                let tail = shape.replace("{name}", name);
                assert_eq!(calls(&tail), run(2), "{tail}");
            }
            for shape in writes {
                let tail = shape.replace("{name}", name);
                assert_eq!(calls(&tail), run(left), "{tail}");
            }
        }
    }

    #[test]
    fn gdscript_members_built_as_classes_of_two_scripts_bind_by_name() {
        // A member given `Class.new()` of two scripts has no decided class,
        // so its calls bind by its name, as they do when it is given any
        // other value.
        let source = r#"class_name Boss
const E = preload("res://enemy.gd")
var helper = Enemy.new()
func reset():
    helper = Other.new()
    helper = E.new()
func use():
    helper.hurt()
"#;
        let other = "class_name Other\nfunc hurt():\n    pass\n";
        let helper = "extends Node\nfunc hurt():\n    pass\n";
        assert_eq!(
            gd_calls(&[
                ("boss.gd", source),
                ("enemy.gd", ENEMY),
                ("other.gd", other),
                ("helper.gd", helper),
            ]),
            [("Boss.use".into(), "helper.hurt".into())]
        );
    }

    #[test]
    fn gdscript_receiver_types_name_classes_not_script_stems() {
        // `Timer` names the engine class here, not ui/Timer.gd, which has no
        // `class_name`; a preloaded script's receiver binds to its own class,
        // not to a method only its inner class declares.
        let source = r#"class_name Boss
const E = preload("enemy.gd")
class Helper:
    func go():
        pass
class Sub extends Helper:
    func go():
        super.go()
func f(t: Timer, e: E):
    t.start()
    e.only_helper()
    e.hurt()
    var h = Helper.new()
    h.go()
"#;
        let enemy = format!("{ENEMY}class Helper:\n    func only_helper():\n        pass\n");
        assert_eq!(
            gd_calls(&[
                ("boss.gd", source),
                ("enemy.gd", &enemy),
                ("ui/Timer.gd", "extends Node\nfunc start():\n    pass\n"),
            ]),
            [
                ("Boss.Sub.go".into(), "Boss.Helper.go".into()),
                ("Boss.f".into(), "Enemy.hurt".into()),
                ("Boss.f".into(), "Boss.Helper.go".into()),
            ]
        );
    }

    fn gd_listeners(sources: &[(&str, &str)]) -> Vec<(String, String)> {
        edges("GDScript", sources)
            .into_iter()
            .filter(|e| e.1 == "LISTENS_ON")
            .map(|e| (e.0, e.2))
            .collect()
    }

    #[test]
    fn gdscript_connected_handlers_listen_on_declared_signals() {
        let enemy = "class_name Enemy\nsignal died\nfunc hurt():\n    pass\n";
        let base = "class_name Base\nsignal hit\nsignal two\n";
        let main = r#"class_name Main
extends Base
signal own
func _ready(enemy: Enemy, untyped, name_var):
    hit.connect(on_hit)
    connect("two", on_two)
    self.own.connect(self.on_own)
    enemy.died.connect(on_died)
    own.connect(Callable(self, "on_callable"))
    connect(&"own", self, "on_old")
    enemy.connect("died", on_two)
    enemy.connect("died", hud, "on_died")
    untyped.died.connect(on_died)
    own.connect(func(): pass)
    own.connect(Callable(self, name_var))
    connect(name_var, on_two)
    own.connect(on_missing)
    missing.connect(on_hit)
    own.connect(on_hit.bind(1))
    $Node.own.connect(on_hit)
    var cb = on_hit
    own.connect(cb)
func on_hit():
    pass
func on_two():
    pass
func on_own():
    pass
func on_died():
    pass
func on_callable():
    pass
func on_old():
    pass
func hud():
    pass
"#;
        let listen = |handler: &str, signal: &str| (format!("Main.{handler}"), signal.to_owned());
        assert_eq!(
            gd_listeners(&[("main.gd", main), ("base.gd", base), ("enemy.gd", enemy)]),
            [
                listen("on_hit", "Base.hit"),
                listen("on_two", "Base.two"),
                listen("on_own", "Main.own"),
                listen("on_died", "Enemy.died"),
                listen("on_callable", "Main.own"),
                listen("on_old", "Main.own"),
                listen("on_two", "Enemy.died"),
            ]
        );
    }

    #[test]
    fn gdscript_connections_in_inline_bodies_across_lines_and_through_self() {
        let main = r#"class_name Main
signal hit
signal round_over
func wire(): hit.connect(on_hit)
func multi(
        a): hit.connect(on_two)
func shadowed(on_hit, hit):
    hit.connect(self.on_two)
    self.hit.connect(self.on_hit)
    hit.connect(on_hit)
    round_over.connect(on_hit)
func multi_spans(
        a): round_over.connect(
            on_round)
func spans():
    round_over.connect(
        on_round)
    connect(
        "hit",
        Callable(self, "on_two"))
    round_over.connect(func():
        pass)
func on_hit():
    pass
func on_two():
    pass
func on_round():
    pass
"#;
        let listen = |handler: &str, signal: &str| (format!("Main.{handler}"), signal.to_owned());
        assert_eq!(
            gd_listeners(&[("main.gd", main)]),
            [
                listen("on_hit", "Main.hit"),
                listen("on_two", "Main.hit"),
                listen("on_hit", "Main.hit"),
                listen("on_round", "Main.round_over"),
                listen("on_round", "Main.round_over"),
                listen("on_two", "Main.hit"),
            ]
        );
        // A call whose arguments span lines is evidenced over those lines.
        let spans: Vec<_> = scan("main.gd", "GDScript", main)
            .connections
            .iter()
            .map(|c| (c.line, c.end, c.text.clone()))
            .filter(|c| c.0 != c.1)
            .collect();
        assert_eq!(
            spans,
            [
                (
                    13,
                    14,
                    "round_over.connect(             on_round)".to_owned()
                ),
                (16, 17, "round_over.connect(         on_round)".to_owned()),
                (
                    18,
                    20,
                    "connect(         \"hit\",         Callable(self, \"on_two\"))".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn gdscript_typed_members_bind_like_typed_parameters() {
        let enemy =
            "class_name Enemy\nsignal died\nfunc hurt():\n    pass\nfunc ping():\n    pass\n";
        let boss = r#"class_name Boss
extends Node
var e: Enemy
var built := Enemy.new()
var held: Enemy = Enemy.new()
var later: Enemy
var swapped: Enemy
var nulled: Enemy = null
var plain = Enemy.new()
var elsewhere: Enemy
var by_self: Enemy
var prop: Enemy:
    set(value):
        prop = value
class Inner:
    func go():
        e.hurt()
func _ready():
    later = Enemy.new()
    swapped = make()
    self.by_self = make()
    $Node.elsewhere = make()
func use():
    e.hurt()
    built.hurt()
    held.hurt()
    later.hurt()
    self.e.ping()
    swapped.hurt()
    nulled.hurt()
    plain.hurt()
    elsewhere.hurt()
    by_self.hurt()
    prop.hurt()
    other.e.ping()
    e.died.connect(on_died)
    swapped.died.connect(on_died)
func shadowed(e):
    e.hurt()
    e.died.connect(on_died)
func local():
    var e = make()
    e.hurt()
    for built in [1]:
        built.hurt()
    var cb = func(held): held.hurt()
    pass; var e: Node; e.hurt()
    if true: for e in [1]: e.hurt()
    $e.hurt()
    %e.hurt()
    $Path/e.hurt()
func one_line_loop(): for e in [1]: e.hurt()
func one_line_var(): var e: Node; e.hurt()
func one_line_lambda(): var cb = func(e): e.hurt()
func after_type():
    var n: int; swapped_late = make()
var swapped_late: Enemy
func late():
    swapped_late.hurt()
func on_died():
    pass
"#;
        let sources = [("boss.gd", boss), ("enemy.gd", enemy)];
        let hurt = ("Boss.use".to_owned(), "Enemy.hurt".to_owned());
        // A declared class holds whatever is assigned (`swapped`, `nulled`,
        // `by_self`, `prop`, `swapped_late`). `plain` is written only by its
        // declaration; `built` is also written as the loop variable of
        // `local`, so its initializer decides nothing.
        let mut want = vec![hurt.clone(); 3];
        want.push(("Boss.use".into(), "Enemy.ping".into()));
        want.extend(vec![hurt; 6]);
        want.push(("Boss.late".into(), "Enemy.hurt".into()));
        assert_eq!(gd_calls(&sources), want);
        assert_eq!(
            gd_listeners(&sources),
            [
                ("Boss.on_died".into(), "Enemy.died".into()),
                ("Boss.on_died".into(), "Enemy.died".into())
            ]
        );
    }

    #[test]
    fn gdscript_receiver_chains_read_tokens() {
        let enemy =
            "class_name Enemy\nsignal hit\nfunc hurt():\n    pass\nfunc ping():\n    pass\n";
        let boss = r#"class_name Boss
extends Node
var e: Enemy
var m: Enemy
func explicit(e):
    self.e.hurt()
    e.ping()
func operators(x, e: Enemy):
    var a = x / e.hurt()
    var b = x/e.hurt()
    var c = x % e.ping()
    $A/e.hurt()
    $A/B/e.hurt()
    %e.hurt()
    return %e.ping()
func semicolon():
    pass; var e = make()
    e.hurt()
func built_after_semicolon():
    pass; var e = Enemy.new()
    e.ping()
func preloaded():
    const E = preload("res://enemy.gd")
    E.new().hurt()
    var e = E.new()
    e.ping()
    e.hit.connect(on_hit)
func field():
    $Node.m = make()
    m.hurt()
func on_hit():
    pass
"#;
        let sources = [("boss.gd", boss), ("enemy.gd", enemy)];
        let call = |caller: &str, callee: &str| (format!("Boss.{caller}"), callee.to_owned());
        assert_eq!(
            gd_calls(&sources),
            [
                // `self.e` is the member even where a parameter `e` exists.
                call("explicit", "Enemy.hurt"),
                // A division or remainder is no node path.
                call("operators", "Enemy.hurt"),
                call("operators", "Enemy.hurt"),
                call("operators", "Enemy.ping"),
                // A `var` after a semicolon stays in effect in its block.
                call("built_after_semicolon", "Enemy.ping"),
                // A preloaded class held in a function constant.
                call("preloaded", "Enemy.hurt"),
                call("preloaded", "Enemy.ping"),
                call("field", "Enemy.hurt"),
            ]
        );
        assert_eq!(
            gd_listeners(&sources),
            [("Boss.on_hit".into(), "Enemy.hit".into())]
        );
    }

    #[test]
    fn gdscript_typed_locals_and_members_follow_one_rule() {
        let enemy = "class_name Enemy\nsignal hit\nfunc hurt():\n    pass\n";
        // A declared class holds for the whole scope, whatever is assigned;
        // an inferred or untyped one only while every assignment in its
        // scope is `Class.new()` of it. A built-in or unknown type names no
        // class.
        let boss = r#"class_name Boss
var member: Enemy
@onready var n: Enemy = $Enemy
const K: Enemy = null
var inferred := Enemy.new()
var untyped = Enemy.new()
var number: int = 1
func swap():
    member = make()
    inferred = make()
    untyped = make()
func use(p: Enemy, list):
    var local: Enemy
    local = make()
    local.hurt()
    member.hurt()
    n.hurt()
    K.hurt()
    var made: Enemy = make()
    made.hurt()
    p = make()
    p.hurt()
    for e: Enemy in list:
        e = make()
        e.hurt()
    inferred.hurt()
    untyped.hurt()
    number.hurt()
    var gone := Enemy.new()
    gone = make()
    gone.hurt()
    var unknown: Missing = make()
    unknown.hurt()
"#;
        let hurt = ("Boss.use".to_owned(), "Enemy.hurt".to_owned());
        assert_eq!(
            gd_calls(&[("boss.gd", boss), ("enemy.gd", enemy)]),
            vec![hurt; 7]
        );
    }

    #[test]
    fn gdscript_connections_read_self_receivers_as_members() {
        let enemy = "class_name Enemy\nsignal hit\n";
        let boss = r#"class_name Boss
var m: Enemy
func wire(m):
    m.connect("hit", on_one)
    self.m.connect("hit", on_two)
    self.m.hit.connect(on_three)
    self.gone.connect("hit", on_one)
    self.m.x.connect("hit", on_one)
func member():
    m.connect("hit", on_four)
func on_one():
    pass
func on_two():
    pass
func on_three():
    pass
func on_four():
    pass
"#;
        let listen = |handler: &str| (format!("Boss.{handler}"), "Enemy.hit".to_owned());
        // `m` in `wire` is an untyped parameter; `self.m` is the member.
        assert_eq!(
            gd_listeners(&[("boss.gd", boss), ("enemy.gd", enemy)]),
            [listen("on_two"), listen("on_three"), listen("on_four")]
        );
    }

    // Deep nesting on one line neither exhausts a small stack nor hides the
    // rest of the file. Inline headers are read by a loop to any depth;
    // lambdas past the nesting limit give nothing for the rest of the line
    // and report a partial failure.
    #[test]
    fn gdscript_deep_lines_fit_a_small_stack() {
        let depth = 50_000;
        let lines = [
            (
                format!("var x = {}e.hurt()", "func(): ".repeat(depth)),
                false,
            ),
            (format!("{}e.hurt()", "if a: ".repeat(depth)), true),
            (
                format!(
                    "var y = {}e.hurt(){}",
                    "f(".repeat(depth),
                    ")".repeat(depth)
                ),
                true,
            ),
            (format!("var z = e{}", ".b".repeat(depth)), false),
            (format!("e{}.hurt()", ".b".repeat(depth)), false),
        ];
        std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                for (line, inline) in lines {
                    let boss = format!(
                        "class_name Boss\nvar m: int:\n    {}m = 1\nfunc deep(e: Enemy):\n    {line}\nfunc after(e: Enemy):\n    e.ping()\n",
                        "get: ".repeat(depth)
                    );
                    let (edges, failures) =
                        edges_and_failures("GDScript", &[("boss.gd", &boss), ("enemy.gd", ENEMY)]);
                    let calls: Vec<_> = edges
                        .into_iter()
                        .filter(|e| e.1 == "CALLS")
                        .map(|e| (e.0, e.2))
                        .collect();
                    let deep = ("Boss.deep".to_owned(), "Enemy.hurt".to_owned());
                    let after = ("Boss.after".to_owned(), "Enemy.ping".to_owned());
                    assert_eq!(calls.contains(&deep), inline, "{}", &line[..20]);
                    assert!(calls.contains(&after), "{}", &line[..20]);
                    let limited = line.starts_with("var x = func");
                    let expected = match limited {
                        true => vec!["lambda nesting limit exceeded at line 5".to_owned()],
                        false => vec![],
                    };
                    assert_eq!(failures, expected, "{}", &line[..20]);
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }

    // Reading a line takes steps in proportion to its length: twice the
    // inline headers take at most twice the steps.
    #[test]
    fn gdscript_inline_headers_read_in_linear_steps() {
        let steps = |src: String| {
            game::STEPS.with(|s| s.set(0));
            let out = scan("a.gd", "GDScript", &src);
            assert!(out.error.is_none(), "{:?}", out.error);
            game::STEPS.with(|s| s.get())
        };
        let header = "if a: for x: Enemy in a: while a: match a: 1: ";
        let suite = |n| format!("func f(a):\n    {}a.go()\n", header.repeat(n));
        let accessor = |n| format!("var m: int:\n    {}m = 1\n", "get: ".repeat(n));
        for source in [&suite as &dyn Fn(usize) -> String, &accessor] {
            let (two, four) = (steps(source(2000)), steps(source(4000)));
            assert!(
                four <= 2 * two,
                "{two} steps for 2000 headers, {four} for 4000"
            );
        }
    }

    #[test]
    fn gdscript_lambda_bodies_match_arms_loops_and_preloads_read_statements() {
        let enemy = "class_name Enemy\nfunc hurt():\n    pass\n";
        let boss = r#"class_name Boss
var e: Enemy
var built := Enemy.new()
var swapped := Enemy.new()
var looped := Enemy.new()
func lambda_local():
    run(func():
        var e = make()
        e.hurt()
    )
func lambda_assign():
    run(func():
        print(1)
        swapped = make()
    )
func arm(x):
    var held = Enemy.new()
    match x:
        1: held = make()
    held.hurt()
func typed_loop(list):
    for x: int in list: looped = make()
func beside(p):
    run(func(p: Enemy): pass, p.hurt())
func node_paths():
    $Enemy.hurt()
    get_node("x").Enemy.hurt()
func two_preloads():
    var A = preload("res://a.gd"); var B = preload("res://b.gd")
    A.new().run()
    var x = B.new()
    x.run()
func later():
    built.hurt()
    swapped.hurt()
    looped.hurt()
"#;
        let run = "func run():\n    pass\n";
        assert_eq!(
            gd_calls(&[
                ("boss.gd", boss),
                ("enemy.gd", enemy),
                ("a.gd", run),
                ("b.gd", run)
            ]),
            [
                ("Boss.two_preloads".into(), "a.run".into()),
                ("Boss.two_preloads".into(), "b.run".into()),
                ("Boss.later".into(), "Enemy.hurt".into()),
            ]
        );
    }

    // A body written on the signature line is read exactly like the same
    // statements on the following lines, with the parameters, preloads and
    // locals of the line in statement order, also after a signature that
    // spans lines and in an inner class.
    #[test]
    fn gdscript_inline_bodies_read_like_following_lines() {
        let enemy = "class_name Enemy\nstatic func smash():\n    pass\nfunc hurt():\n    pass\n";
        let shapes: &[(&str, &[&str])] = &[
            ("", &[r#"const E = preload("res://enemy.gd")"#, "E.smash()"]),
            ("", &[r#"var E = preload("res://enemy.gd")"#, "E.smash()"]),
            ("e: Enemy", &["e.hurt()"]),
            ("", &["var e := Enemy.new()", "e.hurt()"]),
            ("e: Enemy", &["if ready: e.hurt()"]),
            ("", &["run(func(x: Enemy): x.hurt())"]),
        ];
        for (params, body) in shapes {
            let forms = |indent: &str| {
                let lines: String = body.iter().map(|s| format!("{indent}    {s}\n")).collect();
                [
                    format!("{indent}func f({params}):\n{lines}"),
                    format!("{indent}func f({params}): {}\n", body.join("; ")),
                    format!(
                        "{indent}func f(\n{indent}    {params}\n{indent}): {}\n",
                        body.join("; ")
                    ),
                ]
            };
            for (prefix, indent, caller) in [
                ("", "", "Boss.f"),
                (
                    "class Inner:\n    func g():\n        pass\n",
                    "    ",
                    "Boss.Inner.f",
                ),
            ] {
                let expected = match body[0].contains("preload") {
                    true => "Enemy.smash",
                    false => "Enemy.hurt",
                };
                let [lines, inline, spanning] = forms(indent).map(|form| {
                    let boss = format!("class_name Boss\n{prefix}{form}func run(c):\n    pass\n");
                    edges("GDScript", &[("boss.gd", &boss), ("enemy.gd", enemy)])
                });
                let call = (caller.to_owned(), "CALLS".to_owned(), expected.to_owned());
                assert!(lines.contains(&call), "{body:?}\n{lines:?}");
                assert_eq!(inline, lines, "{body:?}");
                assert_eq!(spanning, lines, "{body:?}");
            }
        }
        // Parameters and locals that hide members leave the members their
        // facts, inline as on following lines; a write of a member counts
        // in both.
        let members = "var m = Enemy.new()\nvar E = preload(\"res://enemy.gd\")\n";
        let uses = "func run(c):\n    m.hurt()\n    E.smash()\n";
        let from_run = |to: &str| ("Boss.run".to_owned(), "CALLS".to_owned(), to.to_owned());
        for (params, body, kept) in [
            ("m = null, E = null", &["m = c", "E = c"][..], true),
            ("m, E", &["m = c", "E = c"], true),
            ("", &["var m = c", "var E = c", "m = c"], true),
            ("c = null", &["m = c", "E = c"], false),
        ] {
            let lines: String = body.iter().map(|s| format!("    {s}\n")).collect();
            let [lines, inline, spanning] = [
                format!("func f({params}):\n{lines}"),
                format!("func f({params}): {}\n", body.join("; ")),
                format!("func f(\n    {params}\n): {}\n", body.join("; ")),
            ]
            .map(|form| {
                let boss = format!("class_name Boss\n{members}{form}{uses}");
                edges("GDScript", &[("boss.gd", &boss), ("enemy.gd", enemy)])
            });
            for to in ["Enemy.hurt", "Enemy.smash"] {
                assert_eq!(lines.contains(&from_run(to)), kept, "{body:?}\n{lines:?}");
            }
            assert_eq!(inline, lines, "{body:?}");
            assert_eq!(spanning, lines, "{body:?}");
        }
    }

    // A receiver's declared class is the class its name meant where the
    // receiver was declared: a later variable of that name does not hide
    // it, an earlier one does.
    #[test]
    fn gdscript_declared_classes_bind_where_the_receiver_is_declared() {
        let enemy = "class_name Enemy\nsignal hit\nfunc hurt():\n    pass\n";
        let boss = r#"class_name Boss
func later(e: Enemy): var Enemy = null; e.hurt()
func later_lines(e: Enemy):
    var Enemy = null
    e.hurt()
    e.hit.connect(on_hit)
func before():
    var Enemy = null
    var e: Enemy
    e.hurt()
    e.hit.connect(on_two)
func on_hit():
    pass
func on_two():
    pass
"#;
        let sources = [("boss.gd", boss), ("enemy.gd", enemy)];
        let call = |from: &str| (format!("Boss.{from}"), "Enemy.hurt".to_owned());
        let calls = gd_calls(&sources);
        assert!(calls.contains(&call("later")), "{calls:?}");
        assert!(calls.contains(&call("later_lines")), "{calls:?}");
        assert!(!calls.contains(&call("before")), "{calls:?}");
        assert_eq!(
            gd_listeners(&sources),
            [("Boss.on_hit".to_owned(), "Enemy.hit".to_owned())]
        );
    }

    // A class written `A` or `A.B` is a global class only where no
    // parameter, local, loop, lambda or pattern variable, nor a member, of
    // the name `A` is in effect: such a name may hold any value, so every
    // shape that names the class through it gives no edge, and the same
    // shape through an unrelated name binds the class's method.
    #[test]
    fn gdscript_leading_names_bound_in_scope_hide_global_classes() {
        let factory = r#"class_name Factory
signal hit
func hurt():
    pass
class Helper:
    signal hit
    func hurt():
        pass
"#;
        // Each binds `{name}` and reads `{body}`, indented this deep, where
        // it is in effect.
        let kinds = [
            ("parameter", "func run({name}):\n{body}", 1),
            ("local", "func run():\n    var {name} = null\n{body}", 1),
            ("loop", "func run(xs):\n    for {name} in xs:\n{body}", 2),
            (
                "lambda",
                "func run():\n    var cb = func({name}):\n{body}",
                2,
            ),
            (
                "pattern",
                "func run(x):\n    match x:\n        [var {name}]:\n{body}",
                3,
            ),
            ("member", "var {name}\nfunc run():\n{body}", 1),
        ];
        let indent = |text: &str, depth: usize| -> String {
            text.lines()
                .map(|line| format!("{}{line}\n", "    ".repeat(depth)))
                .collect()
        };
        let shapes = [
            "{class}.new().hurt()",
            "var h = {class}.new()\nh.hurt()",
            "var h := {class}.new()\nh.hurt()",
            "var h: {class}\nh.hurt()",
            "var h = {class}.new()\nh.hit.connect(on_hit)",
        ];
        for class in ["Factory", "Factory.Helper"] {
            for (kind, template, depth) in kinds {
                for shape in shapes {
                    let body = indent(&shape.replace("{class}", class), depth);
                    let boss = |name: &str| {
                        let run = template.replace("{name}", name).replace("{body}", &body);
                        format!("class_name Boss\n{run}func on_hit():\n    pass\n")
                    };
                    let found = |name: &str| {
                        let sources = [("boss.gd", boss(name)), ("factory.gd", factory.into())];
                        let sources = sources.each_ref().map(|(p, s)| (*p, s.as_str()));
                        let mut found = gd_calls(&sources);
                        found.extend(gd_listeners(&sources));
                        found.retain(|(from, _)| from == "Boss.run" || from == "Boss.on_hit");
                        found
                    };
                    let expected = match shape.contains("connect") {
                        true => ("Boss.on_hit".to_owned(), format!("{class}.hit")),
                        false => ("Boss.run".to_owned(), format!("{class}.hurt")),
                    };
                    let case = format!("{kind} {class}: {shape:?}");
                    assert_eq!(found("other"), [expected], "{case}");
                    assert_eq!(found("Factory"), [], "{case}");
                }
            }
        }
        // A static call on the class through the bare name.
        for (kind, template, depth) in kinds {
            let run = |name: &str| {
                let run = template
                    .replace("{name}", name)
                    .replace("{body}", &indent("Factory.hurt()", depth));
                let boss = format!("class_name Boss\n{run}");
                gd_calls(&[("boss.gd", &boss), ("factory.gd", factory)])
            };
            let call = ("Boss.run".to_owned(), "Factory.hurt".to_owned());
            assert_eq!(run("other"), [call], "{kind}");
            assert_eq!(run("Factory"), [], "{kind}");
        }
        // A preload names its script's class through the variable or alias
        // itself; an inner class read through it is not decided here, and a
        // global class of the same leading name stays hidden.
        let boss = r#"class_name Boss
const C = preload("res://factory.gd")
func local():
    var L = preload("res://factory.gd")
    L.new().hurt()
    L.Helper.new().hurt()
func alias():
    C.new().hurt()
    C.Helper.new().hurt()
"#;
        let helper = "class_name C\nclass Helper:\n    func hurt():\n        pass\n";
        assert_eq!(
            gd_calls(&[("boss.gd", boss), ("factory.gd", factory), ("c.gd", helper)]),
            [
                ("Boss.local".to_owned(), "Factory.hurt".to_owned()),
                ("Boss.alias".to_owned(), "Factory.hurt".to_owned()),
            ]
        );
        // An alias of an enclosing class names its script in an inner class,
        // also where a global class has the alias's name; a member inherited
        // from a parent script hides the global class as one declared does.
        let other = "class_name Other\nstatic func hurt():\n    pass\nfunc ping():\n    pass\n";
        let base = "class_name Base\nvar Factory = null\n";
        let boss = r#"class_name Boss
extends Base
const Factory = preload("res://other.gd")
func inherited_hidden():
    Factory.new().ping()
class Inner:
    func go(f: Factory):
        Factory.hurt()
        Factory.new().ping()
        f.ping()
"#;
        let kid = r#"class_name Kid
extends Base
func run():
    Factory.new().hurt()
    Factory.hurt()
    var h: Factory
    h.hurt()
"#;
        let sources = [
            ("boss.gd", boss),
            ("kid.gd", kid),
            ("base.gd", base),
            ("factory.gd", factory),
            ("other.gd", other),
        ];
        let go = |to: &str| ("Boss.Inner.go".to_owned(), to.to_owned());
        assert_eq!(
            gd_calls(&sources),
            [
                ("Boss.inherited_hidden".to_owned(), "Other.ping".to_owned()),
                go("Other.hurt"),
                go("Other.ping"),
                go("Other.ping"),
            ]
        );
        // A class's inherited member comes before an enclosing class's alias,
        // a class's own alias before a member it inherits, and a member an
        // enclosing class inherits hides the class too.
        let order = r#"class_name Order
extends Base
const Factory = preload("res://other.gd")
class Inner extends Base:
    func go():
        Factory.new().ping()
class Deep:
    func go():
        Factory.new().hurt()
"#;
        let outer = r#"class_name Outer
extends Base
class Deep:
    func go():
        Factory.new().hurt()
        Factory.hurt()
"#;
        let sources = [
            ("order.gd", order),
            ("outer.gd", outer),
            ("base.gd", base),
            ("factory.gd", factory),
            ("other.gd", other),
        ];
        // Order's own alias comes before the member Order inherits.
        assert_eq!(
            gd_calls(&sources),
            [("Order.Deep.go".to_owned(), "Other.hurt".to_owned())]
        );
    }

    // A member of no declared class binds by its name, through `self` as
    // when written bare: a preloaded script's alias names that script.
    #[test]
    fn gdscript_self_members_of_no_class_bind_like_bare_members() {
        let enemy = "class_name Enemy\nfunc hurt():\n    pass\n";
        let boss = r#"class_name Boss
const E = preload("res://enemy.gd")
var V = preload("res://enemy.gd")
func bare():
    E.hurt()
func own():
    self.E.hurt()
func own_var():
    self.V.hurt()
func own_inline(): self.E.hurt()
func own_lambda():
    var cb = func(): self.E.hurt()
class Inner:
    const E = preload("res://enemy.gd")
    func own():
        self.E.hurt()
"#;
        let sources = [("boss.gd", boss), ("enemy.gd", enemy)];
        let calls = gd_calls(&sources);
        for from in [
            "bare",
            "own",
            "own_var",
            "own_inline",
            "own_lambda",
            "Inner.own",
        ] {
            let call = (format!("Boss.{from}"), "Enemy.hurt".to_owned());
            assert!(calls.contains(&call), "{from}: {calls:?}");
        }
    }

    // A block inside a lambda written across the lines of an argument
    // ends where its indentation does, and its variables with it; a script
    // the lambda preloads on a following line binds there.
    #[test]
    fn gdscript_lambda_argument_blocks_end_with_their_indentation() {
        let tool = "class_name Tool\nstatic func smash():\n    pass\n";
        let boss = r#"class_name Boss
const E = preload("res://tool.gd")
func after_block():
    run(func():
        if true:
            var E = null
        E.smash()
    )
func inside_block():
    run(func():
        if true:
            var E = null
            E.smash()
    )
func same_level():
    run(func():
        var E = null
        E.smash()
    )
func preloaded():
    run(func():
        const T = preload("res://tool.gd")
        T.smash()
    )
func preloaded_header(): run(func():
        const T = preload("res://tool.gd")
        T.smash()
    )
func run(f):
    pass
"#;
        let calls = gd_calls(&[("boss.gd", boss), ("tool.gd", tool)]);
        let call = |from: &str| (format!("Boss.{from}"), "Tool.smash".to_owned());
        assert!(calls.contains(&call("after_block")), "{calls:?}");
        assert!(calls.contains(&call("preloaded")), "{calls:?}");
        assert!(calls.contains(&call("preloaded_header")), "{calls:?}");
        assert!(!calls.contains(&call("inside_block")), "{calls:?}");
        assert!(!calls.contains(&call("same_level")), "{calls:?}");
    }

    // Lambdas nest on one line up to the limit; one more stops the line
    // with a partial failure, and the rest of the file keeps its edges.
    #[test]
    fn gdscript_lambdas_past_the_limit_report_a_partial_failure() {
        for (depth, failed) in [(64, false), (65, true)] {
            let boss = format!(
                "class_name Boss\nfunc deep(e: Enemy):\n    var x = {}e.hurt()\nfunc after(e: Enemy):\n    e.ping()\n",
                "func(): ".repeat(depth)
            );
            let (edges, failures) =
                edges_and_failures("GDScript", &[("boss.gd", &boss), ("enemy.gd", ENEMY)]);
            let has = |from: &str, to: &str| {
                edges
                    .iter()
                    .any(|e| e.0 == from && e.1 == "CALLS" && e.2 == to)
            };
            assert!(has("Boss.after", "Enemy.ping"), "{depth}");
            assert_eq!(has("Boss.deep", "Enemy.hurt"), !failed, "{depth}");
            let expected = match failed {
                true => vec!["lambda nesting limit exceeded at line 3".to_owned()],
                false => vec![],
            };
            assert_eq!(failures, expected, "{depth}");
        }
    }

    #[test]
    fn gdscript_node_paths_are_no_autoloads() {
        let project = "[autoload]\nGameState=\"*res://state.gd\"\n";
        let main = r#"extends Node
func run():
    $GameState.save()
    %GameState.save()
    $Root/GameState.save()
    get_node("x").GameState.save()
    GameState.save()
"#;
        assert_eq!(
            gd_calls(&[
                ("project.godot", project),
                ("state.gd", "extends Node\nfunc save():\n    pass\n"),
                ("main.gd", main),
            ]),
            [("main.run".into(), "state.save".into())]
        );
    }

    #[test]
    fn gdscript_autoloads_resolve_to_their_script() {
        let project = r#"config_version=5

[application]
config/name="Game"
GameState="*res://plain.gd"

[autoload]

GameState="*res://game_state.gd"
Plain="res://plain.gd"
Hud="*res://ui/hud.tscn"
Missing="*res://missing.gd"
Twice="*res://game_state.gd"
Twice="*res://plain.gd"
Named="*res://plain.gd"
Member="*res://game_state.gd"
"#;
        let state = "extends Node\nsignal changed\nfunc save():\n    pass\n";
        let main = r#"extends Node
var Member = null
func run():
    GameState.save()
    Plain.save()
    Hud.save()
    Missing.save()
    Twice.save()
    Named.save()
    Member.save()
    GameState.changed.connect(on_changed)
func shadowed():
    var GameState = make()
    GameState.save()
func parameter(GameState):
    GameState.save()
func looped(values):
    for GameState in values:
        GameState.save()
        GameState.changed.connect(on_changed)
    GameState.save()
func matched(value):
    match value:
        [var GameState]:
            GameState.save()
            GameState.changed.connect(on_changed)
        {"state": var GameState}: GameState.save()
        var GameState when GameState.save():
            GameState.save()
        var GameState:
            GameState.changed.connect(on_changed)
            GameState.save()
func inline(value):
    match value:
        1: pass
        var GameState: GameState.save()
func unmatched(value):
    match value:
        [var GameState]:
            pass
        _:
            GameState.save()
func on_changed():
    pass
"#;
        let sources = [
            ("project.godot", project),
            ("game_state.gd", state),
            ("plain.gd", "func save():\n    pass\n"),
            ("named.gd", "class_name Named\nfunc other():\n    pass\n"),
            ("scripts/main.gd", main),
            // A path that leaves the project names no singleton, even
            // where it would reach a script.
            (
                "sub/project.godot",
                "[autoload]\nGameState=\"*res://state.gd\"\nOutside=\"*res://../game_state.gd\"\n",
            ),
            ("sub/state.gd", "func save():\n    pass\n"),
            (
                "sub/deep/user.gd",
                "func go():\n    GameState.save()\n    Outside.save()\n",
            ),
            // A member inherited from the parent script hides the singleton.
            ("base.gd", "extends Node\n@onready var GameState = null\n"),
            (
                "heir.gd",
                "extends \"res://base.gd\"\nfunc go():\n    GameState.save()\n",
            ),
        ];
        assert_eq!(
            gd_calls(&sources),
            [
                ("main.run".into(), "game_state.save".into()),
                // After the loop its variable no longer hides the singleton.
                ("main.looped".into(), "game_state.save".into()),
                // A pattern's variable hides the singleton in its own arm only.
                ("main.unmatched".into(), "game_state.save".into()),
                ("user.go".into(), "state.save".into()),
            ]
        );
        assert_eq!(
            gd_listeners(&sources),
            [("main.on_changed".into(), "game_state.changed".into())]
        );
        // Without a project file no name is an autoload.
        assert_eq!(gd_calls(&sources[1..5]), []);
    }

    #[test]
    fn gdscript_match_patterns_bind_only_on_arm_lines() {
        let project = "[autoload]\nGameState=\"*res://game_state.gd\"\n";
        // `\t` stands for a tab: one function indents tabs and spaces mixed.
        let main = &r#"extends Node
func run(value):
    var GameState: Variant; print("ready")
    GameState = value
    GameState.save()
func typed():
    var GameState: Saver; on_changed()
    GameState.save()
func built():
    var GameState = Saver.new(); GameState.save()
func arms(value):
    match value:
        [var GameState]:
            GameState.save()
        var GameState when GameState.save():
            GameState.save()
        {"k": var GameState}: GameState.save()
        var GameState: GameState.save()
        _:
            GameState.save()
func nested(value):
    match value:
        [var GameState]:
            match GameState:
                [var other]:
                    GameState.save()
                var GameState:
                    GameState.save()
            GameState.save()
        _:
            pass
func body(value):
    match value:
        1:
            var GameState: Saver; on_changed()
            GameState.save()
        2:
            GameState.save()
func named(value):
    var match = Saver.new()
    if value:
        var GameState: Variant; match.save()
        GameState.save()
    GameState.save()
func lambda():
    var f = func(v): match v:
        var GameState when GameState.save():
            pass
        var GameState: GameState.save()
func continued(value):
    match \
        value:
        var GameState: GameState.save()
        var GameState when GameState.save():
            pass
func shallow(value):
    match value:
        1:
            var s = "a" + \
  "b"
            var t = """a
  """ + s
        var GameState: GameState.save()
func mixed(value):
	match value:
	    [var GameState]:
	        pass
	    var GameState when GameState.save():
	        pass
	    _:
	        GameState.save()
func on_changed():
    pass
"#
        .replace(r"\t", "\t");
        let sources = [
            ("project.godot", project),
            ("game_state.gd", "extends Node\nfunc save():\n    pass\n"),
            ("saver.gd", "class_name Saver\nfunc save():\n    pass\n"),
            ("main.gd", main.as_str()),
        ];
        assert_eq!(
            gd_calls(&sources),
            [
                ("main.typed".into(), "main.on_changed".into()),
                ("main.typed".into(), "Saver.save".into()),
                ("main.built".into(), "Saver.save".into()),
                // Only the arm without a binding reaches the singleton.
                ("main.arms".into(), "game_state.save".into()),
                // A local of an arm's body ends with the arm.
                ("main.body".into(), "main.on_changed".into()),
                ("main.body".into(), "Saver.save".into()),
                ("main.body".into(), "game_state.save".into()),
                // A variable named `match` opens no match; the local of
                // the `if` ends with it.
                ("main.named".into(), "Saver.save".into()),
                ("main.named".into(), "game_state.save".into()),
            ]
        );
    }

    #[test]
    fn dreammaker_variable_blocks_do_not_define_subtypes() {
        let source = "/obj\n    var\n        x\n        list/items\n    tmp\n        another\n    static\n        count\n    global\n        flag\n    child\n    proc/go()\n        return";
        let scan = scan("obj.dm", "DreamMaker", source);
        let names: Vec<_> = scan.defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["/obj", "/obj/child", "/obj.go"]);
        assert_eq!(scan.references.len(), 1);
    }

    #[test]
    fn robot_resources_reexport_keywords_but_not_import_edges() {
        let result = edges("Robot Framework", &[
            ("suite.robot", "*** Settings ***\nResource    helpers/common.resource\n*** Test Cases ***\nCheck\n    Add Values\n    math.Subtract\n    Hidden\n    Shared"),
            ("helpers/common.resource", "*** Settings ***\nResource    ${CURDIR}${/}math.resource\nLibrary    library.resource\n*** Keywords ***\nShared\n    No Operation"),
            ("helpers/math.resource", "*** Settings ***\nResource    common.resource\n*** Keywords ***\nAdd Values\n    No Operation\nSubtract\n    No Operation\nShared\n    No Operation"),
            ("helpers/library.resource", "*** Keywords ***\nHidden\n    No Operation"),
        ]);
        let edges: Vec<_> = result
            .iter()
            .map(|e| (e.0.as_str(), e.1.as_str(), e.2.as_str()))
            .collect();
        assert_eq!(
            edges,
            [
                ("suite.robot", "IMPORTS", "helpers/common.resource"),
                ("Check", "CALLS", "Add Values"),
                ("Check", "CALLS", "Subtract"),
                (
                    "helpers/common.resource",
                    "IMPORTS",
                    "helpers/math.resource"
                ),
                (
                    "helpers/common.resource",
                    "IMPORTS",
                    "helpers/library.resource"
                ),
                (
                    "helpers/math.resource",
                    "IMPORTS",
                    "helpers/common.resource"
                ),
            ]
        );
    }
}
