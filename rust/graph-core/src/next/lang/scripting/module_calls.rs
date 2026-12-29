//! Lua module paths and Luau instance imports.
use super::*;
impl Modules<'_> {
    pub(super) fn lua_module(&self, f: &File, spec: &str) -> Option<usize> {
        let lang = f.language.as_str();
        let local = |path: &str| {
            self.local
                .file(path)
                .filter(|&i| self.inv.files[i].language == lang)
        };
        let relative = |s: &str| local(&clean(directory(&f.path), s));
        // Path literals keep their dots. Luau's file resolver also
        // handles its extension precedence and directory initializers.
        if spec.starts_with("./") || spec.starts_with("../") {
            return self
                .local
                .import(&f.path, spec)
                .filter(|&i| self.inv.files[i].language == lang)
                .or_else(|| relative(spec))
                .or_else(|| relative(&format!("{spec}.lua")))
                .or_else(|| relative(&format!("{spec}/init.lua")));
        }
        let path = spec.replace('.', "/");
        for raw in [format!("{path}.lua"), format!("{path}/init.lua")] {
            if let Some(i) = local(&raw).or_else(|| relative(&raw)) {
                return Some(i);
            }
        }
        None
    }
}

type Exports<'a> = HashMap<usize, HashMap<usize, &'a Symbol>>;
impl Modules<'_> {
    pub(super) fn lua_export<'a>(
        &'a self,
        f: &File,
        import: &crate::syntax::module_sites::Import,
        rest: &str,
        lua_exports: &mut Exports<'a>,
    ) -> Option<&'a Symbol> {
        let target = self.import_file(f, import)?;
        let file = &self.inv.files[target];
        let end = file.module_sites.as_ref()?.lua_exports.get(rest)?;
        // Resolve the declaration itself. A field can export a
        // local function under a different name.
        let functions = lua_exports.entry(target).or_insert_with(|| {
            file.symbols
                .iter()
                .filter(|s| matches!(s.kind.as_str(), "function" | "method"))
                .map(|s| (s.source_end_byte, s))
                .collect::<HashMap<_, _>>()
        });

        functions.get(end).copied()
    }
}
