// The Cargo source root, not the basename of a Rust file, determines
// its module. Workspaces may contain many crates with identical module names.
use super::*;

#[path = "../rattle/roots.rs"]
mod rattle_roots;

#[derive(Default)]
pub(in crate::edges) struct Registry {
    crates: HashSet<String>,
    dependencies: HashMap<String, HashSet<String>>,
    roots: Vec<(String, String)>,
    default_crate: String,
    modules: HashMap<String, usize>,
    // A standalone crate has no active cfg environment. An uncertain
    // child must also stop item lookup from falling back to its parent.
    blocked: HashSet<String>,
    aliases: HashMap<String, String>,
    // A binary can include the module declarations of a separate file.
    // Keep its explicitly pathed siblings out of the library namespace.
    included_sources: HashMap<String, Option<String>>,
    included_fields: HashMap<String, Option<usize>>,
    // Integration tests, examples and benches are crates of their own.
    // `crate::` in tests/integ.rs names tests/integ.rs, so its modules
    // (tests/common/mod.rs) live under a target key, never the library.
    targets: Vec<Target>,
    // Package directories: a nested package owns its files, even under
    // an enclosing package's tests/, examples/ or benches/.
    packages: Vec<String>,
    // A Cargo target declared with a `path` outside the target directories
    // is a crate root of its own: path -> crate key. Only the modules it
    // declares belong to it; other files in its directory keep their crate.
    explicit: HashMap<String, String>,
    // For a file a declared root's walk reached: the module key and crate
    // `crate::` names inside it, or None when several roots reach it.
    reached: HashMap<String, Option<(String, String)>>,
    // Directories of declared roots outside every library root. A file there
    // that no walk reached (the walk's bounds cut it off) names no crate.
    explicit_dirs: Vec<String>,
    // Out-of-line `mod name;` declarations per declaring file. In Rust 2018
    // a use path may start with such a child module instead of `self::`.
    // Keyed by file: src/lib.rs and src/main.rs share a module key but are
    // separate crates, and a library's child is not in the binary's scope.
    children: HashMap<String, HashSet<String>>,
    // Crate root files (lib.rs, main.rs) by path. Both map to the package's
    // module key, but `crate` in each names its own root.
    crate_roots: HashMap<String, usize>,
    // Every file-level `mod name;`, including names that are ambiguous for
    // the line-based use scan and so left out of `children`.
    top_modules: HashMap<String, HashSet<String>>,
    // Child names that a `use` inside an inline module also spells.
    ambiguous_uses: HashMap<String, HashSet<String>>,
    // Per crate: dependency name used in code -> package name.
    renames: HashMap<String, HashMap<String, String>>,
    // Each name code uses for a package (its package name and its [lib]
    // name), with the package of every manifest that declares it.
    names: HashMap<String, Vec<String>>,
}

// Cargo's auto-discovered target directories, relative to the package.
const TARGET_DIRS: [&str; 4] = ["tests", "examples", "benches", "src/bin"];

#[derive(serde::Serialize)]
struct Target {
    dir: String,
    prefix: String,
    krate: String,
    // tests/*.rs: every top-level file is a crate root, keyed `krate/stem`,
    // and the files below the directory are modules any root may declare.
    // tests/name/main.rs: only main.rs is, and its siblings are its modules.
    flat: bool,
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
    dependencies: Option<HashSet<String>>,
    package: String,
    lib: String,
    // The [lib] name, the name code uses for the library when it differs.
    lib_name: String,
    // Dependency key used in code -> package name, where they differ.
    renames: HashMap<String, String>,
    // The same for [workspace.dependencies], which members inherit.
    workspace_renames: HashMap<String, String>,
    // Keys declared `name.workspace = true` or `name = { workspace = true }`.
    inherited: HashSet<String>,
    // The `path` of every [[bin]], [[test]], [[example]] and [[bench]]
    // target (each a crate root); one declared by name alone has Cargo's
    // default path, both layouts offered, of which only an existing file
    // is used.
    targets: Vec<String>,
    // Target directories `autobins = false` and its siblings take out of
    // discovery.
    undiscovered: Vec<&'static str>,
}

// Collect all Cargo dependency kinds irrespective of active configuration.
// A target-specific or test-only declaration is still a possible binding.
// Invalid manifests provide no negative evidence.
fn dependency_keys(content: &str) -> Option<HashSet<String>> {
    use toml::de::{DeTable, DeValue};
    fn read(table: &DeTable<'_>, keys: &mut HashSet<String>) {
        for section in [
            "dependencies",
            "dev-dependencies",
            "build-dependencies",
            "dev_dependencies",
            "build_dependencies",
        ] {
            if let Some(DeValue::Table(entries)) = table.get(section).map(toml::Spanned::get_ref) {
                for (key, spec) in entries {
                    keys.insert(crate_name(key.get_ref()));
                    if let DeValue::Table(attributes) = spec.get_ref() {
                        if let Some(DeValue::String(pkg)) =
                            attributes.get("package").map(toml::Spanned::get_ref)
                        {
                            keys.insert(crate_name(pkg));
                        }
                    }
                }
            }
        }
    }
    let parsed = DeTable::parse(content).ok()?;
    let table = parsed.get_ref();
    let mut keys = HashSet::new();
    read(table, &mut keys);
    if let Some(DeValue::Table(targets)) = table.get("target").map(toml::Spanned::get_ref) {
        for (_, target) in targets {
            let DeValue::Table(target) = target.get_ref() else {
                continue;
            };
            read(target, &mut keys);
        }
    }
    Some(keys)
}

// The package name, the [lib] path, renamed dependencies (a key that
// differs from its `package = "..."` is the name the crate's code uses),
// target paths and undiscovered target directories.
fn manifest(content: &str) -> Manifest {
    let mut section = "";
    let mut m = Manifest {
        dependencies: dependency_keys(content),
        ..Manifest::default()
    };
    let mut target: Option<(String, String)> = None;
    let flush = |m: &mut Manifest, section: &str, target: &mut Option<(String, String)>| {
        let Some((name, path)) = target.take() else {
            return;
        };
        if !path.is_empty() {
            m.targets.push(path);
            return;
        }
        let dir = match section {
            "[[bin]]" => "src/bin",
            "[[test]]" => "tests",
            "[[example]]" => "examples",
            _ => "benches",
        };
        if !name.is_empty() {
            m.targets.push(format!("{dir}/{name}.rs"));
            m.targets.push(format!("{dir}/{name}/main.rs"));
        }
    };
    for line in content.lines().chain(std::iter::once("[]")) {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') && line.ends_with(']') {
            flush(&mut m, section, &mut target);
            section = line;
            if matches!(
                section,
                "[[bin]]" | "[[test]]" | "[[example]]" | "[[bench]]"
            ) {
                target = Some(Default::default());
            }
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
        } else if section == "[lib]"
            && key.trim().eq_ignore_ascii_case("name")
            && m.lib_name.is_empty()
        {
            m.lib_name = crate_name(value);
        } else if section == "[package]" && value.eq_ignore_ascii_case("false") {
            let kind = match key.trim() {
                "autobins" => "src/bin",
                "autotests" => "tests",
                "autoexamples" => "examples",
                "autobenches" => "benches",
                _ => continue,
            };
            m.undiscovered.push(kind);
        } else if let Some((name, path)) = target.as_mut() {
            match key.trim() {
                "name" => *name = value.to_owned(),
                "path" if value.ends_with(".rs") => *path = value.to_owned(),
                _ => {}
            }
        }
    }
    m.renames.retain(|alias, real| alias != real);
    m.workspace_renames.retain(|alias, real| alias != real);
    m
}

// One `mod name;` declaration, with the file its `#[path = "..."]`
// attribute names. A declaration inside braces (an inline module or a
// function body) is nested: its path is relative to that inner module.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ModDecl {
    pub name: String,
    pub path: Option<String>,
    pub nested: bool,
    conditional: bool,
}

// The out-of-line module declarations of a Rust file, read from masked
// source so that comments and strings never declare a module. Attributes
// may sit on their own lines before an optional visibility.
pub(super) fn rust_mod_decls(source: &str) -> Vec<ModDecl> {
    if !source.contains("mod") {
        return vec![];
    }
    mod_decls(source, &rust_masked(source))
}

// rust_mod_decls over `masked`, the masked `source`.
fn mod_decls(source: &str, masked: &str) -> Vec<ModDecl> {
    let m = masked.as_bytes();
    let raw = source.as_bytes();
    let n = m.len().min(raw.len());
    // Identifiers may be non-ASCII (`mod café_mod;`).
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
    let skip_space = |mut i: usize| {
        while i < n && m[i].is_ascii_whitespace() {
            i += 1;
        }
        i
    };
    // The index after the bracket that closes the one at `i`.
    let close = |i: usize, open: u8, shut: u8| {
        let mut depth = 0usize;
        let mut j = i;
        while j < n {
            if m[j] == open {
                depth += 1;
            } else if m[j] == shut {
                depth -= 1;
                if depth == 0 {
                    return j + 1;
                }
            }
            j += 1;
        }
        n
    };
    let mut out = vec![];
    let mut depth = 0usize;
    #[derive(Default)]
    struct Attributes {
        path: Option<String>,
        conditional: bool,
    }
    let mut attrs = Attributes::default();
    let mut i = 0;
    while i < n {
        let c = m[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'#' {
            let open = skip_space(i + 1 + usize::from(m.get(i + 1) == Some(&b'!')));
            if m.get(open) != Some(&b'[') {
                attrs = Attributes::default();
                i += 1;
                continue;
            }
            let end = close(open, b'[', b']');
            let attribute = String::from_utf8_lossy(&raw[i..end]);
            if let Some(c) = re!(r#"^#\s*\[\s*path\s*=\s*"([^"\\]*)"\s*\]$"#).captures(&attribute) {
                attrs.path = Some(c[1].to_owned());
            } else if m.get(i + 1) != Some(&b'!') {
                let name = masked[open + 1..end]
                    .trim_start()
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .next();
                // A cfg_attr can change the module's physical source.
                // Also reject a path attribute we could not decode.
                if matches!(name, Some("cfg" | "cfg_attr" | "path")) {
                    attrs.conditional = true;
                }
            }
            i = end;
        } else if c == b'{' {
            depth += 1;
            attrs = Attributes::default();
            i += 1;
        } else if c == b'}' {
            depth = depth.saturating_sub(1);
            attrs = Attributes::default();
            i += 1;
        } else if word(c) && (i == 0 || !word(m[i - 1])) {
            let start = i;
            while i < n && word(m[i]) {
                i += 1;
            }
            match &masked[start..i] {
                "pub" => {
                    let next = skip_space(i);
                    if m.get(next) == Some(&b'(') {
                        i = close(next, b'(', b')');
                    }
                }
                "mod" => {
                    let name_start = skip_space(i);
                    let mut name_end = name_start;
                    while name_end < n && word(m[name_end]) {
                        name_end += 1;
                    }
                    let after = skip_space(name_end);
                    if name_end > name_start && m.get(after) == Some(&b';') {
                        out.push(ModDecl {
                            name: masked[name_start..name_end].to_owned(),
                            path: attrs.path.take(),
                            conditional: attrs.conditional,
                            nested: depth > 0,
                        });
                        i = after + 1;
                    } else {
                        i = name_end.max(i);
                    }
                    attrs = Attributes::default();
                }
                _ => attrs = Attributes::default(),
            }
        } else {
            attrs = Attributes::default();
            i += 1;
        }
    }
    out
}

// An inline `mod name { ... }` body and its byte span, for the registry's
// line-based `use` scan. Call-site scoping reads the syntax tree instead.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct InlineMod {
    pub name: String,
    pub span: std::ops::Range<usize>,
    // Declared outside every brace of the file.
    pub top: bool,
}

// The inline modules of a Rust file, from masked source.

// At most this many inline modules are read from one file.
const INLINE_MODULES: usize = 4096;

// One pass over masked source with a brace stack. A module left open runs
// to the end of the file.
fn inline_modules(masked: &str) -> Vec<InlineMod> {
    let mut out: Vec<InlineMod> = vec![];
    // Each open brace, and the inline module it opens, if any.
    let mut blocks: Vec<Option<usize>> = vec![];
    let items = re!(r"\bmod\s+([\w\x{80}-\x{10FFFF}]+)\s*([;{])|[{}]");
    for c in items.captures_iter(masked) {
        let Some(at) = c.get(0) else {
            continue;
        };
        match (c.get(1), at.as_str()) {
            (Some(name), _) => {
                if &c[2] == "{" {
                    if out.len() < INLINE_MODULES {
                        out.push(InlineMod {
                            name: name.as_str().to_owned(),
                            span: at.end() - 1..masked.len(),
                            top: blocks.is_empty(),
                        });
                        blocks.push(Some(out.len() - 1));
                    } else {
                        blocks.push(None);
                    }
                }
            }
            (None, "{") => blocks.push(None),
            (None, "}") => {
                if let Some(Some(index)) = blocks.pop() {
                    out[index].span.end = at.end();
                }
            }
            _ => {}
        }
    }
    out
}

// Rust source with comments and literals blanked, offsets kept.
fn rust_masked(source: &str) -> String {
    String::from_utf8_lossy(&rust_tests::mask(source.as_bytes())).into_owned()
}

// The bounds of a declared root's module walk: a module nested deeper is
// not followed, and the walk stops after reading this many declarations.
const MODULE_DEPTH: usize = 32;
const MODULE_DECLS: usize = 65_536;
// All walks of one registry together read at most this many declarations.
const WALK_DECLS: usize = 1 << 20;

// What every module walk of one registry shares: each file is parsed at most
// once, and the walks together stop after WALK_DECLS declarations.
#[derive(Default)]
pub(super) struct Walks {
    parsed: HashMap<usize, std::rc::Rc<Vec<ModDecl>>>,
    declarations: usize,
}

// What a declared root's module walk read: modules found, files entered
// and declarations read.
pub(super) struct ModuleWalk {
    pub modules: Vec<(String, usize)>,
    blocked: Vec<String>,
    pub files: usize,
    pub declarations: usize,
}

// The modules a crate root at file `root` declares, and the modules they
// declare, as (key, file). Children of a root or mod.rs sit beside it,
// those of name.rs in name/, and `#[path]` names a file relative to the
// declaring file. Each file is entered at most once per root, and the walk
// stops after MODULE_DECLS declarations, so its cost is linear in the
// source; a file mounted under a second module path, or past a bound,
// stays unresolved.
fn declared_modules(
    inv: &Inventory,
    index: &HashMap<&str, usize>,
    walks: &mut Walks,
    root: usize,
    krate: &str,
) -> ModuleWalk {
    let mut walk = ModuleWalk {
        modules: vec![],
        blocked: vec![],
        files: 0,
        declarations: 0,
    };
    let mut visited = HashSet::from([root]);
    let path = &inv.files[root].path;
    let mut stack = vec![(krate.to_owned(), root, directory(path).to_owned(), 0usize)];
    'walk: while let Some((key, file, base, depth)) = stack.pop() {
        walk.files += 1;
        let decls = walks
            .parsed
            .entry(file)
            .or_insert_with(|| {
                let source = String::from_utf8_lossy(&inv.files[file].content);
                let decls = rust_mod_decls(&source).into_iter();
                std::rc::Rc::new(decls.filter(|d| !d.nested).collect())
            })
            .clone();
        // Only the new rustc roots use this policy. Keep Cargo target
        // discovery unchanged. Reject all alternatives before descending
        // into any of them, even if one filename is missing.
        let mut ambiguous = HashSet::new();
        if krate.starts_with("#rustc#") {
            let mut seen = HashSet::new();
            for decl in decls.iter() {
                let name = decl.name.as_str();
                if decl.conditional || !seen.insert(name) {
                    ambiguous.insert(name);
                }
            }
            walk.blocked
                .extend(ambiguous.iter().map(|name| join(&key, name)));
        }
        for decl in decls.iter() {
            if walk.declarations >= MODULE_DECLS || walks.declarations >= WALK_DECLS {
                break 'walk;
            }
            walk.declarations += 1;
            walks.declarations += 1;
            if !ambiguous.is_empty() && ambiguous.contains(decl.name.as_str()) {
                continue;
            }
            let child = match &decl.path {
                Some(rel) => {
                    let path = clean(directory(&inv.files[file].path), rel);
                    index.get(path.as_str()).map(|&j| (j, path))
                }
                None => [format!("{}.rs", decl.name), format!("{}/mod.rs", decl.name)]
                    .iter()
                    .map(|rel| clean(&base, rel))
                    .find_map(|path| Some((index.get(path.as_str()).copied()?, path))),
            };
            let Some((j, child)) = child else {
                continue;
            };
            if depth + 1 > MODULE_DEPTH || !visited.insert(j) {
                continue;
            }
            let child_key = join(&key, &decl.name);
            walk.modules.push((child_key.clone(), j));
            let next = match child.strip_suffix("/mod.rs") {
                Some(dir) => dir.to_owned(),
                None if decl.path.is_some() => directory(&child).to_owned(),
                None => child.strip_suffix(".rs").unwrap_or(&child).to_owned(),
            };
            stack.push((child_key, j, next, depth + 1));
        }
    }
    walk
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
                        path.rsplit("::").next().unwrap_or_default()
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
    // Only the final name-only fallback uses this test. Explicit imports
    // and paths may reach a transitive dependency through a re-export.
    pub fn visible_package(&self, from: &str, to: &str) -> bool {
        if self.dependencies.len() < 2 && self.crates.len() < 2 {
            return true;
        }
        let (Some((_, source)), Some((_, target))) = (self.scope(from), self.scope(to)) else {
            return true;
        };
        let source = source.split('#').next().unwrap_or_default();
        let target = target.split('#').next().unwrap_or_default();
        source == target
            || target.is_empty()
            || !self.crates.contains(target)
            || self
                .dependencies
                .get(source)
                .is_none_or(|deps| deps.contains(target))
    }

    // A path call can resolve without any corresponding use declaration.
    // Stamp the actual bounded module walk, including missing or ambiguous
    // roots, reexports and integration targets. The inventory can change
    // ordinals, so include the paths indexed by those ordinals too.
    pub(super) fn fingerprint(&self, inv: &Inventory) -> Option<[u8; 32]> {
        use sha2::{Digest, Sha256};
        use std::collections::{BTreeMap, BTreeSet};
        fn ordered<V>(map: &HashMap<String, V>) -> BTreeMap<&String, &V> {
            map.iter().collect()
        }
        fn groups(map: &HashMap<String, HashSet<String>>) -> BTreeMap<&String, BTreeSet<&String>> {
            map.iter().map(|(k, v)| (k, v.iter().collect())).collect()
        }
        // Destructure exhaustively so new registry inputs need a decision.
        let Self {
            crates,
            dependencies,
            roots,
            default_crate,
            modules,
            blocked,
            aliases,
            included_sources,
            included_fields,
            targets,
            packages,
            explicit,
            reached,
            explicit_dirs,
            children,
            crate_roots,
            top_modules,
            ambiguous_uses,
            renames,
            names,
        } = self;
        let mut hash = Sha256::new();
        let renames: BTreeMap<_, _> = renames.iter().map(|(k, v)| (k, ordered(v))).collect();
        let state = (
            (
                crates.iter().collect::<BTreeSet<_>>(),
                roots,
                default_crate,
                ordered(modules),
                blocked.iter().collect::<BTreeSet<_>>(),
                ordered(aliases),
                ordered(included_sources),
                ordered(included_fields),
                targets,
                packages,
                ordered(explicit),
            ),
            (
                ordered(reached),
                explicit_dirs,
                groups(children),
                groups(dependencies),
                ordered(crate_roots),
                groups(top_modules),
                groups(ambiguous_uses),
                renames,
                ordered(names),
            ),
        );
        struct Writer<'a>(&'a mut Sha256);
        impl std::io::Write for Writer<'_> {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.update(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        serde_json::to_writer(Writer(&mut hash), &state).ok()?;
        for f in &inv.files {
            if f.path.ends_with(".rs") {
                hash.update((f.path.len() as u64).to_le_bytes());
                hash.update(f.path.as_bytes());
            }
        }
        Some(hash.finalize().into())
    }

    pub fn new(inv: &Inventory) -> Self {
        let mut this = Self::default();
        let mut packages = HashMap::new();
        let mut declared = vec![];
        let mut undiscovered_dirs = HashSet::new();
        let paths: HashSet<&str> = inv.files.iter().map(|f| f.path.as_str()).collect();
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
                lib_name,
                renames,
                inherited,
                targets: paths,
                undiscovered,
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
            if let Some(keys) = &m.dependencies {
                let deps = this.dependencies.entry(package.clone()).or_default();
                deps.extend(keys.iter().cloned());
                deps.extend(renames.values().cloned());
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
            // The `#` keeps a target key from ever matching a crate name.
            for kind in TARGET_DIRS {
                // `[lib] path = "examples/lib.rs"` makes the directory the
                // library's source root, not a target directory.
                let prefix = format!("{}/", clean(dir, kind));
                if format!("{root}/").starts_with(&prefix) || undiscovered.contains(&kind) {
                    undiscovered_dirs.insert(prefix);
                    continue;
                }
                this.targets.push(Target {
                    dir: dir.to_owned(),
                    prefix,
                    krate: format!("{package}#{kind}"),
                    flat: true,
                });
            }
            for path in paths {
                declared.push((package.clone(), clean(dir, path)));
            }
            this.packages.push(dir.to_owned());
            packages.insert(dir.to_owned(), package.clone());
            this.crates.insert(package.clone());
            this.names
                .entry(package.clone())
                .or_default()
                .push(package.clone());
            if !lib_name.is_empty() && lib_name != package {
                this.names
                    .entry(lib_name.clone())
                    .or_default()
                    .push(package.clone());
            }
            this.roots.push((format!("{root}/"), package.clone()));
        }
        // One pass finds tests/name/main.rs targets of every package.
        for file in &inv.files {
            let Some((parent, name)) = file
                .path
                .strip_suffix("/main.rs")
                .and_then(|rest| rest.rsplit_once('/'))
            else {
                continue;
            };
            let Some((dir, kind, package)) = TARGET_DIRS.iter().find_map(|&kind| {
                let dir = parent.strip_suffix(kind)?;
                let dir = match dir.strip_suffix('/') {
                    Some(dir) => dir,
                    None if dir.is_empty() => dir,
                    None => return None,
                };
                Some((dir, kind, packages.get(dir)?))
            }) else {
                continue;
            };
            if undiscovered_dirs.contains(&format!("{parent}/")) {
                continue;
            }
            this.targets.push(Target {
                dir: dir.to_owned(),
                prefix: format!("{parent}/{name}/"),
                krate: format!("{package}#{kind}/{name}"),
                flat: false,
            });
        }
        this.roots.sort_by_key(|r| std::cmp::Reverse(r.0.len()));
        this.targets
            .sort_by_key(|t| std::cmp::Reverse(t.prefix.len()));
        let index: HashMap<&str, usize> = inv
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.as_str(), i))
            .collect();
        // A standalone rustc entry point has no Cargo source directory.
        // Walk only its declared modules, keeping lib.rs and main.rs in
        // distinct namespaces even if they declare the same child name.
        if !manifests.iter().any(|(path, _)| *path == "Cargo.toml") {
            for path in ["lib.rs", "main.rs"] {
                if index.contains_key(path) {
                    declared.push(("#rustc".to_owned(), path.to_owned()));
                }
            }
        }
        if manifests.is_empty() {
            rattle_roots::standalone(inv, &mut declared);
        }
        let mut walks = Walks::default();
        for (package, path) in declared {
            // tests/x.rs and src/bin/x.rs are already roots, and the library's
            // own lib.rs or main.rs stays the package. A path declared again,
            // by any manifest, keeps its first crate and is walked once.
            let Some(&i) = index.get(path.as_str()) else {
                continue;
            };
            if this.explicit.contains_key(&path) {
                continue;
            }
            if this.target(&path).is_some() || this.context(&path).0 == package {
                continue;
            }
            let krate = format!("{package}#{path}");
            this.modules.entry(krate.clone()).or_insert(i);
            let walk = declared_modules(inv, &index, &mut walks, i, &krate);
            this.blocked.extend(walk.blocked);
            for (key, file) in walk.modules {
                this.modules.entry(key.clone()).or_insert(file);
                let reached = inv.files[file].path.clone();
                match this.reached.get(&reached) {
                    None => {
                        this.reached.insert(reached, Some((key, krate.clone())));
                    }
                    Some(Some((_, other))) if *other != krate => {
                        this.reached.insert(reached, None);
                    }
                    Some(_) => {}
                }
            }
            if !this.in_library(&path) {
                this.explicit_dirs.push(format!("{}/", directory(&path)));
            }
            this.explicit.insert(path, krate);
        }
        // A reached file in a library's tree that the library declares too
        // belongs to both crates; one the library never declares is the
        // declared root's alone.
        if this.reached.keys().any(|path| this.in_library(path)) {
            let mut library = HashSet::new();
            for (i, file) in inv.files.iter().enumerate() {
                if !file.path.ends_with(".rs") || !this.in_library(&file.path) {
                    continue;
                }
                let (current, _) = this.context(&file.path);
                if this.crates.contains(&current) {
                    let walk = declared_modules(inv, &index, &mut walks, i, &current);
                    library.extend(walk.modules.into_iter().map(|(_, j)| j));
                }
            }
            for (path, owner) in this.reached.iter_mut() {
                if index
                    .get(path.as_str())
                    .is_some_and(|i| library.contains(i))
                {
                    *owner = None;
                }
            }
        }
        // Inventory paths are sorted. When both lib.rs and main.rs declare
        // the crate, take the first file as the module's canonical target.
        for (i, file) in inv.files.iter().enumerate() {
            if !file.path.ends_with(".rs") {
                continue;
            }
            let (current, package) = this.context(&file.path);
            if !current.is_empty() {
                this.modules.entry(current.clone()).or_insert(i);
            }
            // A binary, test, example or bench target is its own crate.
            if current == package || this.separate_target(&file.path) {
                this.crate_roots.insert(file.path.clone(), i);
            }
            let source = String::from_utf8_lossy(&file.content);
            // Mask once; both readers and the inline `use` scan share it.
            let masked = source.contains("mod").then(|| rust_masked(&source));
            let decls = masked
                .as_deref()
                .map_or_else(Vec::new, |masked| mod_decls(&source, masked));
            // A file outside every source root and every target has no module
            // path to extend.
            let rooted = this.in_library(&file.path)
                || this.target(&file.path).is_some()
                || this.explicit.contains_key(&file.path)
                || this.reached.contains_key(&file.path);
            if let Some(masked) = masked.as_deref().filter(|_| rooted) {
                // Only a file-level `mod name;` is a child of this module. A
                // name an inline `mod outer { mod name; }` also declares is
                // ambiguous without the use statement's lexical module, so it
                // stays unresolved.
                let top: HashSet<&str> = decls
                    .iter()
                    .filter(|d| !d.nested)
                    .map(|d| d.name.as_str())
                    .collect();
                let nested: HashSet<&str> = decls
                    .iter()
                    .filter(|d| d.nested)
                    .map(|d| d.name.as_str())
                    .collect();
                let inline = inline_modules(masked);
                let inline_top: HashSet<&str> = inline
                    .iter()
                    .filter(|m| m.top)
                    .map(|m| m.name.as_str())
                    .collect();
                // A `use name::...` inside an inline module names that module's
                // scope, where the file's children are not visible. The use scan
                // has no position, so such a name resolves nowhere in this file.
                if !inline.is_empty() {
                    for c in re!(
                        r"(?m)^[ \t]*(?:pub(?:\([^)\n]*\))?[ \t]+)?use[ \t]+([A-Za-z_][A-Za-z0-9_]*)"
                    )
                    .captures_iter(masked)
                    {
                        let Some(matched) = c.get(0) else { continue };
                        let at = matched.start();
                        if top.contains(&c[1]) && inline.iter().any(|m| m.span.contains(&at)) {
                            this.ambiguous_uses
                                .entry(file.path.clone())
                                .or_default()
                                .insert(c[1].to_owned());
                        }
                    }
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
            }
            let flat_root = this
                .target(&file.path)
                .filter(|(stem, target)| target.flat && !stem.contains('/'))
                .map(|(_, target)| (target.prefix.clone(), target.krate.clone()));
            if let Some((prefix, krate)) = flat_root {
                // Only the modules a root declares are its own: tests/integ.rs
                // reaches tests/common/mod.rs by `mod common;`, and a sibling
                // root such as tests/common.rs by the same declaration.
                for decl in decls.iter().filter(|d| !d.nested && d.path.is_none()) {
                    let name = decl.name.as_str();
                    let module = if paths.contains(format!("{prefix}{name}.rs").as_str()) {
                        format!("{krate}/{name}")
                    } else {
                        join(&krate, name)
                    };
                    this.aliases.insert(join(&current, name), module);
                }
            }
            for decl in decls.iter().filter(|d| !d.nested) {
                let Some(path) = &decl.path else {
                    continue;
                };
                let (target, _) = this.context(&clean(directory(&file.path), path));
                if !target.is_empty() {
                    this.aliases.insert(join(&current, &decl.name), target);
                }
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
                        target.rsplit("::").next().unwrap_or_default()
                    } else {
                        alias.trim()
                    };
                    this.aliases.insert(join(&current, name), target);
                }
            }
        }
        // A leading literal include! in a binary contributes declarations
        // at the crate root. Only follow its direct, unconditional modules
        // already present in the inventory. Never open paths from source.
        for (root, &i) in &this.crate_roots {
            if !root.ends_with("/main.rs") {
                continue;
            }
            let Ok(source) = std::str::from_utf8(&inv.files[i].content) else {
                continue;
            };
            let Some(c) = re!(r#"\A(?:\s|//[^\n]*\n)*include!\s*\(\s*"([^"]+\.rs)"\s*\)\s*;"#)
                .captures(source)
            else {
                continue;
            };
            let included = clean(directory(root), &c[1]);
            let Some(&file) = index.get(included.as_str()) else {
                continue;
            };
            let Ok(body) = std::str::from_utf8(&inv.files[file].content) else {
                continue;
            };
            let decls = rust_mod_decls(body);
            let dir = directory(&included);
            // A sibling mod.rs can declare the actual consumers of the
            // binary's path modules. Follow this explicit hop only.
            let siblings = decls
                .iter()
                .find(|d| !d.nested && !d.conditional && d.path.as_deref() == Some("mod.rs"))
                .and_then(|_| index.get(clean(dir, "mod.rs").as_str()))
                .and_then(|&i| std::str::from_utf8(&inv.files[i].content).ok())
                .map(rust_mod_decls)
                .unwrap_or_default();
            for child in decls
                .iter()
                .chain(&siblings)
                .filter(|d| !d.nested && !d.conditional && d.path.is_none())
            {
                let (flat, nested) = (
                    clean(dir, &format!("{}.rs", child.name)),
                    clean(dir, &format!("{}/mod.rs", child.name)),
                );
                let caller = match (index.get(flat.as_str()), index.get(nested.as_str())) {
                    (Some(_), None) => flat,
                    (None, Some(_)) => nested,
                    _ => continue,
                };
                this.included_sources
                    .entry(caller)
                    .and_modify(|v| *v = None)
                    .or_insert_with(|| Some(included.clone()));
            }
            for d in decls.iter().filter(|d| !d.nested && !d.conditional) {
                let Some(path) = &d.path else { continue };
                let Some(&target) = index.get(clean(dir, path).as_str()) else {
                    continue;
                };
                this.included_fields
                    .entry(join(&included, &d.name))
                    .and_modify(|v| *v = None)
                    .or_insert(Some(target));
            }
        }
        this
    }

    pub fn included_field_module(&self, caller: &str, module: &str) -> Option<usize> {
        let included = self.included_sources.get(caller)?.as_deref()?;
        self.included_fields
            .get(&join(included, module))
            .copied()
            .flatten()
    }

    // The target crate a file belongs to, with its path stem in that target.
    fn target<'a>(&self, path: &'a str) -> Option<(&'a str, &Target)> {
        let (stem, target) = self.targets.iter().find_map(|t| {
            let stem = path.strip_prefix(&t.prefix)?.strip_suffix(".rs")?;
            Some((stem, t))
        })?;
        let inside = |dir: &str| {
            dir.is_empty() || path.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
        };
        let nested = self
            .packages
            .iter()
            .any(|dir| dir.len() > target.dir.len() && inside(dir));
        (!nested).then_some((stem, target))
    }

    // Whether a library source root (or the package-less src/) holds `path`.
    fn in_library(&self, path: &str) -> bool {
        path.starts_with("src/")
            || self
                .roots
                .iter()
                .any(|(prefix, _)| path.starts_with(prefix.as_str()))
    }

    // The module and crate `crate::`, `self::` and `super::` name in `path`,
    // or None when no single crate can be named: a module several roots
    // load, or a file beside a declared root that no walk reached.
    fn scope(&self, path: &str) -> Option<(String, String)> {
        if let Some(owner) = self.reached.get(path) {
            return owner.clone();
        }
        if !self.explicit.contains_key(path)
            && self.target(path).is_none()
            && !self.in_library(path)
            && self
                .explicit_dirs
                .iter()
                .any(|dir| path.starts_with(dir.as_str()))
        {
            return None;
        }
        Some(self.context(path))
    }

    fn context(&self, path: &str) -> (String, String) {
        if let Some(krate) = self.explicit.get(path) {
            return (krate.clone(), krate.clone());
        }
        if let Some((stem, target)) = self.target(path) {
            if target.flat && !stem.contains('/') {
                let krate = format!("{}/{stem}", target.krate);
                return (krate.clone(), krate);
            }
            let module = if stem == "main" && !target.flat {
                String::new()
            } else {
                stem.strip_suffix("/mod").unwrap_or(stem).replace('/', "::")
            };
            // Several flat roots may load tests/common/mod.rs, so `crate`
            // in it names no single crate: keep it unresolved.
            let krate = if target.flat {
                format!("{}/", target.krate)
            } else {
                target.krate.clone()
            };
            return (join(&target.krate, &module), krate);
        }
        let Some((rel, package)) = self
            .roots
            .iter()
            .find_map(|(prefix, package)| path.strip_prefix(prefix).map(|p| (p, package.as_str())))
            .or_else(|| path.strip_prefix("src/").map(|p| (p, "")))
        else {
            return (String::new(), self.default_crate.clone());
        };
        let Some(stem) = rel.strip_suffix(".rs") else {
            return (String::new(), package.to_owned());
        };
        let module = match stem {
            "lib" | "main" => String::new(),
            _ => stem.strip_suffix("/mod").unwrap_or(stem).replace('/', "::"),
        };
        (
            join(package, &module),
            if package.is_empty() {
                self.default_crate.clone()
            } else {
                package.to_owned()
            },
        )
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

    // The crate a Rust file belongs to and its module path from that
    // crate's root, as `crate::` names them. A file outside every source
    // root and target is the root of a crate of its own, keyed by its path,
    // as an exact `crate` lookup reads it. None for a module several crates
    // load, or a crate whose name more than one manifest declares.
    pub fn place(&self, path: &str) -> Option<(String, Vec<String>)> {
        let (current, krate) = self.scope(path)?;
        let rooted = self.in_library(path)
            || self.target(path).is_some()
            || self.explicit.contains_key(path)
            || self.reached.contains_key(path);
        if !rooted {
            return self
                .crate_roots
                .contains_key(path)
                .then(|| (path.to_owned(), Vec::new()));
        }
        // A module several flat roots load names no single crate.
        if krate.ends_with('/') {
            return None;
        }
        let package = krate.split('#').next().unwrap_or_default();
        if self.names.get(package).is_some_and(|p| p.len() > 1) {
            return None;
        }
        let module = if current == krate {
            ""
        } else if krate.is_empty() {
            current.as_str()
        } else {
            current.strip_prefix(&krate)?.strip_prefix("::")?
        };
        let module = module
            .split("::")
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        Some((krate, module))
    }

    // The package of this repository the first segment `head` of a path in
    // `path` names: a package name or [lib] name, or a dependency key that
    // renames one. None when no manifest, or more than one, declares it.
    pub fn crate_named(&self, path: &str, head: &str) -> Option<String> {
        let (_, cargo) = self.context(path);
        let cargo = cargo.split('#').next().unwrap_or_default();
        let name = self
            .renames
            .get(cargo)
            .and_then(|r| r.get(head))
            .map_or(head, String::as_str);
        match self.names.get(name).map(Vec::as_slice) {
            Some([package]) => Some(package.clone()),
            _ => None,
        }
    }

    // Whether the first segment `head` of a path in `path` names a package
    // of this repository, by any manifest.
    pub fn declares_crate(&self, path: &str, head: &str) -> bool {
        let (_, cargo) = self.context(path);
        let cargo = cargo.split('#').next().unwrap_or_default();
        let name = self
            .renames
            .get(cargo)
            .and_then(|r| r.get(head))
            .map_or(head, String::as_str);
        self.names.contains_key(name)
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
        // The package-less src/ layout has an empty crate key, which is
        // deliberately absent from modules. For an exact crate lookup,
        // the root itself is decisive; a child needs a unique source root.
        if exact
            && spec == "crate"
            && path.starts_with("src/")
            && self
                .scope(path)
                .is_some_and(|(_, package)| package.is_empty())
        {
            if let Some(&own) = self.crate_roots.get(path) {
                return Some(own);
            }
            return match (
                self.crate_roots.get("src/lib.rs"),
                self.crate_roots.get("src/main.rs"),
            ) {
                (Some(&root), None) | (None, Some(&root)) => Some(root),
                _ => None,
            };
        }
        if self.modules.is_empty() {
            return None;
        }
        // `::name` is an extern crate in Rust 2018, never a child module.
        let absolute = spec.trim_start().starts_with("::");
        let spec = normalize(spec);
        // The module and crate `crate::`, `self::` and `super::` name here;
        // None in a module several roots load, which names no single crate.
        let scope = self.scope(path);
        let (current, package) = scope.clone().unwrap_or_default();
        let (head, rest) = spec.split_once("::").unwrap_or((spec, ""));
        // Dependencies belong to the Cargo package, whichever target it is.
        let (_, cargo) = self.context(path);
        let cargo = cargo.split('#').next().unwrap_or_default();
        // A declared child module is local, ahead of any crate name. A
        // dependency key that renames a package means only that package.
        let renamed = self.renames.get(cargo).and_then(|r| r.get(head));
        let mapped = self.target(path).is_some()
            || self.explicit.contains_key(path)
            || self.reached.contains_key(path);
        let mut key = match head {
            // In a separate target this mapping does not cover, `crate` is
            // that file; its submodules are not mapped, so an exact lookup
            // below it has no answer.
            "crate" if exact && !mapped && self.separate_target(path) => {
                return if rest.is_empty() {
                    self.crate_roots.get(path).copied()
                } else {
                    None
                };
            }
            "crate" | "self" | "super" if scope.is_none() => return None,
            "crate" => join(&package, rest),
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
                if scope.is_none() {
                    return None;
                }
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
                if !self.blocked.is_empty() && self.blocked.contains(probe) {
                    return None;
                }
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

#[test]
fn rustc_roots_do_not_choose_conditional_or_duplicate_modules() {
    let files = [
        (
            "lib.rs",
            r#"
            #[cfg(any())]
            #[path = "wrong.rs"] mod target;
            #[cfg(not(any()))]
            #[path = "right.rs"] mod target;
            #[cfg_attr(unix, path = "right.rs")]
            pub(crate) mod platform;
            #[path = "missing.rs"] mod duplicate;
            #[path = "wrong.rs"] mod duplicate;
            mod plain;
        "#,
        ),
        ("main.rs", "mod target;"),
        ("plain.rs", "mod child;"),
        ("plain/child.rs", ""),
        ("platform.rs", ""),
        ("right.rs", ""),
        ("target.rs", ""),
        ("wrong.rs", ""),
    ];
    let inv = Inventory {
        files: files
            .into_iter()
            .map(|(path, source)| File {
                path: path.into(),
                language: "Rust".into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let registry = Registry::new(&inv);
    for name in ["target", "platform", "duplicate"] {
        assert_eq!(registry.module("lib.rs", name), None);
        assert_eq!(registry.resolve("lib.rs", &format!("{name}::rate")), None);
        assert_eq!(
            registry.resolve("plain.rs", &format!("crate::{name}::rate")),
            None
        );
    }
    let file = |path, spec| {
        registry
            .resolve(path, spec)
            .map(|i| inv.files[i].path.as_str())
    };
    assert_eq!(file("main.rs", "target::rate"), Some("target.rs"));
    assert_eq!(file("lib.rs", "plain::child::rate"), Some("plain/child.rs"));
}

#[test]
fn rustc_package_less_source_roots_are_distinct() {
    let inv = Inventory {
        files: ["src/lib.rs", "src/main.rs", "src/client.rs"]
            .into_iter()
            .map(|path| File {
                path: path.into(),
                language: "Rust".into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let registry = Registry::new(&inv);
    assert_eq!(registry.module("src/lib.rs", "crate"), Some(0));
    assert_eq!(registry.module("src/main.rs", "crate"), Some(1));
    assert_eq!(registry.module("src/client.rs", "crate"), None);
    assert_eq!(registry.module("src/main.rs", "crate::client"), Some(2));
}

#[test]
fn cargo_visibility_limits_unbound_calls_and_tracks_dependency_edits() {
    fn build(deps: &str) -> Registry {
        let manifest = format!("[package]\nname = \"app\"\n{deps}");
        let mut inv = Inventory::default();
        for (path, source) in [
            ("app/Cargo.toml", manifest.as_str()),
            ("other/Cargo.toml", "[package]\nname = \"other-crate\"\n"),
            ("app/src/lib.rs", "pub fn run() {}"),
            ("app/src/tools.rs", "pub fn worker() {}"),
            ("other/src/lib.rs", "pub fn worker() {}"),
        ] {
            inv.files.push(File {
                path: path.into(),
                content: source.as_bytes().to_vec(),
                language: if path.ends_with(".rs") {
                    "Rust"
                } else {
                    "TOML"
                }
                .into(),
                ..Default::default()
            });
        }
        Registry::new(&inv)
    }
    let alone = build("");
    assert!(alone.visible_package("app/src/lib.rs", "app/src/tools.rs"));
    assert!(!alone.visible_package("app/src/lib.rs", "other/src/lib.rs"));
    for dependency in [
        "[dependencies]\nother-crate = '1'",
        "[target.'cfg(unix)'.dev-dependencies]\nalias = { package = 'other-crate', path = '../other' }",
    ] {
        let linked = build(dependency);
        assert!(linked.visible_package("app/src/lib.rs", "other/src/lib.rs"));
        assert_ne!(alone.fingerprint(&Inventory::default()), linked.fingerprint(&Inventory::default()));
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
    fn files_are_placed_in_their_crate_and_crates_named_by_their_manifests() {
        let inputs = [
            ("Cargo.toml", "[package]\nname = \"app\""),
            ("src/lib.rs", ""),
            ("src/a/mod.rs", ""),
            ("src/a/b.rs", ""),
            ("src/bin/tool.rs", ""),
            ("tests/it.rs", ""),
            (
                "core/Cargo.toml",
                "[package]\nname = 'my-core'\n[lib]\nname = 'kernel'\npath = 'lib.rs'",
            ),
            ("core/lib.rs", ""),
            ("core/config.rs", ""),
            ("twin/one/Cargo.toml", "[package]\nname = \"twin\""),
            ("twin/one/src/lib.rs", ""),
            ("twin/two/Cargo.toml", "[package]\nname = \"twin\""),
            ("twin/two/src/lib.rs", ""),
            ("loose/x.rs", ""),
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
        let place = |path: &str| {
            registry
                .place(path)
                .map(|(krate, module)| format!("{krate}::{}", module.join("::")))
        };
        assert_eq!(place("src/lib.rs").as_deref(), Some("app::"));
        assert_eq!(place("src/a/mod.rs").as_deref(), Some("app::a"));
        assert_eq!(place("src/a/b.rs").as_deref(), Some("app::a::b"));
        assert_eq!(
            place("src/bin/tool.rs").as_deref(),
            Some("app#src/bin/tool::")
        );
        assert_eq!(place("tests/it.rs").as_deref(), Some("app#tests/it::"));
        assert_eq!(place("core/config.rs").as_deref(), Some("my_core::config"));
        // Two manifests declare `twin`; a file no manifest owns is a crate
        // root of its own.
        assert_eq!(place("twin/one/src/lib.rs"), None);
        assert_eq!(place("loose/x.rs").as_deref(), Some("loose/x.rs::"));
        let named = |head: &str| registry.crate_named("src/lib.rs", head);
        assert_eq!(named("my_core").as_deref(), Some("my_core"));
        assert_eq!(named("kernel").as_deref(), Some("my_core"));
        assert_eq!(named("app").as_deref(), Some("app"));
        assert_eq!(named("twin"), None);
        assert_eq!(named("serde"), None);
        let declared = |head: &str| registry.declares_crate("src/lib.rs", head);
        assert!(declared("kernel") && declared("twin") && !declared("serde"));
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

#[cfg(test)]
mod mod_decl_tests {
    use super::*;

    fn decl(name: &str, path: Option<&str>, nested: bool) -> ModDecl {
        ModDecl {
            conditional: false,
            name: name.into(),
            path: path.map(str::to_owned),
            nested,
        }
    }

    #[test]
    fn declarations_skip_comments_and_strings_and_read_attributes_on_their_own_lines() {
        let source = "// #[path = \"old.rs\"] mod util;\nmod util;\n/* mod gone; */\nconst S: &str = \"mod fake;\";\n#[path = \"generated/db.rs\"]\n#[cfg(feature = \"db\")]\npub(crate) mod storage;\n#[cfg(test)]\nmod tests;\npub(in crate::a) mod scoped;\nmod outer {\n    mod inner;\n}\nfn f() { mod local; }\nmod inline { }\n";
        assert_eq!(
            rust_mod_decls(source),
            [
                decl("util", None, false),
                ModDecl {
                    conditional: true,
                    ..decl("storage", Some("generated/db.rs"), false)
                },
                ModDecl {
                    conditional: true,
                    ..decl("tests", None, false)
                },
                decl("scoped", None, false),
                decl("inner", None, true),
                decl("local", None, true),
            ]
        );
    }

    #[test]
    fn rust_literals_and_comments_never_open_a_block() {
        let source = "const A: &str = r#\"{ \"quoted\" {\n{\"#;\nconst B: &str = \"multi {\nline\";\nconst C: char = '{';\nconst D: char = '\\'';\nfn nl() -> char {'\\n'}\nfn bs() -> char {'\\\\'}\nfn u() -> char {'\\u{7B}'}\nfn w(c: char) -> bool { if c == '\\n'{ true } else { false } }\nfn f<'a>(x: &'a str) -> &'a str { x }\n/* outer /* inner { */ still { */\nconst E: &[u8] = br\"{\";\n#[path = \"actual.rs\"]\nmod util;\n";
        assert_eq!(
            rust_mod_decls(source),
            [decl("util", Some("actual.rs"), false)]
        );
    }

    #[test]
    fn an_unclosed_inline_module_ending_in_a_multibyte_character() {
        let inline = rust_inline_modules("mod a {\n fn é");
        assert_eq!(inline.len(), 1);
        assert_eq!(inline[0].span, 6.."mod a {\n fn é".len());
    }

    #[test]
    fn inline_modules_are_read_in_linear_time() {
        let inline =
            rust_inline_modules("mod a {\n    mod b {\n    }\n    fn f() { mod local; }\n}\n");
        let tops: Vec<_> = inline.iter().map(|m| (m.name.as_str(), m.top)).collect();
        assert_eq!(tops, [("a", true), ("b", false)]);
        // Unclosed, deeply nested modules stay bounded.
        let deep = "mod a{".repeat(20_000);
        assert_eq!(rust_inline_modules(&deep).len(), INLINE_MODULES);
    }

    #[test]
    fn a_path_attribute_applies_only_to_the_next_item() {
        let source = "#[path = \"a.rs\"]\nuse x::y;\nmod plain;\n#[path = \"cli.rs\"]\nmod a;\n";
        assert_eq!(
            rust_mod_decls(source),
            [decl("plain", None, false), decl("a", Some("cli.rs"), false)]
        );
    }

    fn inventory(files: &[(&str, &str)]) -> (Inventory, HashMap<String, usize>) {
        let inv = Inventory {
            files: files
                .iter()
                .map(|(path, content)| File {
                    path: (*path).into(),
                    content: content.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let index = inv
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.clone(), i))
            .collect();
        (inv, index)
    }

    fn walk(files: &[(&str, &str)]) -> ModuleWalk {
        let (inv, index) = inventory(files);
        let index: HashMap<&str, usize> = index.iter().map(|(k, &v)| (k.as_str(), v)).collect();
        declared_modules(&inv, &index, &mut Walks::default(), 0, "demo#root")
    }

    #[test]
    fn walks_share_parses_and_skip_repeated_paths() {
        // One path declared by a thousand targets is walked once, and roots
        // mounting one file share its parse.
        let mut manifest = String::from("[package]\nname = \"demo\"\n");
        for k in 0..1_000 {
            manifest += &format!("[[bin]]\nname = \"b{k}\"\npath = \"tools/cli.rs\"\n");
        }
        let mount = "#[path = \"big.rs\"]\nmod big;\n";
        let mut files = vec![
            ("Cargo.toml".to_owned(), manifest),
            ("tools/cli.rs".to_owned(), mount.to_owned()),
            (
                "tools/big.rs".to_owned(),
                (0..100).map(|k| format!("mod x{k};\n")).collect(),
            ),
        ];
        for k in 0..50 {
            files[0].1 += &format!("[[bin]]\nname = \"r{k}\"\npath = \"tools/r{k}.rs\"\n");
            files.push((format!("tools/r{k}.rs"), mount.to_owned()));
        }
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, c)| (p.as_str(), c.as_str()))
            .collect();
        let (inv, index) = inventory(&files);
        let registry = Registry::new(&inv);
        // cli.rs and the fifty roots, each walked once.
        assert_eq!(registry.explicit.len(), 51);
        assert_eq!(registry.explicit_dirs.len(), 51);
        // Two roots mounting big.rs parse it once between them.
        let index: HashMap<&str, usize> = index.iter().map(|(k, &v)| (k.as_str(), v)).collect();
        let mut walks = Walks::default();
        for root in ["tools/cli.rs", "tools/r0.rs"] {
            declared_modules(&inv, &index, &mut walks, index[root], "demo#root");
        }
        assert_eq!((walks.parsed.len(), walks.declarations), (3, 2 * 101));
    }

    fn counts(w: &ModuleWalk) -> (usize, usize, usize) {
        (w.modules.len(), w.files, w.declarations)
    }

    #[test]
    fn each_file_is_entered_once_per_root() {
        // A root that includes itself: its own file is already entered.
        let w = walk(&[("tools/cli.rs", "#[path = \"cli.rs\"]\nmod a;\n")]);
        assert_eq!(counts(&w), (0, 1, 1));
        // Two files that include each other.
        let w = walk(&[
            ("tools/cli.rs", "#[path = \"b.rs\"]\nmod b;\n"),
            ("tools/b.rs", "#[path = \"cli.rs\"]\nmod a;\n"),
        ]);
        assert_eq!(counts(&w), (1, 2, 2));
        // A file mounted under a second module path stays unresolved there.
        let w = walk(&[
            ("tools/cli.rs", "mod a;\n#[path = \"a.rs\"]\nmod b;\n"),
            ("tools/a.rs", "#[path = \"a.rs\"]\nmod again;\n"),
        ]);
        assert_eq!(counts(&w), (1, 2, 3));
    }

    #[test]
    fn mutual_path_declarations_cost_linear_work() {
        // Two files of N `#[path]` declarations naming each other: each file
        // is entered once and each declaration read once.
        for n in [1_500, 10_000] {
            let decls = |target: &str| {
                (0..n)
                    .map(|k| format!("#[path = \"{target}\"]\nmod m{k};\n"))
                    .collect::<String>()
            };
            let (a, b) = (decls("b.rs"), decls("a.rs"));
            let w = walk(&[("tools/a.rs", a.as_str()), ("tools/b.rs", b.as_str())]);
            assert_eq!(counts(&w), (1, 2, 2 * n), "{n}");
        }
        // Past the declaration bound the walk stops.
        let many: String = (0..MODULE_DECLS + 10)
            .map(|k| format!("mod m{k};\n"))
            .collect();
        let w = walk(&[("tools/a.rs", many.as_str())]);
        assert_eq!((w.files, w.declarations), (1, MODULE_DECLS));
    }

    #[test]
    fn the_walk_is_bounded_in_depth() {
        let files: Vec<(String, String)> = (0..100)
            .map(|i| {
                (
                    format!("deep/m{i}.rs"),
                    format!("#[path = \"m{}.rs\"]\nmod next;\n", i + 1),
                )
            })
            .collect();
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, c)| (p.as_str(), c.as_str()))
            .collect();
        // The root and MODULE_DEPTH levels below it.
        assert_eq!(walk(&files).files, MODULE_DEPTH + 1);
    }
}

#[cfg(test)]
pub(super) fn rust_inline_modules(source: &str) -> Vec<InlineMod> {
    if !source.contains("mod") {
        return vec![];
    }
    inline_modules(&rust_masked(source))
}
