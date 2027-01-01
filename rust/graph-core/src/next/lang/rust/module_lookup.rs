use super::*;
impl<'a> Modules<'a> {
    pub(in crate::edges) fn rust_registry(&self) -> &RustRegistry {
        &self.rust
    }
    pub(in crate::edges) fn inventory(&self) -> &'a Inventory {
        self.inv
    }

    pub(in crate::edges) fn rust_visible_package(&self, from: &str, to: &str) -> bool {
        self.rust.visible_package(from, to)
    }

    pub(in crate::edges) fn rust_included_field_module(
        &self,
        path: &str,
        module: &str,
    ) -> Option<usize> {
        self.rust.included_field_module(path, module)
    }

    // The local file of the Rust module that a whole path names, if any.
    pub(in crate::edges) fn rust_module(&self, path: &str, spec: &str) -> Option<usize> {
        self.rust.module(path, spec)
    }

    // The crate and module path of a Rust file.
    pub(in crate::edges) fn rust_place(&self, path: &str) -> Option<(String, Vec<String>)> {
        self.rust.place(path)
    }

    // The package of this repository a Rust path's first segment names.
    pub(in crate::edges) fn rust_crate(&self, path: &str, head: &str) -> Option<String> {
        self.rust.crate_named(path, head)
    }

    // The Rust files of this repository.
    pub(in crate::edges) fn rust_files(&self) -> impl Iterator<Item = &'a File> {
        self.inv.files.iter().filter(|f| f.language == "Rust")
    }

    // Whether a Rust path's first segment names a package of this
    // repository, even one several manifests declare.
    pub(in crate::edges) fn rust_declares_crate(&self, path: &str, head: &str) -> bool {
        self.rust.declares_crate(path, head)
    }
}
impl Modules<'_> {
    pub(super) fn rust_import(&self, path: &str, spec: &str) -> Option<Resolution> {
        self.rust.resolve(path, spec).map(|i| {
            (
                i,
                0.88,
                "Rust crate import resolved through local module files",
            )
        })
    }
}
