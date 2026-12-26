//! Dotted import lookup. The file registry and stripped src roots are separate
//! names for the same module. A missing __init__ only implies a namespace
//! package when a source-root mapping was used.
use super::*;

#[derive(Default)]
pub(super) struct Registry {
    modules: HashMap<String, Vec<(usize, bool)>>,
    packages: Vec<String>,
}

fn module_path(path: &str) -> &str {
    path.strip_suffix("/__init__").unwrap_or(path)
}

impl Registry {
    pub fn new(inv: &Inventory) -> Self {
        let mut result = Self::default();
        let mut paths: Vec<_> = inv
            .files
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                f.path
                    .strip_suffix(".py")
                    .or_else(|| f.path.strip_suffix(".pyi"))
                    .map(|path| (path, i))
            })
            .collect();
        if paths.is_empty() {
            return result;
        }
        // Within one search root, a regular package precedes a sibling
        // module. Prefer source over stubs and leave distinct roots for
        // importer-relative selection below.
        paths.sort_unstable_by_key(|&(path, i)| {
            (
                module_path(path),
                inv.files[i].path.ends_with(".pyi"),
                !path.ends_with("/__init__"),
            )
        });
        paths.dedup_by_key(|(path, _)| module_path(path));
        let mut roots = HashSet::from(["src".to_owned()]);
        let mut mappings = Vec::new();
        for name in ["pyproject.toml", "setup.cfg"] {
            let Some((_, content)) = modules::manifest_sources(inv).find(|(path, _)| *path == name)
            else {
                continue;
            };
            let text = String::from_utf8_lossy(content);
            let mut section = "";
            let mut dirs = false;
            for line in text.lines() {
                let key = line.trim();
                if key.starts_with('[') {
                    section = key.trim_matches(['[', ']']);
                    dirs = false;
                    continue;
                }
                let Some((field, val)) = key.split_once('=') else {
                    continue;
                };
                let field = field.trim().trim_matches(['\'', '"']);
                let val = val.trim();
                if field == "name" && matches!(section, "project" | "metadata" | "tool.poetry") {
                    result.packages.push(
                        val.trim_matches(['\'', '"'])
                            .replace('-', "_")
                            .to_ascii_lowercase(),
                    );
                }
                if !line.starts_with(char::is_whitespace) {
                    dirs = field == "package_dir" && val.is_empty();
                }
                let mut add_dir = |package: &str, root: &str| {
                    let root = root
                        .trim()
                        .trim_matches(['\'', '"', '/'])
                        .trim_start_matches("./");
                    if root.is_empty() || root == "." {
                        return;
                    }
                    let package = package.trim().trim_matches(['\'', '"']);
                    if package.is_empty() {
                        roots.insert(root.to_owned());
                    } else {
                        mappings.push((package.to_owned(), root.to_owned()));
                    }
                };
                match field {
                    "package-dir" | "package_dir" => {
                        for pair in val.trim_matches(['{', '}']).split(',') {
                            if let Some((package, root)) = pair.split_once('=') {
                                add_dir(package, root);
                            }
                        }
                    }
                    "where" => {
                        for root in val.trim_matches(['[', ']']).split(',') {
                            add_dir("", root);
                        }
                    }
                    _ if dirs
                        || matches!(
                            section,
                            "tool.setuptools.package-dir" | "options.package_dir"
                        ) =>
                    {
                        add_dir(field, val)
                    }
                    _ => {}
                }
            }
        }
        let known: HashSet<_> = paths.iter().map(|(p, _)| *p).collect();
        for &(path, _) in &paths {
            for (i, _) in path.match_indices("/src/") {
                roots.insert(path[..i + 4].into());
            }
        }
        for (path, i) in paths {
            let base = module_path(path);
            let mut add = |name: &str, ns| {
                let key = name.trim_matches('.').replace('/', ".");
                if !key.is_empty() {
                    let entries = result.modules.entry(key).or_default();
                    // Multiple source root mappings can expose the same file.
                    if entries.last().is_none_or(|(prior, _)| *prior != i) {
                        entries.push((i, ns));
                    }
                }
            };
            add(base, false);
            for root in &roots {
                let Some(rel) = base.strip_prefix(root).and_then(|s| s.strip_prefix('/')) else {
                    continue;
                };
                let namespace = rel.split_once('/').is_some_and(|(first, _)| {
                    !known.contains(format!("{root}/{first}/__init__").as_str())
                });
                add(rel, namespace);
            }
            for (package, dir) in &mappings {
                if base == dir {
                    add(package, false);
                }
                if let Some(rel) = base.strip_prefix(dir).and_then(|s| s.strip_prefix('/')) {
                    add(
                        &format!("{package}.{rel}"),
                        !known.contains(format!("{dir}/__init__").as_str()),
                    );
                }
            }
        }
        // A module file named in another normal form is also found composed.
        let decomposed: Vec<_> = result
            .modules
            .iter()
            .filter_map(|(key, entries)| match crate::unicode::nfc(key) {
                std::borrow::Cow::Owned(composed) => Some((composed, entries.clone())),
                std::borrow::Cow::Borrowed(_) => None,
            })
            .collect();
        for (composed, entries) in decomposed {
            result.modules.entry(composed).or_insert(entries);
        }
        result
    }

    pub fn resolve(
        &self,
        inv: &Inventory,
        from: &str,
        spec: &str,
    ) -> Option<(usize, f64, &'static str)> {
        let spec = spec.trim().trim_matches('.');
        let entries = self
            .modules
            .get(spec)
            .or_else(|| self.modules.get(crate::unicode::nfc(spec).as_ref()))?;
        let (i, namespace) = match entries.as_slice() {
            [only] => *only,
            _ => type_imports::nearest(
                from,
                entries
                    .iter()
                    .map(|&(i, ns)| (inv.files[i].path.as_str(), (i, ns))),
            )?,
        };
        if self
            .packages
            .iter()
            .any(|pkg| spec == pkg || spec.strip_prefix(pkg).is_some_and(|s| s.starts_with('.')))
        {
            return Some((
                i,
                0.9,
                "Python package import resolved through project metadata",
            ));
        }
        if namespace {
            Some((
                i,
                0.89,
                "Python namespace package import resolved through discovered source roots",
            ))
        } else {
            Some((
                i,
                0.88,
                "Python module import resolved through local module files",
            ))
        }
    }
}
