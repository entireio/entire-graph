// The Cargo source root, not the basename of a Rust file, determines
// its module. Workspaces may contain many crates with identical module names.
use super::*;

#[derive(Default)]
pub(super) struct Registry {
    crates: HashSet<String>,
    roots: Vec<(String, String)>,
    default_crate: String,
    modules: HashMap<String, usize>,
    aliases: HashMap<String, String>,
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
    // (file, name) for each file-level `mod name;` a file declares.
    children: HashSet<(String, String)>,
    // The inline modules of each file that has any.
    inline: HashMap<String, Vec<InlineMod>>,
}

// Cargo's auto-discovered target directories, relative to the package.
const TARGET_DIRS: [&str; 4] = ["tests", "examples", "benches", "src/bin"];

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

// The package name, the [lib] path, the `path` of every [[bin]], [[test]],
// [[example]] and [[bench]] target (each a crate root), and the target
// directories `autobins = false` and its siblings take out of discovery.
fn manifest(content: &str) -> (String, String, Vec<String>, Vec<&'static str>) {
    let mut section = "";
    let mut package = String::new();
    let mut lib = String::new();
    let mut targets = vec![];
    let mut undiscovered = vec![];
    // A target declared by name alone has Cargo's default path; offer both
    // layouts, of which only an existing file is used.
    let mut target: Option<(String, String)> = None;
    let mut flush = |section: &str, target: &mut Option<(String, String)>| {
        let Some((name, path)) = target.take() else {
            return;
        };
        if !path.is_empty() {
            targets.push(path);
            return;
        }
        let dir = match section {
            "[[bin]]" => "src/bin",
            "[[test]]" => "tests",
            "[[example]]" => "examples",
            _ => "benches",
        };
        if !name.is_empty() {
            targets.push(format!("{dir}/{name}.rs"));
            targets.push(format!("{dir}/{name}/main.rs"));
        }
    };
    for line in content.lines().chain(std::iter::once("[]")) {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') && line.ends_with(']') {
            flush(section, &mut target);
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
        let value = value.trim().trim_matches(['"', '\'']);
        if section == "[package]" && key.trim().eq_ignore_ascii_case("name") && package.is_empty() {
            package = value.to_lowercase().replace('-', "_");
        } else if section == "[lib]" && key.trim().eq_ignore_ascii_case("path") && lib.is_empty() {
            lib = value.to_owned();
        } else if section == "[package]" && value.eq_ignore_ascii_case("false") {
            let kind = match key.trim() {
                "autobins" => "src/bin",
                "autotests" => "tests",
                "autoexamples" => "examples",
                "autobenches" => "benches",
                _ => continue,
            };
            undiscovered.push(kind);
        } else if let Some((name, path)) = target.as_mut() {
            match key.trim() {
                "name" => *name = value.to_owned(),
                "path" if value.ends_with(".rs") => *path = value.to_owned(),
                _ => {}
            }
        }
    }
    drop(flush);
    (package, lib, targets, undiscovered)
}

// One `mod name;` declaration, with the file its `#[path = "..."]`
// attribute names. A declaration inside braces (an inline module or a
// function body) is nested: its path is relative to that inner module.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ModDecl {
    pub name: String,
    pub path: Option<String>,
    pub nested: bool,
}

// The out-of-line module declarations of a Rust file, read from masked
// source so that comments and strings never declare a module. Attributes
// may sit on their own lines before an optional visibility.
pub(super) fn rust_mod_decls(source: &str) -> Vec<ModDecl> {
    if !source.contains("mod") {
        return vec![];
    }
    let masked = String::from_utf8_lossy(&rust_tests::mask(source.as_bytes())).into_owned();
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
    let mut path: Option<String> = None;
    let mut i = 0;
    while i < n {
        let c = m[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'#' {
            let open = skip_space(i + 1 + usize::from(m.get(i + 1) == Some(&b'!')));
            if m.get(open) != Some(&b'[') {
                path = None;
                i += 1;
                continue;
            }
            let end = close(open, b'[', b']');
            let attribute = String::from_utf8_lossy(&raw[i..end]);
            if let Some(c) = re!(r#"^#\s*\[\s*path\s*=\s*"([^"\\]*)"\s*\]$"#).captures(&attribute) {
                path = Some(c[1].to_owned());
            }
            i = end;
        } else if c == b'{' {
            depth += 1;
            path = None;
            i += 1;
        } else if c == b'}' {
            depth = depth.saturating_sub(1);
            path = None;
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
                            path: path.take(),
                            nested: depth > 0,
                        });
                        i = after + 1;
                    } else {
                        i = name_end.max(i);
                    }
                    path = None;
                }
                _ => path = None,
            }
        } else {
            path = None;
            i += 1;
        }
    }
    out
}

// An inline `mod name { ... }` body: its byte span, the module names
// declared inside it, and whether it imports its parent with `use super::*;`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct InlineMod {
    pub span: std::ops::Range<usize>,
    pub children: Vec<String>,
    pub glob_super: bool,
}

// The inline modules of a Rust file, from masked source.
pub(super) fn rust_inline_modules(source: &str) -> Vec<InlineMod> {
    if !source.contains("mod") {
        return vec![];
    }
    let m = rust_tests::mask(source.as_bytes());
    let masked = String::from_utf8_lossy(&m);
    let modules = re!(r"\bmod\s+([\w\x{80}-\x{10FFFF}]+)\s*([;{])");
    modules
        .captures_iter(&masked)
        .filter(|c| &c[2] == "{")
        .map(|c| {
            let open = c.get(2).unwrap().start();
            let mut depth = 0usize;
            let mut end = m.len();
            let mut body_end = m.len();
            for (j, &b) in m.iter().enumerate().skip(open) {
                if b == b'{' {
                    depth += 1;
                } else if b == b'}' {
                    depth -= 1;
                    if depth == 0 {
                        end = j + 1;
                        body_end = j;
                        break;
                    }
                }
            }
            // An unclosed body runs to the end of the file.
            let body = masked.get(open + 1..body_end).unwrap_or_default();
            InlineMod {
                span: open..end,
                children: modules
                    .captures_iter(body)
                    .map(|c| c[1].to_owned())
                    .collect(),
                glob_super: re!(r"\buse\s+super\s*::\s*\*\s*;").is_match(body),
            }
        })
        .collect()
}

// The bounds of a declared root's module walk: a module nested deeper, or
// a walk past this many files, is not followed.
const MODULE_DEPTH: usize = 32;
const MODULE_FILES: usize = 4096;

// The modules a crate root at file `root` declares, and the modules they
// declare, as (key, file), and the number of files read. Children of a root
// or mod.rs sit beside it, those of name.rs in name/, and `#[path]` names
// a file relative to the declaring file. A file already on the path from
// the root is never entered again, so a `#[path]` cycle ends.
fn declared_modules(
    inv: &Inventory,
    index: &HashMap<&str, usize>,
    root: usize,
    krate: &str,
) -> (Vec<(String, usize)>, usize) {
    let mut out = vec![];
    let mut visited = 0;
    let path = &inv.files[root].path;
    let mut stack = vec![(
        krate.to_owned(),
        root,
        directory(path).to_owned(),
        vec![root],
    )];
    while let Some((key, file, base, ancestry)) = stack.pop() {
        visited += 1;
        if visited > MODULE_FILES {
            break;
        }
        let source = String::from_utf8_lossy(&inv.files[file].content);
        for decl in rust_mod_decls(&source).into_iter().filter(|d| !d.nested) {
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
            let child_key = join(&key, &decl.name);
            out.push((child_key.clone(), j));
            if ancestry.contains(&j) || ancestry.len() >= MODULE_DEPTH {
                continue;
            }
            let next = match child.strip_suffix("/mod.rs") {
                Some(dir) => dir.to_owned(),
                None if decl.path.is_some() => directory(&child).to_owned(),
                None => child.strip_suffix(".rs").unwrap_or(&child).to_owned(),
            };
            let mut ancestry = ancestry.clone();
            ancestry.push(j);
            stack.push((child_key, j, next, ancestry));
        }
    }
    (out, visited)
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
                    let path = join(&prefix, item.trim());
                    let path = path.strip_suffix("::self").unwrap_or(&path);
                    let local = if alias.trim().is_empty() {
                        path.rsplit("::").next().unwrap()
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
    pub fn new(inv: &Inventory) -> Self {
        let mut this = Self::default();
        let mut packages = HashMap::new();
        let mut declared = vec![];
        let mut undiscovered_dirs = HashSet::new();
        let paths: HashSet<&str> = inv.files.iter().map(|f| f.path.as_str()).collect();
        for (path, content) in manifest_sources(inv) {
            if path != "Cargo.toml" && !path.ends_with("/Cargo.toml") {
                continue;
            }
            let (package, lib, paths, undiscovered) = manifest(&String::from_utf8_lossy(content));
            if package.is_empty() {
                continue;
            }
            let dir = directory(path);
            let root = if lib.is_empty() {
                clean(dir, "src")
            } else {
                directory(&clean(dir, &lib)).to_owned()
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
                declared.push((package.clone(), clean(dir, &path)));
            }
            this.packages.push(dir.to_owned());
            packages.insert(dir.to_owned(), package.clone());
            this.crates.insert(package.clone());
            this.roots.push((format!("{root}/"), package));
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
        for (package, path) in declared {
            // tests/x.rs and src/bin/x.rs are already roots, and the library's
            // own lib.rs or main.rs stays the package.
            let Some(&i) = index.get(path.as_str()) else {
                continue;
            };
            if this.target(&path).is_some() || this.context(&path).0 == package {
                continue;
            }
            let krate = format!("{package}#{path}");
            this.modules.entry(krate.clone()).or_insert(i);
            let (declared, _) = declared_modules(inv, &index, i, &krate);
            for (key, file) in declared {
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
                    let (declared, _) = declared_modules(inv, &index, i, &current);
                    library.extend(declared.into_iter().map(|(_, j)| j));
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
            let source = String::from_utf8_lossy(&file.content);
            let decls = rust_mod_decls(&source);
            if decls.iter().any(|d| d.nested) || source.contains('{') && source.contains("mod ") {
                let inline = rust_inline_modules(&source);
                if !inline.is_empty() {
                    this.inline.insert(file.path.clone(), inline);
                }
            }
            for decl in decls.iter().filter(|d| !d.nested) {
                this.children.insert((file.path.clone(), decl.name.clone()));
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
                        target.rsplit("::").next().unwrap()
                    } else {
                        alias.trim()
                    };
                    this.aliases.insert(join(&current, name), target);
                }
            }
        }
        this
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

    pub fn resolve(&self, path: &str, spec: &str) -> Option<usize> {
        self.lookup(path, spec, false)
    }

    // Whether, at byte `at` of `path`, a bare first segment `name` still
    // names the file module's child: every inline module around `at` lacks
    // its own `name` and brings its parent's names in with `use super::*`.
    pub fn file_scope_at(&self, path: &str, at: usize, name: &str) -> bool {
        self.inline.get(path).is_none_or(|inline| {
            inline
                .iter()
                .filter(|m| m.span.contains(&at))
                .all(|m| m.glob_super && !m.children.iter().any(|c| c == name))
        })
    }

    // The file of exactly the module `spec` names, never an enclosing one.
    // A bare first segment must be a module `path` declares with `mod`.
    pub fn module(&self, path: &str, spec: &str) -> Option<usize> {
        let spec = normalize(spec);
        if let Some(name) = spec.strip_prefix("self::") {
            let head = name.split("::").next().unwrap_or(name);
            if !self.children.contains(&(path.to_owned(), head.to_owned())) {
                return None;
            }
        }
        self.lookup(path, spec, true)
    }

    fn lookup(&self, path: &str, spec: &str, exact: bool) -> Option<usize> {
        if self.modules.is_empty() {
            return None;
        }
        let spec = normalize(spec);
        let scope = self.scope(path);
        let mut key = match (spec.split_once("::").unwrap_or((spec, "")), &scope) {
            (("crate", rest), Some((_, package))) => join(package, rest),
            (("self" | "super", _), Some((current, _))) if spec.contains("::") => {
                relative(current, spec)
            }
            ((head, _), _) if self.crates.contains(head) => spec.to_owned(),
            _ => return None,
        };
        let mut seen = HashSet::new();
        // Try the exact module, then rewrite the longest re-exported
        // prefix, finally remove an item name and try its enclosing module.
        for _ in 0..256 {
            if let Some(&i) = self.modules.get(&key) {
                return Some(i);
            }
            if key.is_empty() || !seen.insert(key.clone()) {
                break;
            }
            let mut probe = key.as_str();
            let mut expanded = None;
            while !probe.is_empty() {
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
                decl("storage", Some("generated/db.rs"), false),
                decl("tests", None, false),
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
        assert!(!inline[0].glob_super && inline[0].children.is_empty());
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

    fn walk(files: &[(&str, &str)]) -> (Vec<(String, usize)>, usize) {
        let (inv, index) = inventory(files);
        let index: HashMap<&str, usize> = index.iter().map(|(k, &v)| (k.as_str(), v)).collect();
        declared_modules(&inv, &index, 0, "demo#root")
    }

    #[test]
    fn a_path_cycle_is_entered_once_per_file() {
        // A root that includes itself.
        let (modules, visited) = walk(&[("tools/cli.rs", "#[path = \"cli.rs\"]\nmod a;\n")]);
        assert_eq!((modules.len(), visited), (1, 1));
        // Two files that include each other.
        let (modules, visited) = walk(&[
            ("tools/cli.rs", "#[path = \"b.rs\"]\nmod b;\n"),
            ("tools/b.rs", "#[path = \"cli.rs\"]\nmod a;\n"),
        ]);
        assert_eq!((modules.len(), visited), (2, 2));
        // A file reached by two modules is read once along each path, never
        // inside its own path.
        let (modules, visited) = walk(&[
            ("tools/cli.rs", "mod a;\n#[path = \"a.rs\"]\nmod b;\n"),
            ("tools/a.rs", "#[path = \"a.rs\"]\nmod again;\n"),
        ]);
        assert_eq!((modules.len(), visited), (4, 3));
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
        let (_, visited) = walk(&files);
        assert_eq!(visited, MODULE_DEPTH);
    }
}
