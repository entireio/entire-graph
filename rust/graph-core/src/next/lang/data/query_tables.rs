//! Name and evidence rules shared by the two SQL resolvers.
use super::*;

pub(super) fn table_key(table: &Symbol, file: &File) -> Vec<String> {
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
    let keyword = if table.kind == "view" {
        re!(r"(?i)\bview\s+(?:if\s+not\s+exists\s+)?")
    } else {
        re!(r"(?i)\btable\s+(?:if\s+not\s+exists\s+)?")
    };
    let Some(header) = keyword.find(&signature) else {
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
            part.strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(part)
                .to_ascii_lowercase()
        });
        let Some(next) = spelling[token.end()..].trim_start().strip_prefix('.') else {
            break;
        };
        spelling = next.trim_start();
    }
    parts
}

/// A dependency on the row type a table or view defines.
pub(super) fn uses(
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

pub(super) type Names<'a> = HashMap<Vec<String>, Option<&'a Symbol>>;

#[derive(Default)]
pub(super) struct Index<'a> {
    // An entry with no target is ambiguous. It still blocks test fallback.
    pub(super) schema: Names<'a>,
    pub(super) tests: Names<'a>,
}

/// Whether a file belongs to tests or to the data they load.
fn test_file(path: &str) -> bool {
    let mut directories = path.split('/').rev().skip(1);
    crate::syntax::js_scopes::specs::test_path(path)
        || directories.any(|d| {
            matches!(
                d.to_ascii_lowercase().as_str(),
                "fixture" | "fixtures" | "__fixtures__"
            )
        })
}

/// ALTER TABLE can assign an edge to a declaration in another file.
/// A test migration must not give a production owner a test-only target.
pub(super) fn visible_from(owner: &Symbol, target: &Symbol) -> bool {
    !test_file(&target.file_path) || test_file(&owner.file_path)
}

impl<'a> Index<'a> {
    pub(super) fn new(inv: &'a Inventory, views: bool) -> Self {
        let mut schema: HashMap<Vec<String>, (bool, Option<&Symbol>)> = HashMap::new();
        let mut tests = HashMap::new();
        for file in inv.files.iter().filter(|f| !f.skip && f.language == "SQL") {
            let group = if test_file(&file.path) {
                &mut tests
            } else {
                &mut schema
            };
            let migration = full_calls::sql::derived(&file.path);
            for table in file
                .symbols
                .iter()
                .filter(|s| s.kind == "table" || views && s.kind == "view")
            {
                let name = table_key(table, file);
                // Prefer a unique canonical definition over migration copies.
                group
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
        }
        Self {
            schema: names(schema),
            tests: names(tests),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.schema.is_empty() && self.tests.is_empty()
    }

    pub(super) fn get(&self, name: &[String], path: &str) -> Option<&'a Symbol> {
        self.schema
            .get(name)
            .or_else(|| self.tests.get(name).filter(|_| test_file(path)))
            .copied()
            .flatten()
    }
}

pub(super) fn insert<'a>(index: &mut Names<'a>, name: Vec<String>, target: Option<&'a Symbol>) {
    index
        .entry(name)
        .and_modify(|s| *s = None)
        .or_insert(target);
}

fn names(definitions: HashMap<Vec<String>, (bool, Option<&Symbol>)>) -> Names<'_> {
    let mut index = Names::new();
    for (name, (_, target)) in definitions {
        if name.len() > 1 {
            insert(&mut index, name[name.len() - 1..].to_vec(), target);
        }
        insert(&mut index, name, target);
    }
    index
}

/// SQL reads can name views. Constraints and table mutations use only
/// the table namespace. Most inventories need just one index.
#[derive(Default)]
pub(crate) struct Catalog<'a> {
    pub(super) tables: Index<'a>,
    pub(super) queries: Option<Index<'a>>,
}

impl<'a> Catalog<'a> {
    pub(crate) fn new(inv: &'a Inventory) -> Self {
        let tables = Index::new(inv, false);
        let queries = inv
            .files
            .iter()
            .any(|f| !f.skip && f.language == "SQL" && f.symbols.iter().any(|s| s.kind == "view"))
            .then(|| Index::new(inv, true));
        Self { tables, queries }
    }

    pub(super) fn reads(&self) -> &Index<'a> {
        self.queries.as_ref().unwrap_or(&self.tables)
    }

    pub(super) fn for_site(&self, kind: &str) -> &Index<'a> {
        if kind == "sql_read" {
            self.reads()
        } else {
            &self.tables
        }
    }
}

// Application languages supply the literal and its owner separately. Exercise
// the statement reader against each engine's index without enabling a caller.
#[cfg(test)]
#[path = "../../../syntax/system_links/statement.rs"]
mod statement;

#[cfg(test)]
mod tests {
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
    fn literal_sites_resolve_in_query_order() {
        let mut inv = schema();
        for _ in 0..2 {
            let catalog = Catalog::new(&inv);
            for (text, expected) in [
                (
                    "SELECT * FROM app.audit AS app -- report",
                    "table:app.audit",
                ),
                ("SELECT * FROM [App].[Audit] AS [App]", "table:app.audit"),
                ("SELECT * FROM app.live", "view:app.live"),
                ("SELECT * FROM live", "view:app.live"),
                ("SELECT * FROM audit", ""),
                ("SELECT * FROM jobs", ""),
                ("SELECT * FROM wrong.live", ""),
                ("SELECT * FROM app.{}", ""),
                ("SELECT * FROM app.live app, app.audit", "view:app.live"),
                ("WITH live AS (SELECT 1) SELECT * FROM live", ""),
                (
                    "WITH RECURSIVE q AS (SELECT * FROM live), live AS (SELECT 1) SELECT * FROM q",
                    "",
                ),
            ] {
                let sql = statement::read(text).unwrap_or_else(|| panic!("{text}"));
                let mut found = Vec::new();
                for site in sql.sites {
                    if let Some(target) = catalog.reads().get(&site.table, "src/read.sql") {
                        let edge = uses(
                            "file:src/read.sql",
                            "src/read.sql",
                            target,
                            site.table.len() > 1,
                            "SQL table dependency",
                        );
                        assert_eq!(edge.kind, "USES_TYPE");
                        assert!(edge.to_id.contains(":db/tables.sql:"), "{edge:?}");
                        assert_eq!(edge.relation_scope, "workspace");
                        assert_eq!(
                            edge.resolution,
                            if site.table.len() > 1 {
                                "exact"
                            } else {
                                "name_only"
                            }
                        );
                        found.push(format!("{}:{}", target.kind, target.qualified_name));
                    }
                }
                assert_eq!(found.join(" "), expected, "{text}");
            }
            inv.files.reverse();
        }
    }

    #[test]
    fn test_only_declarations_never_disambiguate_production() {
        let inv = schema();
        let catalog = Catalog::new(&inv);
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
        assert!(catalog.tables.get(&["live".into()], "report.sql").is_none());
    }
}
