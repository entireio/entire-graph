//! A SQL table or view defines the row type consumed by a view, constraint or query.
//! Use the full profile's existing type-dependency family so impact follows it.
//! File endpoints own standalone statements, as for package initializers.
use super::*;
use crate::syntax::sql_names::{self as names, test_file, Path, Rules, Use};
use full_calls::sql::Names;
use graph_core::sql_catalog::{Catalog, Declaration, Target};

fn declaration<'a>(table: &'a Symbol, file: &'a File) -> Declaration<'a> {
    Declaration {
        target: Target {
            id: &table.id,
            file_path: &table.file_path,
        },
        view: table.kind == "view",
        qualified_name: &table.qualified_name,
        source: crate::syntax::sql_tables::declaration_text(
            file,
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

fn canonical<'a>(mut found: Vec<&'a Symbol>) -> Option<&'a Symbol> {
    let derived = |s: &&Symbol| full_calls::sql::derived(&s.file_path);
    if !found.iter().all(derived) {
        found.retain(|s| !derived(s));
    }
    match found.as_slice() {
        [one] => Some(one),
        _ => None,
    }
}

/// The name in each ALTER TABLE, in order.
fn alter_tables(f: &File, rules: &Rules) -> Vec<Path> {
    re!(r"(?i)\balter\s+table\s+(?:if\s+exists\s+)?(?:only\s+)?")
        .find_iter(&crate::syntax::sql_tables::declaration_text(
            f,
            &String::from_utf8_lossy(&f.content),
        ))
        .filter_map(|m| names::path_at(&f.content, m.end(), &rules.tables()))
        .collect()
}

fn sqlite_source(file: &File) -> bool {
    file.sqlite()
}

/// What a name can mean where it stands.
#[derive(Clone, Copy, PartialEq)]
enum Sought {
    Any,
    Table,
    /// An end of a foreign key.
    Key,
}

/// How well a name decides which table it means.
#[derive(Clone, Copy, PartialEq)]
enum Trust {
    /// By its whole name.
    Sure,
    /// By the name alone, in the schemas that it can mean.
    Name,
    /// The name has a schema, and the only definition states none.
    Guess,
}

fn target(s: &Symbol) -> Target<'_> {
    Target {
        id: &s.id,
        file_path: &s.file_path,
    }
}

/// A dependency on the row type a table or view defines.
fn uses(from: &str, path: &str, target: Target<'_>, trust: Trust) -> Relation {
    Relation {
        record_type: "relation",
        from_id: from.into(),
        to_id: target.id.clone(),
        kind: "USES_TYPE".into(),
        confidence: match trust {
            Trust::Sure => 0.95,
            Trust::Name => 0.8,
            Trust::Guess => 0.6,
        },
        reason: "SQL table dependency".into(),
        relation_scope: if path == target.file_path {
            "file"
        } else if directory(path) == directory(target.file_path) {
            "module"
        } else {
            "workspace"
        }
        .into(),
        resolution: if trust == Trust::Sure { "exact" } else { "name_only" }.into(),
        target_kind: "symbol".into(),
        provenance: "EXTRACTED".into(),
        ..Default::default()
    }
}

#[derive(Default)]
pub(super) struct Tables<'a> {
    // Binds whole names when SQL is selected. The catalogs below are then
    // empty: every other selection binds names as the library does.
    exact: Option<&'a Names<'a>>,
    standard: Catalog<'a>,
    sqlite: Catalog<'a>,
}

impl<'a> Tables<'a> {
    pub(super) fn new(inv: &'a Inventory, exact: &'a Names<'a>) -> Self {
        if crate::next::use_family("SQL") {
            return Self {
                exact: Some(exact),
                ..Default::default()
            };
        }
        let mut index = Self {
            standard: catalog(inv),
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
        index
    }

    // SQLite treats quoted and bare identifiers alike. Generic SQL must
    // still distinguish a quoted "Sales" from bare sales. Only use this
    // index for files explicitly marked as SQLite.
    fn lookup(&self, file: &File, parts: &[String], kind: &str) -> Option<Target<'a>> {
        if sqlite_source(file) {
            let folded: Vec<_> = parts.iter().map(|p| p.to_ascii_lowercase()).collect();
            self.sqlite.lookup(&folded, &file.path, kind)
        } else {
            self.standard.lookup(parts, &file.path, kind)
        }
    }

    /// The one table or view that `path` names. Prefer a canonical definition
    /// to its copies in migrations, and do not guess between two of either.
    /// Every dialect looks names up here: an end of the whole name is enough
    /// (`shop.orders` for `acme.shop.orders`), the default schema can be left
    /// out on either side, and synonyms and aliases lead to what they name.
    /// As in the catalog, a key stays in the schema of its own file, and only
    /// tests can read what nothing but tests define.
    fn exact(
        names: &Names<'a>,
        path: &Path,
        place: Use<'_>,
        rules: &Rules,
        sought: Sought,
    ) -> Option<(&'a Symbol, Trust)> {
        if path.broken {
            return None;
        }
        let kind = |d: &names::Def<'_>| {
            !d.skip
                && (d.symbol.kind == "table" || sought == Sought::Any && d.symbol.kind == "view")
        };
        let own = test_file(place.file);
        let key = sought == Sought::Key;
        let wanted = |d: &names::Def<'_>| kind(d) && (d.tests == own || own && !key);
        let trust = |found: &names::Found<'_, 'a>| match (found.guess, found.sure) {
            (true, _) => Trust::Guess,
            (_, sure) if sure && path.parts.len() > 1 => Trust::Sure,
            _ => Trust::Name,
        };
        let one = |found: &names::Found<'_, 'a>| {
            let one = canonical(found.defs.iter().map(|d| d.symbol).collect());
            one.map(|s| (s, trust(found)))
        };
        let mut found = names.find(&path.parts, place, rules, &wanted);
        if own && !key {
            let schema = |d: &names::Def<'_>| kind(d) && !d.tests;
            if found.defs.is_empty() {
                found = names.find(&path.parts, place, rules, &schema);
            }
            if found.defs.iter().any(|d| !d.tests) {
                // Two in the schema still hide the one that tests define.
                found.defs.retain(|d| !d.tests);
                return one(&found);
            }
        }
        one(&found).or_else(|| {
            // Several files can define the name. The one in the same file is
            // meant, if it is the only one there that the name can mean.
            let found = names.find_here(&path.parts, place, rules, &wanted);
            match found.defs[..] {
                [one] => Some((one.symbol, trust(&found))),
                _ => None,
            }
        })
    }

    pub(super) fn resolve(
        &self,
        f: &File,
        emit: &mut dyn FnMut(Relation),
    ) -> Result<(), Diagnostic> {
        if self.standard.reads().is_empty() && self.exact.is_none() {
            return Ok(());
        }
        let owners = names::Owners::new(f);
        let rules = names::rules(f);
        let undetermined = f.sql().dialect == crate::syntax::SqlDialect::Generic;
        let alters = std::cell::OnceCell::new();
        let mut edges = Vec::<Relation>::new();
        let mut seen = HashMap::new();
        crate::syntax::sql_tables::references(f, |site| {
            let owner = owners.at(site.offset);
            let torn = |names: &Names<'_>| names.def(owner?).map(|d| d.torn);
            if self.exact.and_then(torn) == Some(true) {
                return;
            }
            let (found, altered, text) = if let Some(index) = self.exact {
                // An undetermined file can hold the trigger form that only
                // SQLite has. Its header is in no other reader.
                let header = site.kind == "sql_trigger_table";
                let sqlite = header && undetermined;
                let rules = if sqlite { names::sqlite_rules() } else { rules };
                let Some(path) = names::path_at(&f.content, site.offset, &rules.tables()) else {
                    return;
                };
                let path = path.meant(&site.table);
                if path.torn(&f.content) || rules.remote(&f.content, &path) {
                    return;
                }
                let place = Use {
                    file: &f.path,
                    at: site.offset,
                    owner,
                };
                let altered = site.alter.as_ref().and_then(|_| {
                    let alters = alters.get_or_init(|| alter_tables(f, &rules));
                    let i = alters.partition_point(|p: &Path| p.start <= site.offset);
                    // ATTACH PARTITION makes the table it names depend on this one.
                    let owner = alters[..i].last()?.clone().meant(site.alter.as_ref()?);
                    Self::exact(index, &owner, place, &rules, Sought::Key)
                });
                let shown = path.parts.iter().map(|s| {
                    if s.quote == 0 {
                        s.text.to_ascii_lowercase()
                    } else {
                        s.text.clone()
                    }
                });
                // A key refers to a table. Anything else can read a view.
                let key = site.kind == "sql_foreign_key";
                let sought = if key { Sought::Key } else { Sought::Any };
                let mut found = Self::exact(index, &path, place, &rules, sought);
                if found.is_none() && !header && !key {
                    // A script can define a view over the table it replaces.
                    found = Self::exact(index, &path, place, &rules, Sought::Table);
                }
                (
                    found.map(|(s, trust)| (target(s), trust)),
                    altered.map(|(s, _)| target(s)),
                    shown.collect::<Vec<_>>().join("."),
                )
            } else {
                let trust = if site.table.len() > 1 {
                    Trust::Sure
                } else {
                    Trust::Name
                };
                (
                    self.lookup(f, &site.table, site.kind).map(|s| (s, trust)),
                    site.alter
                        .as_ref()
                        .and_then(|alter| self.lookup(f, alter, "sql_foreign_key")),
                    site.table.join("."),
                )
            };
            let Some((target, trust)) = found else {
                return;
            };
            let (from, path) = if site.alter.is_some() {
                let Some(owner) = altered else {
                    return;
                };
                (owner.id, owner.file_path)
            } else {
                // A migration may repeat a canonical table's self-reference.
                let itself = |s: &Symbol| match self.exact {
                    Some(index) => {
                        let mut twins = index.twins(s, &rules, false);
                        twins.retain(|d| d.tests == test_file(&f.path));
                        canonical(twins.iter().map(|d| d.symbol).collect()).map(|s| &s.id)
                    }
                    None => self
                        .lookup(f, &declaration(s, f).key(), site.kind)
                        .map(|t| t.id),
                };
                if site.kind == "sql_foreign_key"
                    && owner.is_none_or(|s| match s.kind.as_str() {
                        "table" => itself(s) == Some(target.id),
                        // A routine can create the table that holds the key.
                        _ => self.exact.is_none(),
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
                edges.push(uses(from, path, target, trust));
                edges.len() - 1
            });
            append_evidence(
                &mut edges[index],
                Evidence::new(site.kind, &f.path, site.line, site.line, &text),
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
        Tables::new(&inv, &Names::new(&inv))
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
        assert!(Tables::new(&inv, &Names::new(&inv))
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
    // SQLite cannot add a foreign key to a table. The one error is at FOREIGN,
    // and the statement still names both tables.
    let [failure] = inv.failures.as_slice() else {
        panic!("{:?}", inv.failures);
    };
    assert_eq!(failure.code, "E_PARSE_ERROR");
    assert_eq!(failure.file_path, "fixtures/schema.sqlite.sql");
    let at = "error ERROR at line 1 column 110 near \"F\"";
    assert!(failure.detail.ends_with(at), "{}", failure.detail);
    let mut edges = Vec::new();
    let names = Names::new(&inv);
    let tables = Tables::new(&inv, &names);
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

// The cases that the library's engine pins for the schemas of tests. Names
// are bound by another index here, with the same rules.
#[test]
fn tests_and_schema_stay_apart_as_in_the_library() {
    macro_rules! case {
        ($name:literal) => {
            (
                include_str!(concat!(
                    "../../../../../../internal/corpus/testdata/cases/",
                    $name,
                    ".fixture"
                )),
                include_str!(concat!(
                    "../../../../../../internal/corpus/testdata/cases/",
                    $name,
                    ".golden"
                )),
            )
        };
    }
    for (archive, golden) in [
        case!("sql-tables-of-tests"),
        case!("sql-view-reads"),
        case!("sql-scoped-dependencies"),
    ] {
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        let (_, mut rest) = archive.split_once('\n').expect("header");
        while let Some((head, tail)) = rest.trim_start_matches('\n').split_once('\n') {
            let (path, size) = head.rsplit_once(' ').expect("size");
            let path = path.trim_start_matches("file ").trim_matches('"');
            let (content, after) = tail.split_at(size.parse().expect("number"));
            inv.files.push(File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "SQL".into(),
                content: content.into(),
                ..Default::default()
            });
            rest = after;
        }
        crate::populate(&mut inv);
        let names = Names::new(&inv);
        let tables = Tables::new(&inv, &names);
        let mut edges = Vec::new();
        for file in &inv.files {
            let found = tables.resolve(file, &mut |r| edges.push((r.from_id, r.to_id)));
            found.expect("SQL references");
        }
        // The IDs of the golden file leave out the repository.
        let short = |id: &str| match id.find(":SQL:") {
            Some(at) => id[at + 1..].to_owned(),
            None => id.to_owned(),
        };
        let mut edges: Vec<_> = edges
            .iter()
            .map(|(from, to)| format!("{} -> {}", short(from), short(to)))
            .collect();
        edges.sort_unstable();
        let mut wanted: Vec<_> = golden
            .lines()
            .filter_map(|l| l.strip_prefix("USES_TYPE "))
            .map(|l| l.split(' ').take(3).collect::<Vec<_>>().join(" "))
            .collect();
        wanted.sort_unstable();
        assert_eq!(edges, wanted);
    }
}

#[test]
fn sqlite_instead_of_trigger_targets_the_view_in_its_schema() {
    for (extra, count) in [
        ("", 1),
        ("CREATE VIEW other.orders AS SELECT 1;", 1),
        ("CREATE TABLE ORDERS (id INT);", 0),
    ] {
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
        assert!(Tables::new(&inv, &Names::new(&inv))
            .resolve(&inv.files[0], &mut |r| edges.push(r))
            .is_ok());
        assert_eq!(edges.len(), count, "{edges:?}");
        if let Some(edge) = edges.first() {
            assert!(edge.from_id.ends_with(":monitor") && edge.to_id.ends_with(":Orders"));
        }
    }
}
