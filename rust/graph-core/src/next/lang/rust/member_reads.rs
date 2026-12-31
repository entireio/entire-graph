use super::*;

impl<'p, 'a> Pass<'p, 'a> {
    pub(super) fn rust_type(
        &self,
        spelling: &str,
        leaf: &str,
        candidates: &Candidates<'_, 'a>,
    ) -> Option<Option<MemberTarget<'a>>> {
        // A path through a known module cannot refer to a namesake in an ancestor.
        let (module, _) = spelling.rsplit_once("::")?;
        let i = self.modules.rust_module(&self.f.path, module.trim())?;
        let path = self.modules.path(i);
        Some(candidates.imported(leaf, |to| to.file_path == path))
    }
    pub(super) fn rust_alias(
        &mut self,
        name: &str,
        candidates: &Candidates<'_, 'a>,
    ) -> Option<Option<MemberTarget<'a>>> {
        let file = self.f;
        let path = file.path.as_str();
        let binding = self.bindings().get(name)?;
        let member = binding.member.as_deref().filter(|m| *m != name)?;
        Some(candidates.imported(member, |to| binding.matches_call(path, &to.file_path)))
    }
}
