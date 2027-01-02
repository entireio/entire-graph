//! Package declarations and optional manifest aliases for JVM and PHP files.
use super::*;
#[path = "../lang/jvm/package_lookup.rs"]
mod jvm_package_lookup;
#[path = "../lang/php/package_lookup.rs"]
mod php_package_lookup;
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

impl Packages {
    pub fn new(inv: &Inventory, scopes: &type_imports::Index<'_>) -> Self {
        let mut this = Self::default();
        let mut jvm = jvm_package_lookup::Manifests::default();
        let mut composer = Vec::new();
        for (path, content) in manifest_sources(inv) {
            match path.rsplit('/').next().unwrap_or_default() {
                "composer.json" => php_package_lookup::composer_roots(content, &mut composer),
                name => jvm.record(path, name, content),
            }
        }
        let prefixes = jvm.prefixes();
        for (i, f) in inv.files.iter().enumerate() {
            if matches!(f.import_suffix(), "java" | "kt" | "kts" | "scala" | "sc") {
                this.register_jvm(f, i, scopes, &prefixes);
            } else if f.language == "PHP" {
                this.register_php(f, i, scopes, &composer);
            }
        }
        this
    }
    pub fn resolve(&self, suffix: &str, spec: &str) -> Option<Target> {
        if suffix == "php" {
            self.php_target(spec)
        } else {
            self.jvm_target(spec)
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
        assert_eq!(packages.resolve("kt", "example.Util.run").unwrap().0, 0);
        assert_eq!(packages.resolve("kt", "example.Util.*"), None);
        assert_eq!(packages.resolve("php", r"Domain\Widget"), None);
    }
}
