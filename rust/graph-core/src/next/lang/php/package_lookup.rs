//! Composer PSR-4 and declaration-based lookup.
use super::*;
use serde_json::Value;
fn class_name(spec: &str) -> String {
    let name = re!(r"(?i)\s+as\s+")
        .split(spec.trim())
        .next()
        .unwrap_or_default();
    re!(r"[./\\]+")
        .replace_all(name.trim(), "\\")
        .trim_matches('\\')
        .to_ascii_lowercase()
}

pub(super) fn composer_roots(content: &[u8], composer: &mut Vec<(String, String)>) {
    let Ok(json) = serde_json::from_slice::<Value>(content) else {
        return;
    };
    for field in ["autoload", "autoload-dev"] {
        if let Some(obj) = json[field]["psr-4"].as_object() {
            for (name, roots) in obj {
                let key = class_name(name);
                if key.is_empty() {
                    continue;
                }
                for dir in roots.as_str().into_iter().chain(
                    roots
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str),
                ) {
                    let dir = dir.trim().trim_start_matches("./").trim_matches('/');
                    composer.push((format!("{key}\\"), dir.to_owned()));
                }
            }
        }
    }
}
impl Packages {
    pub(super) fn register_php(
        &mut self,
        f: &File,
        i: usize,
        scopes: &type_imports::Index<'_>,
        composer: &[(String, String)],
    ) {
        let content = edge_source(f);
        for (index, symbol) in f
            .symbols
            .iter()
            .enumerate()
            .filter(|(_, s)| s.kind == "function" && !s.local)
        {
            let ns = scopes.namespace(&f.path, symbol.source_start_byte);
            let key = if ns.is_empty() {
                symbol.name.to_ascii_lowercase()
            } else {
                format!("{}\\{}", class_name(ns), symbol.name.to_ascii_lowercase())
            };
            self.php_functions
                .entry(key)
                .and_modify(|t| *t = None)
                .or_insert(Some((i, index)));
        }
        let mut register = |name: String, target: Target| {
            self.php
                .entry(name)
                .and_modify(|t| {
                    if t.is_some_and(|x| x.0 != target.0) {
                        *t = None
                    }
                })
                .or_insert(Some(target));
        };
        // Use parsed declarations whenever available. A manifest-only
        // inventory may still provide source without symbols.
        let fallback = f.symbols.is_empty();
        let parsed = f
            .symbols
            .iter()
            .filter(|s| !s.local && is_type(s))
            .map(|s| (s.source_start_byte, s.name.as_str()));
        let recovered = re!(r"(?im)^\s*(?:abstract\s+|final\s+)?(?:class|interface|trait|enum)\s+([A-Za-z_][A-Za-z0-9_]*)\b").captures_iter(&content).filter_map(|c|Some((c.get(0)?.start(),c.get(1)?.as_str())));
        for (offset, ty) in parsed.chain(fallback.then_some(recovered).into_iter().flatten()) {
            let ns = scopes.namespace(&f.path, offset);
            let ty = ty.to_ascii_lowercase();
            let name = if ns.is_empty() {
                ty
            } else {
                format!("{}\\{ty}", class_name(ns))
            };
            for (prefix, dir) in composer {
                if !name.starts_with(prefix)
                    && (dir.is_empty() || f.path.starts_with(&format!("{dir}/")))
                {
                    register(
                        format!("{prefix}{name}"),
                        (
                            i,
                            0.88,
                            "PHP namespace import resolved through composer PSR-4 autoload",
                        ),
                    );
                }
            }
            register(
                name,
                (
                    i,
                    0.87,
                    "PHP namespace import resolved through local type declaration",
                ),
            );
        }
    }
    pub(in crate::edges::modules) fn php_function(&self, spec: &str) -> Option<(usize, usize)> {
        let name = imports::php_function_path(spec)?;
        *self.php_functions.get(&class_name(name))?
    }

    // A present key with no unique declaration still shadows the global
    // function. Fall back on a missing key only, before unwrapping its value.
    pub(in crate::edges::modules) fn php_bare_function(
        &self,
        namespace: &str,
        name: &str,
    ) -> Option<(usize, usize)> {
        let name = name.to_ascii_lowercase();
        let local = format!("{}\\{name}", class_name(namespace));
        *self
            .php_functions
            .get(&local)
            .or_else(|| self.php_functions.get(&name))?
    }

    pub(super) fn php_target(&self, spec: &str) -> Option<Target> {
        if re!(r"(?i)^function\s+").is_match(spec) {
            let (file, _) = self.php_function(spec)?;
            return Some((
                file,
                0.87,
                "PHP namespace import resolved through local function declaration",
            ));
        }
        if re!(r"(?i)^const\s+").is_match(spec) {
            return None;
        }
        self.php.get(&class_name(spec)).copied().flatten()
    }
}
