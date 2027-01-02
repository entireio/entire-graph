//! A SQL table or view defines the row type consumed by a view, constraint or query.
//! Use the full profile's existing type-dependency family so impact follows it.
//! File endpoints own standalone statements, as for package initializers.
use super::*;

use super::sql_catalog::{Catalog, Declaration, Index, Target};

fn declaration<'a>(table: &'a Symbol, file: &'a File) -> Declaration<'a> {
    Declaration {
        target: Target {
            id: &table.id,
            file_path: &table.file_path,
        },
        view: table.kind == "view",
        qualified_name: &table.qualified_name,
        source: crate::syntax::sql_tables::declaration_text(
            file.content
                .get(table.source_start_byte..table.source_end_byte)
                .filter(|text| !text.is_empty())
                .and_then(|text| std::str::from_utf8(text).ok())
                .unwrap_or(&table.signature),
        ),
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
        if inv.files.iter().any(|f| {
            !f.skip && f.language == "SQL" && f.symbols.iter().any(|s| s.kind == "trigger")
        }) {
            index.trigger_subjects = index
                .standard
                .reads()
                .map_keys(|parts| (parts.len() == 1).then(|| vec![parts[0].to_ascii_lowercase()]));
        }
        index
    }

    fn lookup(&self, file: &File, parts: &[String], kind: &str) -> Option<Target<'a>> {
        if sqlite_source(file) {
            let folded: Vec<_> = parts.iter().map(|p| p.to_ascii_lowercase()).collect();
            self.sqlite.lookup(&folded, &file.path, kind)
        } else {
            self.standard.lookup(parts, &file.path, kind)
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
                matches!(s.kind.as_str(), "table" | "function" | "view") || s.kind == "trigger"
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
                let Some(owner) = self.lookup(f, &alter, "sql_foreign_key") else {
                    return;
                };
                (owner.id, owner.file_path)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn dependencies(full: bool, sources: &[(&str, &str)]) -> Vec<Relation> {
        let mut inv = Inventory {
            full,
            key: "local/sql".into(),
            ..Default::default()
        };
        for &(path, src) in sources {
            let mut f = File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "SQL".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            };
            let parsed = crate::parse(&f);
            assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
            f.symbols = crate::symbols::records(&inv.key, &f, parsed.entities);
            inv.files.push(f);
        }
        let mut edges = vec![];
        let failures = resolve_masked(
            &inv,
            &mut |r| {
                if r.kind == "USES_TYPE" {
                    edges.push(r)
                }
            },
            &HashMap::new(),
            &HashSet::new(),
        );
        assert!(failures.is_empty(), "{failures:?}");
        edges
    }

    #[test]
    fn values_bindings_shadow_only_unqualified_reads_in_their_scope() {
        for query in [
            "WITH ready(id) AS (VALUES (1)) SELECT * FROM ready;",
            "WITH ready AS (SELECT 1) SELECT * FROM ready;",
            "WITH ready(id) AS (/* source */ values(1), (2)) SELECT * FROM ready;",
            "WITH first_row AS (VALUES(1)), ready AS (VALUES(2)) SELECT * FROM ready;",
            "WITH RECURSIVE ready(id) AS (VALUES(1)) SELECT * FROM ready;",
        ] {
            let file = File {
                path: "query.sql".into(),
                language: "SQL".into(),
                content: format!("{query} SELECT * FROM ready;").into_bytes(),
                ..Default::default()
            };
            let mut reads = Vec::new();
            crate::syntax::sql_tables::references(&file, |site| reads.push(site.offset)).unwrap();
            assert_eq!(reads, [query.len() + " SELECT * FROM ".len()], "{query}");
        }
        let file = File {
            path: "qualified.sql".into(),
            language: "SQL".into(),
            content: b"WITH ready AS (VALUES(1)) SELECT * FROM ready JOIN app.ready ON true;"
                .to_vec(),
            ..Default::default()
        };
        let mut names = Vec::new();
        crate::syntax::sql_tables::references(&file, |site| names.push(site.table)).unwrap();
        assert_eq!(names, [vec!["app", "ready"]]);
    }

    #[test]
    fn fixture_constraints_cannot_modify_production_owners() {
        let tables = "CREATE TABLE parent (id int); CREATE TABLE logs (id int PRIMARY KEY);";
        let alter = "ALTER TABLE parent ADD CONSTRAINT fk FOREIGN KEY (id) REFERENCES logs(id);";
        let schema = ("schema.sql", tables);
        for path in ["fixtures/demo.sql", "db/demo_test.sql", "db/demo.spec.sql"] {
            assert!(dependencies(true, &[schema, (path, alter)]).is_empty());
            let fixture = format!("{tables} {alter}");
            let edges = dependencies(true, &[schema, (path, &fixture), ("production.sql", alter)]);
            assert_eq!(edges.len(), 2, "{edges:?}");
            for (owner, source) in [(path, path), ("schema.sql", "production.sql")] {
                assert!(
                    edges.iter().any(|edge| edge.from_id.contains(owner)
                        && edge.to_id.contains(owner)
                        && edge.to_id.ends_with(":logs")
                        && edge.evidence.len() == 1
                        && edge.evidence[0].file_path == source),
                    "{edges:?}"
                );
            }
        }
    }

    #[test]
    fn foreign_keys_never_cross_between_fixture_and_production_schemas() {
        let logs = "CREATE TABLE logs (id int PRIMARY KEY);";
        let children = "CREATE TABLE inline_child (id int REFERENCES logs(id));
            CREATE TABLE altered (id int);
            ALTER TABLE altered ADD CONSTRAINT fk FOREIGN KEY (id) REFERENCES logs(id);";
        for (source, other) in [
            ("fixtures/child.sql", "schema.sql"),
            ("schema.sql", "tests/child.sql"),
        ] {
            let same = if source == "schema.sql" {
                "db/logs.sql"
            } else {
                "tests/logs.sql"
            };
            assert!(dependencies(true, &[(source, children), (other, logs)]).is_empty());
            let edges = dependencies(true, &[(source, children), (other, logs), (same, logs)]);
            assert_eq!(edges.len(), 2, "{edges:?}");
            assert!(edges
                .iter()
                .all(|e| e.from_id.contains(source) && e.to_id.contains(same)));
            let ambiguous = format!("{children} {logs}");
            assert!(
                dependencies(true, &[(source, &ambiguous), (same, logs), (other, logs)]).is_empty()
            );
        }
    }

    #[test]
    fn quoted_column_aliases_do_not_mask_unquoted_procedures() {
        for body in [
            "SELECT name AS 'Customer' FROM dbo.clients;",
            "BEGIN SELECT name AS 'Customer' FROM dbo.clients; DELETE FROM dbo.clients; END;",
        ] {
            let statement = format!("CREATE PROCEDURE fetch_clients AS {body}");
            let edges = dependencies(
                true,
                &[
                    ("schema.sql", "CREATE TABLE dbo.clients (name text);"),
                    ("procedure.sql", &statement),
                ],
            );
            let edge = edges
                .iter()
                .find(|r| {
                    r.from_id.ends_with(":function:fetch_clients")
                        && r.to_id.ends_with(":table:dbo.clients")
                })
                .unwrap_or_else(|| panic!("{body}: {edges:#?}"));
            assert_eq!(edge.evidence[0].kind, "sql_read");
            if body.contains("DELETE") {
                assert!(edge.evidence.iter().any(|e| e.kind == "sql_write"));
            }
        }
    }

    #[test]
    fn table_impact_includes_constraints_views_routines_and_statements() {
        let files = [
            (
                "schema.sql",
                "CREATE TABLE app.accounts (id int primary key); CREATE TABLE unused (id int);
CREATE TABLE entries (aid int REFERENCES app.accounts(id));
CREATE TABLE audit (id int, account_id int, FOREIGN KEY(account_id) REFERENCES app.accounts(id));
CREATE VIEW visible AS SELECT a.id FROM app.accounts a JOIN entries e ON e.aid = a.id;",
            ),
            (
                "queries.sql",
                "SELECT * FROM app.accounts;
INSERT INTO app.accounts(id) VALUES (1);
UPDATE app.accounts SET id = 3;
DELETE FROM app.accounts;",
            ),
            (
                "routine.sql",
                "CREATE FUNCTION balance() RETURNS int AS $body$
 SELECT count(*) FROM app.accounts;
$body$ LANGUAGE SQL;
CREATE PROCEDURE clear_accounts() AS $$
BEGIN
 DELETE FROM app.accounts;
END
$$ LANGUAGE PLPGSQL;",
            ),
        ];
        assert!(dependencies(false, &files).is_empty());
        let edges = dependencies(true, &files);
        assert_eq!(edges.len(), 7, "{edges:#?}");
        let incoming = edges
            .iter()
            .filter(|r| r.to_id.ends_with(":table:app.accounts"))
            .collect::<Vec<_>>();
        assert_eq!(incoming.len(), 6);
        for (from, kind, line) in [
            (":table:entries", "sql_foreign_key", 2),
            (":table:audit", "sql_foreign_key", 3),
            (":view:visible", "sql_read", 4),
            (":function:balance", "sql_read", 2),
            (":function:clear_accounts", "sql_write", 6),
            ("file:queries.sql", "sql_read", 1),
        ] {
            let edge = incoming.iter().find(|r| r.from_id.ends_with(from)).unwrap();
            assert_eq!(edge.evidence[0].kind, kind);
            assert_eq!(edge.evidence[0].start_line, line);
        }
        let dml = incoming
            .iter()
            .find(|r| r.from_id == "file:queries.sql")
            .unwrap();
        assert_eq!(dml.evidence.len(), 4);
        assert!(dml.evidence[1..].iter().all(|e| e.kind == "sql_write"));
        assert!(edges
            .iter()
            .any(|r| r.from_id.ends_with(":view:visible") && r.to_id.ends_with(":table:entries")));
        assert!(!edges.iter().any(|r| r.to_id.ends_with(":table:unused")));
    }

    #[test]
    fn scope_qualification_and_non_query_text_do_not_create_phantom_uses() {
        let edges = dependencies(
            true,
            &[
                (
                    "a.sql",
                    "CREATE TABLE a.items (id int); CREATE TABLE b.items (id int);
CREATE TABLE unused (id int); CREATE TABLE child (id int);",
                ),
                (
                    "b.sql",
                    r#"ALTER TABLE child ADD CONSTRAINT fk FOREIGN KEY(id) REFERENCES "a".items(id);
SELECT 'FROM unused'; -- JOIN unused
/* UPDATE unused */ SELECT * FROM items;
WITH unused AS (SELECT id FROM b.items) SELECT * FROM unused;
SELECT * FROM unused();
CREATE FUNCTION f() RETURNS int AS $$ SELECT 'FROM unused'; $$ LANGUAGE SQL;
CREATE FUNCTION g() RETURNS int AS 'SELECT id FROM A.Items' LANGUAGE SQL;"#,
                ),
            ],
        );
        assert_eq!(edges.len(), 3, "{edges:#?}");
        assert!(edges.iter().any(|r| r.from_id.ends_with(":table:child")
            && r.to_id.ends_with(":table:a.items")
            && r.evidence[0].file_path == "b.sql"));
        assert!(edges
            .iter()
            .any(|r| r.from_id == "file:b.sql" && r.to_id.ends_with(":table:b.items")));
        assert!(edges
            .iter()
            .any(|r| r.from_id.ends_with(":function:g") && r.to_id.ends_with(":table:a.items")));
    }

    #[test]
    fn cte_shadows_table_only_in_its_own_scope() {
        let edges = dependencies(
            true,
            &[(
                "cte.sql",
                "CREATE TABLE items (id int);
WITH items AS (SELECT id FROM items) SELECT * FROM items;
WITH items AS (SELECT 1 AS id) SELECT * FROM items;
SELECT * FROM items;",
            )],
        );
        assert_eq!(edges.len(), 1);
        assert_eq!(
            edges[0]
                .evidence
                .iter()
                .map(|e| e.start_line)
                .collect::<Vec<_>>(),
            [2, 4]
        );
    }

    #[test]
    fn canonical_schema_wins_over_migrations_in_any_order() {
        let ddl = "CREATE TABLE app.node (id bigserial PRIMARY KEY, parent int REFERENCES app.node(id), updated timestamptz);";
        let mut files = [
            ("migrations/001.sql", ddl),
            ("db/schema.sql", ddl),
            ("migrations/002.sql", ddl),
            ("db/tree.sql", "CREATE VIEW tree AS SELECT * FROM app.node;"),
            ("reports/list.sql", "SELECT * FROM node;"),
        ];
        for _ in 0..2 {
            let edges = dependencies(true, &files);
            assert_eq!(edges.len(), 2, "{edges:?}");
            assert!(edges.iter().all(|r| r.to_id.contains(":db/schema.sql:")));
            assert!(edges.iter().any(|r| r.relation_scope == "module"));
            assert!(edges.iter().any(|r| r.relation_scope == "workspace"));
            files.reverse();
        }
        // Equally ranked copies are ambiguous, not a license to pick one.
        files[1].0 = "migrations/003.sql";
        assert!(dependencies(true, &files).is_empty());
    }

    #[test]
    fn recursive_cte_and_non_sql_routines_do_not_reference_tables() {
        let edges = dependencies(
            true,
            &[(
                "body.sql",
                r#"CREATE TABLE items (id int);
WITH RECURSIVE items AS (SELECT 1 AS id UNION ALL SELECT id+1 FROM items WHERE id<3) SELECT * FROM items;
CREATE FUNCTION f() RETURNS int AS $$ SELECT id FROM items; $$ LANGUAGE plpython3u;"#,
            )],
        );
        assert!(edges.is_empty(), "{edges:?}");
    }

    #[test]
    fn comments_do_not_disambiguate_duplicate_table_declarations() {
        let mixed = (
            "mixed.sql",
            r#"CREATE TABLE "app"."Work Queue" (id int);
SELECT * FROM "app"."Work Queue";"#,
        );
        let regional = (
            "regional.sql",
            r#"CREATE TABLE app /* comment */ . "Work Queue" (id int);"#,
        );
        assert_eq!(dependencies(true, &[mixed]).len(), 1);
        assert!(dependencies(true, &[mixed, regional]).is_empty());
        assert!(dependencies(true, &[regional, mixed]).is_empty());
    }

    #[test]
    fn quoted_names_keep_case_around_comments() {
        let edges = dependencies(
            true,
            &[(
                "case.sql",
                r#"CREATE TABLE /* note */ "Accounts" (id int);
CREATE VIEW v AS SELECT * FROM "Accounts";
CREATE VIEW negative AS SELECT * FROM accounts;
CREATE TABLE "Sales" /* schema */ . /* table */ "Orders" (id int);
CREATE VIEW orders_view AS SELECT * FROM "Sales"."Orders";"#,
            )],
        );
        assert_eq!(edges.len(), 2, "{edges:?}");
        assert!(edges
            .iter()
            .any(|e| e.from_id.ends_with(":v") && e.to_id.ends_with(":Accounts")));
        assert!(edges
            .iter()
            .any(|e| e.from_id.ends_with(":orders_view") && e.to_id.ends_with(":Sales.Orders")));
    }

    #[test]
    fn quoted_table_names_preserve_source_whitespace() {
        let edges = dependencies(
            true,
            &[(
                "spaces.sql",
                r#"CREATE TABLE "Work  Queue" (id int);
CREATE VIEW matched AS SELECT * FROM "Work  Queue";
CREATE VIEW wrong AS SELECT * FROM "Work Queue";"#,
            )],
        );
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert!(edges[0].from_id.ends_with(":matched"));
    }

    #[test]
    fn quoted_dots_are_not_schema_separators() {
        let edges = dependencies(
            true,
            &[(
                "dotted.sql",
                r#"CREATE TABLE "Sales.Orders" (id int);
CREATE VIEW matched AS SELECT * FROM "Sales.Orders";
CREATE VIEW wrong_schema AS SELECT * FROM "Sales"."Orders";
CREATE VIEW wrong_short AS SELECT * FROM "Orders";
CREATE VIEW wrong_case AS SELECT * FROM "Sales.orders";"#,
            )],
        );
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert!(edges[0].from_id.ends_with(":matched"));
        assert_eq!(edges[0].resolution, "name_only");
    }

    #[test]
    fn backticks_are_case_sensitive_on_both_sides() {
        let edges = dependencies(true, &[("quoted.sql", "CREATE TABLE `Accounts` (id int); CREATE VIEW matched AS SELECT * FROM `Accounts`; CREATE VIEW wrong AS SELECT * FROM accounts;")]);
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert!(edges[0].from_id.ends_with(":matched"));
    }

    #[test]
    fn truncate_is_a_write_and_quoted_column_does_not_change_table_case() {
        let edges = dependencies(
            true,
            &[(
                "truncate.sql",
                r#"CREATE TABLE Foo ("Foo" int);
CREATE VIEW v AS SELECT * FROM foo;
TRUNCATE TABLE foo;
CREATE FUNCTION clear_t() RETURNS void AS $$ TRUNCATE foo; $$ LANGUAGE SQL;"#,
            )],
        );
        assert_eq!(edges.len(), 3, "{edges:?}");
        assert_eq!(
            edges
                .iter()
                .filter(|r| r.evidence[0].kind == "sql_write")
                .count(),
            2
        );
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    fn schema() -> Inventory {
        let mut inv = Inventory {
            full: true,
            key: "local/sql".into(),
            ..Default::default()
        };
        for (path, src) in [
            ("db/tables.sql", "CREATE TABLE app.audit (id int); CREATE VIEW app.live AS SELECT id FROM app.audit;"),
            ("migrations/old.sql", "CREATE TABLE app.audit (id int); CREATE TABLE jobs (id int);"),
            ("db/other.sql", "CREATE TABLE archive.audit (id int); CREATE VIEW archive.jobs AS SELECT 1;"),
            ("fixtures/sample.sql", "CREATE TABLE sample (id int); CREATE TABLE audit (id int); CREATE VIEW preview AS SELECT 1;"),
            ("tests/extra.sql", "CREATE TABLE app.audit (id int);"),
        ] {
            inv.files.push(File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "SQL".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        inv
    }

    #[test]
    fn test_only_declarations_never_disambiguate_production() {
        let inv = schema();
        let catalog = catalog(&inv);
        for path in [
            "ab_test/service.py",
            "mock_server.go",
            "api-spec/schema.sql",
        ] {
            for name in ["sample", "preview", "audit"] {
                assert!(
                    catalog.reads().get(&[name.into()], path).is_none(),
                    "{path} {name}"
                );
            }
        }
        for path in [
            "tests/q.sql",
            "fixtures/q.sql",
            "__fixtures__/q.sql",
            "db_test.go",
            "db/read_test.SQL",
            "db/read_spec.sql",
            "spec/q.rb",
        ] {
            for name in ["sample", "preview"] {
                assert!(
                    catalog.reads().get(&[name.into()], path).is_some(),
                    "{path} {name}"
                );
            }
            assert!(catalog.reads().get(&["audit".into()], path).is_none());
            assert!(catalog
                .reads()
                .get(&["app".into(), "audit".into()], path)
                .is_some_and(|s| s.file_path == "db/tables.sql"));
        }
        assert!(catalog
            .lookup(&["live".into()], "report.sql", "sql_foreign_key")
            .is_none());
    }
}
