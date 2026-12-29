//! Local JVM declarations and the manifest aliases they admit.
use super::*;

#[derive(Default)]
pub(super) struct Manifests<'a> {
    prefixes: Vec<(String, String)>,
    settings: HashMap<&'a str, String>,
    gradle: Vec<(&'a str, String, Option<String>)>,
}
impl<'a> Manifests<'a> {
    pub(super) fn record(&mut self, path: &'a str, base: &str, content: &[u8]) {
        let Self {
            prefixes,
            settings,
            gradle,
        } = self;
        match base {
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
    pub(super) fn prefixes(self) -> Vec<String> {
        let Self {
            mut prefixes,
            settings,
            gradle,
        } = self;
        for (dir, g, artifact) in gradle {
            if let Some(a) = artifact.or_else(|| settings.get(dir).cloned()) {
                prefixes.push((g, a))
            }
        }
        prefixes
            .into_iter()
            .map(|(g, a)| {
                re!(r"[^A-Za-z0-9]+")
                    .replace_all(&format!("{g}.{a}"), ".")
                    .trim_matches('.')
                    .to_owned()
            })
            .filter(|s| !s.is_empty())
            .collect()
    }
}
impl Packages {
    pub(super) fn register_jvm(
        &mut self,
        f: &File,
        i: usize,
        scopes: &type_imports::Index<'_>,
        prefixes: &[String],
    ) {
        let base = stem(&f.path).rsplit('/').next().unwrap_or_default();
        let package = scopes.namespace(&f.path, 0);
        self.jvm_packages.insert(package.to_owned());
        let key = if package.is_empty() {
            base.to_owned()
        } else {
            format!("{package}.{base}")
        };
        for prefix in prefixes {
            if &key != prefix && !key.starts_with(&format!("{prefix}.")) {
                self.jvm.entry(format!("{prefix}.{key}")).or_insert((
                    i,
                    0.9,
                    "JVM package import resolved through Maven/Gradle package identity",
                ));
            }
        }
        self.jvm.entry(key).or_insert((
            i,
            0.9,
            "JVM package import resolved through package declaration",
        ));
    }
    pub fn jvm_package(&self, name: &str) -> bool {
        self.jvm_packages.contains(name)
    }

    pub(super) fn jvm_target(&self, spec: &str) -> Option<Target> {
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
