//! A SQL table defines the row type consumed by a view, constraint or query.
//! Use the full profile's existing type-dependency family so impact follows it.
//! File endpoints own standalone statements, as for package initializers.
use super::*;

#[derive(Default)]
pub(super) struct Tables<'a> {
    // None means ambiguous. Do not guess a search_path across schema files.
    names: HashMap<String, Option<&'a Symbol>>,
}

impl<'a> Tables<'a> {
    pub(super) fn new(inv: &'a Inventory) -> Self {
        let mut index = Self::default();
        for table in inv
            .files
            .iter()
            .filter(|f| !f.skip && f.language == "SQL")
            .flat_map(|f| &f.symbols)
            .filter(|s| s.kind == "table")
        {
            let name = table
                .qualified_name
                .split('.')
                .map(|part| {
                    if table.signature.contains(&format!("\"{part}\"")) {
                        part.to_owned()
                    } else {
                        part.to_ascii_lowercase()
                    }
                })
                .collect::<Vec<_>>()
                .join(".");
            if let Some((_, short)) = name.rsplit_once('.') {
                index
                    .names
                    .entry(short.into())
                    .and_modify(|s| *s = None)
                    .or_insert(Some(table));
            }
            index
                .names
                .entry(name)
                .and_modify(|s| *s = None)
                .or_insert(Some(table));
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
            let from = if let Some(alter) = site.alter {
                let Some(&Some(owner)) = self.names.get(&alter) else {
                    return;
                };
                &owner.id
            } else {
                let i = owners.partition_point(|s| s.source_start_byte <= site.offset);
                let owner = owners[..i]
                    .last()
                    .filter(|s| s.source_end_byte > site.offset);
                if site.kind == "sql_foreign_key" && owner.is_none() {
                    return;
                }
                owner.map_or(&f.id, |s| &s.id)
            };
            let index = *seen.entry((from, &target.id)).or_insert_with(|| {
                let qualified = site.table.contains('.');
                edges.push(Relation {
                    record_type: "relation",
                    from_id: from.clone(),
                    to_id: target.id.clone(),
                    kind: "USES_TYPE".into(),
                    confidence: if qualified { 0.95 } else { 0.8 },
                    reason: "SQL table dependency".into(),
                    relation_scope: if f.path == target.file_path {
                        "file"
                    } else {
                        "module"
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
                Evidence::new(site.kind, &f.path, site.line, site.line, &site.table),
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
        resolve(&inv, &mut |r| {
            if r.kind == "USES_TYPE" {
                edges.push(r)
            }
        });
        edges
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
}
