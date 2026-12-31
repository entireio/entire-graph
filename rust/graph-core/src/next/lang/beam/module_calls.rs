//! Elixir clauses sharing a function name, owner and arity denote one callable.
use super::*;
impl Modules<'_> {
    pub(super) fn elixir_clauses(&self, selected: &mut Vec<&Symbol>, arity: Option<usize>) -> bool {
        let Some(&first) = selected.first() else {
            return false;
        };
        if selected
            .iter()
            .all(|s| s.file_path == first.file_path && s.container_id == first.container_id)
        {
            let target = self
                .local
                .file(&first.file_path)
                .and_then(|i| self.inv.files[i].module_sites.as_deref());
            if let Some(target) = target {
                selected.retain(|s| {
                    target
                        .clauses
                        .get(&s.source_start_byte)
                        .zip(arity.as_ref())
                        .is_some_and(|(range, arity)| range.contains(arity))
                });
                selected.sort_by_key(|s| s.source_start_byte);
                selected.truncate(1);

                return selected.is_empty();
            }
        }
        false
    }
}
