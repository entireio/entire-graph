//! Package declarations and optional manifest aliases for JVM and PHP files.
use super::*;
use serde_json::Value;

type Target = (usize, f64, &'static str);
#[derive(Default)]
pub(super) struct Packages {
    jvm: HashMap<String, Target>,
    // Declared JVM packages. A file may declare more top-level types than
    // its file name, so an unresolved class in such a package is not external.
    jvm_packages: HashSet<String>,
    php: HashMap<String, Option<Target>>,
    // Retain the symbol as well as the file. One file can declare the same
    // short function name in two different namespaces.
    php_functions: HashMap<String, Option<(usize, usize)>>,
}

fn class_name(spec: &str) -> String {
    let name = re!(r"(?i)\s+as\s+").split(spec.trim()).next().unwrap();
    re!(r"[./\\]+")
        .replace_all(name.trim(), "\\")
        .trim_matches('\\')
        .to_ascii_lowercase()
}

impl Packages {
    pub fn new(inv: &Inventory, scopes: &type_imports::Index<'_>) -> Self {
        let mut this = Self::default();
        let mut prefixes = Vec::new();
        let mut composer = Vec::new();
        let mut settings = HashMap::new();
        let mut gradle = Vec::new();
        for (path, content) in manifest_sources(inv) {
            let base = path.rsplit('/').next().unwrap();
            match base {
                "composer.json" => {
                    let Ok(json) = serde_json::from_slice::<Value>(content) else {
                        continue;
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
                "pom.xml" => {
                    let src = String::from_utf8_lossy(content);
                    if let (Some(g), Some(a)) = (
                        re!(r"(?s)<groupId>([^<]+)</groupId>").captures(&src),
                        re!(r"(?s)<artifactId>([^<]+)</artifactId>").captures(&src),
                    ) {
                        prefixes.push((g[1].trim().to_owned(), a[1].trim().to_owned()));
                    }
                }
                "settings.gradle" | "settings.gradle.kts" | "build.gradle" | "build.gradle.kts" => {
                    let src = String::from_utf8_lossy(content);
                    let mut fields = HashMap::new();
                    for c in re!(r#"(?m)^\s*(group|archivesBaseName|archivesName|rootProject\.name)\s*(?:=|\()\s*["']([^"']+)["']"#).captures_iter(&src){
                        fields.insert(c[1].to_owned(),c[2].to_owned());
                    }
                    if let Some(name) = fields.remove("rootProject.name") {
                        settings.insert(directory(path), name);
                    }
                    if let Some(g) = fields.remove("group") {
                        gradle.push((
                            directory(path),
                            g,
                            fields
                                .remove("archivesBaseName")
                                .or_else(|| fields.remove("archivesName")),
                        ));
                    }
                }
                _ => (),
            }
        }
        for (dir, g, artifact) in gradle {
            if let Some(a) = artifact.or_else(|| settings.get(dir).cloned()) {
                prefixes.push((g, a))
            }
        }
        let prefixes: Vec<_> = prefixes
            .into_iter()
            .map(|(g, a)| {
                re!(r"[^A-Za-z0-9]+")
                    .replace_all(&format!("{g}.{a}"), ".")
                    .trim_matches('.')
                    .to_owned()
            })
            .filter(|s| !s.is_empty())
            .collect();
        for (i, f) in inv.files.iter().enumerate() {
            if matches!(extension(&f.path), "java" | "kt" | "kts" | "scala" | "sc") {
                let base = stem(&f.path).rsplit('/').next().unwrap();
                let package = scopes.namespace(&f.path, 0);
                this.jvm_packages.insert(package.to_owned());
                let key = if package.is_empty() {
                    base.to_owned()
                } else {
                    format!("{package}.{base}")
                };
                for prefix in &prefixes {
                    if &key != prefix && !key.starts_with(&format!("{prefix}.")) {
                        this.jvm.entry(format!("{prefix}.{key}")).or_insert((
                            i,
                            0.9,
                            "JVM package import resolved through Maven/Gradle package identity",
                        ));
                    }
                }
                this.jvm.entry(key).or_insert((
                    i,
                    0.9,
                    "JVM package import resolved through package declaration",
                ));
            } else if f.language == "PHP" {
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
                    this.php_functions
                        .entry(key)
                        .and_modify(|t| *t = None)
                        .or_insert(Some((i, index)));
                }
                let mut register = |name: String, target: Target| {
                    this.php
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
                let recovered = re!(r"(?im)^\s*(?:abstract\s+|final\s+)?(?:class|interface|trait|enum)\s+([A-Za-z_][A-Za-z0-9_]*)\b").captures_iter(&content).map(|c| (c.get(0).unwrap().start(),c.get(1).unwrap().as_str()));
                for (offset, ty) in
                    parsed.chain(fallback.then_some(recovered).into_iter().flatten())
                {
                    let ns = scopes.namespace(&f.path, offset);
                    let ty = ty.to_ascii_lowercase();
                    let name = if ns.is_empty() {
                        ty
                    } else {
                        format!("{}\\{ty}", class_name(ns))
                    };
                    for (prefix, dir) in &composer {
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
        }
        this
    }

    pub(super) fn php_function(&self, spec: &str) -> Option<(usize, usize)> {
        let name = imports::php_function_path(spec)?;
        *self.php_functions.get(&class_name(name))?
    }

    // A present key with no unique declaration still shadows the global
    // function. Fall back on a missing key only, before unwrapping its value.
    pub(super) fn php_bare_function(&self, namespace: &str, name: &str) -> Option<(usize, usize)> {
        let name = name.to_ascii_lowercase();
        let local = format!("{}\\{name}", class_name(namespace));
        *self
            .php_functions
            .get(&local)
            .or_else(|| self.php_functions.get(&name))?
    }

    pub fn jvm_package(&self, name: &str) -> bool {
        self.jvm_packages.contains(name)
    }

    pub fn resolve(&self, path: &str, spec: &str) -> Option<Target> {
        if extension(path) == "php" {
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
            return self.php.get(&class_name(spec)).copied().flatten();
        }
        if spec.ends_with(".*") {
            return None;
        }
        let mut probe = spec.trim();
        loop {
            if let Some(t) = self.jvm.get(probe) {
                return Some(*t);
            }
            probe = probe.rsplit_once('.')?.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_jvm_class_before_member_and_no_ambiguous_php() {
        let mut inv = Inventory::default();
        for (path, language, text) in [
            ("src/Util.kt", "Kotlin", "package example\nclass Util {}"),
            ("A.php", "PHP", "<?php\nnamespace Domain;\nclass Widget {}"),
            ("B.php", "PHP", "<?php\nnamespace Domain;\nclass Widget {}"),
        ] {
            inv.files.push(File {
                path: path.into(),
                language: language.into(),
                content: text.as_bytes().into(),
                ..Default::default()
            });
        }
        let packages = Packages::new(&inv, &type_imports::Index::new(&inv));
        assert_eq!(
            packages.resolve("Demo.kt", "example.Util.run").unwrap().0,
            0
        );
        assert_eq!(packages.resolve("Demo.kt", "example.Util.*"), None);
        assert_eq!(packages.resolve("Demo.php", r"Domain\Widget"), None);
    }
}
