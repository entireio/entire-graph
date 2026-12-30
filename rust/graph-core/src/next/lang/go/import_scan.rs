use super::*;

pub(super) fn same_package(s: &str, target: &str) -> bool {
    s.ends_with(".go")
        && target.ends_with(".go")
        && !target.ends_with("_test.go")
        && directory(target) == directory(s)
}
impl Binder<'_, '_> {
    pub(super) fn go(&mut self, content: &str, found: &mut ImportSpecs) {
        let specs = &mut found.names;
        #[cfg(metal_gpu)]
        if let Some(items) = crate::next::gpu::extract::modules(self.f, content, true) {
            for (module, alias) in items {
                specs.insert(module.into());
                self.go_module(module, alias);
            }
            return;
        }
        let lines = import_lines(content);
        let mut in_block = false;
        for line in lines.map(str::trim) {
            if !in_block && line.starts_with("import (") {
                in_block = true;
                continue;
            }
            if in_block && line.starts_with(')') {
                in_block = false;
                continue;
            }
            if !in_block && !line.starts_with("import") {
                continue;
            }
            let re = if in_block {
                re!(r#"^(?:([A-Za-z0-9_]+)\s+)?"([^"]+)""#)
            } else {
                re!(r#"^import\s+(?:([A-Za-z0-9_]+)\s+)?"([^"]+)""#)
            };
            if let Some(c) = re.captures(line) {
                let module = &c[2];
                specs.insert(module.into());
                self.go_module(module, c.get(1).map(|m| m.as_str()));
            }
        }
    }

    fn go_module(&mut self, module: &str, alias: Option<&str>) {
        let alias = alias.map_or_else(
            || {
                module
                    .trim_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .trim_end_matches(".git")
                    .replace('-', "_")
            },
            str::to_owned,
        );
        if alias != "_" {
            self.bind(&alias, module)
        }
    }
}
