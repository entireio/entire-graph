//! Which definitions a name can reach: in another system, another database or
//! another package, and what happens if its schema has no definition.
use super::names;
use super::tests::{bind, function, routine};

fn rows(files: &[(&str, &str)]) -> Vec<String> {
    let mut rows = bind(files, true).0;
    rows.retain(|r| !r.starts_with("DATA_FLOWS"));
    rows
}

const TABLE: &str = "CREATE TABLE only_there (id int);\n";
const VIEW: &str = "CREATE VIEW v AS SELECT id FROM only_there;\n";

#[test]
fn a_name_stays_in_its_own_system() {
    for (from, to, expected) in [
        ("oracle/v.sql", "mysql/t.sql", None),
        ("sqlserver/v.sql", "postgresql/t.sql", None),
        ("trino/v.sql", "snowflake/t.sql", None),
        // These run each other's scripts.
        ("redshift/v.sql", "postgresql/t.sql", Some("name_only")),
        ("mariadb/v.sql", "mysql/t.sql", Some("name_only")),
        ("databricks/v.sql", "hive/t.sql", Some("name_only")),
        // Nothing tells the system of `app`, but that of its neighbor.
        ("app/v.sql", "mysql/t.sql", Some("name_only")),
        ("mysql/app/v.sql", "mysql/t.sql", Some("name_only")),
    ] {
        let expected: Vec<_> = expected
            .iter()
            .map(|r| format!("USES_TYPE v only_there {r}"))
            .collect();
        assert_eq!(rows(&[(from, VIEW), (to, TABLE)]), expected, "{from} {to}");
    }
    // A name with its schema is no better.
    let fun = routine("mysql", "dbo.only_there", "1");
    let run = routine("sqlserver", "dbo.run", "dbo.only_there()");
    assert!(rows(&[("mysql/f.sql", &fun), ("sqlserver/r.sql", &run)]).is_empty());
}

#[test]
fn an_undetermined_file_belongs_to_the_folder_around_it() {
    let fun = function("hr.fn", "1");
    let run = function("run", "hr.fn()");
    let calls = |path: &str, others: &[(&str, &str)]| {
        let mut files = vec![("postgresql/f.sql", fun.as_str()), (path, run.as_str())];
        files.extend(others);
        rows(&files)
    };
    // Detection decides, and for it one file is too few to speak for others.
    assert_eq!(calls("app/run.sql", &[]), ["CALLS run hr.fn name_only"]);
    // The whole repository holds one system.
    let more = ["postgresql/a.sql", "postgresql/b.sql"].map(|path| (path, "SELECT 1;\n"));
    assert_eq!(calls("app/run.sql", &more), ["CALLS run hr.fn exact"]);
    // Its own folder holds another one.
    let other = ("oracle/t.sql", "CREATE TABLE t (id NUMBER);\n");
    assert!(calls("oracle/run.txt.sql", &[]).is_empty());
    assert_eq!(
        calls("app/run.sql", &[other]),
        ["CALLS run hr.fn name_only"]
    );
}

/// The neighbours' dialect is a guess. What it leads to is certain only by the
/// whole name, and only where no second guess is needed for the definition.
#[test]
fn a_guessed_dialect_is_certain_only_by_the_whole_name() {
    let (fun, bare) = (function("hr.fn", "1"), function("fn", "1"));
    let same = ["db/a.sql", "db/b.sql"].map(|path| (path, "ALTER TABLE ONLY a ADD b int;\n"));
    for (def, text, path, call, expected) in [
        ("db/f.sql", &fun, "db/run.sql", "hr.fn()", "exact"),
        ("db/f.sql", &fun, "db/sub/run.sql", "hr.fn()", "name_only"),
        ("db/x.pgsql.sql", &fun, "db/sub/run.sql", "hr.fn()", "exact"),
        ("db/x.pgsql.sql", &fun, "db/run.sql", "fn()", "name_only"),
        ("db/f.sql", &bare, "db/run.sql", "fn()", "name_only"),
        ("db/f.sql", &bare, "db/run.sql", "public.fn()", "name_only"),
    ] {
        let run = function("run", call);
        let mut files = vec![(def, text.as_str()), (path, run.as_str())];
        files.extend(same);
        files.extend([("db/c.sql", same[0].1), ("db/d.sql", same[0].1)]);
        let found = rows(&files);
        assert_eq!(found.len(), 1, "{def} {path} {call} {found:?}");
        assert!(
            found[0].ends_with(expected),
            "{def} {path} {call} {found:?}"
        );
    }
    // In one file there is only one dialect.
    let both = format!("{fun}{}", function("run", "hr.fn()"));
    let mut files = vec![("db/f.sql", both.as_str())];
    files.extend(same);
    assert_eq!(rows(&files), ["CALLS run hr.fn exact"]);
}

#[test]
fn another_database_has_other_objects() {
    let table = "CREATE TABLE dbo.t (id int);\nGO\n";
    let in_shop = format!("USE shop;\nGO\n{table}");
    let named = "CREATE TABLE shop.dbo.t (id int);\nGO\n";
    for (def, start, name, expected) in [
        // The script says where it runs.
        (table, "USE shop;\nGO\n", "other.dbo.t", None),
        (table, "USE shop;\nGO\n", "shop.dbo.t", Some("exact")),
        (table, "USE shop;\nGO\n", "dbo.t", Some("exact")),
        (
            table,
            "SET NOCOUNT ON\nUSE [shop]\nGO\n",
            "other.dbo.t",
            None,
        ),
        // It does not.
        (table, "", "other.dbo.t", Some("name_only")),
        (
            table,
            "USE $(name);\nGO\n",
            "other.dbo.t",
            Some("name_only"),
        ),
        // The definition does.
        (&in_shop, "", "other.dbo.t", None),
        (&in_shop, "", "shop.dbo.t", Some("exact")),
        (&in_shop, "", "dbo.t", Some("exact")),
        (&in_shop, "USE other;\nGO\n", "dbo.t", None),
        (named, "USE other;\nGO\n", "shop.dbo.t", Some("exact")),
        (named, "USE other;\nGO\n", "dbo.t", None),
        (named, "", "dbo.t", Some("name_only")),
        (named, "", "shop..t", Some("exact")),
    ] {
        let view = format!("{start}CREATE VIEW dbo.v AS SELECT id FROM {name};\nGO\n");
        let found = rows(&[("sqlserver/a.sql", def), ("sqlserver/b.sql", &view)]);
        let found: Vec<_> = found
            .iter()
            .map(|r| r.rsplit(' ').next().unwrap_or(""))
            .collect();
        assert_eq!(found, Vec::from_iter(expected), "{def} {start} {name}");
    }
    // A script without USE could be the one that is meant.
    let view = "USE x;\nGO\nCREATE VIEW dbo.v AS SELECT id FROM shop.dbo.t;\nGO\n";
    let files = [
        ("sqlserver/a.sql", in_shop.as_str()),
        ("sqlserver/b.sql", table),
        ("sqlserver/c.sql", view),
    ];
    assert!(rows(&files).is_empty());
    // Every database finds the system procedures of master.
    let tool = "USE master;\nGO\nCREATE PROCEDURE dbo.sp_tool AS SELECT 1;\nGO\n";
    let run = "USE shop;\nGO\nCREATE PROCEDURE dbo.run AS EXEC dbo.sp_tool;\nGO\n";
    assert_eq!(
        rows(&[("sqlserver/a.sql", tool), ("sqlserver/b.sql", run)]),
        ["CALLS dbo.run dbo.sp_tool exact"]
    );
}

#[test]
fn catalogs_are_databases_too() {
    for (dialect, select) in [
        ("snowflake", "USE DATABASE shop;"),
        ("snowflake", "USE SCHEMA shop.x;"),
        ("databricks", "USE CATALOG shop;"),
        ("trino", "USE shop.x;"),
        ("bigquery", "SET @@dataset_project_id = 'shop';"),
    ] {
        let (a, b) = (format!("{dialect}/a.sql"), format!("{dialect}/b.sql"));
        for (name, expected) in [("shop.s.t", Some("exact")), ("other.s.t", None)] {
            let view = format!("{select}\nCREATE VIEW v AS SELECT id FROM {name};\n");
            let found = rows(&[(&a, "CREATE TABLE s.t (id int);\n"), (&b, &view)]);
            let found: Vec<_> = found
                .iter()
                .map(|r| r.rsplit(' ').next().unwrap_or(""))
                .collect();
            assert_eq!(found, Vec::from_iter(expected), "{dialect} {select} {name}");
        }
    }
}

#[test]
fn a_schema_without_definitions_is_a_guess() {
    let run = |call: &str| function("run", call);
    let (fun, call) = (function("fn", "1"), run("me.fn()"));
    let guess = ["CALLS run fn name_only"];
    assert_eq!(rows(&[("a.sql", &fun), ("b.sql", &call)]), guess);
    assert_eq!(rows(&[("a.sql", &format!("{fun}{call}"))]), guess);
    for (other, call) in [
        // Another definition names a schema.
        (function("other.fn", "1"), "me.fn()"),
        // There are two.
        (function("fn", "2"), "me.fn()"),
        // `me` is something else.
        ("CREATE TABLE me (id int);\n".into(), "me.fn()"),
        (String::new(), "pg_catalog.fn()"),
        (String::new(), "me.fn() FROM t me"),
    ] {
        let files = [
            ("a.sql", fun.clone()),
            ("b.sql", run(call)),
            ("c.sql", other),
        ];
        let files: Vec<_> = files.iter().map(|(p, s)| (*p, s.as_str())).collect();
        assert!(rows(&files).is_empty(), "{files:?}");
    }
    let view = "CREATE VIEW v AS SELECT id FROM me.t;\n";
    let table = "CREATE TABLE t (id int);\n";
    assert_eq!(
        rows(&[("a.sql", table), ("b.sql", view)]),
        ["USES_TYPE v t name_only"]
    );
    let both = format!("{table}CREATE TABLE other.t (id int);\n");
    assert!(rows(&[("a.sql", &both), ("b.sql", view)]).is_empty());
}

#[test]
fn a_dollar_quote_inside_of_something_else_has_no_end() {
    let fun = function("fn", "1");
    for (text, binds) in [
        ("SELECT '$$';", true),
        ("-- $$\n", true),
        ("/* $$ */", true),
        ("SELECT $a$ $$ $a$;", true),
        ("SELECT E'\\'$$';", true),
        ("SELECT a$$;", true),
        ("SELECT $$ x;", false),
    ] {
        let sql = format!("SET search_path = public;\n{fun}SELECT fn();\n{text}\n");
        let found = rows(&[("postgresql/a.sql", &sql)]);
        assert_eq!(found.len(), usize::from(binds), "{text} {found:?}");
    }
}

#[test]
fn every_dialect_reads_its_own_spellings() {
    for (dialect, def, used, expected) in [
        // One dot is the database in force in MariaDB and MySQL.
        ("mariadb", "t9", ".t9", Some("name_only")),
        ("mysql", "shop.t", ".`t`", None),
        ("sqlserver", "dbo.t", "..t", Some("exact")),
        ("sqlserver", "t", "..t", Some("name_only")),
        ("sqlserver", "other.t", "..t", None),
        (
            "sqlserver",
            "[Orders (old)]",
            "[orders (OLD)]",
            Some("name_only"),
        ),
        (
            "sqlserver",
            "dbo.[a [b]] (c)]",
            "dbo.[a [b]] (c)]",
            Some("exact"),
        ),
        (
            "postgresql",
            "app.\"a\"\"b\"",
            "app.\"a\"\"b\"",
            Some("exact"),
        ),
        // Python fills in the schema, and nobody knows which.
        ("postgresql", "t", "{schema}.t", Some("name_only")),
        ("postgresql", "{schema}.t", "{schema}.t", Some("exact")),
        (
            "postgresql",
            "{db}.{schema}.t",
            "{db}.{schema}.t",
            Some("exact"),
        ),
        ("x", "hr.t", "{schema}.t", None),
    ] {
        let go = if dialect == "sqlserver" { "GO\n" } else { "" };
        let sql =
            format!("CREATE TABLE {def} (id int);\n{go}CREATE VIEW w AS SELECT id FROM {used};\n");
        let found = rows(&[(&format!("{dialect}/a.sql"), &sql)]);
        let found: Vec<_> = found
            .iter()
            .map(|r| r.rsplit(' ').next().unwrap_or(""))
            .collect();
        assert_eq!(found, Vec::from_iter(expected), "{dialect} {def} {used}");
    }
    let sql =
        "CREATE PROCEDURE [my proc] AS SELECT 1;\nGO\nCREATE PROCEDURE run AS EXEC[my proc];\nGO\n";
    assert_eq!(
        rows(&[("sqlserver/a.sql", sql)]),
        ["CALLS run my proc exact"]
    );
}

#[test]
fn a_declaration_with_a_torn_name_has_no_edges() {
    for name in ["hr..w", "hr.", "hr.()", "hr hr.w", "VIEW hr.w", "\"hr\"w.x"] {
        let sql =
            format!("CREATE TABLE hr.t (id int);\nCREATE VIEW {name} AS SELECT id FROM hr.t;\n");
        for dialect in ["mysql", "oracle", "clickhouse", "trino", "db2"] {
            let found = rows(&[(&format!("{dialect}/a.sql"), &sql)]);
            let owned: Vec<_> = found
                .iter()
                .filter(|r| r.contains(" hr t ") || r.contains(" VIEW "))
                .collect();
            assert!(owned.is_empty(), "{dialect} {name} {found:?}");
        }
    }
    // The text breaks off inside of a package.
    let sql =
        "CREATE PACKAGE BODY hr.util AS\n  PROCEDURE note IS BEGIN NULL; END note;\n  PROCEDURE ";
    rows(&[("oracle/a.sql", sql)]);
}

/// A lookup reads only a few of many definitions with the same name. What it
/// answers must not change with that.
#[test]
fn a_short_lookup_answers_like_a_full_one() {
    let _alone = names::READS.lock();
    let mut seed = 7u64;
    let mut pick = |n: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % n
    };
    let names = [
        "t", "a.t", "b.t", "T", "\"T\"", "db.a.t", "dbo.t", "public.t", "[t]", "c.T",
    ];
    for round in 0..120 {
        let dialects = ["sqlserver", "postgresql", "x", "mysql"];
        let dialect = dialects[pick(4)];
        let mut files = Vec::new();
        for i in 0..4 + pick(14) {
            let folder = if pick(6) == 0 {
                dialects[pick(4)]
            } else {
                dialect
            };
            let folder = if pick(5) == 0 {
                format!("{folder}/migrations")
            } else {
                folder.to_owned()
            };
            let mut sql = [
                "",
                "USE a;\nGO\n",
                "USE db;\nGO\n",
                "SET search_path = a;\n",
            ][pick(4)]
            .to_owned();
            for _ in 0..1 + pick(3) {
                let (own, other) = (names[pick(names.len())], names[pick(names.len())]);
                sql += &match pick(6) {
                    0 => format!("CREATE VIEW v{i} AS SELECT id FROM {other};\n"),
                    1 => function(own, "1"),
                    2 => function(&format!("run{i}"), &format!("{other}()")),
                    3 => format!("CREATE TABLE c{i} (id int REFERENCES {other} (id));\n"),
                    4 => format!("ALTER TABLE {own} SET SCHEMA b;\n"),
                    _ => format!("CREATE TABLE {own} (id int, x int REFERENCES {other} (id));\n"),
                };
            }
            files.push((format!("{folder}/{i}.sql"), sql));
        }
        let files: Vec<_> = files
            .iter()
            .map(|(p, s)| (p.as_str(), s.as_str()))
            .collect();
        let short = bind(&files, round % 4 != 0);
        names::EVERY.store(true, std::sync::atomic::Ordering::Relaxed);
        let full = bind(&files, round % 4 != 0);
        names::EVERY.store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(short, full, "{files:?}");
    }
}
