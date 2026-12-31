//! Package-private imports, import maps and project aliases. A working
//! TypeScript path beats a package mapping but not a scoped or global
//! import map. Only admitted repository files may supply configuration.
use super::{
    directory, extension,
    modules::{active_target, clean, target, Blocked, Conditions, Mode, Resolution},
    stem, Inventory,
};
use crate::model::Diagnostic;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

// A tsconfig or jsconfig as it applies to the sources it governs, after
// its extends chain.
#[derive(Default)]
struct Config {
    jsconfig: bool,
    paths: BTreeMap<String, Vec<String>>,
    base: Option<String>,
    conditions: Option<Vec<String>>,
    module: Option<String>,
    module_resolution: Option<String>,
    // An absent setting can be inherited. Some(None) is an explicit but
    // unusable setting. A valid empty path names the repository root.
    out_dir: Option<Option<String>>,
    root_dir: Option<Option<String>>,
    // A solution-style config owns no sources and defers to these.
    references: Option<Vec<String>>,
    // The sources the config lists through files, include and exclude.
    files: Vec<String>,
    include: Option<Globs>,
    exclude: Option<Globs>,
    // Configs in the extends chain whose content is not valid JSONC.
    unreadable: Vec<String>,
    // Include and exclude patterns this config applies that were skipped
    // over the limits, by the config that sets them and key.
    skipped: Vec<(String, &'static str, usize)>,
}

struct PackageScope {
    imports: Value,
    is_module: bool,
}

#[derive(Default)]
pub(crate) struct Maps {
    // Every package.json starts a scope, even without an imports map.
    private: HashMap<String, PackageScope>,
    imports: Value,
    scopes: Vec<(String, Value)>,
    configs: HashMap<String, Config>,
    // The tsconfig.json, else jsconfig.json, found in each directory.
    nearest: HashMap<String, String>,
    pub(super) failures: Vec<Diagnostic>,
    pub(crate) config_inputs: [u8; 32],
}

fn read(inv: &Inventory, path: &str) -> Option<Value> {
    let (_, content) = super::modules::manifest_sources(inv).find(|(p, _)| *p == path)?;
    parse(content).ok()
}

fn parse(content: &[u8]) -> Result<Value, String> {
    serde_json::from_slice(content).or_else(|err| {
        let input = std::str::from_utf8(content).map_err(|_| err.to_string())?;
        serde_json::from_str(&jsonc(input)).map_err(|err| err.to_string())
    })
}

// TypeScript reads its configs as JSON with comments and trailing commas.
// Strip both outside strings, keeping line breaks so errors keep their line.
fn jsonc(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    if c == '\\' {
                        out.extend(chars.next());
                    } else if c == '"' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => while chars.next_if(|&c| c != '\n').is_some() {},
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut prev = ' ';
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push(c);
                    }
                    if prev == '*' && c == '/' {
                        closed = true;
                        break;
                    }
                    prev = c;
                }
                // Keep an unterminated comment so that parsing fails.
                if !closed {
                    out.push_str("/*");
                }
            }
            '}' | ']' => {
                let end = out.trim_end().len();
                if out[..end].ends_with(',') {
                    out.replace_range(end - 1..end, " ");
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

// Repository-relative tsconfig file patterns, matched as TypeScript's
// getSubPatternFromSpec does on a case-sensitive file system: include
// patterns use its files matcher and exclude patterns its exclude matcher.
#[derive(Debug)]
struct Globs {
    patterns: Vec<Vec<String>>,
    exclude: bool,
}

// The include and exclude patterns of one config that are applied, and the
// longest pattern; the rest are skipped and reported as
// E_TSCONFIG_PATTERN_LIMIT.
const MAX_PATTERNS: usize = 256;
const MAX_PATTERN_BYTES: usize = 256;

// Directories an include wildcard never enters.
const IMPLICIT_EXCLUDES: [&str; 3] = ["node_modules", "bower_components", "jspm_packages"];

fn globs<'a>(patterns: impl Iterator<Item = &'a str>, exclude: bool) -> Option<Globs> {
    let mut list = Vec::new();
    for pattern in patterns.filter(|p| !p.is_empty()) {
        let mut parts: Vec<String> = pattern
            .split('/')
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect();
        let Some(last) = parts.last() else {
            continue;
        };
        // An include ending in ** is invalid and lists nothing.
        if !exclude && last == "**" {
            continue;
        }
        // A last segment without a wildcard or a dot names a directory.
        if !last.contains(['*', '?', '.']) {
            parts.extend(["**".to_owned(), "*".to_owned()]);
        }
        list.push(parts);
    }
    (!list.is_empty()).then_some(Globs {
        patterns: list,
        exclude,
    })
}

impl Globs {
    fn is_match(&self, path: &str) -> bool {
        let path: Vec<&str> = path.split('/').collect();
        self.patterns
            .iter()
            .any(|pattern| self.walk(pattern, &path))
    }

    // matched[j] says whether the pattern segments from the current one on
    // match path[j..]. Filling it from the last segment back decides each
    // pair of pattern and path segment once, so repository patterns cannot
    // make the match backtrack.
    fn walk(&self, pattern: &[String], path: &[&str]) -> bool {
        let n = path.len();
        // An exclude also matches everything below what it names.
        let mut matched: Vec<bool> = (0..=n).map(|j| j == n || self.exclude).collect();
        for part in pattern.iter().rev() {
            let mut row = vec![false; n + 1];
            if part == "**" {
                // ** matches here or takes one more directory; an include
                // ** skips dotted and package directories.
                for j in (0..=n).rev() {
                    step();
                    row[j] = matched[j]
                        || (j < n
                            && row[j + 1]
                            && (self.exclude
                                || !(path[j].starts_with('.')
                                    || IMPLICIT_EXCLUDES.contains(&path[j]))));
                }
            } else {
                for j in 0..n {
                    step();
                    row[j] = matched[j + 1] && self.segment(part, path[j], j + 1 == n);
                }
            }
            matched = row;
        }
        matched[0]
    }

    fn segment(&self, pattern: &str, name: &str, last: bool) -> bool {
        let pattern: Vec<char> = pattern.chars().collect();
        let name: Vec<char> = name.chars().collect();
        if self.exclude {
            return wildcard(&pattern, &name, &|_, _| true);
        }
        // An include segment written with anything beyond word characters
        // never matches a package directory.
        let special = pattern
            .iter()
            .any(|c| !(c.is_ascii_alphanumeric() || *c == '_' || c.is_whitespace()));
        let text: String = name.iter().collect();
        if special && IMPLICIT_EXCLUDES.contains(&text.as_str()) {
            return false;
        }
        // A * or ? that starts the segment does not match a leading dot,
        // and no * consumes the dot of a final .min.js.
        wildcard(&pattern, &name, &|i, leading| match name[i] {
            '.' if leading => false,
            '.' => !(last && name[i + 1..].iter().copied().eq("min.js".chars())),
            _ => true,
        })
    }
}

// Matches one path segment. `star(i, leading)` says whether a * may consume
// name[i], where `leading` marks a * that starts the pattern; a ? that starts
// the pattern also needs it, as leading. matched[n] says whether the pattern
// from the next character on matches name[n..], filled from the end of the
// pattern back, so the work is the pattern length times the name length.
fn wildcard(pattern: &[char], name: &[char], star: &dyn Fn(usize, bool) -> bool) -> bool {
    if !pattern.contains(&'*') && !pattern.contains(&'?') {
        step();
        return pattern == name;
    }
    let len = name.len();
    let mut matched: Vec<bool> = (0..=len).map(|n| n == len).collect();
    for (at, c) in pattern.iter().enumerate().rev() {
        let leading = at == 0;
        let mut row = vec![false; len + 1];
        for n in (0..=len).rev() {
            step();
            row[n] = match c {
                // A * matches here or takes name[n]. A leading * starts at
                // the first character, and only that one is restricted.
                '*' => matched[n] || (n < len && star(n, leading && n == 0) && row[n + 1]),
                '?' => n < len && (!leading || star(n, true)) && matched[n + 1],
                c => name.get(n) == Some(c) && matched[n + 1],
            };
        }
        matched = row;
    }
    matched[0]
}

// Counts matcher steps, so tests can bound the work a pattern causes.

fn step() {}

impl Config {
    // Whether the config's files or include patterns list the source.
    fn lists(&self, path: &str) -> bool {
        self.files.iter().any(|f| f == path)
            || (self.include.as_ref().is_some_and(|r| r.is_match(path))
                && !self.exclude.as_ref().is_some_and(|r| r.is_match(path)))
    }
}

pub(super) fn package_relative(target: &str) -> Option<&str> {
    let path = target.strip_prefix("./")?;
    valid_package_path(path).then_some(path)
}

fn valid_package_path(path: &str) -> bool {
    !path.split('/').any(|part| matches!(part, "" | "." | ".."))
}

// Inventory paths are already relative to the repository root.
fn strip_directory<'a>(path: &'a str, dir: &str) -> Option<&'a str> {
    if dir.is_empty() {
        Some(path)
    } else {
        path.strip_prefix(dir)?.strip_prefix('/')
    }
}

// A main output for "." still checks the existing package index.
// Subpaths must retain the whole entry name and any trailing /index.
fn matches_entry(subpath: &str, mut output: &str, source: &str) -> bool {
    let entry = subpath.strip_prefix('/').unwrap_or("index");
    loop {
        let name = if subpath.is_empty() && output == "main" {
            entry
        } else {
            output
        };
        if name == entry || name.strip_suffix("/index") == Some(entry) {
            return source == name || source.strip_prefix("src/") == Some(name);
        }
        let Some(("esm" | "cjs" | "src", rest)) = output.split_once('/') else {
            return false;
        };
        output = rest;
    }
}

// The general stem index also contains directory aliases. An explicit
// filename in a package map must name a file, even after TS substitution.
pub(super) fn package_file(
    path: &str,
    file: impl Fn(&str) -> Option<usize>,
    find: impl Fn(&str) -> Option<usize>,
) -> Option<usize> {
    let substitute = |ext: &str| file(&format!("{}.{ext}", stem(path)));
    match extension(path) {
        "ts" | "tsx" | "ets" | "mts" | "cts" => file(path),
        "js" | "jsx" => file(path)
            .or_else(|| substitute("ts"))
            .or_else(|| substitute("tsx")),
        "mjs" => file(path).or_else(|| substitute("mts")),
        "cjs" => file(path).or_else(|| substitute("cts")),
        _ => find(path),
    }
}

pub(super) fn mapped(
    map: &Value,
    spec: &str,
    conditions: Conditions<'_>,
    lookup: impl Fn(&str) -> Option<usize>,
) -> Result<Option<usize>, Blocked> {
    let Some(map) = map.as_object() else {
        return Ok(None);
    };
    // Select the most specific key before trying its condition branches.
    // Legacy maps choose a string before testing the file. TypeScript
    // tests each expanded target and stops at this key even on a miss.
    let select = |entry: &Value, find: &dyn Fn(&str) -> Option<usize>| match conditions {
        Conditions::Legacy(keys) => target(entry, keys).map(|path| Ok(find(path))),
        Conditions::TypeScript(keys, mode) => Some(
            active_target(entry, keys, mode, find)
                .unwrap_or(Err(Blocked::Unavailable))
                .map(Some),
        ),
    };
    if let Some(found) = map.get(spec).and_then(|entry| select(entry, &lookup)) {
        return found;
    }
    let mut keys: Vec<_> = map
        .keys()
        .filter(|k| k.contains('*') || k.ends_with('/'))
        .collect();
    keys.sort_by_key(|k| (std::cmp::Reverse(k.len()), *k));
    for pat in keys {
        if let Some((pre, suf)) = pat.split_once('*') {
            if let Some(rest) = spec.strip_prefix(pre).and_then(|v| v.strip_suffix(suf)) {
                if let Some(found) = select(&map[pat], &|s| lookup(&s.replacen('*', rest, 1))) {
                    return found;
                }
            }
        } else if let Some(rest) = spec.strip_prefix(pat) {
            if let Some(found) = select(&map[pat], &|s| lookup(&format!("{s}{rest}"))) {
                return found;
            }
        }
    }
    Ok(None)
}

fn normalize(dir: &str, s: &str) -> String {
    let s = s.trim();
    if s.is_empty() || s.starts_with('/') {
        return s.trim_start_matches('/').to_owned();
    }
    let path = clean(dir, s);
    if path == ".." || path.starts_with("../") {
        String::new()
    } else {
        path
    }
}

// A leading ${configDir} names the directory of the config being resolved,
// even when the setting comes from a config it extends. It supersedes baseUrl.
fn setting(dir: &str, leaf: &str, s: &str) -> String {
    match s.trim().strip_prefix("${configDir}") {
        Some(rest) => {
            let rest = rest.trim_start_matches('/');
            normalize(leaf, if rest.is_empty() { "." } else { rest })
        }
        None => normalize(dir, s),
    }
}

// Distinguish the repository root from a path outside it. Both normalize
// to the empty string, but only a path inside the repository is usable.
fn project_path(dir: &str, leaf: &str, s: &str) -> Option<String> {
    let path = setting(dir, leaf, s);
    if !path.is_empty() {
        return Some(path);
    }
    let s = s.trim();
    let (base, rest) = match s.strip_prefix("${configDir}") {
        Some(rest) => (leaf, rest.trim_start_matches('/')),
        None => (dir, s),
    };
    (!s.is_empty() && !rest.starts_with('/') && clean(base, rest).is_empty()).then_some(path)
}

// A files, include or exclude entry at the root matches recursively.
fn pattern(dir: &str, leaf: &str, s: &str) -> Option<String> {
    let path = project_path(dir, leaf, s)?;
    Some(if path.is_empty() {
        "**/*".to_owned()
    } else {
        path
    })
}

// Exact aliases win, otherwise use the longest matching prefix.
fn targets<'c, 'a>(config: &'c Config, spec: &'a str) -> Option<(&'c str, &'c [String], &'a str)> {
    let paths = &config.paths;
    if let Some((pattern, targets)) = paths.get_key_value(spec) {
        return Some((pattern, targets, ""));
    }
    paths
        .iter()
        .filter_map(|(pat, targets)| {
            let (pre, suf) = pat.split_once('*')?;
            let rest = spec.strip_prefix(pre)?.strip_suffix(suf)?;
            Some((pre.len(), pat.as_str(), targets.as_slice(), rest))
        })
        .min_by_key(|(len, ..)| std::cmp::Reverse(*len))
        .map(|(_, pattern, targets, rest)| (pattern, targets, rest))
}

struct Loader<'a> {
    sources: HashMap<&'a str, &'a [u8]>,
    parsed: HashMap<String, Option<Result<Value, String>>>,
}

impl Loader<'_> {
    fn exists(&self, path: &str) -> bool {
        self.sources.contains_key(path)
    }

    fn value(&mut self, path: &str) -> Option<Result<Value, String>> {
        if let Some(value) = self.parsed.get(path) {
            return value.clone();
        }
        let value = self.sources.get(path).map(|content| parse(content));
        self.parsed.insert(path.to_owned(), value.clone());
        value
    }

    fn config(&mut self, leaf: &str) -> Option<Config> {
        // Visit higher-precedence configs first: child, then parents from
        // right to left. Shared ancestors and cycles need only one visit.
        if self.value(leaf)?.is_err() {
            return Some(Config {
                unreadable: vec![leaf.to_owned()],
                ..Default::default()
            });
        }
        let leaf_dir = directory(leaf);
        let mut config = Config {
            jsconfig: file_name(leaf).starts_with("jsconfig"),
            ..Default::default()
        };
        let mut stack = vec![leaf.to_owned()];
        let mut seen = HashSet::new();
        let mut aliases = BTreeMap::new();
        // files, include and exclude are each inherited whole, relative to
        // the config that sets them.
        let (mut files, mut include, mut exclude) = (None, None, None);
        // The effective outDir and declarationDir, as exclude patterns.
        let (mut out_dir, mut declaration_dir) = (None, None);
        let mut long_dirs = Vec::new();
        let mut no_files = false;
        while let Some(path) = stack.pop() {
            if !seen.insert(path.clone()) {
                continue;
            }
            let cfg = match self.value(&path) {
                Some(Ok(cfg)) => cfg,
                Some(Err(_)) => {
                    config.unreadable.push(path);
                    continue;
                }
                None => continue,
            };
            let dir = directory(&path);
            if files.is_none() {
                no_files = cfg["files"].as_array().is_some_and(Vec::is_empty);
            }
            for (key, list) in [
                ("files", &mut files),
                ("include", &mut include),
                ("exclude", &mut exclude),
            ] {
                if list.is_none() {
                    *list = cfg[key].as_array().map(|values| {
                        let mut kept = Vec::new();
                        let mut skipped = 0;
                        for s in values.iter().filter_map(Value::as_str) {
                            if key != "files"
                                && (kept.len() == MAX_PATTERNS || s.len() > MAX_PATTERN_BYTES)
                            {
                                skipped += 1;
                                continue;
                            }
                            kept.extend(pattern(dir, leaf_dir, s));
                        }
                        if skipped > 0 {
                            config.skipped.push((path.clone(), key, skipped));
                        }
                        kept
                    });
                }
            }
            let opts = &cfg["compilerOptions"];
            // A build directory is a literal path, independent of whether
            // outDir also supplies a default exclude pattern below.
            for (key, slot) in [
                ("rootDir", &mut config.root_dir),
                ("outDir", &mut config.out_dir),
            ] {
                if slot.is_none() {
                    *slot = opts.get(key).map(|value| {
                        let s = value.as_str()?;
                        if s.len() > MAX_PATTERN_BYTES || s.trim().starts_with('/') {
                            return None;
                        }
                        project_path(dir, leaf_dir, s)
                    });
                }
            }
            for (key, dir_option) in [
                ("outDir", &mut out_dir),
                ("declarationDir", &mut declaration_dir),
            ] {
                if dir_option.is_none() {
                    // Over the length limit, it is set but never excluded.
                    *dir_option = opts[key]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| {
                            if s.len() > MAX_PATTERN_BYTES {
                                long_dirs.push((path.clone(), key, 1));
                                return None;
                            }
                            pattern(dir, leaf_dir, s)
                        });
                }
            }
            if config.conditions.is_none() {
                config.conditions = opts["customConditions"].as_array().map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                });
            }
            for (key, option) in [
                ("module", &mut config.module),
                ("moduleResolution", &mut config.module_resolution),
            ] {
                if option.is_none() {
                    *option = opts[key].as_str().map(str::to_ascii_lowercase);
                }
            }
            if config.base.is_none() {
                config.base = opts["baseUrl"]
                    .as_str()
                    .map(|s| setting(dir, leaf_dir, if s.is_empty() { "." } else { s }));
            }
            if let Some(paths) = opts["paths"].as_object() {
                for (pat, targets) in paths {
                    if let Some(values) = targets.as_array().filter(|v| !v.is_empty()) {
                        aliases
                            .entry(pat.trim().to_owned())
                            .or_insert_with(|| (dir.to_owned(), values.clone()));
                    }
                }
            }
            let extends = &cfg["extends"];
            let parents = extends
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_else(|| std::slice::from_ref(extends));
            for parent in parents.iter().filter_map(Value::as_str) {
                let parent = parent.trim().trim_matches(['\'', '"']);
                if !parent.starts_with("./") && !parent.starts_with("../") {
                    continue;
                }
                let mut path = clean(dir, parent);
                if path.starts_with("../") || path == ".." {
                    continue;
                }
                // A literal file wins even when the name has a dotted stem.
                if !path.ends_with(".json") && !self.exists(&path) {
                    path.push_str(".json")
                }
                stack.push(path);
            }
        }
        // Without an exclude anywhere in the chain, TypeScript excludes the
        // effective outDir and declarationDir.
        let exclude = exclude.unwrap_or_else(|| {
            config.skipped.append(&mut long_dirs);
            [out_dir, declaration_dir]
                .into_iter()
                .flatten()
                .flatten()
                .collect()
        });
        config.include = globs(include.iter().flatten().map(String::as_str), false);
        config.exclude = globs(exclude.iter().map(String::as_str), true);
        // A solution-style config lists no files of its own, counting the
        // files and include it inherits, also when include is empty or holds
        // only invalid patterns; references are never inherited.
        if no_files && config.include.is_none() {
            let root = self.value(leaf).and_then(Result::ok).unwrap_or_default();
            let references = root["references"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            config.references = Some(
                references
                    .iter()
                    .filter_map(|r| r["path"].as_str())
                    .filter_map(|r| {
                        let path = clean(leaf_dir, r.trim());
                        if path == ".." || path.starts_with("../") || r.trim().starts_with('/') {
                            None
                        } else if path.ends_with(".json") || self.exists(&path) {
                            Some(path)
                        } else {
                            Some(clean(&path, "tsconfig.json"))
                        }
                    })
                    .collect(),
            );
        }
        // Without files or include, a config lists everything below it.
        if files.is_none() && include.is_none() {
            config.include = globs(std::iter::once(clean(leaf_dir, "**/*").as_str()), false);
        }
        config.files = files.unwrap_or_default();
        // Resolve aliases only after the effective baseUrl is known.
        for (pat, (dir, targets)) in aliases {
            let root = config.base.as_deref().unwrap_or(&dir);
            let targets: Vec<_> = targets
                .iter()
                .filter_map(Value::as_str)
                .map(|s| setting(root, leaf_dir, s))
                .filter(|s| !s.is_empty())
                .collect();
            if !targets.is_empty() && !pat.is_empty() {
                config.paths.insert(pat, targets);
            }
        }
        Some(config)
    }
}

// Project and package boundaries are independent. Walk each by directory,
// so a sibling with a common path prefix can never supply either map.
fn nearest<'a, T>(by_dir: &'a HashMap<String, T>, path: &str) -> Option<(&'a str, &'a T)> {
    let mut dir = directory(path);
    loop {
        if let Some((root, value)) = by_dir.get_key_value(dir) {
            return Some((root, value));
        }
        if dir.is_empty() {
            return None;
        }
        dir = directory(dir);
    }
}

impl Maps {
    pub fn new(inv: &Inventory) -> Self {
        let mut maps = Self::default();
        if let Some(mut pkg) = read(inv, "package.json") {
            maps.add_imports("", &mut pkg);
        }
        if let Some(mut map) = read(inv, "import-map.json").or_else(|| read(inv, "importmap.json"))
        {
            maps.imports = map.get_mut("imports").map(Value::take).unwrap_or_default();
            if let Some(scopes) = map["scopes"].as_object() {
                for (prefix, targets) in scopes {
                    maps.scopes
                        .push((prefix.trim_start_matches("./").to_owned(), targets.clone()));
                }
                maps.scopes
                    .sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));
            }
        }
        maps.load_tsconfig(inv);
        maps
    }

    fn load_tsconfig(&mut self, inv: &Inventory) {
        let mut loader = Loader {
            sources: HashMap::new(),
            parsed: HashMap::new(),
        };
        for (path, content) in super::modules::manifest_sources(inv) {
            loader.sources.entry(path).or_insert(content);
        }
        let mut pending: Vec<String> = loader
            .sources
            .keys()
            .filter(|p| matches!(file_name(p), "tsconfig.json" | "jsconfig.json"))
            .map(|p| p.to_string())
            .collect();
        pending.sort();
        for path in &pending {
            // TypeScript wins over JavaScript in the same directory.
            let dir = directory(path).to_owned();
            if file_name(path) == "tsconfig.json" || !self.nearest.contains_key(&dir) {
                self.nearest.insert(dir, path.clone());
            }
        }
        while let Some(path) = pending.pop() {
            if self.configs.contains_key(&path) {
                continue;
            }
            if let Some(config) = loader.config(&path) {
                pending.extend(config.references.iter().flatten().cloned());
                self.configs.insert(path, config);
            }
        }
        // A referenced config can have an arbitrary extension. Record the
        // inputs this loader actually consulted, including missing parents,
        // before any importer can replay. No second config parse is needed.
        if inv.files.iter().any(|f| f.resolution.is_some()) {
            use sha2::{Digest, Sha256};
            let mut stamp = Sha256::new();
            for path in loader.parsed.keys().collect::<BTreeSet<_>>() {
                let src = loader.sources.get(path.as_str());
                stamp.update([src.is_some() as u8]);
                crate::incremental::raw_input(&mut stamp, path, src.copied().unwrap_or_default());
            }
            self.config_inputs = stamp.finalize().into();
        }
        // Report an unreadable config, or patterns skipped over the limits,
        // once, and only when a source uses the config.
        let mut unreadable = BTreeSet::new();
        let mut skipped = BTreeMap::new();
        for f in inv
            .files
            .iter()
            .filter(|f| super::js_import_extension(f.import_suffix()))
        {
            let mut seen = HashSet::new();
            let mut limited = Vec::new();
            for config in self.chain(&f.path) {
                unreadable.extend(config.unreadable.iter());
                self.broken_references(config, &f.path, &mut seen, &mut unreadable);
                limited.push(config);
            }
            // Skipped patterns may list sources outside their config's
            // folder, so every project a solution in the chain references,
            // also through nested solutions, counts.
            let mut i = 0;
            let mut referenced = HashSet::new();
            while let Some(config) = limited.get(i).copied() {
                i += 1;
                for reference in config.references.iter().flatten() {
                    if let Some(next) = self.configs.get(reference) {
                        if referenced.insert(reference) {
                            limited.push(next);
                        }
                    }
                }
            }
            for config in limited {
                for (path, key, n) in &config.skipped {
                    skipped.insert((path.clone(), *key), *n);
                }
            }
        }
        self.failures = unreadable
            .into_iter()
            .map(|path| Diagnostic {
                code: "E_TSCONFIG_PARSE".into(),
                severity: "warning".into(),
                file_path: path.clone(),
                effect_on_semantic_completeness: "path aliases and baseUrl from this TypeScript or JavaScript config were not applied; imports through them are unresolved".into(),
                effect_scope: "snapshot".into(),
                detail: match loader.parsed.get(path.as_str()) {
                    Some(Some(Err(err))) => format!("config is not valid JSON with comments: {err}"),
                    _ => "config is not valid JSON with comments".into(),
                },
                ..Default::default()
            })
            .collect();
        self.failures
            .extend(skipped.into_iter().map(|((path, key), skipped)| Diagnostic {
                code: "E_TSCONFIG_PATTERN_LIMIT".into(),
                severity: "warning".into(),
                file_path: path,
                effect_on_semantic_completeness: format!("{key} patterns over the limit in this TypeScript or JavaScript config were not applied; sources may be assigned to another project and resolve its aliases"),
                effect_scope: "snapshot".into(),
                detail: format!("{skipped} {key} patterns skipped: at most {MAX_PATTERNS} patterns of at most {MAX_PATTERN_BYTES} bytes are applied"),
                ..Default::default()
            }));
    }

    // Whether a broken referenced project lists the source is unknown, so it
    // is used whenever the source is below it, also behind nested solutions.
    fn broken_references<'a>(
        &'a self,
        config: &'a Config,
        path: &str,
        seen: &mut HashSet<&'a str>,
        out: &mut BTreeSet<&'a String>,
    ) {
        for reference in config.references.iter().flatten() {
            let dir = directory(reference);
            if !(dir.is_empty() || path.starts_with(&format!("{dir}/"))) || !seen.insert(reference)
            {
                continue;
            }
            let Some(next) = self.configs.get(reference) else {
                continue;
            };
            if next.unreadable.contains(reference) {
                out.insert(reference);
            } else {
                self.broken_references(next, path, seen, out);
            }
        }
    }

    // The config in the nearest directory above path.
    fn leaf(&self, path: &str) -> Option<(&str, &Config)> {
        let (_, leaf) = nearest(&self.nearest, path)?;
        Some((leaf, self.configs.get(leaf)?))
    }

    // Whether the referenced config lists path, itself or through the
    // solution-style configs it references in turn.
    fn reaches(&self, reference: &str, path: &str, seen: &mut HashSet<String>) -> bool {
        if !seen.insert(reference.to_owned()) {
            return false;
        }
        self.configs.get(reference).is_some_and(|c| {
            c.lists(path)
                || c.references
                    .iter()
                    .flatten()
                    .any(|r| self.reaches(r, path, seen))
        })
    }

    // The project, or nested solution leading to one, that a solution-style
    // config references for path. The deepest config wins, then the first
    // listed.
    fn referenced<'a>(&'a self, config: &'a Config, path: &str) -> Option<(&'a str, &'a Config)> {
        let mut best: Option<(&'a str, &'a Config)> = None;
        for reference in config.references.iter().flatten() {
            let depth = directory(reference).len();
            if best.is_some_and(|(b, _)| directory(b).len() >= depth) {
                continue;
            }
            if let Some(next) = self
                .configs
                .get(reference)
                .filter(|_| self.reaches(reference, path, &mut HashSet::new()))
            {
                best = Some((reference, next));
            }
        }
        best
    }

    // The configs consulted for the source at path, the applicable one last.
    fn chain(&self, path: &str) -> Vec<&Config> {
        let Some((leaf, mut config)) = self.leaf(path) else {
            return Vec::new();
        };
        let mut seen = HashSet::from([leaf]);
        let mut chain = vec![config];
        while let Some((next, cfg)) = self.referenced(config, path) {
            if !seen.insert(next) {
                break;
            }
            config = cfg;
            chain.push(config);
        }
        chain
    }

    fn config(&self, path: &str) -> Option<&Config> {
        self.chain(path).pop()
    }

    // The package lookup has already selected a file. Compiler settings
    // can rule it out, but never turn an output path into a new source path.
    pub(super) fn allows_package_entry(
        &self,
        root: &str,
        subpath: &str,
        target: &str,
        source: &str,
        exists: impl Fn(&str) -> bool,
    ) -> bool {
        let Some((output, ext)) = package_relative(target).and_then(|p| p.rsplit_once('.')) else {
            return false;
        };
        let Some((base, source_ext)) = source.rsplit_once('.') else {
            return false;
        };
        let Some(relative) = strip_directory(base, root) else {
            return false;
        };
        let Some((_, name)) = output.split_once('/') else {
            return false;
        };
        if !valid_package_path(output) || !matches_entry(subpath, name, relative) {
            return false;
        }
        if let Some(config) = self
            .nearest
            .get(root)
            .and_then(|path| self.configs.get(path))
        {
            if !config.unreadable.is_empty() {
                return false;
            }
            for (dir, path) in [(&config.out_dir, output), (&config.root_dir, relative)] {
                let dir = match dir {
                    None => continue,
                    Some(None) => return false,
                    Some(Some(dir)) => dir,
                };
                if dir != root
                    && strip_directory(dir, root)
                        .and_then(|prefix| strip_directory(path, prefix))
                        .is_none()
                {
                    return false;
                }
            }
        }
        // An omitted output cannot select between competing source extensions.
        let extensions: &[&str] = match ext {
            "js" | "jsx" => &["ts", "tsx"],
            "mjs" => &["mts", "ts", "tsx"],
            "cjs" => &["cts", "ts", "tsx"],
            _ => return false,
        };
        extensions.contains(&source_ext)
            && !extensions
                .iter()
                .any(|&other| other != source_ext && exists(&format!("{base}.{other}")))
    }

    // Only static TypeScript imports depend on the project module kind.
    // Explicit import() and require() retain their own loader mode.
    pub(super) fn static_mode(&self, path: &str, ext: &str) -> Mode {
        if ext.eq_ignore_ascii_case("cts") {
            return Mode::Require;
        }
        if !ext.eq_ignore_ascii_case("ts") && !ext.eq_ignore_ascii_case("tsx") {
            return Mode::Import;
        }
        let Some(config) = self.config(path) else {
            return Mode::Import;
        };
        let module = config
            .module
            .as_deref()
            .or(config.module_resolution.as_deref());
        match module {
            Some("node16" | "node18" | "node20" | "nodenext") => {
                if nearest(&self.private, path).is_some_and(|(_, scope)| scope.is_module) {
                    Mode::Import
                } else {
                    Mode::Require
                }
            }
            _ => Mode::Import,
        }
    }

    pub(super) fn add_imports(&mut self, root: &str, package: &mut Value) {
        let imports = package
            .get_mut("imports")
            .map(Value::take)
            .unwrap_or_default();
        self.private.entry(root.to_owned()).or_insert(PackageScope {
            imports,
            is_module: package.get("type").and_then(Value::as_str) == Some("module"),
        });
    }

    fn private_target(
        &self,
        project: Option<&str>,
        conditions: Conditions<'_>,
        spec: &str,
        lookup: impl Fn(&str) -> Option<usize>,
        find_package: impl Fn(&str) -> Option<usize>,
    ) -> Result<Option<usize>, Blocked> {
        let Some((root, scope)) = nearest(&self.private, project.unwrap_or_default()) else {
            return Ok(None);
        };
        // Relative targets stay in the declaring package. A bare target can
        // name a workspace package, never an arbitrary path or another alias.
        let resolve = |target: &str| {
            if project.is_none() {
                return lookup(target);
            }
            if let Some(file) = package_relative(target) {
                lookup(&clean(root, file))
            } else if !target.starts_with('#') && valid_package_path(target) {
                find_package(target)
            } else {
                None
            }
        };
        mapped(&scope.imports, spec, conditions, resolve)
    }

    pub(super) fn ts_targets<'a>(
        &self,
        path: &str,
        spec: &'a str,
    ) -> Option<(&str, &[String], &'a str)> {
        targets(self.config(path)?, spec)
    }

    pub(in crate::edges) fn resolve(
        &self,
        path: &str,
        mode: Option<Mode>,
        spec: &str,
        find: impl Fn(&str) -> Option<usize>,
        find_file: impl Fn(&str) -> Option<usize>,
        find_package: impl Fn(&str, Conditions<'_>) -> Result<Option<Resolution>, Blocked>,
    ) -> Option<Resolution> {
        let lookup = |target: &str| {
            let item = target
                .trim_matches('/')
                .strip_prefix("./")
                .unwrap_or(target.trim_matches('/'));
            if matches!(extension(item), "mjs" | "cjs" | "mts" | "cts") {
                return find_file(item).or_else(|| match extension(item) {
                    "mjs" => find_file(&format!("{}.mts", stem(item))),
                    "cjs" => find_file(&format!("{}.cts", stem(item))),
                    _ => None,
                });
            }
            find(
                if matches!(extension(item), "js" | "jsx" | "ts" | "tsx" | "ets") {
                    stem(item)
                } else {
                    item
                },
            )
        };
        let lookup_ts = |target: &str| {
            if matches!(
                extension(target).to_ascii_lowercase().as_str(),
                "ts" | "tsx" | "ets"
            ) {
                find_file(target)
            } else {
                lookup(target)
            }
        };
        let config = self.config(path);
        let paths = |name: &str| {
            let config = config?;
            let (_, targets, wildcard) = targets(config, name)?;
            let i = targets
                .iter()
                .find_map(|target| lookup_ts(&target.replacen('*', wildcard, 1)))?;
            Some((
                i,
                0.9,
                if config.jsconfig {
                    "JS/TS path alias resolved through jsconfig.json"
                } else {
                    "JS/TS path alias resolved through tsconfig.json"
                },
            ))
        };
        let import_map = |name: &str| {
            for (prefix, entries) in &self.scopes {
                if path.starts_with(prefix) {
                    if let Some(i) = mapped(entries, name, Conditions::Legacy(&[]), lookup).ok()? {
                        return Some((i, 0.9, "JS/TS import resolved through scoped import map"));
                    }
                }
            }
            let i = mapped(&self.imports, name, Conditions::Legacy(&[]), lookup).ok()??;
            Some((i, 0.89, "JS/TS import resolved through import map"))
        };
        let conditions = match mode {
            Some(mode) => {
                Conditions::TypeScript(config.and_then(|c| c.conditions.as_deref()), mode)
            }
            None => Conditions::Legacy(
                self.leaf("")
                    .and_then(|(_, c)| c.conditions.as_deref())
                    .unwrap_or_default(),
            ),
        };
        // Import maps and paths apply once, to the source specifier. A bare
        // target selected by package imports names a package directly.
        if mode.is_some() {
            if let Some(found) = import_map(spec).or_else(|| paths(spec)) {
                return Some(found);
            }
        }
        if let Some(found) = find_package(spec, conditions).ok()? {
            return Some(found);
        }
        if spec.starts_with('#') {
            if let Some(i) = self
                .private_target(
                    mode.map(|_| path),
                    conditions,
                    spec,
                    |target| {
                        if mode.is_some() {
                            package_file(target, &find_file, &find)
                        } else {
                            lookup(target)
                        }
                    },
                    |name| find_package(name, conditions).ok()?.map(|(i, _, _)| i),
                )
                .ok()?
            {
                return Some((
                    i,
                    0.91,
                    "JS/TS package import alias resolved through package.json imports",
                ));
            }
        }
        if mode.is_none() {
            if let Some(found) = import_map(spec).or_else(|| paths(spec)) {
                return Some(found);
            }
        }
        let config = config?;
        let i = lookup_ts(&clean(config.base.as_ref()?, spec))?;
        Some((
            i,
            0.88,
            if config.jsconfig {
                "JS/TS bare module import resolved through jsconfig.json baseUrl"
            } else {
                "JS/TS bare module import resolved through tsconfig.json baseUrl"
            },
        ))
    }
}
