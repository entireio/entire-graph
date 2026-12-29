//! Resolve Dart package paths, library parts and re-export visibility.
use super::*;
impl Modules<'_> {
    pub(super) fn dart_package(&self, f: &File, spec: &str) -> Option<usize> {
        let local = |path: &str| {
            self.local
                .file(path)
                .filter(|&i| self.inv.files[i].language == f.language)
        };
        let (name, file) = spec.strip_prefix("package:")?.split_once('/')?;
        if name.is_empty() || file.split('/').any(|c| matches!(c, "" | "." | "..")) {
            return None;
        }
        let mut root = directory(&f.path);
        loop {
            if let Some(package) = self.pubspecs.get(root) {
                return if *package == name {
                    local(&clean(root, &format!("lib/{file}")))
                } else {
                    None
                };
            }
            if root.is_empty() {
                return None;
            }
            root = directory(root);
        }
    }
    // The Dart library a file belongs to: the file named by its `part of`,
    // or the file itself, with the part files that library declares.
    pub(super) fn dart_library(&self, f: &File) -> Vec<usize> {
        fn sites(f: &File) -> Option<&crate::syntax::module_sites::Sites> {
            f.module_sites.as_deref()
        }
        let Some(here) = self.local.file(&f.path) else {
            return vec![];
        };
        let root = sites(f)
            .and_then(|s| s.part_of.as_deref())
            .and_then(|spec| self.module_file(f, spec))
            .unwrap_or(here);
        let library = &self.inv.files[root];
        let mut files = vec![root];
        for spec in sites(library).map_or(&[][..], |s| &s.parts[..]) {
            if let Some(part) = self.module_file(library, spec) {
                files.push(part);
            }
        }
        files.sort_unstable();
        files.dedup();
        files
    }

    // Files that can declare `name` as seen through an import of `target`:
    // its library, and the libraries it re-exports without hiding the name.
    pub(super) fn dart_exported(&self, target: usize, name: &str) -> Vec<usize> {
        let mut out = vec![];
        let mut queue = vec![target];
        let mut seen = HashSet::new();
        while let Some(i) = queue.pop() {
            if !seen.insert(i) || seen.len() > 32 {
                continue;
            }
            let file = &self.inv.files[i];
            let library = self.dart_library(file);
            // A library's own declaration hides a re-exported namesake.
            let declared = library.iter().any(|&j| {
                self.inv.files[j]
                    .symbols
                    .iter()
                    .any(|s| s.name == name && s.container_id.is_empty() && !s.local)
            });
            out.extend(library);
            let Some(sites) = file.module_sites.as_deref().filter(|_| !declared) else {
                continue;
            };
            for export in &sites.exports {
                if export
                    .filters
                    .iter()
                    .all(|(show, names)| *show == names.iter().any(|n| n == name))
                {
                    queue.extend(self.module_file(file, &export.spec));
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

impl Modules<'_> {
    pub(super) fn dart_part_owner(
        &self,
        f: &File,
        sites: &crate::syntax::module_sites::Sites,
    ) -> Option<&File> {
        (f.language == "Dart")
            .then(|| sites.part_of.as_deref())
            .flatten()
            .and_then(|spec| self.module_file(f, spec))
            .map(|i| &self.inv.files[i])
            .filter(|l| l.id != f.id)
    }

    pub(super) fn dart_methods<'s>(
        &self,
        owner: Option<&Symbol>,
        candidates: impl Iterator<Item = &'s Symbol>,
        selected: &mut Vec<&'s Symbol>,
    ) {
        if let Some(owner) = owner.filter(|s| s.kind == "method" && !s.container_id.is_empty()) {
            selected.extend(candidates.filter(|s| {
                s.kind == "method"
                    && s.container_id == owner.container_id
                    && !s
                        .qualified_name
                        .rsplit_once('.')
                        .is_some_and(|(class, name)| class == name)
            }));
        }
    }
    pub(super) fn dart_part_declarations<'s>(
        &self,
        f: &File,
        candidates: impl Iterator<Item = &'s Symbol>,
        selected: &mut Vec<&'s Symbol>,
    ) {
        // A library and its parts share one scope.
        let library = self.dart_library(f);
        selected
            .extend(candidates.filter(|s| library.iter().any(|&i| self.path(i) == s.file_path)));
    }
}
