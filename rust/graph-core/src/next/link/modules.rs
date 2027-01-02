pub(crate) use super::js_maps::Maps as ScriptMaps;
use super::*;
use std::sync::Arc;

#[path = "../lang/dotnet/imports.rs"]
mod csharp;
pub(super) use csharp::namespace_changes as csharp_namespaces;
#[path = "module_calls.rs"]
mod module_calls;
#[path = "packages.rs"]
mod packages;
#[path = "../lang/rust/imports.rs"]
mod rust_modules;
pub(super) use rust_modules::Registry as RustRegistry;
pub(super) use rust_modules::{mask_codegen, rust_bindings};

#[path = "../lang/dart/module_lookup.rs"]
mod dart_module_lookup;
#[path = "../lang/dotnet/module_lookup.rs"]
mod dotnet_module_lookup;
#[path = "../lang/go/module_lookup.rs"]
mod go_module_lookup;
#[path = "../lang/javascript/module_lookup.rs"]
mod javascript_module_lookup;
#[path = "../lang/php/module_lookup.rs"]
mod php_module_lookup;
#[path = "../lang/python/module_lookup.rs"]
mod python_module_lookup;
#[path = "../lang/rust/module_lookup.rs"]
mod rust_module_lookup;

pub(super) use go_module_lookup::{go_package, go_roots};
use javascript_module_lookup::Package;
pub(super) use javascript_module_lookup::{
    active_target, local_export_lists, target, Blocked, Conditions,
};
use python_module_lookup::PythonExports;

pub(crate) fn rust_registry(inv: &Inventory) -> Option<[u8; 32]> {
    rust_modules::Registry::new(inv).fingerprint(inv)
}

// File IMPORTS edges use the first package member in inventory order,
// preferring a non-test file. Cache validation must use exactly that choice.
pub(crate) fn go_targets(inv: &Inventory) -> HashMap<String, usize> {
    go_module_lookup::go_targets(inv)
}

pub struct Modules<'a> {
    pub(super) type_imports: type_imports::Index<'a>,
    pub(super) ocaml_types: ocaml::QualifiedTypes<'a>,
    pub(super) sql_types: crate::syntax::sql_names::Types<'a>,
    local: Arc<structure::Index>,
    declared: HashMap<(&'a str, &'a str), Option<usize>>,
    pubspecs: HashMap<&'a str, &'a str>,
    inv: &'a Inventory,
    go: HashMap<String, usize>,
    go_aliases: HashMap<&'a str, Vec<&'a str>>,

    packages_by_name: packages::Packages,
    python: python_modules::Registry,
    python_exports: HashMap<usize, std::sync::OnceLock<PythonExports>>,
    // Which own-directory paths of each shell file hold that directory, by
    // site, worked out when first needed.
    shell_sites: HashMap<usize, std::sync::OnceLock<Vec<bool>>>,
    // The functions and aliases each shell file and the files it sources
    // define, worked out when first needed.
    shell_defines: HashMap<usize, std::sync::OnceLock<HashSet<String>>>,

    python_suffixes: HashSet<&'a str>,
    csharp: csharp::Registry,
    rust: rust_modules::Registry,
    pub(super) js_maps: js_maps::Maps,
    javascript: HashMap<&'a str, usize>,
    packages: Vec<Package>,
    pub(super) reexports: HashMap<&'a str, Vec<String>>,
    exports: HashMap<usize, HashMap<String, Vec<usize>>>,
    local_exports: HashMap<usize, HashMap<String, String>>,
    named_exports: HashMap<usize, HashMap<String, Vec<(usize, String)>>>,
}

pub(super) type Resolution = (usize, f64, &'static str);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Import,
    Require,
}

pub fn clean(root: &str, module: &str) -> String {
    let mut parts = Vec::new();
    for piece in root.split('/').chain(module.split('/')) {
        match piece {
            "" | "." => {}
            ".." if parts.last().is_some_and(|s| *s != "..") => {
                parts.pop();
            }
            _ => parts.push(piece),
        }
    }
    parts.join("/")
}
// A selective inventory may omit a manifest while retaining sources whose
// imports depend on it. The host supplies these as validated side inputs.
// Iterate them only for configuration lookups, never as graph endpoints.
pub(super) fn manifest_sources(inv: &Inventory) -> impl Iterator<Item = (&str, &[u8])> {
    inv.files
        .iter()
        .map(|f| (f.path.as_str(), f.content.as_slice()))
        .chain(
            inv.manifests
                .iter()
                .map(|(p, b)| (p.as_str(), b.as_slice())),
        )
}

impl<'a> Modules<'a> {
    pub(super) fn full(&self) -> bool {
        self.inv.full
    }

    pub(super) fn scope_timeout_us(&self) -> Option<u64> {
        self.inv.scope_timeout.as_ref().map(|(micros, _)| *micros)
    }

    #[cfg(test)]
    pub fn new(inv: &'a Inventory) -> Self {
        Self::with_maps(inv, js_maps::Maps::new(inv))
    }

    pub(crate) fn with_maps(inv: &'a Inventory, js_maps: js_maps::Maps) -> Self {
        let mut local = structure::Index::default();
        let type_imports = type_imports::Index::new(inv);
        let mut this = Self {
            local: Default::default(),
            declared: HashMap::new(),
            pubspecs: HashMap::new(),
            inv,
            ocaml_types: Default::default(),
            sql_types: Default::default(),
            go: go_targets(inv),
            go_aliases: HashMap::new(),
            packages_by_name: packages::Packages::new(inv, &type_imports),
            python: python_modules::Registry::new(inv),
            python_exports: HashMap::new(),
            shell_sites: HashMap::new(),
            shell_defines: HashMap::new(),
            python_suffixes: HashSet::new(),
            csharp: csharp::Registry::new(inv, &type_imports),
            type_imports,
            rust: rust_modules::Registry::new(inv),
            js_maps,
            javascript: HashMap::new(),
            packages: Vec::new(),
            exports: HashMap::new(),
            reexports: HashMap::new(),
            named_exports: HashMap::new(),
            local_exports: HashMap::new(),
        };
        for (i, f) in inv.files.iter().enumerate() {
            local.push_file(&f.path, i);
            if f.import_extension.as_deref() == Some(".go") && !stem(&f.path).ends_with("_test") {
                this.go_aliases
                    .entry(directory(&f.path))
                    .or_default()
                    .push(&f.path);
            }

            if f.module_sites.as_ref().is_some_and(|s| s.shell.is_some()) {
                this.shell_sites.insert(i, Default::default());
                this.shell_defines.insert(i, Default::default());
            }
            this.index_python_path(i, f, &mut local);
            if matches!(f.language.as_str(), "Perl" | "Elixir") {
                for s in f.symbols.iter().filter(|s| s.kind == "module") {
                    this.declared
                        .entry((&f.language, &s.qualified_name))
                        .and_modify(|prev| {
                            if *prev != Some(i) {
                                *prev = None
                            }
                        })
                        .or_insert(Some(i));
                }
            }
            this.index_javascript_path(i, &f.path);
        }
        // A committed symlink to a listed file resolves to that file, so an
        // import through the link names the target. Links to anything else
        // were never sent.
        for (alias, target) in &inv.aliases {
            let Some(i) = local.file(target) else {
                continue;
            };
            local.push_file(alias, i);
            this.index_javascript_path(i, alias);
        }
        // Use the very same path and alias index for IMPORTS and for the
        // C++ using declarations made visible by each parsed include.
        this.local = Arc::new(local);
        this.type_imports
            .cpp
            .set_paths(&inv.files, this.local.clone());
        for (path, content) in manifest_sources(inv) {
            this.index_dart_package(path, content);
            this.index_javascript_package(path, content);
        }
        this.index_javascript_exports();
        this
    }
    // Whether a JVM file in this repository declares the package.
    pub fn jvm_package(&self, name: &str) -> bool {
        self.packages_by_name.jvm_package(name)
    }

    pub fn resolve(&self, path: &str, spec: &str) -> Option<Resolution> {
        let suffix = self
            .file(path)
            .map_or_else(|| extension(path), File::import_suffix);
        self.resolve_in(path, spec, self.js_maps.static_mode(path, suffix))
    }

    pub(super) fn resolve_in(&self, path: &str, spec: &str, mode: Mode) -> Option<Resolution> {
        let importer = self.local.file(path).map(|i| &self.inv.files[i]);
        let alias = importer.and_then(|f| f.import_extension.as_deref());
        let ext = alias
            .and_then(|s| s.strip_prefix('.'))
            .unwrap_or_else(|| extension(path));

        if ext.eq_ignore_ascii_case("razor") || ext.eq_ignore_ascii_case("cshtml") {
            return self.csharp.resolve(spec);
        }

        if let Some(f) = importer.filter(|f| f.module_sites.is_some()) {
            return self
                .module_file(f, spec)
                .filter(|&i| self.inv.files[i].path != path)
                .map(|i| (i, 0.9, "module reference resolved to local file"));
        }
        if let Some(i) = self.local.import_as(path, spec, alias) {
            return Some((i, 0.95, "relative import resolved to local file"));
        }
        // Match extensionless imports of an aliased script only after the
        // standard resolver has tried every native candidate.
        if js_import_extension(ext) && (spec.starts_with("./") || spec.starts_with("../")) {
            let key = clean(directory(path), spec);
            if let Some(&i) = self.javascript.get(key.as_str()) {
                if self.inv.files[i].import_extension.is_some() {
                    return Some((i, 0.95, "relative import resolved to local file"));
                }
            }
        }

        let target = match ext {
            "php" => self
                .php_include(path, spec)
                .filter(|&i| self.inv.files[i].path != path)
                .map(|i| (i, 0.9, "PHP include resolved to local file"))
                .or_else(|| self.packages_by_name.resolve(ext, spec)),
            "java" | "kt" | "kts" | "scala" | "sc" => self.packages_by_name.resolve(ext, spec),
            "py" | "pyi" if !spec.starts_with('.') => self.python_import(path, spec),
            "cs" => self.csharp.resolve(spec),
            "rs" => self.rust_import(path, spec),
            "go" => self.go_import(spec),
            _ if js_import_extension(ext) && !spec.starts_with('.') => {
                self.javascript_import(path, spec, mode, importer)
            }
            _ => None,
        };
        target.filter(|&(i, _, _)| self.inv.files[i].path != path)
    }
    pub(super) fn index(&self, path: &str) -> Option<usize> {
        self.local.file(path)
    }
    pub(super) fn file(&self, path: &str) -> Option<&'a File> {
        self.inv.files.get(self.local.file(path)?)
    }
    pub(super) fn source(&self, i: usize) -> &str {
        std::str::from_utf8(&self.inv.files[i].content).unwrap_or_default()
    }
    pub fn path(&self, i: usize) -> &'a str {
        &self.inv.files[i].path
    }
    pub fn id(&self, i: usize) -> &'a str {
        &self.inv.files[i].id
    }
}
