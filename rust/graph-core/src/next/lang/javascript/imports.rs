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

fn step() {
    #[cfg(test)]
    STEPS.with(|s| s.set(s.get() + 1));
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::File;

    // Pattern against path, for include and exclude, as TypeScript defines
    // them. The tsconfig reference (typescriptlang.org/tsconfig#include):
    // "* matches zero or more characters (excluding directory separators)",
    // "? matches any one character (excluding directory separators)",
    // "**/ matches any directory nested to any level", and a last segment
    // with no file extension or wildcard is a directory. The rest follows
    // getSubPatternFromSpec, filesMatcher and excludeMatcher in
    // src/compiler/utilities.ts: an exclude also matches everything below
    // what it names (terminator "($|/)", ** as "(/.+?)?"), an include ending
    // in ** is invalid, include wildcards skip dotted names and
    // node_modules, bower_components and jspm_packages, an include * never
    // takes the dot of a final .min.js, and the match is case-sensitive
    // unless the file system is not.
    #[test]
    fn tsconfig_patterns_match_as_typescript_does() {
        #[rustfmt::skip]
        let cases: &[(&str, &str, bool, bool)] = &[
            // (pattern, path, matched as include, matched as exclude)
            // Trailing **: an exclude matches at any depth; an include is invalid.
            ("src/spec/**", "src/spec/test.ts", false, true),
            ("src/spec/**", "src/spec/deep/test.ts", false, true),
            ("src/spec/**", "src/spec/a/b/c/test.ts", false, true),
            ("src/spec/**", "src/specs/test.ts", false, false),
            ("**", "src/a.ts", false, true),
            // Leading **/ matches zero or more directories.
            ("**/*.ts", "a.ts", true, true),
            ("**/*.ts", "src/deep/a.ts", true, true),
            ("**/*.ts", "src/a.tsx", false, false),
            ("**/spec/*.ts", "spec/a.ts", true, true),
            ("**/spec/*.ts", "x/y/spec/a.ts", true, true),
            // Middle **/ matches zero or more directories.
            ("src/**/*.spec.ts", "src/a.spec.ts", true, true),
            ("src/**/*.spec.ts", "src/x/y/a.spec.ts", true, true),
            ("src/**/*.spec.ts", "lib/a.spec.ts", false, false),
            ("src/**/test/*.ts", "src/test/a.ts", true, true),
            ("src/**/test/*.ts", "src/a/b/test/a.ts", true, true),
            // * and ? do not cross a directory separator.
            ("src/*.ts", "src/a.ts", true, true),
            ("src/*.ts", "src/x/a.ts", false, false),
            ("src/?.ts", "src/a.ts", true, true),
            ("src/?.ts", "src/ab.ts", false, false),
            ("src?a.ts", "src/a.ts", false, false),
            ("src/a*", "src/a/b.ts", false, true),
            ("src/*.ts", "src/.ts", true, true),
            // A bare directory name means everything below it.
            ("src", "src/a.ts", true, true),
            ("src", "src/x/y/a.ts", true, true),
            ("src", "srcx/a.ts", false, false),
            ("src/lib", "src/lib/a.ts", true, true),
            ("src/lib", "src/library/a.ts", false, false),
            // A last segment with a dot or wildcard names a file.
            ("src/a.ts", "src/a.ts", true, true),
            ("src/a.ts", "src/a.tsx", false, false),
            ("src/a.ts", "src/a.ts/b.ts", false, true),
            // An include wildcard skips dotted and package directories.
            ("src", "src/.cache/a.ts", false, true),
            ("**/*", "node_modules/x/a.ts", false, true),
            ("**/*", "src/bower_components/a.ts", false, true),
            ("src/*/a.ts", "src/jspm_packages/a.ts", false, true),
            ("src/node_modules/a.ts", "src/node_modules/a.ts", true, true),
            ("src/*.ts", "src/.a.ts", false, true),
            ("src/?a.ts", "src/.a.ts", false, true),
            ("src/.*/*.ts", "src/.x/a.ts", true, true),
            // An include * never takes the dot of a final .min.js.
            ("src/*.js", "src/a.min.js", false, true),
            ("src/*.min.js", "src/a.min.js", true, true),
            ("src/*/a.js", "src/x.min.js/a.js", true, true),
            // Case-sensitive, as on a case-sensitive file system.
            ("src/*.ts", "Src/a.ts", false, false),
            ("SRC", "src/a.ts", false, false),
        ];
        for &(pattern, path, include, exclude) in cases {
            let matched = |exclude| {
                globs(std::iter::once(pattern), exclude).is_some_and(|g| g.is_match(path))
            };
            assert_eq!(
                matched(false),
                include,
                "include {pattern:?} against {path:?}"
            );
            assert_eq!(
                matched(true),
                exclude,
                "exclude {pattern:?} against {path:?}"
            );
        }
    }

    // An exclude ending in ** removes nested sources from an include.
    #[test]
    fn an_exclude_ending_in_a_recursive_wildcard_covers_nested_folders() {
        let config = Config {
            include: globs(["src"].into_iter(), false),
            exclude: globs(["src/spec/**"].into_iter(), true),
            ..Config::default()
        };
        assert!(config.lists("src/app.ts"));
        assert!(!config.lists("src/spec/test.ts"));
        assert!(!config.lists("src/spec/deep/test.ts"));
    }

    #[test]
    fn active_conditions_follow_manifest_order() {
        let conditions = ["source".into(), "dev".into()];
        for (manifest, expected) in [
            (r#"{"types":"x.d.ts","import":"x.ts"}"#, "x.ts"),
            (r#"{"types":"x.d.ts","development":"x.ts"}"#, "x.ts"),
            (r#"{"types":"x.d.ts"}"#, "x.d.ts"),
            (
                r#"{"import":"normal.ts","source":"source.ts"}"#,
                "normal.ts",
            ),
            (
                r#"{"source":"source.ts","import":"normal.ts"}"#,
                "source.ts",
            ),
            (
                r#"{"default":"normal.ts","source":"source.ts"}"#,
                "normal.ts",
            ),
            (
                r#"{"inactive":"other.ts","dev":{"import":"dev.ts","source":"source.ts"},"source":"source.ts"}"#,
                "dev.ts",
            ),
        ] {
            let value = serde_json::from_str(manifest).unwrap();
            assert_eq!(
                crate::edges::modules::target(&value, &conditions),
                Some(expected)
            );
        }
    }

    #[test]
    fn ets_aliases_select_the_configured_file_and_import_map_stem() {
        let inv = Inventory {
            files: vec![
                File {
                    path: "tsconfig.json".into(),
                    content: br#"{"compilerOptions":{"paths":{"@api":["src/api.ets"],"@lib/*":["src/*.ets"]}}}"#.to_vec(),
                    ..Default::default()
                },
                File {
                    path: "import-map.json".into(),
                    content: br#"{"imports":{"feature":"./src/api.ets"}}"#.to_vec(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let maps = Maps::new(&inv);
        for spec in ["@api", "@lib/api", "feature"] {
            let result = maps.resolve(
                "app.ets",
                Some(Mode::Import),
                spec,
                |key| (key == "src/api").then_some(0),
                |file| (file == "src/api.ets").then_some(1),
                |_, _| Ok(None),
            );
            assert_eq!(
                result.map(|r| r.0),
                Some(usize::from(spec != "feature")),
                "{spec}"
            );
        }
    }

    #[test]
    fn inherited_aliases_choose_exact_then_longest_prefix() {
        let inv = Inventory {
            files: vec![
                File {
                    path: "tsconfig.json".into(),
                    content: br#"{"extends":["./tsconfig.base"],"compilerOptions":{"paths":{"@/shared/foo":["foo.ts"]}}}"#.to_vec(),
                    ..Default::default()
                },
                File {
                    path: "tsconfig.base.json".into(),
                    content: br#"{"compilerOptions":{"baseUrl":"src","paths":{"@/*":["wide/*"],"@/shared/*.view":["other/*"],"@/shared/*":["local/*"]}}}"#.to_vec(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let maps = Maps::new(&inv);
        for (spec, expected, rest) in [
            ("@/shared/foo", "src/foo.ts", ""),
            ("@/shared/bar", "src/local/*", "bar"),
            ("@/shared/page.view", "src/local/*", "page.view"),
            ("@/bar", "src/wide/*", "bar"),
        ] {
            let (_, targets, wildcard) = maps.ts_targets("app.ts", spec).unwrap();
            assert_eq!(targets, &[expected]);
            assert_eq!(wildcard, rest);
        }
    }

    #[test]
    fn non_object_manifests_are_ignored_and_scope_beats_global_imports() {
        let inv = Inventory {
            files: vec![
                File {
                    path: "package.json".into(),
                    content: b"[]".to_vec(),
                    ..Default::default()
                },
                File {
                    path: "import-map.json".into(),
                    content: br#"{
                    "imports": {"feature":"./shared.ts"},
                    "scopes":{"./src/":{"feature":"./src/local.ts"}}
                }"#
                    .to_vec(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let maps = Maps::new(&inv);
        let locate = |path: &str| ["shared", "src/local"].iter().position(|s| *s == path);
        assert_eq!(
            maps.resolve(
                "src/app.ts",
                Some(Mode::Import),
                "feature",
                locate,
                |_| None,
                |_, _| Ok(None)
            )
            .unwrap()
            .0,
            1
        );
        assert_eq!(
            maps.resolve(
                "root.ts",
                Some(Mode::Import),
                "feature",
                locate,
                |_| None,
                |_, _| Ok(None)
            )
            .unwrap()
            .0,
            0
        );
        assert!(maps
            .resolve(
                "src/app.ts",
                Some(Mode::Import),
                "#invalid",
                locate,
                |_| None,
                |_, _| Ok(None)
            )
            .is_none());
    }
    fn inventory(files: &[(&str, &str)]) -> Inventory {
        Inventory {
            files: files
                .iter()
                .map(|(path, content)| File {
                    path: (*path).into(),
                    content: content.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    // The alias target each importer sees for spec, or None.
    fn alias_target(maps: &Maps, path: &str, spec: &str) -> Option<String> {
        let (_, targets, rest) = maps.ts_targets(path, spec)?;
        Some(targets[0].replacen('*', rest, 1))
    }

    #[test]
    fn configs_accept_comments_and_trailing_commas_outside_strings() {
        let source = "\u{feff}{\n  /* block\n  comment */ \"a\": \"http://x/*y*/,}\", // line\n  \"b\": [1, 2,],\n}";
        let value = parse(source.as_bytes()).unwrap();
        assert_eq!(value["a"], "http://x/*y*/,}");
        assert_eq!(value["b"], serde_json::json!([1, 2]));
        for config in [
            "{ /* c */ \"compilerOptions\": { \"paths\": { \"@/*\": [\"src/*\"] } } }",
            "{\n // c\n \"compilerOptions\": { \"paths\": { \"@/*\": [\"src/*\",], }, },\n}",
        ] {
            let maps = Maps::new(&inventory(&[("tsconfig.json", config)]));
            assert_eq!(
                alias_target(&maps, "src/app.ts", "@/lib").as_deref(),
                Some("src/lib"),
                "{config}"
            );
            assert!(maps.failures.is_empty());
        }
    }

    #[test]
    fn unterminated_block_comments_are_not_valid_configs() {
        assert!(parse(br#"{"compilerOptions":{}} /* open"#).is_err());
        assert!(parse(b"{} /* closed */").is_ok());
    }

    #[test]
    fn the_nearest_config_governs_each_source() {
        let package = r#"{"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#;
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.json",
                r#"{"compilerOptions":{"paths":{"@/*":["root/*"],"@root":["root/index.ts"]}}}"#,
            ),
            ("packages/web/tsconfig.json", package),
            ("packages/admin/tsconfig.json", package),
            // A config without aliases inherits nothing from the root.
            ("packages/plain/tsconfig.json", "{}"),
            // TypeScript wins over JavaScript in one directory.
            (
                "packages/web/jsconfig.json",
                r#"{"compilerOptions":{"paths":{"@/*":["js/*"]}}}"#,
            ),
            (
                "apps/js/jsconfig.json",
                r#"{"compilerOptions":{"paths":{"@/*":["./lib/*"]}}}"#,
            ),
        ]));
        for (path, spec, want) in [
            (
                "packages/web/src/app/page.ts",
                "@/lib/format",
                Some("packages/web/src/lib/format"),
            ),
            (
                "packages/admin/src/app/page.ts",
                "@/lib/format",
                Some("packages/admin/src/lib/format"),
            ),
            ("packages/plain/src/app.ts", "@/lib/format", None),
            ("packages/web/src/app/page.ts", "@root", None),
            ("tools/run.ts", "@root", Some("root/index.ts")),
            ("apps/js/main.js", "@/x", Some("apps/js/lib/x")),
            // A sibling with a shared prefix is not inside the package.
            ("packages/web2/main.ts", "@/x", Some("root/x")),
        ] {
            assert_eq!(
                alias_target(&maps, path, spec).as_deref(),
                want,
                "{path} {spec}"
            );
        }
        let locate = |file: &str| (file == "apps/js/lib/x").then_some(7);
        assert_eq!(
            maps.resolve(
                "apps/js/main.js",
                None,
                "@/x",
                locate,
                |_| None,
                |_, _| Ok(None)
            ),
            Some((7, 0.9, "JS/TS path alias resolved through jsconfig.json"))
        );
    }

    #[test]
    fn package_conditions_use_the_importing_typescript_project() {
        let inv = crate::inventory::fixture_bytes(&[
            (
                "tsconfig.json",
                br#"{"compilerOptions":{"customConditions":["source"]}}"#,
            ),
            (
                "package.json",
                br##"{"imports":{"#api":{"source":"./src.ts","default":"./dist.ts"}}}"##,
            ),
            (
                "lib/package.json",
                br#"{"name":"lib","exports":{"source":"./src.ts","import":"./dist.ts"}}"#,
            ),
            ("lib/src.ts", b"export function run() {}"),
            ("lib/dist.ts", b"export function run() {}"),
            ("src.ts", b"export function local() {}"),
            ("dist.ts", b"export function local() {}"),
            ("main.ts", b"import 'lib'"),
            ("app/tsconfig.json", br#"{}"#),
            ("app/main.ts", b"import 'lib'"),
            ("app/main.js", b"import 'lib'"),
            (
                "app/sub/tsconfig.json",
                br#"{"extends":"../../tsconfig.json"}"#,
            ),
            ("app/sub/main.tsx", b"import 'lib'"),
            (
                "solution/tsconfig.json",
                br#"{"files":[],"references":[{"path":"./tsconfig.app.json"}]}"#,
            ),
            (
                "solution/tsconfig.app.json",
                br#"{"extends":"../tsconfig.json","compilerOptions":{"customConditions":[]},"include":["src"]}"#,
            ),
            ("solution/src/main.mts", b"import 'lib'"),
        ]);
        let modules = crate::edges::modules::Modules::new(&inv);
        for (path, branch) in [
            ("main.ts", "src"),
            ("app/main.ts", "dist"),
            ("app/main.js", "src"),
            ("app/sub/main.tsx", "src"),
            ("solution/src/main.mts", "dist"),
        ] {
            for (spec, prefix) in [("lib", "lib/"), ("#api", "")] {
                let result = modules
                    .resolve(path, spec)
                    .map(|(i, _, _)| &inv.files[i].path);
                assert_eq!(
                    result,
                    Some(&format!("{prefix}{branch}.ts")),
                    "{path} {spec}"
                );
            }
        }
    }

    #[test]
    fn project_conditions_stop_inactive_and_blocked_targets() {
        let inv = crate::inventory::fixture_bytes(&[
            ("tsconfig.json", br##"{"compilerOptions":{"customConditions":["source"],"paths":{"#*":["fallback.ts"]}}}"##),
            // The configured file is absent. An inactive or null condition
            // must not fall through to a package wildcard or index.
            ("app/package.json", br##"{"imports":{
                "#only":{"source":"./src.ts"},
                "#blocked":{"source":null,"import":"./dist.ts"},
                "#nested":{"source":{"other":"./src.ts"},"default":"./dist.ts"},
                "#none":{"red":"./src.ts","green":"./dist.ts"},
                "#*":"./dist.ts"
            }}"##),
            ("app/src.ts", b""),
            ("app/dist.ts", b""),
            ("app/main.ts", b""),
            ("app/plain/tsconfig.json", br#"{"extends":"../../tsconfig.json","compilerOptions":{"customConditions":[]}}"#),
            ("app/plain/main.ts", b""),
            ("lib/package.json", br#"{"name":"lib","exports":{
                ".":{"source":"./src.ts"},
                "./blocked":{"source":null,"import":"./dist.ts"},
                "./*":"./dist.ts"
            }}"#),
            ("lib/src.ts", b""),
            ("lib/dist.ts", b""),
            ("lib/index.ts", b""),
            ("lib/blocked.ts", b""),
        ]);
        let modules = crate::edges::modules::Modules::new(&inv);
        let active = "app/main.ts";
        let cleared = "app/plain/main.ts";
        for (path, spec, expected) in [
            (active, "#only", Some("app/src.ts")),
            (cleared, "#only", None),
            (active, "#none", None),
            (active, "#blocked", None),
            (cleared, "#blocked", Some("app/dist.ts")),
            (active, "#nested", Some("app/dist.ts")),
            (active, "#other", Some("app/dist.ts")),
            (active, "lib", Some("lib/src.ts")),
            (cleared, "lib", None),
            (active, "lib/blocked", None),
            (cleared, "lib/blocked", Some("lib/dist.ts")),
        ] {
            let found = modules
                .resolve(path, spec)
                .map(|(i, _, _)| inv.files[i].path.as_str());
            assert_eq!(found, expected, "{path} {spec}");
        }
    }

    #[test]
    fn typescript_import_maps_precede_paths_and_missing_maps_fall_through() {
        let inv = crate::inventory::fixture_bytes(&[
            (
                "tsconfig.json",
                br#"{"compilerOptions":{"paths":{"alias":["path.ts"],"missing":["path.ts"]}}}"#,
            ),
            (
                "import-map.json",
                br#"{
                "imports":{"alias":"./map.ts","missing":"./absent.ts","pkg":"./map.ts"},
                "scopes":{"./app/":{"alias":"./scoped.ts"}}
            }"#,
            ),
            ("main.ts", b""),
            ("app/main.ts", b""),
            ("app/main.js", b""),
            (
                "pkg/package.json",
                br#"{"name":"pkg","exports":"./index.ts"}"#,
            ),
            ("pkg/index.ts", b""),
            ("plain/tsconfig.json", b"{}"),
            ("plain/main.ts", b""),
            (
                "override/tsconfig.json",
                br#"{"compilerOptions":{"paths":{"pkg":["../path.ts"]}}}"#,
            ),
            ("override/main.ts", b""),
            ("path.ts", b""),
            ("map.ts", b""),
            ("scoped.ts", b""),
        ]);
        let modules = crate::edges::modules::Modules::new(&inv);
        for (path, spec, want) in [
            ("main.ts", "alias", "map.ts"),
            ("app/main.ts", "alias", "scoped.ts"),
            ("app/main.js", "alias", "scoped.ts"),
            ("app/main.ts", "missing", "path.ts"),
            ("plain/main.ts", "pkg", "map.ts"),
            ("main.ts", "pkg", "map.ts"),
            ("override/main.ts", "pkg", "map.ts"),
            ("app/main.js", "pkg", "pkg/index.ts"),
        ] {
            let resolved = modules
                .resolve(path, spec)
                .map(|r| inv.files[r.0].path.as_str());
            assert_eq!(resolved, Some(want), "{path} {spec}");
        }
    }

    #[test]
    fn typescript_static_mode_follows_inherited_project_and_nearest_package() {
        let inv = crate::inventory::fixture_bytes(&[
            (
                "tsconfig.json",
                br#"{"compilerOptions":{"module":"NodeNext"}}"#,
            ),
            (
                "package.json",
                br##"{"type":"module","imports":{"#via":"lib"}}"##,
            ),
            ("main.ts", b""),
            ("main.cts", b""),
            ("app/tsconfig.json", br#"{"extends":"../tsconfig.json"}"#),
            ("app/package.json", br##"{"imports":{"#via":"lib"}}"##),
            ("app/main.tsx", b""),
            ("app/main.mts", b""),
            (
                "app/sub/tsconfig.json",
                br#"{"compilerOptions":{"moduleResolution":"node16"}}"#,
            ),
            ("app/sub/main.ts", b""),
            (
                "app/other/tsconfig.json",
                br#"{"extends":"../tsconfig.json","compilerOptions":{"module":"ESNext"}}"#,
            ),
            ("app/other/main.ts", b""),
            (
                "legacy/tsconfig.json",
                br#"{"compilerOptions":{"module":"commonjs"}}"#,
            ),
            ("legacy/main.ts", b""),
            ("legacy/main.tsx", b""),
            (
                "lib/package.json",
                br#"{"name":"lib","exports":{"import":"./esm.mts","require":"./common.cts"}}"#,
            ),
            ("lib/esm.mts", b""),
            ("lib/common.cts", b""),
        ]);
        let modules = crate::edges::modules::Modules::new(&inv);
        for (path, want) in [
            ("main.ts", "lib/esm.mts"),
            ("main.cts", "lib/common.cts"),
            ("app/main.tsx", "lib/common.cts"),
            ("app/main.mts", "lib/esm.mts"),
            ("app/sub/main.ts", "lib/common.cts"),
            ("app/other/main.ts", "lib/esm.mts"),
            ("legacy/main.ts", "lib/esm.mts"),
            ("legacy/main.tsx", "lib/esm.mts"),
        ] {
            for spec in ["lib", "#via"] {
                let resolved = modules
                    .resolve(path, spec)
                    .map(|r| inv.files[r.0].path.as_str());
                assert_eq!(resolved, Some(want), "{path} {spec}");
            }
        }
    }

    #[test]
    fn typescript_absent_exports_allow_index_but_selected_null_blocks_it() {
        let inv = crate::inventory::fixture_bytes(&[
            ("main.ts", b""),
            ("main.js", b""),
            (
                "tsconfig.json",
                br#"{"compilerOptions":{"baseUrl":"fallback"}}"#,
            ),
            ("open/package.json", br#"{"name":"open","exports":null}"#),
            ("open/index.ts", b""),
            (
                "closed/package.json",
                br#"{"name":"closed","exports":{".":{"import":null,"default":"./index.ts"}}}"#,
            ),
            ("closed/index.ts", b""),
            ("fallback/closed.ts", b""),
        ]);
        let modules = crate::edges::modules::Modules::new(&inv);
        for path in ["main.ts", "main.js"] {
            let resolved = modules
                .resolve(path, "open")
                .map(|r| inv.files[r.0].path.as_str());
            assert_eq!(resolved, Some("open/index.ts"), "{path}");
        }
        assert_eq!(modules.resolve("main.ts", "closed"), None);
    }

    #[test]
    fn typescript_build_settings_only_reject_conflicting_package_entries() {
        let inv = crate::inventory::fixture_bytes(&[
            ("app/main.ts", b""),
            ("app/tsconfig.json", br#"{"compilerOptions":{"outDir":"build","rootDir":"src"}}"#),
            ("app/package.json", br##"{"imports":{"#part":"lib/part","#actual":"lib/actual"}}"##),
            ("base.json", br#"{"compilerOptions":{"rootDir":"${configDir}/code","outDir":"${configDir}/old"}}"#),
            ("lib/tsconfig.json", br#"{"extends":"../base.json","exclude":[],
                "compilerOptions":{"outDir":"./generated/esm"}}"#),
            ("lib/package.json", br#"{"name":"lib","exports":{
                ".":"./generated/esm/index.js",
                "./part":"./generated/esm/parts/blue.js",
                "./other":"./lib/other.js",
                "./prefix":"./generated/esm-extra/prefix.js",
                "./old":"./old/old.js",
                "./absent":"./generated/esm/absent.js",
                "./empty":"./generated/esm/.js",
                "./parent":"./generated/esm/...js",
                "./actual":"./generated/esm/actual.js"
            }}"#),
            ("lib/code/index.ts", b""),
            ("lib/src/index.ts", b""),
            ("lib/code/parts/blue.tsx", b""),
            ("lib/code/other.ts", b""),
            ("lib/src/other.ts", b""),
            ("lib/code/prefix.ts", b""),
            ("lib/code/old.ts", b""),
            ("lib/src/absent.ts", b""),
            ("lib/code/actual.ts", b""),
            ("lib/generated/esm/actual.js", b""),
            ("lib/code.ts", b""),
            ("lib.ts", b""),
            ("flat/tsconfig.json", br#"{"compilerOptions":{"outDir":"dist","rootDir":"."}}"#),
            ("flat/package.json", br#"{"name":"flat","exports":"./dist/index.js"}"#),
            ("flat/src/index.ts", b""),
            ("flat/index.ts", b""),
            ("partial/tsconfig.json", br#"{"compilerOptions":{"outDir":"generated"}}"#),
            ("partial/package.json", br#"{"name":"partial","exports":{".":"./generated/index.js","./part":"./lib/part.js"}}"#),
            ("partial/src/index.ts", b""),
            ("partial/src/part.ts", b""),
            ("outside/tsconfig.json", br#"{"compilerOptions":{"outDir":"dist","rootDir":"../outside-other"}}"#),
            ("outside/package.json", br#"{"name":"outside","exports":"./dist/index.js"}"#),
            ("outside/src/index.ts", b""),
            ("outside-other/index.ts", b""),
            ("invalid/tsconfig.json", br#"{"compilerOptions":{"outDir":"/invalid/dist"}}"#),
            ("invalid/package.json", br#"{"name":"invalid","exports":"./dist/index.js"}"#),
            ("invalid/src/index.ts", b""),
            ("generated/tsconfig.json", br#"{"compilerOptions":{"outDir":"generated","rootDir":"code"}}"#),
            ("generated/package.json", br#"{"name":"generated","exports":"./generated/index.js"}"#),
            ("generated/code/index.ts", b""),
            ("redirect/tsconfig.json", br#"{"compilerOptions":{"outDir":"dist","rootDir":"code"}}"#),
            ("redirect/package.json", br#"{"name":"redirect","exports":"./dist/index.js"}"#),
            ("redirect/index.ts", b""),
            ("redirect/code/index.ts", b""),
        ]);
        let modules = crate::edges::modules::Modules::new(&inv);
        let resolve = |spec: &str| {
            modules
                .resolve("app/main.ts", spec)
                .map(|r| inv.files[r.0].path.as_str())
        };
        for (spec, expected) in [
            ("lib/actual", "lib/generated/esm/actual.js"),
            ("#actual", "lib/generated/esm/actual.js"),
            ("flat", "flat/index.ts"),
            ("partial", "partial/src/index.ts"),
        ] {
            assert_eq!(resolve(spec), Some(expected), "{spec}");
        }
        for spec in [
            "lib",
            "lib/part",
            "#part",
            "generated",
            "redirect",
            "lib/other",
            "lib/prefix",
            "lib/old",
            "lib/absent",
            "lib/empty",
            "lib/parent",
            "partial/part",
            "outside",
            "invalid",
        ] {
            assert_eq!(resolve(spec), None, "{spec}");
        }
    }

    #[test]
    fn typescript_omitted_entry_uses_only_workspace_conventions() {
        let inv = crate::inventory::fixture_bytes(&[
            ("app/main.ts", b""),
            (
                "root/package.json",
                br#"{"name":"root","exports":"./dist/index.js"}"#,
            ),
            ("root/index.ts", b""),
            (
                "out/package.json",
                br#"{"name":"out","exports":"./out/index.js"}"#,
            ),
            ("out/src/index.ts", b""),
            (
                "entry/package.json",
                br#"{"name":"entry","exports":{".":"./dist/main.js","./alias":"./dist/main.js"}}"#,
            ),
            ("entry/src/index.ts", b""),
            (
                "exact/package.json",
                br#"{"name":"exact","exports":"./dist/main.js"}"#,
            ),
            ("exact/src/index.ts", b""),
            ("exact/src/main.ts", b""),
            (
                "both/package.json",
                br#"{"name":"both","exports":"./dist/index.js"}"#,
            ),
            ("both/index.ts", b""),
            ("both/src/index.ts", b""),
            (
                "ambiguous/package.json",
                br#"{"name":"ambiguous","exports":"./dist/index.js"}"#,
            ),
            ("ambiguous/index.ts", b""),
            ("ambiguous/index.tsx", b""),
            ("ambiguous/src/index.ts", b""),
            (
                "mainonly/package.json",
                br#"{"name":"mainonly","exports":"./dist/main.js"}"#,
            ),
            ("mainonly/src/main.ts", b""),
            (
                "unknown/package.json",
                br#"{"name":"unknown","exports":"./dist/unrelated.js"}"#,
            ),
            ("unknown/src/index.ts", b""),
            ("unknown/index.ts", b""),
        ]);
        let modules = crate::edges::modules::Modules::new(&inv);
        for (spec, expected) in [
            ("root", Some("root/index.ts")),
            ("out", Some("out/src/index.ts")),
            ("entry", Some("entry/src/index.ts")),
            ("exact", Some("exact/src/index.ts")),
            ("both", Some("both/index.ts")),
            ("ambiguous", None),
            ("mainonly", None),
            ("entry/alias", None),
            ("unknown", None),
        ] {
            let found = modules
                .resolve("app/main.ts", spec)
                .map(|r| inv.files[r.0].path.as_str());
            assert_eq!(found, expected, "{spec}");
        }
    }

    #[test]
    fn typescript_workspace_mirrors_require_one_matching_active_entry() {
        let inv = crate::inventory::fixture_bytes(&[
            (
                "app/tsconfig.json",
                br#"{"compilerOptions":{"customConditions":["source"]}}"#,
            ),
            (
                "app/package.json",
                br##"{"imports":{"#feature":"lib/features/red"}}"##,
            ),
            ("app/main.ts", b""),
            (
                "lib/package.json",
                br#"{"name":"lib","exports":{
                "./features/*":"./dist/esm/features/*/index.mjs",
                "./present":{"source":"./build/present.js","import":"./actual.ts"},
                "./closed":{"source":"./lib/closed.js","import":null},
                "./inactive":{"other":"./esm/inactive.js"},
                "./ambiguous":"./lib/ambiguous.js",
                "./renamed":"./lib/other.js",
                "./private":"./dist/private/internal.js",
                "./directory":"./build/directory.js"
            }}"#,
            ),
            ("lib/src/features/red/index.tsx", b""),
            ("lib/actual.ts", b""),
            ("lib/src/present.ts", b""),
            ("lib/src/closed.ts", b""),
            ("lib/src/inactive.ts", b""),
            ("lib/src/ambiguous.ts", b""),
            ("lib/src/ambiguous.tsx", b""),
            ("lib/src/renamed.ts", b""),
            ("lib/src/other.ts", b""),
            ("lib/src/private.ts", b""),
            ("lib/src/directory/index.ts", b""),
            ("lib/src/unlisted.ts", b""),
        ]);
        let modules = crate::edges::modules::Modules::new(&inv);
        let resolve = |spec: &str| {
            modules
                .resolve("app/main.ts", spec)
                .map(|r| inv.files[r.0].path.as_str())
        };
        for spec in ["lib/features/red", "#feature"] {
            assert_eq!(
                resolve(spec),
                Some("lib/src/features/red/index.tsx"),
                "{spec}"
            );
        }
        assert_eq!(resolve("lib/present"), Some("lib/actual.ts"));
        for spec in [
            "lib/closed",
            "lib/inactive",
            "lib/ambiguous",
            "lib/renamed",
            "lib/private",
            "lib/directory",
            "lib/unlisted",
        ] {
            assert_eq!(resolve(spec), None, "{spec}");
        }
    }

    #[test]
    fn typescript_missing_targets_try_only_other_active_branches_of_the_same_key() {
        let inv = crate::inventory::fixture_bytes(&[
            ("app/main.ts", b""),
            ("app/main.cts", b""),
            (
                "app/tsconfig.json",
                br#"{"compilerOptions":{"customConditions":["source"],"baseUrl":"shadow"}}"#,
            ),
            (
                "app/package.json",
                br##"{"imports":{
                "#local":{"source":"./absent.ts","import":"./built.ts"},
                "#file":{"source":"./missing.js","import":"./built.ts"},
                "#alias/*":"lib/parts/*",
                "#blocked":{"source":null,"import":"./built.ts"}
            }}"##,
            ),
            ("app/built.ts", b""),
            ("app/absent.js", b""),
            ("app/missing/index.ts", b""),
            ("app/shadow/lib/closed.ts", b""),
            (
                "lib/package.json",
                br#"{"name":"lib","exports":{
                ".":{"source":{"import":"./missing.ts"},"import":"./esm.ts","require":"./cjs.ts"},
                "./parts/*":{"source":"./missing/*.ts","import":"./fallback/*.ts"},
                "./parts/closed":{"source":"./missing.ts","import":null,"default":"./esm.ts"},
                "./closed":{"source":"./missing.ts","development":"./esm.ts"},
                "./array":{"source":["./missing.ts","./esm.ts"]},
                "./empty":{"source":["./missing.ts"],"import":"./esm.ts"},
                "./directory":{"source":"./missing.js","import":"./esm.ts"},
                "./actual":{"source":"./dist/actual.js","import":"./esm.ts"},
                "./stopped":{"source":"./dist/stopped.js","import":null},
                "./sub":"./dist/sub.js",
                "./other":"./dist/mismatch.js"
            }}"#,
            ),
            ("lib/index.ts", b""),
            ("lib/esm.ts", b""),
            ("lib/cjs.ts", b""),
            ("lib/src/missing.ts", b""),
            ("lib/src/sub.ts", b""),
            ("lib/src/other.ts", b""),
            ("lib/missing/index.ts", b""),
            ("lib/src/actual.ts", b""),
            ("lib/src/stopped.ts", b""),
            ("lib/unlisted.ts", b""),
            ("lib/fallback/red.ts", b""),
            ("lib/fallback/closed.ts", b""),
        ]);
        let modules = crate::edges::modules::Modules::new(&inv);
        let resolve = |path: &str, spec: &str| {
            modules
                .resolve(path, spec)
                .map(|r| inv.files[r.0].path.as_str())
        };
        assert_eq!(resolve("app/main.cts", "lib"), Some("lib/cjs.ts"));
        for (spec, expected) in [
            ("lib", "lib/esm.ts"),
            ("#local", "app/built.ts"),
            ("#file", "app/built.ts"),
            ("lib/directory", "lib/esm.ts"),
            ("lib/empty", "lib/esm.ts"),
            ("lib/actual", "lib/esm.ts"),
            ("#alias/red", "lib/fallback/red.ts"),
            ("lib/parts/red", "lib/fallback/red.ts"),
            ("lib/array", "lib/esm.ts"),
            ("lib/sub", "lib/src/sub.ts"),
        ] {
            assert_eq!(resolve("app/main.ts", spec), Some(expected), "{spec}");
        }
        for spec in [
            "#blocked",
            "#alias/closed",
            "lib/parts/closed",
            "lib/closed",
            "lib/other",
            "lib/unlisted",
            "lib/stopped",
        ] {
            assert_eq!(resolve("app/main.ts", spec), None, "{spec}");
        }
    }

    #[test]
    fn typescript_paths_precede_active_inactive_and_null_package_targets() {
        let inv = crate::inventory::fixture_bytes(&[
            (
                "tsconfig.json",
                br##"{"compilerOptions":{"customConditions":["source"],"paths":{
                "#*":["missing.ts","fallback.ts"],"lib/*":["fallback.ts"],
                "lib/missing":["absent.ts"],"lib":["fallback.ts"]
            }}}"##,
            ),
            ("fallback.ts", b""),
            (
                "app/package.json",
                br##"{"imports":{
                "#active":{"source":"./local.ts"},
                "#none":{"other":"./local.ts"},
                "#blocked":{"source":null,"import":"./local.ts"}
            }}"##,
            ),
            ("app/local.ts", b""),
            ("app/main.ts", b""),
            ("app/main.cts", b""),
            ("app/main.js", b""),
            (
                "lib/package.json",
                br#"{"name":"lib","exports":{
                ".":{"source":"./direct.ts"},"./inactive":{"other":"./direct.ts"},
                "./blocked":null,"./missing":{"source":"./direct.ts"}
            }}"#,
            ),
            ("lib/direct.ts", b""),
        ]);
        let modules = crate::edges::modules::Modules::new(&inv);
        let target = |path, spec| {
            modules
                .resolve(path, spec)
                .map(|(i, _, _)| inv.files[i].path.as_str())
        };
        for path in ["app/main.ts", "app/main.cts"] {
            for spec in [
                "#active",
                "#none",
                "#blocked",
                "lib",
                "lib/inactive",
                "lib/blocked",
            ] {
                assert_eq!(target(path, spec), Some("fallback.ts"), "{path} {spec}");
            }
            assert_eq!(target(path, "lib/missing"), Some("lib/direct.ts"));
        }
        assert_eq!(target("app/main.js", "lib"), Some("lib/direct.ts"));
    }

    #[test]
    fn typescript_loader_mode_and_package_fallbacks_are_independent() {
        let inv = crate::inventory::fixture_bytes(&[
            (
                "package.json",
                br##"{"imports":{
                "#via":"lib/dual", "#dead":{"require":null,"types":"./typed.ts"},
                "#typed":{"types":"./typed.ts"},"#unused":{"red":"./typed.ts"}
            }}"##,
            ),
            ("typed.ts", b""),
            ("main.mts", b""),
            ("main.cts", b""),
            (
                "cleared/tsconfig.json",
                br#"{"compilerOptions":{"customConditions":[]}}"#,
            ),
            ("cleared/main.ts", b""),
            (
                "lib/package.json",
                br#"{"name":"lib","exports":{
                "./dual":{"types":"./typed.ts","require":"./common.cts","import":"./esm.mts"},
                "./only":{"require":"./common.cts"},
                "./typed":{"types":"./typed.ts","require":"./common.cts"},
                "./module":{"module":"./esm.mts"},"./browser":{"browser":"./esm.mts"},
                "./none":{"other":"./esm.mts"}
            }}"#,
            ),
            ("lib/typed.ts", b""),
            ("lib/esm.mts", b""),
            ("lib/common.cts", b""),
        ]);
        let modules = crate::edges::modules::Modules::new(&inv);
        let target = |path, spec| {
            modules
                .resolve(path, spec)
                .map(|(i, _, _)| inv.files[i].path.as_str())
        };
        for spec in ["lib/dual", "#via"] {
            assert_eq!(target("main.mts", spec), Some("lib/esm.mts"));
            assert_eq!(target("main.cts", spec), Some("lib/common.cts"));
        }
        assert_eq!(target("main.cts", "lib/only"), Some("lib/common.cts"));
        assert_eq!(target("main.mts", "lib/only"), None);
        assert_eq!(target("main.cts", "#dead"), None);
        assert_eq!(target("main.cts", "lib/typed"), Some("lib/common.cts"));
        assert_eq!(target("main.mts", "lib/typed"), Some("lib/typed.ts"));
        assert_eq!(target("cleared/main.ts", "#typed"), Some("typed.ts"));
        for spec in ["lib/module", "lib/browser"] {
            assert_eq!(target("main.mts", spec), Some("lib/esm.mts"));
            assert_eq!(target("cleared/main.ts", spec), None);
        }
        for spec in ["lib/none", "#unused"] {
            assert_eq!(target("main.mts", spec), None);
        }
    }

    #[test]
    fn private_workspace_aliases_use_the_importers_export_conditions() {
        let inv = crate::inventory::fixture_bytes(&[
            (
                "app/package.json",
                br##"{"imports":{
                "#via":{"source":"@local/lib","import":"./default.ts"},
                "#part/*":"@local/lib/*",
                "#cycle":"#cycle",
                "#escape":"@local/lib/../app/default.ts"
            }}"##,
            ),
            (
                "app/tsconfig.json",
                br#"{"compilerOptions":{"customConditions":["source"]}}"#,
            ),
            ("app/main.ts", b""),
            ("app/default.ts", b""),
            ("app/plain/tsconfig.json", br#"{}"#),
            ("app/plain/main.ts", b""),
            (
                "lib/package.json",
                br#"{"name":"@local/lib","exports":{
                ".":{"source":"./src.ts","import":"./dist.ts"},
                "./part":{"source":"./src.ts","default":"./dist.ts"}
            }}"#,
            ),
            ("lib/src.ts", b""),
            ("lib/dist.ts", b""),
        ]);
        let modules = crate::edges::modules::Modules::new(&inv);
        let target = |path, spec| {
            modules
                .resolve(path, spec)
                .map(|(i, _, _)| inv.files[i].path.as_str())
        };
        assert_eq!(target("app/main.ts", "#via"), Some("lib/src.ts"));
        assert_eq!(target("app/plain/main.ts", "#via"), Some("app/default.ts"));
        assert_eq!(target("app/main.ts", "#part/part"), Some("lib/src.ts"));
        assert_eq!(
            target("app/plain/main.ts", "#part/part"),
            Some("lib/dist.ts")
        );
        assert_eq!(target("app/main.ts", "#cycle"), None);
        assert_eq!(target("app/main.ts", "#escape"), None);
    }

    #[test]
    fn package_private_targets_stay_in_the_nearest_package() {
        let inv = crate::inventory::fixture_bytes(&[
            ("package.json", br##"{"imports":{"#api":"./root.ts"}}"##),
            ("root.ts", b"export function root() {}"),
            ("pkg/package.json", br##"{"imports":{"#api/*":"./api/*.js","#escape":"./../root.ts","#other":"other"}}"##),
            ("pkg/api/read.ts", b"export function read() {}"),
            ("pkg/other.ts", b"export function other() {}"),
            ("pkg/src/main.ts", b"import '#api/read'"),
            ("pkg/src/main.js", b"import '#api'"),
            ("pkg/empty/package.json", b"{}"),
            ("pkg/empty/main.ts", b"import '#api/read'"),
            ("pkg/broken/package.json", b"{"),
            ("pkg/broken/main.ts", b"import '#api/read'"),
        ]);
        let modules = crate::edges::modules::Modules::new(&inv);
        let target = |path, spec| {
            modules
                .resolve(path, spec)
                .map(|(i, _, _)| inv.files[i].path.as_str())
        };
        assert_eq!(
            target("pkg/src/main.ts", "#api/read"),
            Some("pkg/api/read.ts")
        );
        assert_eq!(target("pkg/src/main.js", "#api"), Some("root.ts"));
        for spec in ["#api", "#escape", "#other"] {
            assert_eq!(target("pkg/src/main.ts", spec), None, "{spec}");
        }
        for path in ["pkg/empty/main.ts", "pkg/broken/main.ts"] {
            assert_eq!(target(path, "#api/read"), None, "{path}");
        }
    }

    #[test]
    fn config_dir_names_the_extending_config() {
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.base.json",
                r#"{"compilerOptions":{"baseUrl":"${configDir}","paths":{"@/*":["${configDir}/src/*"],"@shared":["shared/index.ts"]}}}"#,
            ),
            (
                "packages/web/tsconfig.json",
                r#"{"extends":"../../tsconfig.base.json"}"#,
            ),
            (
                "packages/admin/tsconfig.json",
                r#"{"extends":"../../tsconfig.base"}"#,
            ),
        ]));
        for package in ["web", "admin"] {
            let path = format!("packages/{package}/src/app.ts");
            assert_eq!(
                alias_target(&maps, &path, "@/lib"),
                Some(format!("packages/{package}/src/lib"))
            );
            // baseUrl expands too, and targets resolve against it.
            assert_eq!(
                alias_target(&maps, &path, "@shared"),
                Some(format!("packages/{package}/shared/index.ts"))
            );
        }
    }

    #[test]
    fn a_root_project_including_the_current_directory_lists_every_source() {
        let solution = r#"{"files":[],"references":[{"path":"./tsconfig.app.json"}]}"#;
        for include in [r#"["."]"#, r#"["./"]"#, r#"["${configDir}"]"#, r#"["src"]"#] {
            let project = format!(
                r#"{{"include":{include},"compilerOptions":{{"paths":{{"@/*":["./src/*"]}}}}}}"#
            );
            let maps = Maps::new(&inventory(&[
                ("tsconfig.json", solution),
                ("tsconfig.app.json", &project),
            ]));
            assert_eq!(
                alias_target(&maps, "src/app/page.ts", "@/x").as_deref(),
                Some("src/x"),
                "{include}"
            );
        }
        // A pattern outside the repository still lists nothing.
        let maps = Maps::new(&inventory(&[
            ("tsconfig.json", solution),
            (
                "tsconfig.app.json",
                r#"{"include":["../elsewhere"],"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#,
            ),
        ]));
        assert_eq!(alias_target(&maps, "src/app/page.ts", "@/x"), None);
    }

    #[test]
    fn nested_solutions_lead_to_the_project_that_lists_the_source() {
        let project = r#"{"include":["src"],"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#;
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.json",
                r#"{"files":[],"references":[{"path":"./tsconfig.build.json"}]}"#,
            ),
            (
                "tsconfig.build.json",
                r#"{"files":[],"references":[{"path":"./packages/web/tsconfig.app.json"},{"path":"./tsconfig.json"}]}"#,
            ),
            ("packages/web/tsconfig.app.json", project),
        ]));
        assert_eq!(
            alias_target(&maps, "packages/web/src/a.ts", "@/x").as_deref(),
            Some("packages/web/src/x")
        );
        // The cycle back to the root ends, and a source no project lists
        // gets no alias.
        assert_eq!(alias_target(&maps, "packages/api/src/a.ts", "@/x"), None);
    }

    #[test]
    fn solution_configs_defer_to_the_referenced_project() {
        let project = r#"{"compilerOptions":{"composite":true,"paths":{"@/*":["./src/*"]}}}"#;
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.json",
                r#"{"files":[],"references":[{"path":"./packages/web"},{"path":"./packages/admin/tsconfig.app.json"},{"path":"../outside"}]}"#,
            ),
            ("packages/web/tsconfig.json", project),
            ("packages/admin/tsconfig.app.json", project),
            (
                "packages/admin/tsconfig.spec.json",
                r#"{"compilerOptions":{"paths":{"@/*":["./spec/*"]}}}"#,
            ),
        ]));
        assert_eq!(
            alias_target(&maps, "packages/web/src/a.ts", "@/x").as_deref(),
            Some("packages/web/src/x")
        );
        assert_eq!(
            alias_target(&maps, "packages/admin/src/a.ts", "@/x").as_deref(),
            Some("packages/admin/src/x")
        );
        assert_eq!(alias_target(&maps, "other/a.ts", "@/x"), None);
        // A config that includes sources keeps them even with references.
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.json",
                r#"{"references":[{"path":"./lib"}],"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#,
            ),
            ("lib/tsconfig.json", "{"),
        ]));
        assert_eq!(
            alias_target(&maps, "src/a.ts", "@/x").as_deref(),
            Some("src/x")
        );
        // Inherited files and include count: a root with "files": [] whose
        // base includes sources keeps them, while one inheriting "files": []
        // and no include is a solution.
        let lib = r#"{"include":["src/lib"],"compilerOptions":{"paths":{"@/*":["./other/*"]}}}"#;
        for (base, root, expected) in [
            (
                r#"{"include":["src"]}"#,
                r#"{"extends":"./tsconfig.base.json","files":[],"references":[{"path":"./tsconfig.lib.json"}],"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#,
                "src/x",
            ),
            (
                r#"{}"#,
                r#"{"extends":"./tsconfig.base.json","files":[],"references":[{"path":"./tsconfig.lib.json"}],"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#,
                "other/x",
            ),
            (
                r#"{"files":[]}"#,
                r#"{"extends":"./tsconfig.base.json","references":[{"path":"./tsconfig.lib.json"}],"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#,
                "other/x",
            ),
        ] {
            let maps = Maps::new(&inventory(&[
                ("tsconfig.json", root),
                ("tsconfig.base.json", base),
                ("tsconfig.lib.json", lib),
            ]));
            assert_eq!(
                alias_target(&maps, "src/lib/a.ts", "@/x").as_deref(),
                Some(expected),
                "{base}"
            );
        }
        // Sibling projects in one folder split sources by files, include and
        // exclude, whatever the order of the references.
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.json",
                r#"{"files":[],"references":[{"path":"./tsconfig.node.json"},{"path":"./tsconfig.app.json"},{"path":"./tsconfig.spec.json"}]}"#,
            ),
            (
                "tsconfig.node.json",
                r#"{"files":["vite.config.ts"],"compilerOptions":{"paths":{"@/*":["./node/*"]}}}"#,
            ),
            (
                "tsconfig.app.json",
                r#"{"include":["src"],"exclude":["src/**/*.spec.ts"],"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#,
            ),
            (
                "tsconfig.spec.json",
                r#"{"extends":"./tsconfig.app.json","include":["src/**/*.spec.ts"],"exclude":[],"compilerOptions":{"paths":{"@/*":["./spec/*"]}}}"#,
            ),
        ]));
        for (path, want) in [
            ("vite.config.ts", Some("node/x")),
            ("src/main.ts", Some("src/x")),
            ("src/deep/view.tsx", Some("src/x")),
            ("src/main.spec.ts", Some("spec/x")),
            ("scripts/tool.ts", None),
        ] {
            assert_eq!(alias_target(&maps, path, "@/x").as_deref(), want, "{path}");
        }
        // A nested solution config may reference the repository-root project.
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.json",
                r#"{"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#,
            ),
            (
                "apps/web/tsconfig.json",
                r#"{"files":[],"references":[{"path":"../.."},{"path":"../../.."}]}"#,
            ),
        ]));
        assert_eq!(
            alias_target(&maps, "apps/web/main.ts", "@/x").as_deref(),
            Some("src/x")
        );
        // Reference cycles end.
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.json",
                r#"{"files":[],"references":[{"path":"./a.json"}]}"#,
            ),
            (
                "a.json",
                r#"{"files":[],"references":[{"path":"./tsconfig.json"}]}"#,
            ),
        ]));
        assert_eq!(alias_target(&maps, "src/a.ts", "@/x"), None);
    }

    #[test]
    fn unreadable_configs_are_named_once_when_a_source_uses_them() {
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.json",
                r#"{"extends":"./base.json","compilerOptions":{"paths":{"@/*":["src/*"]}}}"#,
            ),
            ("base.json", "{ \"compilerOptions\": "),
            ("fixtures/broken/tsconfig.json", "{"),
            ("packages/web/tsconfig.json", "not json"),
            ("packages/web/src/a.ts", ""),
            ("packages/web/src/b.ts", ""),
            ("src/main.ts", ""),
        ]));
        let named: Vec<_> = maps.failures.iter().map(|f| f.file_path.as_str()).collect();
        assert_eq!(named, ["base.json", "packages/web/tsconfig.json"]);
        assert!(maps.failures.iter().all(|f| f.code == "E_TSCONFIG_PARSE"
            && f.effect_scope == "snapshot"
            && f.detail.contains("line 1")));
        // The readable child keeps its own aliases; the broken one has none.
        assert_eq!(
            alias_target(&maps, "src/main.ts", "@/x").as_deref(),
            Some("src/x")
        );
        assert_eq!(alias_target(&maps, "packages/web/src/a.ts", "@/x"), None);
    }

    #[test]
    fn unreadable_projects_behind_a_nested_solution_are_named() {
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.json",
                r#"{"files":[],"references":[{"path":"./tsconfig.build.json"}]}"#,
            ),
            (
                "tsconfig.build.json",
                r#"{"files":[],"references":[{"path":"./tsconfig.app.json"},{"path":"./tsconfig.json"},{"path":"./tools/tsconfig.json"}]}"#,
            ),
            (
                "tsconfig.app.json",
                r#"{"include":["src"],"compilerOptions":{"paths":{"@/*":["./src/*"]}"#,
            ),
            // A broken project that no source could fall under stays unnamed.
            ("tools/tsconfig.json", "{"),
            ("src/main.ts", ""),
        ]));
        let named: Vec<_> = maps.failures.iter().map(|f| f.file_path.as_str()).collect();
        assert_eq!(named, ["tsconfig.app.json"]);
        assert_eq!(alias_target(&maps, "src/main.ts", "@/x"), None);
    }

    #[test]
    fn unreadable_referenced_projects_are_named_when_a_source_could_fall_under_them() {
        // A solution config cannot tell whether a broken project lists a
        // source, so the project is named and none of its aliases apply. A
        // directory reference reads the folder's tsconfig.json.
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.json",
                r#"{"files":[],"references":[{"path":"./tsconfig.app.json"},{"path":"./tsconfig.node.json"},{"path":"./packages/web"},{"path":"./tools/tsconfig.json"}]}"#,
            ),
            (
                "tsconfig.app.json",
                r#"{"include":["src"],"compilerOptions":{"paths":{"@/*":["./src/*"]}"#,
            ),
            (
                "tsconfig.node.json",
                r#"{"files":["vite.config.ts"],"compilerOptions":{"paths":{"@/*":["./node/*"]}}}"#,
            ),
            ("packages/web/tsconfig.json", "{"),
            // A broken project that no source could fall under stays unnamed.
            ("tools/tsconfig.json", "{"),
            ("src/app/page.ts", ""),
            ("vite.config.ts", ""),
            ("packages/web/main.ts", ""),
        ]));
        let named: Vec<_> = maps.failures.iter().map(|f| f.file_path.as_str()).collect();
        assert_eq!(named, ["packages/web/tsconfig.json", "tsconfig.app.json"]);
        assert!(maps.failures.iter().all(|f| f.code == "E_TSCONFIG_PARSE"));
        assert_eq!(alias_target(&maps, "src/app/page.ts", "@/x"), None);
        assert_eq!(alias_target(&maps, "packages/web/main.ts", "@/x"), None);
        // A readable sibling still owns the sources it lists.
        assert_eq!(
            alias_target(&maps, "vite.config.ts", "@/x").as_deref(),
            Some("node/x")
        );
        // A referenced project whose extends target is broken is named for
        // the sources it lists, and keeps its own aliases.
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.json",
                r#"{"files":[],"references":[{"path":"./tsconfig.app.json"}]}"#,
            ),
            (
                "tsconfig.app.json",
                r#"{"extends":"./base.json","include":["src"],"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#,
            ),
            ("base.json", "{"),
            ("src/main.ts", ""),
        ]));
        let named: Vec<_> = maps.failures.iter().map(|f| f.file_path.as_str()).collect();
        assert_eq!(named, ["base.json"]);
        assert_eq!(
            alias_target(&maps, "src/main.ts", "@/x").as_deref(),
            Some("src/x")
        );
        // A reference to a missing file is skipped, as TypeScript keeps
        // building the other references; there is no file to name.
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.json",
                r#"{"files":[],"references":[{"path":"./tsconfig.missing.json"},{"path":"./absent"},{"path":"./tsconfig.app.json"}]}"#,
            ),
            (
                "tsconfig.app.json",
                r#"{"include":["src"],"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#,
            ),
            ("src/main.ts", ""),
        ]));
        assert!(maps.failures.is_empty());
        assert_eq!(
            alias_target(&maps, "src/main.ts", "@/x").as_deref(),
            Some("src/x")
        );
    }

    // TypeScript treats a config with "files": [] that lists no sources and
    // has references as a solution (tsserver's isSolution), so an empty or
    // wholly invalid include, set or inherited, still defers to the
    // referenced project; an include that lists sources does not.
    #[test]
    fn an_empty_include_still_makes_a_solution() {
        let app = r#"{"include":["src"],"compilerOptions":{"paths":{"@/*":["./src/app/*"]}}}"#;
        let refs = r#""files":[],"references":[{"path":"./tsconfig.app.json"}],"compilerOptions":{"paths":{"@/*":["./root/*"]}}"#;
        for (root, base, expected) in [
            (format!(r#"{{"include":[],{refs}}}"#), "{}", "src/app/x"),
            (
                format!(r#"{{"include":["src/**"],{refs}}}"#),
                "{}",
                "src/app/x",
            ),
            (
                format!(r#"{{"extends":"./tsconfig.base.json",{refs}}}"#),
                r#"{"include":[]}"#,
                "src/app/x",
            ),
            // Controls: no include, and an include listing the source.
            (format!(r#"{{{refs}}}"#), "{}", "src/app/x"),
            (format!(r#"{{"include":["src"],{refs}}}"#), "{}", "root/x"),
        ] {
            let maps = Maps::new(&inventory(&[
                ("tsconfig.json", root.as_str()),
                ("tsconfig.base.json", base),
                ("tsconfig.app.json", app),
            ]));
            assert_eq!(
                alias_target(&maps, "src/main.ts", "@/x").as_deref(),
                Some(expected),
                "root {root}, base {base}"
            );
        }
    }

    fn steps(f: impl FnOnce() -> bool) -> (bool, usize) {
        STEPS.with(|s| s.set(0));
        let matched = f();
        (matched, STEPS.with(|s| s.get()))
    }

    // Patterns come from repository files, so a hostile one must not make
    // the matcher backtrack: the work stays within the pattern length times
    // the path length.
    #[test]
    fn hostile_patterns_match_in_polynomial_steps() {
        let stars = format!("src/{}b.ts", "*a".repeat(30));
        let name = format!("src/{}.ts", "a".repeat(200));
        let deep = format!("{}x.ts", "**/".repeat(20));
        let path = format!("{}a.ts", "a/".repeat(60));
        let stacked = format!("{}*a*a*a*a*a*a*a*a*b", "**/*a*/".repeat(10));
        for (pattern, path) in [(&stars, &name), (&deep, &path), (&stacked, &path)] {
            for exclude in [false, true] {
                let globs = globs(std::iter::once(pattern.as_str()), exclude).unwrap();
                let (matched, steps) = steps(|| globs.is_match(path));
                assert!(!matched, "{pattern:?} against {path:?}");
                let bound = (pattern.len() + 1) * (path.len() + 1);
                assert!(steps <= bound, "{pattern:?}: {steps} steps, bound {bound}");
            }
        }
        // The same patterns still match a path they describe.
        let hit = format!("src/{}b.ts", "xa".repeat(30));
        let globs = globs(std::iter::once(stars.as_str()), false).unwrap();
        assert!(globs.is_match(&hit));
        let globs = globs_of(&deep);
        assert!(globs.is_match(&format!("{}x.ts", "d/".repeat(40))));
    }

    fn globs_of(pattern: &str) -> Globs {
        globs(std::iter::once(pattern), false).unwrap()
    }

    // Patterns over the count or length limit are skipped and reported once
    // for the config that sets them; the patterns within it still apply.
    #[test]
    fn patterns_over_the_limit_are_skipped_and_reported() {
        let mut include: Vec<String> = (0..MAX_PATTERNS).map(|i| format!("pkg{i}")).collect();
        include.push("late".to_owned());
        include.insert(0, format!("{}/*.ts", "x".repeat(MAX_PATTERN_BYTES)));
        let app = serde_json::json!({
            "include": include,
            "exclude": ["pkg1/skip.ts"],
            "compilerOptions": {"paths": {"@/*": ["./app/*"]}},
        })
        .to_string();
        let maps = Maps::new(&inventory(&[
            (
                "tsconfig.json",
                r#"{"files":[],"references":[{"path":"./tsconfig.app.json"}]}"#,
            ),
            ("tsconfig.app.json", app.as_str()),
            ("pkg0/a.ts", ""),
        ]));
        let failures: Vec<_> = maps
            .failures
            .iter()
            .map(|f| (f.code.as_str(), f.file_path.as_str(), f.detail.as_str()))
            .collect();
        assert_eq!(
            failures,
            [(
                "E_TSCONFIG_PATTERN_LIMIT",
                "tsconfig.app.json",
                "2 include patterns skipped: at most 256 patterns of at most 256 bytes are applied"
            )]
        );
        let app = |path| alias_target(&maps, path, "@/x");
        assert_eq!(app("pkg0/a.ts").as_deref(), Some("app/x"));
        assert_eq!(app("pkg255/a.ts").as_deref(), Some("app/x"));
        assert_eq!(app("pkg1/skip.ts"), None);
        assert_eq!(app("late/a.ts"), None);
    }

    // A config with skipped patterns is reported only when it governs a
    // source, or a solution governing a source references it, since its
    // skipped patterns might have listed that source.
    #[test]
    fn pattern_limits_are_reported_only_for_configs_in_use() {
        let big = serde_json::json!({
            "include": (0..=MAX_PATTERNS).map(|i| format!("p{i}")).collect::<Vec<_>>(),
        })
        .to_string();
        let limited = |files: &[(&str, &str)]| -> Vec<String> {
            Maps::new(&inventory(files))
                .failures
                .into_iter()
                .map(|f| format!("{} {}", f.code, f.file_path))
                .collect()
        };
        let root = ("tsconfig.json", r#"{"include":["src"]}"#);
        let fixture = ("fixtures/big/tsconfig.json", big.as_str());
        let want = ["E_TSCONFIG_PATTERN_LIMIT fixtures/big/tsconfig.json".to_owned()];
        // Governing no source: not reported.
        assert!(limited(&[root, fixture, ("src/a.ts", "")]).is_empty());
        assert!(limited(&[root, fixture, ("fixtures/big/data.json", "")]).is_empty());
        // Governing a source: reported, also for a base config it extends.
        assert_eq!(
            limited(&[root, fixture, ("fixtures/big/p0/a.ts", "")]),
            want
        );
        assert_eq!(
            limited(&[
                root,
                fixture,
                (
                    "fixtures/app/tsconfig.json",
                    r#"{"extends":"../big/tsconfig.json"}"#
                ),
                ("fixtures/app/a.ts", ""),
            ]),
            want
        );
        // Referenced by a solution above a source it does not list: reported.
        let solution = (
            "fixtures/tsconfig.json",
            r#"{"files":[],"references":[{"path":"./big"}]}"#,
        );
        assert_eq!(
            limited(&[root, fixture, solution, ("fixtures/big/late/a.ts", "")]),
            want
        );
        // Skipped patterns can reach outside the project's folder.
        assert_eq!(
            limited(&[root, fixture, solution, ("fixtures/other/a.ts", "")]),
            want
        );
        let mut include: Vec<String> = (0..MAX_PATTERNS).map(|i| format!("p{i}")).collect();
        include.push("../src".to_owned());
        let app = serde_json::json!({"include": include}).to_string();
        assert_eq!(
            limited(&[
                (
                    "tsconfig.json",
                    r#"{"files":[],"references":[{"path":"./config/tsconfig.app.json"}]}"#
                ),
                ("config/tsconfig.app.json", app.as_str()),
                ("src/main.ts", ""),
            ]),
            ["E_TSCONFIG_PATTERN_LIMIT config/tsconfig.app.json".to_owned()]
        );
    }

    // An outDir or declarationDir over the length limit is not excluded,
    // and is reported only when no explicit exclude replaces it.
    #[test]
    fn long_out_dirs_are_skipped_and_reported() {
        let long = format!("src/generated/{}", "a/".repeat(MAX_PATTERN_BYTES));
        let gen =
            r#"{"include":["src/generated"],"compilerOptions":{"paths":{"@x/*":["./gen/*"]}}}"#;
        // (key, exclude, failures, alias seen from src/generated)
        for (key, exclude, failures, want) in [
            (
                "outDir",
                "",
                vec!["E_TSCONFIG_PATTERN_LIMIT tsconfig.app.json 1 outDir"],
                "src/lib/x",
            ),
            // The base's outDir is another option and still applies.
            (
                "declarationDir",
                "",
                vec!["E_TSCONFIG_PATTERN_LIMIT tsconfig.app.json 1 declarationDir"],
                "gen/x",
            ),
            ("outDir", r#""exclude":[],"#, vec![], "src/lib/x"),
        ] {
            let app = format!(
                r#"{{"extends":"./base.json","include":["src"],{exclude}"compilerOptions":{{"{key}":"{long}","paths":{{"@x/*":["./src/lib/*"]}}}}}}"#
            );
            let maps = Maps::new(&inventory(&[
                (
                    "tsconfig.json",
                    r#"{"files":[],"references":[{"path":"./tsconfig.app.json"},{"path":"./tsconfig.gen.json"}]}"#,
                ),
                ("tsconfig.app.json", app.as_str()),
                // The base's outDir does not replace a skipped outDir.
                (
                    "base.json",
                    r#"{"compilerOptions":{"outDir":"src/generated"}}"#,
                ),
                ("tsconfig.gen.json", gen),
                ("src/generated/main.ts", ""),
            ]));
            let got: Vec<_> = maps
                .failures
                .iter()
                .map(|f| {
                    let detail: Vec<_> = f.detail.split(' ').take(2).collect();
                    format!("{} {} {}", f.code, f.file_path, detail.join(" "))
                })
                .collect();
            assert_eq!(got, failures, "{key} {exclude}");
            assert_eq!(
                alias_target(&maps, "src/generated/main.ts", "@x/x").as_deref(),
                Some(want),
                "{key} {exclude}"
            );
        }
    }

    // With no exclude anywhere in its extends chain, a config excludes its
    // effective outDir and declarationDir, so a sibling project keeps them.
    #[test]
    fn out_dirs_are_excluded_without_an_explicit_exclude() {
        let gen = r#"{"include":["src/generated","src/types"],"compilerOptions":{"paths":{"@x/*":["./gen/*"]}}}"#;
        let solution = r#"{"files":[],"references":[{"path":"./tsconfig.app.json"},{"path":"./tsconfig.gen.json"}]}"#;
        let cases: &[(&str, &str, &str, &str)] = &[
            // (app, base, generated source sees, types source sees)
            (
                r#"{"include":["src"],"compilerOptions":{"outDir":"src/generated","paths":{"@x/*":["./src/lib/*"]}}}"#,
                "{}",
                "gen/x",
                "src/lib/x",
            ),
            (
                r#"{"include":["src"],"compilerOptions":{"declarationDir":"./src/types","outDir":"src/generated","paths":{"@x/*":["./src/lib/*"]}}}"#,
                "{}",
                "gen/x",
                "gen/x",
            ),
            // Inherited, relative to the config that sets it.
            (
                r#"{"extends":"./config/base.json","include":["src"],"compilerOptions":{"paths":{"@x/*":["./src/lib/*"]}}}"#,
                r#"{"compilerOptions":{"outDir":"../src/generated"}}"#,
                "gen/x",
                "src/lib/x",
            ),
            (
                r#"{"extends":"./config/base.json","include":["src"],"compilerOptions":{"paths":{"@x/*":["./src/lib/*"]}}}"#,
                r#"{"compilerOptions":{"outDir":"${configDir}/src/generated"}}"#,
                "gen/x",
                "src/lib/x",
            ),
            // An explicit exclude, also an empty or inherited one, replaces it.
            (
                r#"{"include":["src"],"exclude":[],"compilerOptions":{"outDir":"src/generated","paths":{"@x/*":["./src/lib/*"]}}}"#,
                "{}",
                "src/lib/x",
                "src/lib/x",
            ),
            (
                r#"{"extends":"./config/base.json","include":["src"],"compilerOptions":{"outDir":"src/generated","paths":{"@x/*":["./src/lib/*"]}}}"#,
                r#"{"exclude":["../tmp"]}"#,
                "src/lib/x",
                "src/lib/x",
            ),
            // An outDir outside the repository excludes nothing in it.
            (
                r#"{"include":["src"],"compilerOptions":{"outDir":"../dist","paths":{"@x/*":["./src/lib/*"]}}}"#,
                "{}",
                "src/lib/x",
                "src/lib/x",
            ),
        ];
        for &(app, base, generated, types) in cases {
            let maps = Maps::new(&inventory(&[
                ("tsconfig.json", solution),
                ("tsconfig.app.json", app),
                ("tsconfig.gen.json", gen),
                ("config/base.json", base),
            ]));
            let sees = |path| alias_target(&maps, path, "@x/x");
            assert_eq!(
                sees("src/generated/main.ts").as_deref(),
                Some(generated),
                "{app} {base}"
            );
            assert_eq!(
                sees("src/types/a.ts").as_deref(),
                Some(types),
                "{app} {base}"
            );
            assert_eq!(
                sees("src/app.ts").as_deref(),
                Some("src/lib/x"),
                "{app} {base}"
            );
        }
    }
}

#[cfg(test)]
thread_local! {
    static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
