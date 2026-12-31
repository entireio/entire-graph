use super::*;

pub(super) fn mask(path: &str, text: &str) -> String {
    let mut masked = resolver::masked(text).into_bytes();
    template_expressions(text.as_bytes(), &mut masked);
    let mut masked = mask_regexps(String::from_utf8(masked).unwrap_or_default()).into_bytes();
    // JSX text children are prose, `<p>LIMIT</p>`; a `.ts` file has
    // no JSX, and its `<T>` casts must stay code.
    if matches!(extension(path), "jsx" | "tsx" | "js" | "mjs" | "cjs") {
        jsx::mask_text(&mut masked);
    }
    String::from_utf8(masked).unwrap_or_default()
}

impl<'p, 'a> Pass<'p, 'a> {
    pub(super) fn script_aliases(&mut self) -> HashSet<String> {
        let constants = self.constants;
        self.bindings()
            .iter()
            .filter(|(local, b)| {
                b.member
                    .as_deref()
                    .is_some_and(|m| m != local.as_str() && constants.contains_key(m))
            })
            .map(|(local, _)| local.clone())
            .collect()
    }

    pub(super) fn script_file_read(
        &mut self,
        before: &str,
        name: &str,
        at: usize,
        seen: &mut Seen<'a>,
        emit: &mut dyn FnMut(Relation),
    ) {
        // Module code outside every declaration reads for the file,
        // `console.log(LIMIT)`, but an import or re-export names it.
        // Imports and export lists name the constant without
        // reading it; the parse tree marks them hidden.
        let target = match before.strip_suffix('.') {
            Some(q) => {
                let q = q.trim_end();
                let owner = trailing_word(q);
                let path = q[..q.len() - owner.len()].trim_end();
                if owner.is_empty() || path.ends_with('.') || !self.reads_at(q.len() - owner.len())
                {
                    None
                } else {
                    self.imported_constant(owner, name)
                }
            }
            None if !self.reads_at(at) => None,
            None => self.module_constant(name),
        };
        let file = self.f;
        if let Some((to, res)) = target {
            if seen.insert((file.id.as_str(), to.id.as_str())) {
                let mut r =
                    self.relation(to, to, res, "READS_FIELD", "read of a constant", at, name);
                r.from_id = file.id.clone();
                emit(r);
            }
        }
    }

    pub(super) fn script_constant(&mut self, name: &str) -> Option<MemberTarget<'a>> {
        let file = self.f;
        let path = file.path.as_str();
        if let Some(local) = self
            .constants
            .get(name)
            .and_then(|c| c.iter().copied().find(|c| c.file_path == path))
        {
            return Some((local, "exact"));
        }
        let constants = self.constants;
        let binding = self.bindings().get(name)?;
        if binding.module || binding.external_package() {
            return None;
        }
        // `import { LIMIT as OTHER }` reads LIMIT under the local name OTHER.
        let member = binding.member.as_deref().unwrap_or(name);
        let candidates = constants.get(member)?;
        unique(
            candidates
                .iter()
                .copied()
                .filter(|c| js(&c.language) && binding.matches_call(path, &c.file_path)),
        )
        .map(|c| (c, "import_resolved"))
    }
}

pub(super) fn namespace<'a>(
    binding: &imports::Binding<'_>,
    path: &str,
    leaf: &str,
    candidates: &Candidates<'_, 'a>,
) -> Option<MemberTarget<'a>> {
    if binding.external_package() {
        return None;
    }
    candidates.imported(leaf, |to| {
        to.file_path != path && binding.matches_call(path, &to.file_path)
    })
}

impl<'p, 'a> Pass<'p, 'a> {
    pub(super) fn script_import(
        &mut self,
        name: &str,
        candidates: &Candidates<'_, 'a>,
    ) -> Option<Option<MemberTarget<'a>>> {
        let file = self.f;
        let path = file.path.as_str();
        let binding = self.bindings().get(name)?;
        if binding.module {
            return None;
        }
        if binding.external_package() {
            return Some(None);
        }
        let member = binding.member.as_deref().unwrap_or(name);
        Some(candidates.imported(member, |to| binding.matches_call(path, &to.file_path)))
    }
}
