// .csproj prefixes augment direct namespace declarations. Multiple defining
// files leave an external import, even when either is in the caller's folder.
use super::*;

#[derive(Default)]
pub(super) struct Registry {
    namespaces: HashMap<String, Option<(usize, bool)>>,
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

// The import registry needs the first declared namespace. Razor can
// qualify all types in a file only when that namespace is unambiguous.
// Masking preserves byte offsets and hides comments and string contents.
pub(crate) fn namespace(source: &str, require_unique: bool) -> Option<&str> {
    if !source.contains("namespace") {
        return None;
    }
    let code = crate::fallback::templates::member_code(source);
    let mut declarations =
        re!(r"(?m)(?:^|[;{}])\s*namespace\s+([A-Za-z_][A-Za-z0-9_.]*)\b").captures_iter(&code);
    let name = declarations.next()?.get(1)?.range();
    if require_unique && declarations.next().is_some() {
        return None;
    }
    source.get(name)
}

impl Registry {
    pub fn new(inv: &Inventory) -> Self {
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
            let source = String::from_utf8_lossy(&f.content);
            let Some(name) = namespace(&source, false) else {
                continue;
            };
            let name = normalize(name);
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
        registry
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
        let registry = Registry::new(&inv);
        assert_eq!(registry.resolve("Core").unwrap().1, 0.86);
        assert_eq!(registry.resolve("Org.App.Core").unwrap().1, 0.87);
        assert_eq!(registry.resolve("Lib.Core").unwrap().0, 0);
        assert!(registry.resolve("Shared").is_none());
        assert!(registry.resolve("Lib.Shared").is_none());
    }
}
