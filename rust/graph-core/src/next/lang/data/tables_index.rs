//! A SQL table or view defines the row type consumed by a view, constraint or query.
//! Use the full profile's existing type-dependency family so impact follows it.
//! File endpoints own standalone statements, as for package initializers.
use super::*;

#[path = "query_tables.rs"]
mod query_tables;
use query_tables::{insert, table_key, uses, Catalog, Index, Names};

impl<'a> Index<'a> {
    // Build dialect-specific indexes from the resolved names. Folding must
    // preserve ambiguity, including collisions between different spellings.
    fn map_keys(&self, key: impl Fn(&[String]) -> Option<Vec<String>>) -> Self {
        let map = |source: &Names<'a>| {
            let mut result = Names::new();
            for (name, target) in source {
                if let Some(parts) = key(name) {
                    insert(&mut result, parts, *target);
                }
            }
            result
        };
        Self {
            schema: map(&self.schema),
            tests: map(&self.tests),
        }
    }
}

fn sqlite_source(file: &File) -> bool {
    file.path.ends_with(".sqlite.sql") || file.path.split('/').any(|p| p == "sqlite")
}

#[derive(Default)]
pub(super) struct Tables<'a> {
    standard: Catalog<'a>,
    sqlite: Catalog<'a>,
    trigger_subjects: Index<'a>,
}

impl<'a> Tables<'a> {
    pub(super) fn new(inv: &'a Inventory) -> Self {
        let standard = Catalog::new(inv);
        let mut index = Self {
            standard,
            ..Default::default()
        };
        if inv
            .files
            .iter()
            .any(|f| f.language == "SQL" && sqlite_source(f))
        {
            let fold =
                |parts: &[String]| Some(parts.iter().map(|p| p.to_ascii_lowercase()).collect());
            index.sqlite.tables = index.standard.tables.map_keys(fold);
            index.sqlite.queries = index.standard.queries.as_ref().map(|q| q.map_keys(fold));
        }
        // Trigger subjects use short, case-insensitive names even in
        // generic migrations. Only the trigger header uses this lookup.
        if crate::next::use_family("SQL")
            && inv.files.iter().any(|f| {
                !f.skip && f.language == "SQL" && f.symbols.iter().any(|s| s.kind == "trigger")
            })
        {
            index.trigger_subjects = index
                .standard
                .reads()
                .map_keys(|parts| (parts.len() == 1).then(|| vec![parts[0].to_ascii_lowercase()]));
        }
        index
    }

    fn lookup(&self, file: &File, parts: &[String], kind: &str) -> Option<&'a Symbol> {
        if sqlite_source(file) {
            let folded: Vec<_> = parts.iter().map(|p| p.to_ascii_lowercase()).collect();
            self.sqlite.for_site(kind).get(&folded, &file.path)
        } else {
            self.standard.for_site(kind).get(parts, &file.path)
        }
    }

    pub(super) fn resolve(
        &self,
        f: &File,
        emit: &mut dyn FnMut(Relation),
    ) -> Result<(), Diagnostic> {
        if self.standard.reads().is_empty() && self.trigger_subjects.is_empty() {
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
        let mut edges = Vec::<Relation>::new();
        let mut seen = HashMap::new();
        crate::syntax::sql_tables::references(f, |site| {
            let target = if site.kind == "sql_trigger_table" {
                site.table.first().and_then(|name| {
                    self.trigger_subjects
                        .get(&[name.to_ascii_lowercase()], &f.path)
                })
            } else {
                self.lookup(f, &site.table, site.kind)
            };
            let Some(target) = target else {
                return;
            };
            let (from, path) = if let Some(alter) = site.alter {
                let Some(owner) = self.lookup(f, &alter, site.kind) else {
                    return;
                };
                if !query_tables::visible_from(owner, target) {
                    return;
                }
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
                                .lookup(f, &table_key(s, f), site.kind)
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
                edges.push(uses(from, path, target, qualified, "SQL table dependency"));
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
