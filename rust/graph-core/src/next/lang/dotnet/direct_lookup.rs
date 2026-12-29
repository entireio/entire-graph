use super::*;

impl Calls<'_> {
    pub(super) fn using_static<'s>(
        &self,
        from: Option<&Symbol>,
        name: &str,
        eligible: impl Iterator<Item = &'s Symbol>,
    ) -> Option<Vec<&'s Symbol>> {
        // `using static T;` makes T's static members callable unqualified.
        // Every match must belong to one imported type; overloads share it.
        let at = from.map_or(0, |s| s.source_start_byte);
        let types: Vec<_> = self
            .type_imports
            .csharp_static_types(&self.source.path, at)
            .collect();
        // The scope chain first: locals and parameters, then members of
        // the enclosing types, their partial parts and bases. Built only
        // when a static import exists.
        if !types.is_empty() && !from.is_some_and(|f| self.csharp_scope_declares(f, name)) {
            let members: Vec<_> = eligible
                .filter(|s| {
                    s.language == "C#" && s.signature.split_whitespace().any(|w| w == "static")
                })
                .filter_map(|s| Some((self.type_imports.type_path(&s.container_id)?, s)))
                .filter(|(owner, _)| types.contains(owner))
                .collect();
            if members
                .first()
                .is_some_and(|(first, _)| members.iter().all(|(owner, _)| owner == first))
            {
                return Some(members.into_iter().map(|(_, to)| to).collect());
            }
        }
        None
    }
}
