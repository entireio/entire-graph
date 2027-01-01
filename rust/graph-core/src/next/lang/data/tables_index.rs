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
    if let Some(name) = crate::syntax::sql_tables::declared_name(file, table, source) {
        return name;
    }
    let signature = crate::syntax::sql_tables::declaration_text(file, source);
    let fallback = || {
        table
            .qualified_name
            .split('.')
            .map(str::to_ascii_lowercase)
            .collect()
    };
    let keyword = if table.kind == "view" {
        re!(r"(?i)\bview\s+(?:if\s+not\s+exists\s+)?")
    } else {
        re!(r"(?i)\btable\s+(?:if\s+not\s+exists\s+)?")
    };
    let Some(header) = keyword.find(&signature) else {
        return fallback();
    };
    let mut spelling = signature[header.end()..].trim_start();
    if let Some(parts) = crate::syntax::sql_tables::read_name(file, spelling) {
        return parts;
    }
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

fn sqlite_source(file: &File) -> bool {
    file.sqlite()
}

#[derive(Default)]
pub(super) struct Tables<'a> {
    // None means ambiguous. Do not guess a search_path across schema files.
    names: HashMap<Vec<String>, Option<&'a Symbol>>,
    sqlite_names: HashMap<Vec<String>, Option<&'a Symbol>>,
    trigger_subjects: HashMap<String, Option<&'a Symbol>>,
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
        if inv
            .files
            .iter()
            .any(|f| f.language == "SQL" && sqlite_source(f))
        {
            for (name, target) in &index.names {
                let folded = name.iter().map(|p| p.to_ascii_lowercase()).collect();
                index
                    .sqlite_names
                    .entry(folded)
                    .and_modify(|s| *s = None)
                    .or_insert(*target);
            }
        }
        // SQLite permits INSTEAD OF triggers on views. Keep their names
        // separate so ordinary table references and foreign keys cannot
        // start resolving to a view. Apply SQLite folding only to the
        // trigger header, even in a generic .sql migration.
        if crate::next::use_family("SQL")
            && inv.files.iter().any(|f| {
                !f.skip && f.language == "SQL" && f.symbols.iter().any(|s| s.kind == "trigger")
            })
        {
            let subjects = &mut index.trigger_subjects;
            let mut insert = |name: &str, target| {
                subjects
                    .entry(name.to_ascii_lowercase())
                    .and_modify(|s| *s = None)
                    .or_insert(target);
            };
            for (parts, target) in &index.names {
                if let [short] = parts.as_slice() {
                    insert(short, *target);
                }
            }
            for file in inv.files.iter().filter(|f| !f.skip && f.language == "SQL") {
                for view in file.symbols.iter().filter(|s| s.kind == "view") {
                    if let Some(short) = table_key(view, file).last() {
                        insert(short, Some(view));
                    }
                }
            }
        }
        index
    }

    // SQLite treats quoted and bare identifiers alike. Generic SQL must
    // still distinguish a quoted "Sales" from bare sales. Only use this
    // index for files detected as SQLite. Names that only differ in case are
    // two tables to the other files of the repository, so keep the exact one.
    fn lookup(&self, file: &File, parts: &[String]) -> Option<&'a Symbol> {
        if sqlite_source(file) {
            let folded: Vec<_> = parts.iter().map(|p| p.to_ascii_lowercase()).collect();
            let table = self.sqlite_names.get(&folded).copied().flatten();
            if table.is_none() && crate::next::use_family("SQL") {
                return self.names.get(parts).copied().flatten();
            }
            table
        } else {
            self.names.get(parts).copied().flatten()
        }
    }

    pub(super) fn resolve(
        &self,
        f: &File,
        emit: &mut dyn FnMut(Relation),
    ) -> Result<(), Diagnostic> {
        if self.names.is_empty() && self.trigger_subjects.is_empty() {
            return Ok(());
        }
        let mut owners: Vec<_> = f
            .symbols
            .iter()
            .filter(|s| {
                matches!(s.kind.as_str(), "table" | "function" | "view")
                    || s.kind == "trigger" && crate::next::use_family("SQL")
            })
            .collect();
        owners.sort_by_key(|s| s.source_start_byte);
        // The nearest earlier owner that ends after each one starts. Following
        // these leads from a site to the symbols around it, innermost first.
        let mut around: Vec<Option<usize>> = Vec::with_capacity(owners.len());
        if crate::next::use_family("SQL") {
            for (i, s) in owners.iter().enumerate() {
                let mut outer = i.checked_sub(1);
                while let Some(j) = outer.filter(|&j| owners[j].source_end_byte <= s.source_start_byte) {
                    outer = around[j];
                }
                around.push(outer);
            }
        }
        let mut edges = Vec::<Relation>::new();
        let mut seen = HashMap::new();
        crate::syntax::sql_tables::references(f, |site| {
            let target = if site.kind == "sql_trigger_table" {
                site.table
                    .last()
                    .and_then(|name| self.trigger_subjects.get(&name.to_ascii_lowercase()))
                    .copied()
                    .flatten()
            } else {
                self.lookup(f, &site.table)
            };
            let Some(target) = target else {
                return;
            };
            let (from, path) = if let Some(alter) = site.alter {
                let Some(owner) = self.lookup(f, &alter) else {
                    return;
                };
                (&owner.id, owner.file_path.as_str())
            } else {
                let i = owners.partition_point(|s| s.source_start_byte <= site.offset);
                let mut nearest = i.checked_sub(1);
                while let Some(j) = nearest.filter(|&j| owners[j].source_end_byte <= site.offset) {
                    nearest = around.get(j).copied().flatten();
                }
                let owner = nearest.map(|j| owners[j]);
                // A migration may repeat a canonical table's self-reference.
                if site.kind == "sql_foreign_key"
                    && owner.is_none_or(|s| {
                        s.kind != "table"
                            || self
                                .lookup(f, &table_key(s, f))
                                .is_some_and(|t| t.id == target.id)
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

#[test]
fn sqlite_folds_quoted_identifiers_without_changing_standard_sql() {
    for (path, count) in [
        ("schema.sqlite.sql", 1),
        ("schema.sql", 0),
        ("sqlite/schema.sql", 1),
    ] {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "SQL".into(),
                content: br#"CREATE TABLE Orders (id integer);
CREATE VIEW summary AS SELECT id FROM "OrDerS";"#
                    .to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut edges = Vec::new();
        Tables::new(&inv)
            .resolve(&inv.files[0], &mut |r| edges.push(r))
            .expect("SQL references");
        assert!(inv.failures.is_empty());
        assert_eq!(edges.len(), count, "{path} {edges:?}");
        if let Some(edge) = edges.first() {
            assert!(edge.from_id.ends_with(":summary") && edge.to_id.ends_with(":Orders"));
        }
    }
}

// Content detects SQLite in files that the path rule never covered. They gain
// its folding, and keep a name that only its exact spelling can resolve.
#[test]
fn sqlite_by_content_folds_and_keeps_exact_names() {
    for (sql, target) in [
        ("CREATE TABLE Orders (id int); CREATE VIEW v AS SELECT 1 FROM \"OrDerS\";", "Orders"),
        (
            "CREATE TABLE a (id int); CREATE TABLE \"A\" (id int); CREATE VIEW v AS SELECT 1 FROM a;",
            "a",
        ),
    ] {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                id: "file:schema.sql".into(),
                path: "schema.sql".into(),
                language: "SQL".into(),
                content: format!("PRAGMA foreign_keys = ON;\n{sql}").into_bytes(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut edges = Vec::new();
        assert!(Tables::new(&inv)
            .resolve(&inv.files[0], &mut |r| edges.push(r))
            .is_ok());
        assert_eq!(edges.len(), 1, "{sql}: {edges:?}");
        assert!(edges[0].to_id.ends_with(&format!(":{target}")), "{edges:?}");
    }
}

#[test]
fn sqlite_instead_of_trigger_targets_a_unique_view() {
    for (extra, count) in [("", 1), ("CREATE VIEW other.orders AS SELECT 1;", 0)] {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                id: "file:model.sql".into(),
                path: "model.sql".into(),
                language: "SQL".into(),
                content: format!(
                    r#"CREATE VIEW Orders AS SELECT 1;
{extra}
CREATE TRIGGER monitor INSTEAD OF DELETE ON "oRDers" BEGIN SELECT 1; END;"#
                )
                .into_bytes(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut edges = Vec::new();
        assert!(Tables::new(&inv)
            .resolve(&inv.files[0], &mut |r| edges.push(r))
            .is_ok());
        assert_eq!(edges.len(), count, "{edges:?}");
        if let Some(edge) = edges.first() {
            assert!(edge.from_id.ends_with(":monitor") && edge.to_id.ends_with(":Orders"));
        }
    }
}
