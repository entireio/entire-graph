use super::*;

impl<'a> Calls<'a> {
    // A bare function uses a function import. Only a namespace prefix
    // can expand a type import, and an absolute path bypasses both.
    fn php_factory(
        &self,
        section: &namespaces::Section,
        at: usize,
        name: &str,
    ) -> Option<&'a Symbol> {
        let name = type_imports::php_path(name)?;
        let (first, tail) = name.split_once('\\').unwrap_or((&name, ""));
        let kind = if tail.is_empty() { "function" } else { "type" };
        let mut imports = section.imports.iter().filter(|i| i.binds(at, kind, first));
        let path = if first.is_empty() {
            name
        } else if first.eq_ignore_ascii_case("namespace") && !tail.is_empty() {
            format!("{}\\{tail}", section.name)
        } else if let Some(import) = imports.next() {
            if imports.next().is_some() {
                return None;
            }
            format!("{}{}", import.name, &name[first.len()..])
        } else if tail.is_empty() && !section.name.is_empty() {
            return self.modules.php_bare_function(&section.name, &name);
        } else {
            format!("{}\\{name}", section.name)
        };
        self.modules.php_function(&format!("function {path}"))
    }

    pub(super) fn php_binding_owner(
        &self,
        section: &namespaces::Section,
        binding: &PhpBinding,
    ) -> Option<(&'a Symbol, Source)> {
        let return_path;
        let (file, at, path, source) = match binding.value.as_ref()? {
            PhpValue::Constructor(class) => {
                (self.source, binding.at, class.as_str(), Source::Local)
            }
            PhpValue::Factory(name) => {
                let factory = self.php_factory(section, binding.at, name)?;
                let unit = self.modules.file(&factory.file_path)?;
                let result = namespaces::sites(unit)?
                    .php_returns
                    .get(&factory.source_start_byte)?;
                if let Some(after) = result.guarded_after {
                    if unit.path != self.source.path || binding.at < after {
                        return None;
                    }
                }
                return_path = type_imports::php_path(&result.path)?;
                (
                    unit,
                    factory.source_start_byte,
                    return_path.as_str(),
                    Source::Factory,
                )
            }
        };
        let type_imports::Choice::Bound(owner) = self.type_imports.php_type(file, at, path) else {
            return None;
        };
        Some((owner, source))
    }
}
