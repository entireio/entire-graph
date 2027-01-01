use super::*;

pub(in crate::edges) fn derived(path: &str) -> bool {
    path.rsplit('/').next().is_some_and(|s| s.contains("--"))
        || path.split('/').any(|part| {
            matches!(
                part.to_ascii_lowercase().as_str(),
                "migration"
                    | "migrations"
                    | "update"
                    | "updates"
                    | "upgrade"
                    | "upgrades"
                    | "downgrade"
                    | "downgrades"
            )
        })
}

/// A migration can inline a canonical routine. Keep its exact local call
/// and link each non-migration definition with the same schema and kind.
pub(super) fn canonical<'a>(local: &Symbol, all: &ByName<'a>) -> Vec<&'a Symbol> {
    if !derived(&local.file_path) {
        return vec![];
    }
    let mut seen = HashSet::new();
    all.get(local.name.as_str())
        .into_iter()
        .flatten()
        .copied()
        .filter(|s| {
            s.language == "SQL"
                && !s.local
                && s.kind == local.kind
                && s.qualified_name == local.qualified_name
                && !derived(&s.file_path)
                && seen.insert(&s.id)
        })
        .collect()
}
