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
    let Some(header) = re!(r"(?i)\b(?:table|view)\s+(?:if\s+not\s+exists\s+)?").find(&signature)
    else {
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

/// A dependency on the row type a table or view defines.
pub(crate) fn uses(
    from: &str,
    path: &str,
    target: &Symbol,
    qualified: bool,
    reason: &str,
) -> Relation {
    Relation {
        record_type: "relation",
        from_id: from.into(),
        to_id: target.id.clone(),
        kind: "USES_TYPE".into(),
        confidence: if qualified { 0.95 } else { 0.8 },
        reason: reason.into(),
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
    }
}

type Names<'a> = HashMap<Vec<String>, Option<&'a Symbol>>;

/// The declarations of some of the repository's SQL files by name.
fn declared<'a>(
    inv: &'a Inventory,
    files: impl Fn(&File) -> bool,
    keep: impl Fn(&Symbol) -> bool + Copy,
    key: impl Fn(Vec<String>) -> Vec<String>,
) -> Names<'a> {
    let mut index = Names::new();
    // Prefer a unique canonical definition over copies in migrations.
    // Short-name resolution still has to consider every distinct schema.
    let mut definitions = HashMap::new();
    for (file, table) in inv
        .files
        .iter()
        .filter(|f| !f.skip && f.language == "SQL" && files(f))
        .flat_map(|f| {
            f.symbols
                .iter()
                .filter(move |s| keep(s))
                .map(move |s| (f, s))
        })
    {
        let name = key(table_key(table, file));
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
                .entry(name[name.len() - 1..].to_vec())
                .and_modify(|s| *s = None)
                .or_insert(candidate);
        }
        index
            .entry(name)
            .and_modify(|s| *s = None)
            .or_insert(candidate);
    }
    index
}

#[derive(Default)]
pub(crate) struct Tables<'a> {
    // None means ambiguous. Do not guess a search_path across schema files.
    names: Names<'a>,
    // Tables only test files and fixtures declare, for queries of test code.
    tested: Names<'a>,
}

/// Whether a file belongs to tests or their data, whichever framework.
fn test_file(path: &str) -> bool {
    crate::syntax::js_scopes::specs::test_path(path)
        || path
            .split(['/', '-', '_', '.'])
            .map(str::to_ascii_lowercase)
            .any(|word| {
                matches!(
                    word.as_str(),
                    "test"
                        | "tests"
                        | "testing"
                        | "testdata"
                        | "testsuite"
                        | "fixture"
                        | "fixtures"
                        | "spec"
                        | "specs"
                        | "e2e"
                        | "mock"
                        | "mocks"
                        | "snapshots"
                )
            })
}

impl<'a> Tables<'a> {
    pub(super) fn new(inv: &'a Inventory) -> Self {
        Self {
            names: declared(inv, |_| true, |s| s.kind == "table", |key| key),
            ..Default::default()
        }
    }

    /// The tables and views of the repository's SQL files, for a query
    /// written in another language. Such a query spells a T-SQL name with or
    /// without brackets, whichever its declaration has. A table that a test
    /// or a fixture creates is no declaration of the repository's schema.
    pub(crate) fn queried(inv: &'a Inventory) -> Self {
        let read = |tests: bool| {
            declared(
                inv,
                |f| test_file(&f.path) == tests,
                |s| matches!(s.kind.as_str(), "table" | "view"),
                |key| {
                    key.into_iter()
                        .map(|part| {
                            match part.strip_prefix('[').and_then(|p| p.strip_suffix(']')) {
                                Some(inner) => inner.to_ascii_lowercase(),
                                None => part,
                            }
                        })
                        .collect()
                },
            )
        };
        Self {
            names: read(false),
            tested: read(true),
        }
    }

    /// The one declaration of a name the code of a file can mean. Test code
    /// reaches the tables of tests where the schema has none of that name.
    pub(crate) fn get(&self, name: &[String], path: &str) -> Option<&'a Symbol> {
        match self.names.get(name) {
            Some(found) => *found,
            None if self.tested.contains_key(name) && test_file(path) => {
                self.tested.get(name).copied().flatten()
            }
            None => None,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.names.is_empty() && self.tested.is_empty()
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
