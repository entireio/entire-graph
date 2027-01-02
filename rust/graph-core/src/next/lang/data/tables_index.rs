//! A SQL table or view defines the row type consumed by a view, constraint or query.
//! Use the full profile's existing type-dependency family so impact follows it.
//! File endpoints own standalone statements, as for package initializers.
use super::*;

use graph_core::sql_catalog::{Catalog, Declaration, Index, Target};

fn declaration<'a>(table: &'a Symbol, file: &'a File) -> Declaration<'a> {
    use crate::syntax::sql_tables::{declaration_text, declared_name, read_name};
    let written = file
        .content
        .get(table.source_start_byte..table.source_end_byte)
        .filter(|text| !text.is_empty())
        .and_then(|text| std::str::from_utf8(text).ok())
        .unwrap_or(&table.signature);
    let text = declaration_text(file, written);
    let own = declared_name(file, table, written).or_else(|| {
        let header = re!(r"(?i)\b(?:table|view)\s+(?:if\s+not\s+exists\s+)?").find(&text)?;
        read_name(file, text[header.end()..].trim_start())
    });
    // The catalog reads standard names, so spell one of a dialect like that.
    let source = own.map_or(text, |parts| {
        let quote = |p: &String| match p.contains('"') {
            true => format!("`{p}`"),
            false => format!("\"{p}\""),
        };
        let name = parts.iter().map(quote).collect::<Vec<_>>().join(".");
        format!("{} {name}", table.kind).into()
    });
    Declaration {
        target: Target {
            id: &table.id,
            file_path: &table.file_path,
        },
        view: table.kind == "view",
        qualified_name: &table.qualified_name,
        source,
    }
}

fn catalog(inv: &Inventory) -> Catalog<'_> {
    Catalog::new(
        inv.files
            .iter()
            .filter(|f| !f.skip && f.language == "SQL")
            .flat_map(|f| {
                f.symbols
                    .iter()
                    .filter(|s| matches!(s.kind.as_str(), "table" | "view"))
                    .map(move |s| declaration(s, f))
            }),
    )
}

/// A dependency on the row type a table or view defines.
fn uses(from: &str, path: &str, target: Target<'_>, qualified: bool) -> Relation {
    Relation {
        record_type: "relation",
        from_id: from.into(),
        to_id: target.id.clone(),
        kind: "USES_TYPE".into(),
        confidence: if qualified { 0.95 } else { 0.8 },
        reason: "SQL table dependency".into(),
        relation_scope: if path == target.file_path {
            "file"
        } else if directory(path) == directory(target.file_path) {
            "module"
        } else {
            "workspace"
        }
        .into(),
        resolution: if qualified { "exact" } else { "name_only" }.into(),
        target_kind: "symbol".into(),
        provenance: "EXTRACTED".into(),
        ..Default::default()
    }
}

fn sqlite_source(file: &File) -> bool {
    file.sqlite()
}

#[derive(Default)]
pub(super) struct Tables<'a> {
    standard: Catalog<'a>,
    sqlite: Catalog<'a>,
    trigger_subjects: Index<'a>,
}

impl<'a> Tables<'a> {
    pub(super) fn new(inv: &'a Inventory) -> Self {
        let standard = catalog(inv);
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
            index.sqlite = index.standard.map_keys(fold);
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

    // SQLite treats quoted and bare identifiers alike. Generic SQL must
    // still distinguish a quoted "Sales" from bare sales. Only use this
    // index for files detected as SQLite. Names that only differ in case are
    // two tables to the other files of the repository, so keep the exact one.
    fn lookup(&self, file: &File, parts: &[String], kind: &str) -> Option<Target<'a>> {
        let exact = || self.standard.lookup(parts, &file.path, kind);
        if sqlite_source(file) {
            let folded: Vec<_> = parts.iter().map(|p| p.to_ascii_lowercase()).collect();
            let table = self.sqlite.lookup(&folded, &file.path, kind);
            table.or_else(|| exact().filter(|_| crate::next::use_family("SQL")))
        } else {
            exact()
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
                site.table.last().and_then(|name| {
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
                let Some(owner) = self.lookup(f, &alter, "sql_foreign_key") else {
                    return;
                };
                (owner.id, owner.file_path)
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
                                .lookup(f, &declaration(s, f).key(), site.kind)
                                .is_some_and(|t| t.id == target.id)
                    })
                {
                    return;
                }
                (owner.map_or(&f.id, |s| &s.id), f.path.as_str())
            };
            if from == target.id {
                return;
            }
            let index = *seen.entry((from, target.id)).or_insert_with(|| {
                let qualified = site.table.len() > 1;
                edges.push(uses(from, path, target, qualified));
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
fn sqlite_folds_both_constraint_names_inside_the_fixture_schema() {
    let mut inv = Inventory {
        full: true,
        ..Default::default()
    };
    for path in ["schema.sql", "fixtures/schema.sqlite.sql"] {
        let mut sql =
            "CREATE TABLE parent (id int); CREATE TABLE logs (id int PRIMARY KEY);".to_owned();
        if path.starts_with("fixtures/") {
            sql.push_str(r#" ALTER TABLE "PaRent" ADD CONSTRAINT fk FOREIGN KEY (id) REFERENCES "LoGs"(id);"#);
        }
        inv.files.push(File {
            id: format!("file:{path}"),
            path: path.into(),
            language: "SQL".into(),
            content: sql.into_bytes(),
            ..Default::default()
        });
    }
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut edges = Vec::new();
    let tables = Tables::new(&inv);
    for file in &inv.files {
        tables
            .resolve(file, &mut |r| edges.push(r))
            .expect("SQL references");
    }
    assert_eq!(edges.len(), 1, "{edges:?}");
    assert!(edges[0]
        .from_id
        .ends_with("fixtures/schema.sqlite.sql:table:parent"));
    assert!(edges[0]
        .to_id
        .ends_with("fixtures/schema.sqlite.sql:table:logs"));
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
