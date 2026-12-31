use super::*;

impl<'p, 'a> Pass<'p, 'a> {
    pub(super) fn python_aliases(&self) -> HashSet<String> {
        if self.text.contains("import") {
            self.modules.python_constant_aliases(&self.f.path)
        } else {
            HashSet::new()
        }
    }

    pub(super) fn python_constant(
        &mut self,
        local: &str,
        attribute: Option<&str>,
    ) -> Option<MemberTarget<'a>> {
        let modules = self.modules;
        let file = self.f;
        let constants = self.constants;
        let (source, name) = if let Some(member) = attribute {
            if modules.python_receiver_rebound(&file.path, local) {
                return None;
            }
            let (module, name) = self
                .bindings()
                .get(local)?
                .python_member(local, Some(member))?;
            (modules.path(modules.resolve(&file.path, module)?.0), name)
        } else {
            (file.path.as_str(), local)
        };
        let (path, original) = modules.python_value(source, name)?;
        let resolution = if path == file.path {
            "exact"
        } else {
            "import_resolved"
        };
        unique(
            constants
                .get(original)?
                .iter()
                .copied()
                .filter(|s| s.file_path == path),
        )
        .map(|s| (s, resolution))
    }
}

impl<'p, 'a> Pass<'p, 'a> {
    pub(super) fn python_import(
        &mut self,
        name: &str,
        candidates: &Candidates<'_, 'a>,
    ) -> Option<Option<MemberTarget<'a>>> {
        let binding = self.bindings().get(name)?;
        if binding.module {
            return None;
        }
        if let Some((_, member)) = binding.python_aliases.first() {
            return Some(candidates.imported(member, |to| {
                binding.resolved.contains(to.file_path.as_str())
            }));
        }
        // External imports shadow workspace functions with the same name.
        binding.resolved.is_empty().then_some(None)
    }
}
