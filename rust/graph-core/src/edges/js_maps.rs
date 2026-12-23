//! Package-private imports, import maps and tsconfig aliases, in production
//! precedence order. Only admitted repository files may supply configuration.
use super::{directory, extension, modules::clean, stem, Inventory};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

#[derive(Default)]
pub(super) struct Maps {
    private: Value,
    pub(super) conditions: Option<Vec<String>>,
    jsconfig: bool,
    imports: Value,
    scopes: Vec<(String, Value)>,
    paths: BTreeMap<String, Vec<String>>,
    base: Option<String>,
}

fn read(inv: &Inventory, path: &str) -> Option<Value> {
    let (_, content) = super::modules::manifest_sources(inv).find(|(p, _)| *p == path)?;
    // Ignore line comments outside JSON strings, preserving URI literals.
    serde_json::from_slice(content).ok().or_else(|| {
        let input = std::str::from_utf8(content).ok()?;
        let source =
            re!(r#""(?:[^"\\]|\\.)*"|//[^\n]*"#).replace_all(input, |cap: &regex::Captures| {
                if cap[0].starts_with("//") {
                    String::new()
                } else {
                    cap[0].to_owned()
                }
            });
        serde_json::from_str(&source).ok()
    })
}

pub(super) fn mapped(map: &Value, spec: &str, conditions: &[String]) -> Option<String> {
    let map = map.as_object()?;
    if let Some(target) = map
        .get(spec)
        .and_then(|v| super::modules::target(v, conditions))
    {
        return Some(target.to_owned());
    }
    let mut keys: Vec<_> = map
        .keys()
        .filter(|k| k.contains('*') || k.ends_with('/'))
        .collect();
    keys.sort_by_key(|k| (std::cmp::Reverse(k.len()), *k));
    for pat in keys {
        let Some(value) = super::modules::target(&map[pat], conditions) else {
            continue;
        };
        if let Some((pre, suf)) = pat.split_once('*') {
            if let Some(rest) = spec.strip_prefix(pre).and_then(|v| v.strip_suffix(suf)) {
                return Some(value.replacen('*', rest, 1));
            }
        } else if let Some(rest) = spec.strip_prefix(pat) {
            return Some(format!("{value}{rest}"));
        }
    }
    None
}

fn normalize(dir: &str, s: &str) -> String {
    let s = s.trim();
    if s.is_empty() || s.starts_with('/') {
        return s.trim_start_matches('/').to_owned();
    }
    // The effective config is rooted at the repository even for paths
    // inherited from a shared config. This prefix supersedes baseUrl.
    let path = if s == "${configDir}" {
        String::new()
    } else if let Some(rest) = s.strip_prefix("${configDir}/") {
        clean("", rest)
    } else {
        clean(dir, s)
    };
    if path == ".." || path.starts_with("../") {
        String::new()
    } else {
        path
    }
}

impl Maps {
    pub fn new(inv: &Inventory) -> Self {
        let mut maps = Self::default();
        if let Some(mut pkg) = read(inv, "package.json") {
            maps.private = pkg.get_mut("imports").map(Value::take).unwrap_or_default()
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
        // Visit higher-precedence configs first: child, then parents from
        // right to left. Shared ancestors and cycles need only one visit.
        self.jsconfig =
            !super::modules::manifest_sources(inv).any(|(path, _)| path == "tsconfig.json");
        let root = if self.jsconfig {
            "jsconfig.json"
        } else {
            "tsconfig.json"
        };
        let mut stack = vec![root.to_owned()];
        let mut seen = HashSet::new();
        let mut aliases = BTreeMap::new();
        while let Some(path) = stack.pop() {
            if !seen.insert(path.clone()) {
                continue;
            }
            let Some(cfg) = read(inv, &path) else {
                continue;
            };
            let dir = directory(&path);
            let opts = &cfg["compilerOptions"];
            if self.conditions.is_none() {
                self.conditions = opts["customConditions"].as_array().map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                });
            }
            if self.base.is_none() {
                self.base = opts["baseUrl"]
                    .as_str()
                    .map(|s| normalize(dir, if s.is_empty() { "." } else { s }));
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
                if !path.ends_with(".json")
                    && !super::modules::manifest_sources(inv).any(|(p, _)| p == path)
                {
                    path.push_str(".json")
                }
                stack.push(path);
            }
        }
        // Resolve aliases only after the effective baseUrl is known.
        for (pat, (dir, targets)) in aliases {
            let root = self.base.as_deref().unwrap_or(&dir);
            let targets: Vec<_> = targets
                .iter()
                .filter_map(Value::as_str)
                .map(|s| normalize(root, s))
                .filter(|s| !s.is_empty())
                .collect();
            if !targets.is_empty() && !pat.is_empty() {
                self.paths.insert(pat, targets);
            }
        }
    }

    // Exact aliases win, otherwise use the longest matching prefix.
    pub(super) fn ts_targets<'a>(&self, spec: &'a str) -> Option<(&str, &[String], &'a str)> {
        if let Some((pattern, targets)) = self.paths.get_key_value(spec) {
            return Some((pattern, targets, ""));
        }
        self.paths
            .iter()
            .filter_map(|(pat, targets)| {
                let (pre, suf) = pat.split_once('*')?;
                let rest = spec.strip_prefix(pre)?.strip_suffix(suf)?;
                Some((pre.len(), pat.as_str(), targets.as_slice(), rest))
            })
            .min_by_key(|(len, ..)| std::cmp::Reverse(*len))
            .map(|(_, pattern, targets, rest)| (pattern, targets, rest))
    }

    pub fn resolve(
        &self,
        path: &str,
        spec: &str,
        find: impl Fn(&str) -> Option<usize>,
        find_file: impl Fn(&str) -> Option<usize>,
    ) -> Option<(usize, f64, &'static str)> {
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
        if spec.starts_with('#') {
            if let Some(i) = mapped(
                &self.private,
                spec,
                self.conditions.as_deref().unwrap_or_default(),
            )
            .and_then(|s| lookup(&s))
            {
                return Some((
                    i,
                    0.91,
                    "JS/TS package import alias resolved through package.json imports",
                ));
            }
        }
        for (prefix, entries) in &self.scopes {
            if path.starts_with(prefix) {
                if let Some(i) = mapped(entries, spec, &[]).and_then(|s| lookup(&s)) {
                    return Some((i, 0.9, "JS/TS import resolved through scoped import map"));
                }
            }
        }
        if let Some(i) = mapped(&self.imports, spec, &[]).and_then(|s| lookup(&s)) {
            return Some((i, 0.89, "JS/TS import resolved through import map"));
        }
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
        if let Some((_, targets, wildcard)) = self.ts_targets(spec) {
            for target in targets {
                if let Some(i) = lookup_ts(&target.replacen('*', wildcard, 1)) {
                    return Some((
                        i,
                        0.9,
                        if self.jsconfig {
                            "JS/TS path alias resolved through jsconfig.json"
                        } else {
                            "JS/TS path alias resolved through tsconfig.json"
                        },
                    ));
                }
            }
        }
        let i = lookup_ts(&clean(self.base.as_ref()?, spec))?;
        Some((
            i,
            0.88,
            if self.jsconfig {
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
                spec,
                |key| (key == "src/api").then_some(0),
                |file| (file == "src/api.ets").then_some(1),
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
            let (_, targets, wildcard) = maps.ts_targets(spec).unwrap();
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
            maps.resolve("src/app.ts", "feature", locate, |_| None)
                .unwrap()
                .0,
            1
        );
        assert_eq!(
            maps.resolve("root.ts", "feature", locate, |_| None)
                .unwrap()
                .0,
            0
        );
        assert!(maps
            .resolve("src/app.ts", "#invalid", locate, |_| None)
            .is_none());
    }
}
