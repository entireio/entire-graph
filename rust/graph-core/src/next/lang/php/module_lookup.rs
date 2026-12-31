use super::*;
impl<'a> Modules<'a> {
    // PHP searches the include path, then the including file's directory.
    // Without a configured include path, try that directory, then the root.
    // A ./ or ../ path is relative to the including file only.
    pub(super) fn php_include(&self, path: &str, spec: &str) -> Option<usize> {
        let spec = spec.trim();
        let lower = spec.to_ascii_lowercase();
        if !spec.contains('/')
            && ![".php", ".inc", ".phtml"]
                .iter()
                .any(|e| lower.ends_with(e))
        {
            return None;
        }
        if spec.contains("://") || spec.starts_with('/') {
            return None;
        }
        let near = self.local.file(&clean(directory(path), spec));
        if spec.starts_with("./") || spec.starts_with("../") {
            return near;
        }
        near.or_else(|| self.local.file(&clean("", spec)))
    }

    // Files a PHP source includes. Their functions are global once loaded.
    // Includes are followed transitively, with cycle detection and a bound,
    // so a namespaced function loaded through another file is not missed.
    pub(in crate::edges) fn php_included(&self, f: &File) -> Vec<usize> {
        let mut found = vec![];
        let mut seen = HashSet::new();
        let mut queue = vec![(f.path.as_str(), f.content.as_slice())];
        while let Some((path, content)) = queue.pop() {
            if found.len() >= 256 {
                break;
            }
            for spec in imports::php_includes(&String::from_utf8_lossy(content)) {
                let Some(i) = self.php_include(path, &spec) else {
                    continue;
                };
                let file = &self.inv.files[i];
                if file.path != f.path && seen.insert(i) {
                    found.push(i);
                    queue.push((file.path.as_str(), file.content.as_slice()));
                }
            }
        }
        found.sort_unstable();
        found
    }

    pub(in crate::edges) fn php_function(&self, spec: &str) -> Option<&'a Symbol> {
        let (file, symbol) = self.packages_by_name.php_function(spec)?;
        Some(&self.inv.files[file].symbols[symbol])
    }
    pub(in crate::edges) fn php_bare_function(
        &self,
        namespace: &str,
        name: &str,
    ) -> Option<&'a Symbol> {
        let (file, symbol) = self.packages_by_name.php_bare_function(namespace, name)?;
        Some(&self.inv.files[file].symbols[symbol])
    }
}
