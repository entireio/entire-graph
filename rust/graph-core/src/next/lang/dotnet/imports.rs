// .csproj prefixes augment direct namespace declarations. Multiple defining
// files leave an external import, even when either is in the caller's folder.
use super::*;

#[derive(Default)]
pub(super) struct Registry {
    namespaces: HashMap<String, Option<(usize, bool)>>,
    // Full type paths for `using static` and aliases. A partial type
    // declared in several files has no single target.
    types: HashMap<String, Option<usize>>,
}

fn normalize(value: &str) -> String {
    re!(r"[^A-Za-z0-9_]+")
        .replace_all(value, ".")
        .trim_matches('.')
        .to_owned()
}

fn project_prefixes(file: &File, prefixes: &mut HashSet<String>) {
    let source = String::from_utf8_lossy(&file.content);
    let mut found = false;
    for tag in [
        re!(r"(?is)<RootNamespace>\s*([^<]+?)\s*</RootNamespace>"),
        re!(r"(?is)<AssemblyName>\s*([^<]+?)\s*</AssemblyName>"),
    ] {
        if let Some(value) = tag.captures(&source) {
            if !value[1].trim().is_empty() {
                found = true;
                prefixes.insert(normalize(&value[1]));
            }
        }
    }
    if !found {
        prefixes.insert(normalize(
            stem(&file.path).rsplit('/').next().unwrap_or_default(),
        ));
    }
}

pub(crate) fn namespace_changes(source: &str) -> Vec<(usize, String)> {
    let mut changes = Vec::new();
    if !source.contains("namespace") {
        return changes;
    }
    let code = crate::fallback::templates::member_code(source);
    let mut parents = Vec::new();
    let mut prefix = String::new();
    for token in re!(r"\bnamespace\s+([A-Za-z_][\w.]*)\s*([;{])|[{}]").captures_iter(&code) {
        let Some(matched) = token.get(0) else {
            continue;
        };
        let pos = matched.end();
        match &token[0] {
            "{" => parents.push(prefix.len()),
            "}" => {
                if let Some(len) = parents.pop().filter(|&len| len < prefix.len()) {
                    prefix.truncate(len);
                    changes.push((pos, prefix.clone()));
                }
            }
            _ => {
                if &token[2] == "{" {
                    parents.push(prefix.len());
                }
                if !prefix.is_empty() {
                    prefix.push('.');
                }
                prefix.push_str(&token[1]);
                changes.push((pos, prefix.clone()));
            }
        }
    }
    changes
}

impl Registry {
    pub fn new(inv: &Inventory, scopes: &type_imports::Index<'_>) -> Self {
        let mut registry = Self::default();
        let mut prefixes = HashSet::new();
        for f in &inv.files {
            if extension(&f.path).eq_ignore_ascii_case("csproj") {
                project_prefixes(f, &mut prefixes);
            }
        }
        let mut add = |name: String, i: usize, project: bool| {
            let item = registry
                .namespaces
                .entry(name)
                .or_insert(Some((i, project)));
            if item.is_some_and(|(file, _)| file != i) {
                *item = None;
            }
        };
        for (i, f) in inv.files.iter().enumerate() {
            if !extension(&f.path).eq_ignore_ascii_case("cs") {
                continue;
            }
            for ty in f.symbols.iter().filter(|s| is_type(s)) {
                if let Some(path) = scopes.type_path(&ty.id) {
                    let item = registry.types.entry(path.to_owned()).or_insert(Some(i));
                    if item.is_some_and(|file| file != i) {
                        *item = None;
                    }
                }
            }
            for ns in scopes.namespaces(&f.path) {
                let name = normalize(ns);
                add(name.clone(), i, false);
                for prefix in &prefixes {
                    if prefix.is_empty()
                        || prefix == &name
                        || name
                            .strip_prefix(prefix)
                            .is_some_and(|s| s.starts_with('.'))
                    {
                        continue;
                    }
                    add(format!("{prefix}.{name}"), i, true);
                }
            }
        }
        registry
    }

    pub fn resolve_type(&self, spec: &str) -> Option<(usize, f64, &'static str)> {
        let i = self.types.get(&normalize(spec)).copied().flatten()?;
        Some((
            i,
            0.86,
            "C# type import resolved through local type declaration",
        ))
    }

    pub fn resolve(&self, spec: &str) -> Option<(usize, f64, &'static str)> {
        let (i, project) = self.namespaces.get(&normalize(spec)).copied().flatten()?;
        Some(if project {
            (
                i,
                0.87,
                "C# namespace import resolved through .csproj root namespace",
            )
        } else {
            (
                i,
                0.86,
                "C# namespace import resolved through local namespace",
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_prefixes_and_ambiguous_namespaces() {
        let inv = Inventory {
            files: [
                ("A.cs", "namespace Core;"),
                ("B.cs", "namespace Shared { class B {} }"),
                ("C.cs", "namespace Shared;"),
                (
                    "Worker.csproj",
                    "<RootNamespace>Org.App</RootNamespace><AssemblyName>Lib</AssemblyName>",
                ),
            ]
            .into_iter()
            .map(|(path, content)| File {
                path: path.into(),
                content: content.into(),
                ..Default::default()
            })
            .collect(),
            ..Default::default()
        };
        let registry = Registry::new(&inv, &type_imports::Index::new(&inv));
        assert_eq!(registry.resolve("Core").unwrap().1, 0.86);
        assert_eq!(registry.resolve("Org.App.Core").unwrap().1, 0.87);
        assert_eq!(registry.resolve("Lib.Core").unwrap().0, 0);
        assert!(registry.resolve("Shared").is_none());
        assert!(registry.resolve("Lib.Shared").is_none());
    }
}
