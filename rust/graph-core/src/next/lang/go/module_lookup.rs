//! Import roots and canonical file selection for Go package edges.
use super::*;
// Keep file-level imports and the full call pass on the same module roots.
pub(in crate::edges) fn go_roots(inv: &Inventory) -> HashMap<&str, &str> {
    inv.manifests
        .iter()
        .filter(|(path, _)| path.as_str() == "go.mod" || path.ends_with("/go.mod"))
        .filter_map(|(path, bytes)| {
            let (_, name) = crate::inventory::go_module(bytes)?;
            Some((directory(path), name))
        })
        .collect()
}

pub(in crate::edges) fn go_package(roots: &HashMap<&str, &str>, dir: &str) -> Option<String> {
    let mut root = dir;
    loop {
        if let Some(module) = roots.get(root) {
            let sub = dir[root.len()..].trim_start_matches('/');
            return Some(if sub.is_empty() {
                module.to_string()
            } else {
                format!("{module}/{sub}")
            });
        }
        if root.is_empty() {
            return None;
        }
        root = directory(root);
    }
}

// Prefer non-test files, then native files, then inventory order. Cache
// validation must use exactly the same representative as IMPORTS.
pub(super) fn go_targets(inv: &Inventory) -> HashMap<String, usize> {
    let roots = go_roots(inv);
    let mut go = HashMap::new();
    let priority = |f: &File| {
        (
            stem(&f.path).ends_with("_test"),
            f.import_extension.is_some(),
        )
    };
    for (i, f) in inv.files.iter().enumerate() {
        if f.path.ends_with(".go") || f.import_extension.as_deref() == Some(".go") {
            if let Some(key) = go_package(&roots, directory(&f.path)) {
                let key = crate::unicode::nfc(&key).into_owned();
                let old = go.entry(key).or_insert(i);
                if priority(f) < priority(&inv.files[*old]) {
                    *old = i;
                }
            }
        }
    }
    go
}

impl<'a> Modules<'a> {
    pub(super) fn go_import(&self, spec: &str) -> Option<Resolution> {
        self.go
            .get(crate::unicode::nfc(spec.trim()).as_ref())
            .copied()
            .map(|i| (i, 0.93, "Go module import resolved through go.mod"))
    }
}
