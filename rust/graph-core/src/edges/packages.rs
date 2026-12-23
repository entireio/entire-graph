//! Package declarations and optional manifest aliases for JVM and PHP files.
use super::*;
use serde_json::Value;

type Target = (usize, f64, &'static str);
#[derive(Default)]
pub(super) struct Packages {
    jvm: HashMap<String, Target>,
    php: HashMap<String, Option<Target>>,
    php_functions: HashMap<String, Option<Target>>,
}

fn class_name(spec: &str) -> String {
    let name = re!(r"(?i)^(?:function|const)\s+").replace(spec.trim(), "");
    let name = re!(r"(?i)\s+as\s+").split(&name).next().unwrap();
    re!(r"[./\\]+")
        .replace_all(name.trim(), "\\")
        .trim_matches('\\')
        .to_owned()
}

impl Packages {
    pub fn new(inv: &Inventory) -> Self {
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
                let content = String::from_utf8_lossy(&f.content);
                let key = re!(r"(?m)^\s*package\s+([A-Za-z_][A-Za-z0-9_.]*)")
                    .captures(&content)
                    .map_or_else(|| base.to_owned(), |c| format!("{}.{base}", &c[1]));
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
                let content = String::from_utf8_lossy(&f.content);
                let content = resolver::masked(&content);
                let ns =
                    re!(r"(?im)(?:^|<\?php)\s*namespace\s+([A-Za-z_][A-Za-z0-9_\\]*)\s*(?:[;{]|$)")
                        .captures(&content)
                        .map_or_else(String::new, |c| format!("{}\\", class_name(&c[1])));
                for symbol in f
                    .symbols
                    .iter()
                    .filter(|s| s.kind == "function" && !s.local)
                {
                    let key = format!("{ns}{}", symbol.name);
                    this.php_functions
                        .entry(key)
                        .and_modify(|t| *t = None)
                        .or_insert(Some((
                            i,
                            0.87,
                            "PHP namespace import resolved through local function declaration",
                        )));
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
                // Use the same PHP declarations as the graph, including
                // attributes, readonly classes and combined modifiers.
                for symbol in f.symbols.iter().filter(|s| {
                    !s.local && matches!(s.kind.as_str(), "class" | "interface" | "trait" | "enum")
                }) {
                    let name = format!("{ns}{}", symbol.name);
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

    pub fn resolve(&self, path: &str, spec: &str) -> Option<Target> {
        if extension(path) == "php" {
            let entries = if re!(r"(?i)^function\s+").is_match(spec) {
                &self.php_functions
            } else {
                &self.php
            };
            return entries.get(&class_name(spec)).copied().flatten();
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
        let packages = Packages::new(&inv);
        assert_eq!(
            packages.resolve("Demo.kt", "example.Util.run").unwrap().0,
            0
        );
        assert_eq!(packages.resolve("Demo.kt", "example.Util.*"), None);
        assert_eq!(packages.resolve("Demo.php", r"Domain\Widget"), None);
    }
}
