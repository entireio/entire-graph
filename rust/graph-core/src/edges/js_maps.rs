//! Package-private imports, import maps and tsconfig aliases, in production
//! precedence order. Only admitted repository files may supply configuration.
use super::{directory, extension, modules::clean, stem, Inventory};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

#[derive(Default)]
pub(super) struct Maps {
    private: Value,
    imports: Value,
    scopes: Vec<(String, Value)>,
    paths: BTreeMap<String, String>,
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

pub(super) fn mapped(map: &Value, spec: &str) -> Option<String> {
    let map = map.as_object()?;
    if let Some(target) = map.get(spec).and_then(super::modules::target) {
        return Some(target.to_owned());
    }
    let mut keys: Vec<_> = map
        .keys()
        .filter(|k| k.contains('*') || k.ends_with('/'))
        .collect();
    keys.sort_by_key(|k| (std::cmp::Reverse(k.len()), *k));
    for pat in keys {
        let Some(value) = super::modules::target(&map[pat]) else {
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
        let mut path = "tsconfig.json".to_owned();
        let mut seen = HashSet::new();
        // Visit the child first; an explicitly defined pattern overrides a base.
        while seen.insert(path.clone()) {
            let Some(cfg) = read(inv, &path) else { break };
            let dir = directory(&path);
            let opts = &cfg["compilerOptions"];
            let normalize = |s: &str| {
                if s.starts_with('/') {
                    s.trim_start_matches('/').to_owned()
                } else {
                    clean(dir, s.trim())
                }
            };
            if maps.base.is_none() {
                maps.base = opts["baseUrl"].as_str().map(normalize)
            }
            if let Some(paths) = opts["paths"].as_object() {
                for (pat, targets) in paths {
                    if let Some(to) = targets
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(normalize)
                        .find(|s| !s.is_empty() && !s.starts_with("../"))
                    {
                        maps.paths.entry(pat.trim().to_owned()).or_insert(to);
                    }
                }
            }
            let Some(parent) = cfg["extends"]
                .as_str()
                .filter(|s| s.starts_with("./") || s.starts_with("../"))
            else {
                break;
            };
            path = clean(dir, parent);
            if path.starts_with("../") || path == ".." {
                break;
            }
            if extension(&path).is_empty() {
                path.push_str(".json")
            }
        }
        maps
    }

    pub fn resolve(
        &self,
        path: &str,
        spec: &str,
        find: impl Fn(&str) -> Option<usize>,
    ) -> Option<(usize, f64, &'static str)> {
        let lookup = |target: &str| {
            let item = target
                .trim_matches('/')
                .strip_prefix("./")
                .unwrap_or(target.trim_matches('/'));
            find(if matches!(extension(item), "js" | "jsx" | "ts" | "tsx") {
                stem(item)
            } else {
                item
            })
        };
        if spec.starts_with('#') {
            if let Some(i) = mapped(&self.private, spec).and_then(|s| lookup(&s)) {
                return Some((
                    i,
                    0.91,
                    "JS/TS package import alias resolved through package.json imports",
                ));
            }
        }
        for (prefix, entries) in &self.scopes {
            if path.starts_with(prefix) {
                if let Some(i) = mapped(entries, spec).and_then(|s| lookup(&s)) {
                    return Some((i, 0.9, "JS/TS import resolved through scoped import map"));
                }
            }
        }
        if let Some(i) = mapped(&self.imports, spec).and_then(|s| lookup(&s)) {
            return Some((i, 0.89, "JS/TS import resolved through import map"));
        }
        for (pat, to) in &self.paths {
            let value = if let Some((a, b)) = pat.split_once('*') {
                let Some(rest) = spec.strip_prefix(a).and_then(|s| s.strip_suffix(b)) else {
                    continue;
                };
                to.replacen('*', rest, 1)
            } else if pat == spec {
                to.clone()
            } else {
                continue;
            };
            if let Some(i) = lookup(&value) {
                return Some((i, 0.9, "JS/TS path alias resolved through tsconfig.json"));
            }
        }
        let i = lookup(&clean(self.base.as_ref()?, spec))?;
        Some((
            i,
            0.88,
            "JS/TS bare module import resolved through tsconfig.json baseUrl",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::File;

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
        assert_eq!(maps.resolve("src/app.ts", "feature", locate).unwrap().0, 1);
        assert_eq!(maps.resolve("root.ts", "feature", locate).unwrap().0, 0);
        assert!(maps.resolve("src/app.ts", "#invalid", locate).is_none());
    }
}
