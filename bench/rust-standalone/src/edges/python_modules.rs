//! Dotted import lookup. The file registry and stripped src roots are separate
//! names for the same module. A missing __init__ only implies a namespace
//! package when a source-root mapping was used.
use super::*;

#[derive(Default)]
pub(super) struct Registry {
    modules: HashMap<String, (usize, bool)>,
    packages: Vec<String>,
}

impl Registry {
    pub fn new(inv: &Inventory) -> Self {
        let mut result = Self::default();
        let mut paths: Vec<_> = inv
            .files
            .iter()
            .enumerate()
            .filter_map(|(i, f)| f.path.strip_suffix(".py").map(|path| (path, i)))
            .collect();
        if paths.is_empty() {
            return result;
        }
        paths.sort_unstable();
        let mut roots = HashSet::from(["src".to_owned()]);
        let mut mappings = Vec::new();
        let project = inv
            .files
            .iter()
            .find(|f| f.path == "pyproject.toml")
            .map(|f| f.content.as_slice());
        let setup = inv
            .manifests
            .get("setup.cfg")
            .map(Vec::as_slice)
            .or_else(|| {
                inv.files
                    .iter()
                    .find(|f| f.path == "setup.cfg")
                    .map(|f| f.content.as_slice())
            });
        for content in [project, setup].into_iter().flatten() {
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
            let base = path.strip_suffix("/__init__").unwrap_or(path);
            let mut add = |name: &str, ns| {
                let key = name.trim_matches('.').replace('/', ".");
                if !key.is_empty() {
                    result.modules.entry(key).or_insert((i, ns));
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
        result
    }

    pub fn resolve(&self, spec: &str) -> Option<(usize, f64, &'static str)> {
        let spec = spec.trim().trim_matches('.');
        let &(i, namespace) = self.modules.get(spec)?;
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
