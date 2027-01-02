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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_keeps_local_and_links_only_canonical_routine() {
        let mut inv = Inventory {
            full: true,
            key: "local/unit".into(),
            ..Default::default()
        };
        for (path, schema) in [
            ("db/Migrations/V2.sql", "app"),
            ("ext--1.1.sql", "app"),
            ("lib.sql", "app"),
            ("other.sql", "other"),
        ] {
            let mut f = File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "SQL".into(),
                content: format!(
                    "CREATE PROCEDURE {schema}.run() AS $$\nBEGIN\nEND\n$$ LANGUAGE PLPGSQL;\n\nCREATE PROCEDURE {schema}.job() AS $$\nBEGIN\n CALL {schema}.run();\nEND\n$$ LANGUAGE PLPGSQL;\n"
                ).into_bytes(),
                ..Default::default()
            };
            f.symbols = crate::symbols::records(&inv.key, &f, crate::parse(&f).entities);
            inv.files.push(f)
        }
        let mut calls = Vec::new();
        resolve(&inv, &mut |r| {
            if r.kind == "CALLS" && r.from_id.contains("V2.sql") {
                calls.push(r)
            }
        });
        assert_eq!(calls.len(), 2);
        assert!(calls[0].to_id.contains("V2.sql"));
        assert_eq!(calls[0].resolution, "exact");
        assert!(calls[1].to_id.contains("lib.sql"));
        assert_eq!(calls[1].confidence, 0.54);
        assert_eq!(calls[1].resolution, "name_only");
    }
}
