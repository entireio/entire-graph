//! A SQL table defines the row type consumed by a view, constraint or query.
//! Use the full profile's existing type-dependency family so impact follows it.
//! File endpoints own standalone statements, as for package initializers.
use super::*;

fn table_key(table: &Symbol, file: &File) -> Vec<String> {
    // Keep identifier boundaries until we emit evidence. "Sales.Orders"
    // is one table name, distinct from a schema-qualified "Sales"."Orders".
    // Signatures collapse whitespace even inside a quoted identifier.
    let source = file
        .content
        .get(table.source_start_byte..table.source_end_byte)
        .filter(|text| !text.is_empty())
        .and_then(|text| std::str::from_utf8(text).ok())
        .unwrap_or(&table.signature);
    let signature = crate::syntax::sql_tables::declaration_text(source);
    let fallback = || {
        table
            .qualified_name
            .split('.')
            .map(str::to_ascii_lowercase)
            .collect()
    };
    let Some(header) = re!(r"(?i)\btable\s+(?:if\s+not\s+exists\s+)?").find(&signature) else {
        return fallback();
    };
    let mut spelling = signature[header.end()..].trim_start();
    let mut parts = Vec::new();
    loop {
        let Some(token) = re!(r#"^(?:"(?:""|[^"])*"|`(?:``|[^`])*`|[^\s.("`]+)"#).find(spelling)
        else {
            return fallback();
        };
        let part = token.as_str();
        parts.push(if part.starts_with(['"', '`']) {
            part[1..part.len() - 1].to_owned()
        } else {
            part.to_ascii_lowercase()
        });
        let Some(next) = spelling[token.end()..].trim_start().strip_prefix('.') else {
            break;
        };
        spelling = next.trim_start();
    }
    parts
}

#[derive(Default)]
pub(super) struct Tables<'a> {
    // None means ambiguous. Do not guess a search_path across schema files.
    names: HashMap<Vec<String>, Option<&'a Symbol>>,
}

impl<'a> Tables<'a> {
    pub(super) fn new(inv: &'a Inventory) -> Self {
        let mut index = Self::default();
        // Prefer a unique canonical definition over copies in migrations.
        // Short-name resolution still has to consider every distinct schema.
        let mut definitions = HashMap::new();
        for (file, table) in inv
            .files
            .iter()
            .filter(|f| !f.skip && f.language == "SQL")
            .flat_map(|f| {
                f.symbols
                    .iter()
                    .filter(|s| s.kind == "table")
                    .map(move |s| (f, s))
            })
        {
            let name = table_key(table, file);
            let migration = full_calls::sql::derived(&table.file_path);
            definitions
                .entry(name)
                .and_modify(|(derived, candidate)| {
                    if *derived && !migration {
                        *derived = false;
                        *candidate = Some(table);
                    } else if *derived == migration {
                        *candidate = None;
                    }
                })
                .or_insert((migration, Some(table)));
        }
        for (name, (_, candidate)) in definitions {
            if name.len() > 1 {
                index
                    .names
                    .entry(name[name.len() - 1..].to_vec())
                    .and_modify(|s| *s = None)
                    .or_insert(candidate);
            }
            index
                .names
                .entry(name)
                .and_modify(|s| *s = None)
                .or_insert(candidate);
        }
        index
    }

    pub(super) fn resolve(
        &self,
        f: &File,
        emit: &mut dyn FnMut(Relation),
    ) -> Result<(), Diagnostic> {
        if self.names.is_empty() {
            return Ok(());
        }
        let mut owners: Vec<_> = f
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "table" | "function" | "view"))
            .collect();
        owners.sort_by_key(|s| s.source_start_byte);
        let mut edges = Vec::<Relation>::new();
        let mut seen = HashMap::new();
        crate::syntax::sql_tables::references(f, |site| {
            let Some(&Some(target)) = self.names.get(&site.table) else {
                return;
            };
            let (from, path) = if let Some(alter) = site.alter {
                let Some(&Some(owner)) = self.names.get(&alter) else {
                    return;
                };
                (&owner.id, owner.file_path.as_str())
            } else {
                let i = owners.partition_point(|s| s.source_start_byte <= site.offset);
                let owner = owners[..i]
                    .last()
                    .filter(|s| s.source_end_byte > site.offset);
                // A migration may repeat a canonical table's self-reference.
                if site.kind == "sql_foreign_key"
                    && owner.is_none_or(|s| {
                        s.kind != "table"
                            || self
                                .names
                                .get(&table_key(s, f))
                                .is_some_and(|owner| owner.is_some_and(|t| t.id == target.id))
                    })
                {
                    return;
                }
                (owner.map_or(&f.id, |s| &s.id), f.path.as_str())
            };
            if from == &target.id {
                return;
            }
            let index = *seen.entry((from, &target.id)).or_insert_with(|| {
                let qualified = site.table.len() > 1;
                edges.push(Relation {
                    record_type: "relation",
                    from_id: from.clone(),
                    to_id: target.id.clone(),
                    kind: "USES_TYPE".into(),
                    confidence: if qualified { 0.95 } else { 0.8 },
                    reason: "SQL table dependency".into(),
                    relation_scope: if path == target.file_path.as_str() {
                        "file"
                    } else if directory(path) == directory(&target.file_path) {
                        "module"
                    } else {
                        "workspace"
                    }
                    .into(),
                    resolution: if qualified { "exact" } else { "name_only" }.into(),
                    target_kind: "symbol".into(),
                    provenance: "EXTRACTED".into(),
                    ..Default::default()
                });
                edges.len() - 1
            });
            append_evidence(
                &mut edges[index],
                Evidence::new(
                    site.kind,
                    &f.path,
                    site.line,
                    site.line,
                    &site.table.join("."),
                ),
            );
        })?;
        edges.into_iter().for_each(emit);
        Ok(())
    }
}
