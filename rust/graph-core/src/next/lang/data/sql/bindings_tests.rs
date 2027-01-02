use crate::model::{File, Inventory};

/// The CALLS, DATA_FLOWS and USES_TYPE edges by the names of their ends.
fn edges(files: &[(&str, &str)], full: bool) -> Vec<String> {
    let (rows, failures) = bind(files, full);
    assert!(failures.is_empty(), "{failures:?}");
    rows
}

/// The same, for files that the shared grammar cannot read without errors.
pub(super) fn bind(files: &[(&str, &str)], full: bool) -> (Vec<String>, Vec<String>) {
    let mut inv = Inventory {
        full,
        files: files
            .iter()
            .map(|(path, sql)| File {
                id: format!("file:{path}"),
                path: (*path).into(),
                language: "SQL".into(),
                content: sql.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let failures = inv.failures.iter().map(|f| f.detail.clone()).collect();
    let mut rows = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if matches!(r.kind.as_str(), "CALLS" | "DATA_FLOWS" | "USES_TYPE") {
                let end = |id: &str| id.rsplit(':').next().unwrap_or_default().to_owned();
                let (from, to) = (end(&r.from_id), end(&r.to_id));
                rows.push(format!("{} {from} {to} {}", r.kind, r.resolution));
            }
        },
        None,
    );
    rows.sort();
    (rows, failures)
}

pub(super) fn function(name: &str, body: &str) -> String {
    format!("CREATE FUNCTION {name}() RETURNS int LANGUAGE sql AS $$ SELECT {body}; $$;\n")
}

/// The same in the syntax of the dialect.
pub(super) fn routine(dialect: &str, name: &str, body: &str) -> String {
    if dialect == "sqlserver" {
        format!("CREATE FUNCTION {name}() RETURNS int AS BEGIN RETURN {body}; END;\nGO\n")
    } else if dialect == "mysql" {
        format!("CREATE FUNCTION {name}() RETURNS int RETURN {body};\n")
    } else {
        function(name, body)
    }
}

#[test]
fn qualified_calls_bind_alike_in_both_profiles() {
    let (hr, other) = (function("hr.fn", "1"), function("other.fn", "2"));
    let run = function("run", "hr.fn()");
    for full in [false, true] {
        for sql in [format!("{hr}{other}{run}"), format!("{other}{hr}{run}")] {
            assert_eq!(edges(&[("a.sql", &sql)], full), ["CALLS run hr.fn exact"]);
        }
        let files = [("a.sql", hr.as_str()), ("b.sql", &other), ("c.sql", &run)];
        assert_eq!(edges(&files, full), ["CALLS run hr.fn exact"]);
        assert!(edges(&files[1..], full).is_empty());
        assert!(edges(&[("a.sql", &format!("{other}{run}"))], full).is_empty());
        let quoted = function("run", "\"hr.eu\".fn()");
        assert!(edges(&[("a.sql", &format!("{hr}{quoted}"))], full).is_empty());
    }
}

#[test]
fn equal_last_names_are_not_recursion() {
    let sync = function("other.sync", "1") + &function("hr.sync", "other.sync()");
    for full in [false, true] {
        assert_eq!(
            edges(&[("a.sql", &sync)], full),
            ["CALLS hr.sync other.sync exact"]
        );
        // Neither are the header and a real recursive call an edge.
        for body in ["1", "hr.sync()", "sync()"] {
            let sql = function("other.sync", "1") + &function("hr.sync", body);
            assert!(edges(&[("a.sql", &sql)], full).is_empty(), "{body}");
        }
    }
}

#[test]
fn flows_follow_the_qualifier() {
    let function = |name: &str, body: &str| {
        format!("CREATE FUNCTION {name}(p int) RETURNS int LANGUAGE plpgsql AS $$ BEGIN {body} END; $$;\n")
    };
    let sql = function("other.sync", "RETURN p;")
        + &function("hr.fn", "RETURN p;")
        + &function("other.fn", "RETURN p;")
        + &function(
            "hr.sync",
            "PERFORM other.sync(p); PERFORM hr.fn(p); RETURN 1;",
        );
    let rows = edges(&[("a.sql", &sql)], true);
    assert_eq!(
        rows,
        [
            "CALLS hr.sync hr.fn exact",
            "CALLS hr.sync other.sync exact",
            "DATA_FLOWS hr.sync hr.fn exact",
            "DATA_FLOWS hr.sync other.sync exact",
        ]
    );
}

#[test]
fn packages_find_their_own_routines_first() {
    let package = |name: &str| {
        format!(
            "CREATE PACKAGE BODY {name} AS PROCEDURE log IS BEGIN NULL; END log; PROCEDURE run IS BEGIN log(); END run; END;\n/\n"
        )
    };
    let sql = package("a") + &package("b");
    assert_eq!(
        edges(&[("a.sql", &sql)], true),
        ["CALLS a.run a.log exact", "CALLS b.run b.log exact"]
    );
}

#[test]
fn migrations_still_reach_the_canonical_routine() {
    let fun = function("hr.fn", "1");
    let migration = format!("{fun}{}", function("run", "hr.fn()"));
    let files = [("migrations/1.sql", migration.as_str()), ("hr.sql", &fun)];
    assert_eq!(
        edges(&files, true),
        ["CALLS run hr.fn exact", "CALLS run hr.fn name_only"]
    );
}

#[test]
fn table_references_bind_by_their_whole_name() {
    for (tables, reference, expected) in [
        ("sales.t other.t", "sales.t", Some("sales.t")),
        ("other.t", "sales.t", None),
        // Nothing says which database the script runs in.
        ("dbo.t", "db.dbo.t", Some("dbo.t name_only")),
        ("db.dbo.t", "dbo.t", Some("db.dbo.t name_only")),
        ("sales.t", "\"sales.eu\".t", None),
        (
            "sales.t \"sales.eu\".t",
            "\"sales.eu\".t",
            Some("sales.eu.t"),
        ),
        ("sales.t", "SALES.T", Some("sales.t")),
        ("sales.t", "`Sales`.`T`", Some("sales.t")),
    ] {
        let tables: String = tables
            .split(' ')
            .map(|t| format!("CREATE TABLE {t} (id int);\n"))
            .collect();
        // `dbo` shows SQL Server, where a view has to be first in its batch.
        let go = if tables.contains("dbo.") { "GO\n" } else { "" };
        let sql = format!("{tables}{go}CREATE VIEW v AS SELECT id FROM {reference};");
        let expected: Vec<_> = expected
            .map(|t| {
                if t.contains(' ') {
                    t.to_owned()
                } else {
                    format!("{t} exact")
                }
            })
            .map(|t| format!("USES_TYPE v {t}"))
            .into_iter()
            .collect();
        assert_eq!(edges(&[("a.sql", &sql)], true), expected, "{sql}");
    }
}

#[test]
fn bare_tables_come_from_the_schema_of_their_owner() {
    let sql = "CREATE TABLE a.t (id int);\nCREATE TABLE b.t (id int);
CREATE TABLE b.child (id int REFERENCES t (id));
CREATE VIEW a.v AS SELECT id FROM t;
CREATE VIEW c.v AS SELECT id FROM t;";
    assert_eq!(
        edges(&[("a.sql", sql)], true),
        [
            "USES_TYPE a.v a.t name_only",
            "USES_TYPE b.child b.t name_only"
        ]
    );
}

#[test]
fn calls_without_an_argument_list_bind() {
    let routines = ["hr.p", "other.p"].map(|n| function(n, "1")).concat();
    let run = |call: &str| {
        format!("CREATE FUNCTION run() RETURNS int LANGUAGE sql AS $$ BEGIN {call} END; $$;")
    };
    for (call, expected) in [
        ("CALL other.p;", "CALLS run other.p exact"),
        ("EXEC [hr].[p];", "CALLS run hr.p exact"),
        ("hr.p;", "CALLS run hr.p exact"),
    ] {
        for full in [false, true] {
            let sql = format!("{routines}{}", run(call));
            assert_eq!(edges(&[("a.sql", &sql)], full), [expected], "{call}");
        }
    }
    let lone = function("other.p", "1") + &run("CALL hr.p;");
    assert!(edges(&[("a.sql", &lone)], true).is_empty());
}

#[test]
fn views_are_read_like_tables() {
    let base = "CREATE TABLE a.t (id int);\nCREATE VIEW a.v AS SELECT id FROM a.t;\n";
    for (sql, expected) in [
        ("CREATE VIEW b.w AS SELECT id FROM a.v;", "USES_TYPE b.w a.v exact"),
        (
            "CREATE FUNCTION b.f() RETURNS int LANGUAGE sql AS $$ SELECT id FROM a.v; $$;",
            "USES_TYPE b.f a.v exact",
        ),
        (
            "CREATE MATERIALIZED VIEW a.m AS SELECT 1 AS id; CREATE VIEW b.w AS SELECT id FROM a.m;",
            "USES_TYPE b.w a.m exact",
        ),
    ] {
        let rows = edges(&[("a.sql", &format!("{base}{sql}"))], true);
        assert_eq!(rows, ["USES_TYPE a.v a.t exact", expected], "{sql}");
        // The view can be in another file.
        let rows = edges(&[("a.sql", base), ("b.sql", sql)], true);
        assert!(rows.iter().any(|r| r == expected), "{rows:?}");
    }
    // A foreign key needs a table, and a view of the same name as a table
    // leaves the table alone.
    let key = format!("{base}CREATE TABLE b.c (id int REFERENCES a.v (id));");
    assert_eq!(edges(&[("a.sql", &key)], true), ["USES_TYPE a.v a.t exact"]);
}

#[test]
fn synonyms_and_aliases_lead_to_views_and_tables() {
    for (dialect, statement) in [
        ("db2", "CREATE ALIAS b.s FOR TABLE a.v;"),
        ("sqlserver", "CREATE SYNONYM b.s FOR a.v;"),
        ("oracle", "CREATE OR REPLACE SYNONYM b.s FOR a.v;"),
    ] {
        let sql = format!("CREATE VIEW a.v AS SELECT 1 AS id;\n{statement}\n");
        let files = [
            (format!("{dialect}/a.sql"), sql.as_str()),
            (
                format!("{dialect}/b.sql"),
                "CREATE VIEW c.w AS SELECT id FROM b.s;",
            ),
        ];
        let files: Vec<_> = files.iter().map(|(p, s)| (p.as_str(), *s)).collect();
        assert_eq!(
            bind(&files, true).0,
            ["USES_TYPE c.w a.v exact"],
            "{dialect}"
        );
    }
}

#[test]
fn an_end_of_a_table_name_is_enough_if_it_is_unique() {
    for (dialect, tables, reference, expected) in [
        (
            "snowflake",
            "acme.shop.orders",
            "shop.orders",
            Some("acme.shop.orders"),
        ),
        (
            "bigquery",
            "acme.shop.orders",
            "shop.orders",
            Some("acme.shop.orders"),
        ),
        (
            "trino",
            "acme.shop.orders",
            "SHOP.Orders",
            Some("acme.shop.orders"),
        ),
        (
            "trino",
            "shop.orders",
            "acme.shop.orders",
            Some("shop.orders"),
        ),
        (
            "trino",
            "acme.shop.orders beta.shop.orders",
            "shop.orders",
            None,
        ),
        ("trino", "acme.shop.orders", "beta.shop.orders", None),
        ("postgresql", "orders", "public.orders", Some("orders")),
        (
            "postgresql",
            "public.orders",
            "orders",
            Some("public.orders"),
        ),
        ("postgresql", "orders", "dbo.orders", Some("orders")),
        ("postgresql", "orders app.orders", "dbo.orders", None),
        ("sqlserver", "orders", "dbo.orders", Some("orders")),
        ("sqlserver", "orders", "acme.DBO.Orders", Some("orders")),
        ("sqlserver", "orders", "sales.orders", Some("orders")),
        ("sqlserver", "dbo.orders", "sales.orders", None),
        ("bigquery", "shop.orders", "shop.Orders", None),
    ] {
        let tables: String = tables
            .split(' ')
            .map(|t| format!("CREATE TABLE {t} (id int);\n"))
            .collect();
        let view = format!("CREATE VIEW app.v AS SELECT id FROM {reference};");
        let (a, b) = (format!("{dialect}/a.sql"), format!("{dialect}/b.sql"));
        let both = format!("{tables}{view}");
        for files in [
            vec![(a.as_str(), both.as_str())],
            vec![(&a, &tables), (&b, &view)],
        ] {
            let rows = bind(&files, true).0;
            let found: Vec<_> = rows
                .iter()
                .map(|r| r.split(' ').nth(2).unwrap_or(""))
                .collect();
            assert_eq!(found, Vec::from_iter(expected), "{dialect} {reference}");
        }
    }
}

#[test]
fn spelling_follows_the_dialect_for_routines_and_tables() {
    for (dialect, name, used, binds) in [
        ("sqlserver", "dbo.helper", "DBO.Helper", true),
        ("sqlserver", "dbo.helper", "[DBO].[Helper]", true),
        ("sqlserver", "[dbo].[helper]", "dbo.HELPER", true),
        ("mysql", "shop.helper", "Shop.`Helper`", true),
        ("mysql", "`shop`.`helper`", "shop.HELPER", true),
        ("postgresql", "app.helper", "App.\"helper\"", true),
        ("postgresql", "app.helper", "app.\"Helper\"", false),
        ("snowflake", "app.helper", "app.\"HELPER\"", true),
        ("snowflake", "app.helper", "app.\"helper\"", false),
        ("bigquery", "app.helper", "app.Helper", false),
        ("generic", "dbo.helper", "DBO.Helper", true),
    ] {
        let (a, b) = (format!("{dialect}/a.sql"), format!("{dialect}/b.sql"));
        let caller = routine(dialect, "app.run", &format!("{used}()"));
        let routine = routine(dialect, name, "1");
        let table = format!("CREATE TABLE {name} (id int);\n");
        let view = format!("CREATE VIEW app.v AS SELECT id FROM {used};\n");
        for (first, second, kind) in [(&routine, &caller, "CALLS"), (&table, &view, "USES_TYPE")] {
            let both = format!("{first}{second}");
            for files in [
                vec![(a.as_str(), both.as_str())],
                vec![(a.as_str(), first.as_str()), (b.as_str(), second.as_str())],
            ] {
                let rows = bind(&files, true).0;
                let found = rows.iter().filter(|r| r.starts_with(kind)).count();
                assert_eq!(
                    found,
                    usize::from(binds),
                    "{dialect} {name} {used} {rows:?}"
                );
            }
        }
    }
}

#[test]
fn both_profiles_find_the_default_schema() {
    for (dialect, schema) in [
        ("sqlserver", "dbo"),
        ("postgresql", "public"),
        ("generic", "dbo"),
    ] {
        let sql =
            routine(dialect, "std", "1") + &routine(dialect, "app.run", &format!("{schema}.std()"));
        let path = format!("{dialect}/a.sql");
        for full in [false, true] {
            let rows = edges(&[(&path, &sql)], full);
            // The definition says nothing about its schema.
            let mut expected = vec!["CALLS app.run std name_only"];
            if full && dialect == "sqlserver" {
                expected.push("DATA_FLOWS std app.run name_only");
            }
            assert_eq!(rows, expected, "{dialect} {full}");
        }
    }
}

#[test]
fn objects_answer_to_the_schema_they_move_to() {
    for (dialect, statement, kind) in [
        (
            "postgresql",
            "ALTER TABLE IF EXISTS a.t SET SCHEMA b;",
            "table",
        ),
        ("generic", "ALTER TABLE a.t SET SCHEMA b;", "table"),
        ("sqlserver", "ALTER SCHEMA b TRANSFER OBJECT::a.t;", "table"),
        (
            "postgresql",
            "ALTER FUNCTION a.t() SET SCHEMA b;",
            "function",
        ),
        ("sqlserver", "ALTER SCHEMA b TRANSFER a.t;", "function"),
    ] {
        let path = format!("{dialect}/a.sql");
        let (define, edge) = if kind == "table" {
            ("CREATE TABLE a.t (id int);\n".to_owned(), "USES_TYPE")
        } else {
            (routine(dialect, "a.t", "1"), "CALLS")
        };
        let reader = |v: &str, s: &str| {
            if kind == "table" {
                format!("CREATE VIEW c.{v} AS SELECT id FROM {s}.t;\n")
            } else {
                routine(dialect, &format!("c.{v}"), &format!("{s}.t()"))
            }
        };
        // The old name holds before the statement, and the new one after it.
        let parts = [
            define,
            reader("old", "a"),
            format!("{statement}\n"),
            reader("new", "b"),
            reader("stale", "a"),
        ];
        let sql = parts.join(if dialect == "sqlserver" { "GO\n" } else { "" });
        let rows = edges(&[(&path, &sql)], true);
        let mut expected = Vec::from(["new", "old"].map(|v| format!("{edge} c.{v} a.t exact")));
        if edge == "CALLS" && dialect == "sqlserver" {
            expected.extend(["new", "old"].map(|v| format!("DATA_FLOWS a.t c.{v} exact")));
        }
        assert_eq!(rows, expected, "{dialect} {statement}");
    }
}

#[test]
fn a_batch_can_start_with_the_name_of_a_procedure() {
    for (dialect, batch, binds) in [
        ("sqlserver", "hr.p;\n", true),
        ("sqlserver", "HR.p @x = 1, @y = 'a'\nGO\n", true),
        ("sqlserver", "[hr].[p] 1\nGO\nSELECT 1;\n", true),
        // Two dialects contradict each other.
        (
            "generic",
            "hr.p 'a'\nGO\nCREATE TABLE t (a VARCHAR2(9));\n",
            true,
        ),
        ("sqlserver", "SELECT 1;\nhr.p @x = 1\nGO\n", false),
        ("sqlserver", "hr.p = 1\nGO\n", false),
    ] {
        let define = routine(dialect, "hr.p", "1") + "GO\n";
        let (a, b) = (format!("{dialect}/a.sql"), format!("{dialect}/b.sql"));
        let files = [(a.as_str(), define.as_str()), (b.as_str(), batch)];
        for full in [false, true] {
            let found = bind(&files, full).0.len();
            assert_eq!(found, usize::from(binds), "{dialect} {batch}");
        }
    }
}

#[test]
fn dashes_belong_to_the_name_of_a_table() {
    for dialect in ["bigquery", "generic"] {
        for (name, used) in [
            ("shop.orders", "my-project.shop.orders"),
            ("shop.orders", "shop.orders, my-project.shop.other"),
            ("`my-orders`", "my-orders"),
        ] {
            let (a, b) = (format!("{dialect}/a.sql"), format!("{dialect}/b.sql"));
            let table = format!("CREATE TABLE {name} (id int);");
            let view = format!("CREATE VIEW app.v AS SELECT id FROM {used};");
            let rows = bind(&[(&a, &table), (&b, &view)], true).0;
            assert_eq!(rows.len(), 1, "{dialect} {used} {rows:?}");
        }
    }
    let sql = "CREATE TABLE `my-project.shop.orders` (id int);";
    let view = "CREATE VIEW app.v AS SELECT id FROM my-project.shop.orders;";
    let rows = bind(&[("bigquery/a.sql", sql), ("bigquery/b.sql", view)], true).0;
    assert_eq!(rows.len(), 1, "{rows:?}");
    // A subtraction stays one.
    let sql = "CREATE TABLE a (id int);\nCREATE VIEW v AS SELECT extract(day FROM a-b) FROM a;";
    assert_eq!(edges(&[("a.sql", sql)], true), ["USES_TYPE v a name_only"]);
}

#[test]
fn results_flow_through_qualified_calls() {
    let body = |body: &str| {
        format!("CREATE FUNCTION a.run(x int) RETURNS int LANGUAGE plpgsql AS $$ BEGIN {body} END; $$;\n")
    };
    let calls = function("hr.fn", "1") + &function("other.fn", "2");
    for (text, flows) in [
        ("RETURN hr.fn(1);", 1),
        ("return hr.fn(1);", 1),
        ("RETURN QUERY SELECT hr.fn(1);", 1),
        ("v := hr.fn(1); RETURN v;", 1),
        ("SELECT hr.fn(1) INTO v; RETURN v;", 1),
        ("SET v = hr.fn(1); RETURN v;", 1),
        ("v := hr.fn(1); v := 2; RETURN v;", 0),
        ("v := hr.fn(1); RETURN 2;", 0),
    ] {
        let rows = bind(&[("a.sql", &format!("{calls}{}", body(text)))], true).0;
        let found: Vec<_> = rows.iter().filter(|r| r.starts_with("DATA")).collect();
        assert_eq!(found, vec!["DATA_FLOWS hr.fn a.run exact"; flows], "{text}");
    }
}

#[test]
fn damaged_names_bind_to_nothing() {
    let routines = function("hr.fn", "1") + &function("fn", "2");
    let tables = "CREATE TABLE hr.t (id int);\nCREATE TABLE t (id int);\n";
    for name in [
        "\"hr.fn",
        "hr\".fn",
        "\"hr\".\"fn",
        "[hr.fn",
        "hr..fn",
        "hr.fn.",
        "hr.",
        ".",
    ] {
        for dialect in ["generic", "postgresql", "oracle", "db2", "bigquery"] {
            let (a, b) = (format!("{dialect}/a.sql"), format!("{dialect}/b.sql"));
            let run = function("x.run", &format!("{name}(1)"));
            let rows = bind(&[(&a, &routines), (&b, &run)], true).0;
            assert!(rows.is_empty(), "{dialect} {name} {rows:?}");
            let table = name.replace("fn", "t");
            let view = format!("CREATE VIEW x.v AS SELECT id FROM {table};");
            let rows = bind(&[(&a, tables), (&b, &view)], true).0;
            assert!(rows.is_empty(), "{dialect} {table} {rows:?}");
        }
    }
}

#[test]
fn a_search_path_in_the_text_replaces_the_callers_schema() {
    for (dialect, before, expected) in [
        // Nothing else is known, so the caller's schema is the best guess.
        ("postgresql", "", Some("hr.fn name_only")),
        (
            "postgresql",
            "SET search_path = app, public;\n",
            Some("app.fn"),
        ),
        ("postgresql", "SET SCHEMA 'app';\n", Some("app.fn")),
        ("postgresql", "SET search_path = other;\n", None),
        ("generic", "SET search_path TO app;\n", Some("app.fn")),
        // pg_dump empties the path for its own statements only.
        (
            "postgresql",
            "SELECT pg_catalog.set_config('search_path', '', false);\n",
            Some("hr.fn name_only"),
        ),
        (
            "postgresql",
            "SET search_path = app;\nRESET search_path;\n",
            Some("hr.fn name_only"),
        ),
        // Other dialects search the schema of the routine first.
        ("mysql", "USE app;\n", Some("hr.fn")),
    ] {
        let defs = routine(dialect, "hr.fn", "1") + &routine(dialect, "app.fn", "2");
        let run = routine(dialect, "hr.run", "fn()");
        let sql = format!("{defs}{before}{run}");
        let path = format!("{dialect}/a.sql");
        let rows = bind(&[(&path, &sql)], false).0;
        let expected: Vec<_> = expected
            .map(|n| match n.contains(' ') {
                true => format!("CALLS hr.run {n}"),
                false => format!("CALLS hr.run {n} exact"),
            })
            .into_iter()
            .collect();
        assert_eq!(rows, expected, "{dialect} {before}");
    }
}

#[test]
fn damage_in_one_routine_leaves_the_next_one_alone() {
    let defs = function("hr.fn", "1") + &function("other.fn", "2");
    // A repeated name is not a call of its own, and neither are column names.
    for body in ["hr.fn fn()", "x FROM hr.t fn(x)"] {
        let run = function("other.run", body);
        let rows = bind(&[("a.sql", &format!("{defs}{run}"))], true).0;
        assert!(rows.is_empty(), "{body} {rows:?}");
    }
    // Nobody can say which routine these are.
    for name in [
        "hr.",
        ".run",
        "other..run",
        "FUNCTION hr.run",
        "hr hr.run",
        "hr.run run",
        "\"hr\"run",
    ] {
        let mut run = function(name, "hr.fn()");
        if !name.contains([' ', '"']) {
            run += &format!("CREATE VIEW {name} AS SELECT 1 FROM hr.t;");
        }
        let sql = format!("{defs}CREATE TABLE hr.t (id int);\n-- Used in many files.\n{run}");
        let rows = bind(&[("redshift/a.sql", &sql)], true).0;
        assert!(
            rows.iter().all(|r| r.contains("/a.sql ")),
            "{name} {rows:?}"
        );
    }
    // Without its semicolon the first routine holds the second one.
    let joined =
        function("run", "hr.fn()").replace("; $$;", "; $$") + &function("hr.run", "other.fn()");
    let rows = bind(&[("a.sql", &format!("{defs}{joined}"))], true).0;
    assert!(
        rows.iter().all(|r| !r.contains(" run other.fn")),
        "{rows:?}"
    );
    for clause in ["STE search_path = other", "search_path = other"] {
        let run = format!(
            "CREATE FUNCTION hr.run() RETURNS int LANGUAGE sql {clause} AS $$ SELECT fn() $$;"
        );
        let rows = bind(&[("a.sql", &format!("{defs}{run}"))], true).0;
        assert!(rows.is_empty(), "{clause} {rows:?}");
    }
    // The second body looks like code, and the clause like part of a string.
    let path = defs.replacen("AS $$", "AS $$ $$", 1)
        + "CREATE FUNCTION hr.run() RETURNS int LANGUAGE sql SET search_path = other AS $$ SELECT fn() $$;";
    let rows = bind(&[("a.sql", &path)], true).0;
    assert!(rows.iter().all(|r| !r.contains("hr.run hr.fn")), "{rows:?}");
    // The first body has no end of its own.
    let sql = "CREATE FUNCTION a() RETURNS INT RTEURN 2;
RCEATE FUNCTION b() RETURNS INT RETURN hr.fn();\n";
    let rows = bind(&[("a.sql", &defs), ("b.sql", sql)], true).0;
    assert!(rows.iter().all(|r| !r.contains(" a ")), "{rows:?}");
}

#[test]
fn an_extension_schema_is_where_plain_names_go() {
    let (plain, run) = (function("part", "1"), function("run", "@extschema@.part()"));
    for (path, expected) in [
        ("postgresql/a.sql", &["CALLS run part exact"][..]),
        ("redshift/a.sql", &[]),
    ] {
        assert_eq!(
            bind(&[(path, &format!("{plain}{run}"))], true).0,
            expected,
            "{path}"
        );
    }
    let own = function("@extschema@.part", "1");
    for run in [function("run", "part()"), run.clone()] {
        let rows = bind(&[("postgresql/a.sql", &format!("{own}{run}"))], true).0;
        assert_eq!(rows.len(), 1, "{rows:?}");
    }
    // The definition in the same file is meant, not one that other files spell
    // with the schema.
    let files = [
        ("postgresql/a.sql", format!("{plain}{run}")),
        ("postgresql/b.sql", own.clone()),
    ];
    let files: Vec<_> = files
        .iter()
        .map(|(path, sql)| (*path, sql.as_str()))
        .collect();
    assert_eq!(bind(&files, true).0, ["CALLS run part exact"]);
    let sql = function("other.part", "1") + &function("run", "@extschema@.part()");
    assert!(bind(&[("postgresql/a.sql", &sql)], true).0.is_empty());
}

#[test]
fn a_routine_is_created_in_the_first_schema_of_the_path() {
    let plain = function("stat", "1");
    for schema in ["pg_catalog", "app"] {
        let sql = format!("SET search_path = '{schema}';\n{plain}CREATE VIEW c.stat AS SELECT * FROM {schema}.stat();\nRESET search_path;\n");
        let rows = bind(&[("postgresql/a.sql", &sql)], true).0;
        assert_eq!(rows, ["CALLS c.stat stat exact"], "{schema}");
        // Only pg_catalog is on every search path.
        let rows = bind(
            &[
                ("postgresql/a.sql", &sql),
                ("postgresql/b.sql", "SET search_path = x;\nSELECT stat();"),
            ],
            true,
        )
        .0;
        assert_eq!(rows.len(), if schema == "app" { 1 } else { 2 }, "{rows:?}");
    }
    let defs = function("pg_catalog.part", "1") + &function("app.part", "2");
    for (path, expected) in [("app", "pg_catalog.part"), ("app, pg_catalog", "app.part")] {
        let sql = format!(
            "{defs}SET search_path = {path};\n{}",
            function("x.run", "part()")
        );
        let rows = bind(&[("postgresql/a.sql", &sql)], true).0;
        assert_eq!(rows, [format!("CALLS x.run {expected} exact")], "{path}");
    }
}

#[test]
fn a_bare_call_does_not_reach_the_callers_schema_for_certain() {
    let defs = function("hr.fn", "1") + &function("public.fn", "2");
    let sql = defs.clone() + &function("hr.caller", "fn()");
    for (path, before, expected) in [
        // The default path has `public` on it, and never the caller's schema.
        ("postgresql/a.sql", "", "public.fn name_only"),
        ("redshift/a.sql", "", "public.fn name_only"),
        ("postgresql/a.sql", "SET search_path = hr;\n", "hr.fn exact"),
        (
            "postgresql/a.sql",
            "SET search_path = public;\n",
            "public.fn exact",
        ),
    ] {
        let sql = format!("{before}{sql}");
        let rows = bind(&[(path, &sql)], true).0;
        let calls: Vec<_> = rows.iter().filter(|r| r.starts_with("CALLS")).collect();
        let expected = format!("CALLS hr.caller {expected}");
        assert_eq!(calls, [&expected], "{path} {before}");
    }
    // A table is found the same way, and never for certain.
    let sql = "CREATE TABLE hr.t (id int);\nCREATE TABLE public.t (id int);\nCREATE VIEW hr.v AS SELECT id FROM t;";
    assert_eq!(
        edges(&[("postgresql/a.sql", sql)], true),
        ["USES_TYPE hr.v public.t name_only"]
    );
}

#[test]
fn a_name_that_the_system_defines_means_no_function_of_the_repository() {
    for (name, schema, before, clause, expected) in [
        ("length", "hr", "", "", None),
        ("now", "hr", "", "", None),
        // `public` is on the path unless someone takes it off.
        ("now", "public", "", "", Some("name_only")),
        // `pg_catalog` still comes first, but the path holds an overload.
        (
            "length",
            "hr",
            "SET search_path = hr;\n",
            "",
            Some("name_only"),
        ),
        (
            "length",
            "hr",
            "SET search_path = public, hr;\n",
            "",
            Some("name_only"),
        ),
        (
            "length",
            "hr",
            "SET search_path = pg_catalog, hr;\n",
            "",
            Some("name_only"),
        ),
        ("length", "hr", "SET search_path = app;\n", "", None),
        // The arguments decide here too, and nothing compares them.
        (
            "length",
            "hr",
            "SET search_path = hr, pg_catalog;\n",
            "",
            Some("name_only"),
        ),
        (
            "lengthy",
            "hr",
            "SET search_path = hr, pg_catalog;\n",
            "",
            Some("exact"),
        ),
        (
            "length",
            "hr",
            "",
            "SET search_path = hr ",
            Some("name_only"),
        ),
        (
            "length",
            "hr",
            "",
            "SET search_path = public, hr ",
            Some("name_only"),
        ),
        (
            "length",
            "hr",
            "",
            "SET search_path = hr, pg_catalog ",
            Some("name_only"),
        ),
        (
            "lengthy",
            "hr",
            "",
            "SET search_path = hr, pg_catalog ",
            Some("exact"),
        ),
        // Not every version has this one.
        ("uuidv7", "hr", "", "", Some("name_only")),
        // No system function has this name.
        ("lengthy", "hr", "", "", Some("exact")),
    ] {
        let to = format!("{schema}.{name}");
        let run = function("hr.run", &format!("{name}()"));
        let run = run.replace("AS $$", &format!("{clause}AS $$"));
        let sql = function(&to, "1") + before + &run;
        let rows = bind(&[("postgresql/a.sql", &sql)], true).0;
        let calls: Vec<_> = rows
            .into_iter()
            .filter(|r| r.starts_with("CALLS"))
            .collect();
        let expected: Vec<_> = expected
            .map(|r| format!("CALLS hr.run {to} {r}"))
            .into_iter()
            .collect();
        assert_eq!(calls, expected, "{name} {before} {clause}");
        // With its schema the name is certain.
        let sql = function(&to, "1") + &function("hr.run", &format!("{to}()"));
        let rows = bind(&[("postgresql/a.sql", &sql)], true).0;
        assert!(
            rows.contains(&format!("CALLS hr.run {to} exact")),
            "{rows:?}"
        );
    }
    // The system defines no procedure, so CALL means the one of the path.
    for (path, expected) in [
        ("hr, pg_catalog", "exact"),
        ("pg_catalog, hr", "name_only"),
        ("hr", "name_only"),
    ] {
        let of = |name: &str, clause: &str, body: &str| {
            format!("CREATE PROCEDURE {name}() LANGUAGE sql {clause}AS $$ {body}; $$;\n")
        };
        let (own, set) = (
            of("hr.length", "", "SELECT 1"),
            format!("SET search_path = {path}"),
        );
        let call = "CALL length()";
        for sql in [
            format!("{own}{set};\n{}", of("hr.run", "", call)),
            own.clone() + &of("hr.run", &(set.clone() + " "), call),
        ] {
            let rows = bind(&[("postgresql/a.sql", &sql)], true).0;
            let edge = format!("CALLS hr.run hr.length {expected}");
            assert!(rows.contains(&edge), "{sql} {rows:?}");
        }
    }
    // An overload without a schema is in the first one that its session searches.
    for dialect in ["postgresql", "mysql"] {
        let (own, run) = (
            routine(dialect, "length", "1"),
            routine(dialect, "hr.run", "length()"),
        );
        let (path, other) = (&format!("{dialect}/a.sql"), format!("{dialect}/b.sql"));
        let rows = bind(&[(path, &(own.clone() + &run))], true).0;
        let edge = "CALLS hr.run length name_only".to_owned();
        assert!(rows.contains(&edge), "{path} {rows:?}");
        // Another file can run with the same schema selected.
        let rows = bind(&[(path, &own), (&other, &run)], true).0;
        assert!(rows.contains(&edge), "{path} {rows:?}");
    }
    let sql = "CREATE TABLE hr.pg_class (id int);\nCREATE VIEW hr.v AS SELECT id FROM pg_class;";
    assert!(edges(&[("postgresql/a.sql", sql)], true).is_empty());
    // Only MariaDB has this one, so MySQL runs the function of the repository.
    let (own, run) = (
        routine("mysql", "nvl", "1"),
        routine("mysql", "run", "nvl()"),
    );
    let rows = bind(&[("mysql/a.sql", &own), ("mysql/b.sql", &run)], true).0;
    let calls = ["CALLS run nvl name_only", "DATA_FLOWS nvl run name_only"];
    assert_eq!(rows, calls);
    // The list for MySQL covers all its versions, and not every one has all.
    let sql = routine("mysql", "hr.length", "1") + &routine("mysql", "hr.run", "length()");
    let rows = bind(&[("mysql/a.sql", &sql)], true).0;
    assert!(
        rows.contains(&"CALLS hr.run hr.length name_only".into()),
        "{rows:?}"
    );
    let sql = routine("mysql", "app.length", "1") + &routine("mysql", "hr.run", "length()");
    assert!(bind(&[("mysql/a.sql", &sql)], true).0.is_empty());
    // These have no list of their own, so the name alone decides nothing.
    let sql = function("hr.length", "1") + &function("hr.run", "length()");
    for path in ["redshift/a.sql", "generic/a.sql"] {
        let rows = bind(&[(path, &sql)], true).0;
        assert!(
            rows.contains(&"CALLS hr.run hr.length name_only".into()),
            "{path} {rows:?}"
        );
    }
}

#[test]
fn a_name_alone_is_never_certain_without_the_names_of_the_system() {
    let sql = function("hr.length", "1")
        + &function("hr.fn", "2")
        + &function("other.run", "length(1)")
        + &function("other.run2", "fn()");
    for dialect in [
        "bigquery",
        "duckdb",
        "trino",
        "databricks",
        "db2",
        "hive",
        "redshift",
        "cockroachdb",
    ] {
        // DuckDB has macros, and a view that calls them.
        let macros = "CREATE MACRO hr.length(a) AS 1;\nCREATE MACRO hr.fn() AS 2;\n\
            CREATE VIEW other.run AS SELECT length(1);\nCREATE VIEW other.run2 AS SELECT fn();";
        let sql = if dialect == "duckdb" { macros } else { &sql };
        let rows = bind(&[(&format!("{dialect}/a.sql"), sql)], true).0;
        assert!(
            rows.iter().all(|r| !r.ends_with(" exact")),
            "{dialect} {rows:?}"
        );
        // The calls are still there.
        let found = |to: &str| rows.contains(&format!("CALLS {to} name_only"));
        assert!(
            found("other.run hr.length") && found("other.run2 hr.fn"),
            "{dialect} {rows:?}"
        );
    }
}

#[test]
fn bigquery_wants_the_dataset_of_a_function() {
    let (fns, set) = (function("hr.fn", "1"), "SET @@dataset_id = 'hr';\n");
    for (before, caller, expected) in [
        ("", "other.run", "name_only"),
        (set, "other.run", "name_only"),
        (set, "hr.run", "exact"),
        // This one is created in the dataset that the statement selects.
        (set, "run", "exact"),
    ] {
        let sql = format!("{fns}{before}{}", function(caller, "fn()"));
        let rows = bind(&[("bigquery/a.sql", &sql)], true).0;
        let edge = format!("CALLS {caller} hr.fn {expected}");
        assert!(rows.contains(&edge), "{before} {caller} {rows:?}");
    }
    let sql = fns + &function("other.run", "hr.fn()");
    let rows = bind(&[("bigquery/a.sql", &sql)], true).0;
    assert!(
        rows.contains(&"CALLS other.run hr.fn exact".into()),
        "{rows:?}"
    );
}

#[test]
fn a_mysql_function_of_the_system_is_never_one_of_another_database() {
    for dialect in ["mysql", "mariadb"] {
        let (a, b) = (format!("{dialect}/a.sql"), format!("{dialect}/b.sql"));
        let edges = |to: &str, call: &str| {
            let (own, run) = (routine("mysql", to, "1"), routine("mysql", "run", call));
            let one = bind(&[(&a, &(own.clone() + &run))], true).0;
            let two = bind(&[(&a, &own), (&b, &run)], true).0;
            assert_eq!(one, two, "{dialect} {to}");
            one
        };
        for name in ["length", "upper", "LENGTH"] {
            assert!(edges(&format!("app.{name}"), &format!("{name}()")).is_empty());
        }
        // Without a database it can be the one that the caller is created in.
        assert!(edges("nvl", "nvl()").contains(&"CALLS run nvl name_only".into()));
        // No system function has this name.
        assert!(edges("app.fn", "fn()").contains(&"CALLS run app.fn name_only".into()));
        // CALL never means a function.
        let procedure = |name: &str, body: &str| format!("CREATE PROCEDURE {name}() {body};\n");
        let sql = procedure("app.length", "SELECT 1") + &procedure("run", "CALL length()");
        let rows = bind(&[(&a, &sql)], true).0;
        assert_eq!(rows, ["CALLS run app.length name_only"], "{dialect}");
    }
}

#[test]
fn the_only_one_in_the_callers_schema_is_certain_where_a_list_helps() {
    for (dialect, certain) in [
        ("redshift", true),
        ("cockroachdb", true),
        ("postgresql", true),
        ("db2", false),
        ("bigquery", false),
        ("trino", false),
        ("databricks", false),
        ("hive", false),
    ] {
        let edge = |before: &str, call: &str, to: &str| {
            let sql = before.to_owned() + &function("hr.run", call);
            let rows = bind(&[(&format!("{dialect}/a.sql"), &sql)], true).0;
            let calls: Vec<_> = rows
                .into_iter()
                .filter(|r| r.starts_with("CALLS"))
                .collect();
            assert_eq!(calls.len(), 1, "{dialect} {calls:?}");
            let row = calls[0].strip_prefix(&format!("CALLS hr.run {to} "));
            row.expect("the edge").to_owned() == "exact"
        };
        let own = function("hr.fn", "1");
        assert_eq!(edge(&own, "fn()", "hr.fn"), certain, "{dialect}");
        // Another candidate makes it a guess, and so does another schema.
        let two = own + &function("x.fn", "1");
        assert!(!edge(&two, "fn()", "hr.fn"), "{dialect}");
        if dialect != "postgresql" {
            assert!(!edge(&function("x.fn", "1"), "fn()", "x.fn"), "{dialect}");
            let listed = function("hr.length", "1");
            assert!(!edge(&listed, "length()", "hr.length"), "{dialect}");
            // PostgreSQL has none of these. Redshift defines one, CockroachDB the other.
            for (name, system) in [
                ("nvl", "redshift"),
                ("experimental_strftime", "cockroachdb"),
            ] {
                let to = format!("hr.{name}");
                let sure = edge(&function(&to, "1"), &format!("{name}()"), &to);
                assert_eq!(sure, certain && dialect != system, "{dialect} {name}");
            }
        }
    }
}

#[test]
fn a_temporary_function_of_bigquery_has_no_dataset() {
    let of = |create: &str| format!("{create} FUNCTION fn(x INT64) AS (x);\n");
    let run = "CREATE FUNCTION hr.run(x INT64) AS (fn(x));\n\
        CREATE PROCEDURE hr.load() BEGIN DECLARE i INT64; SET i = fn(1); END;\n";
    let persistent = "CREATE FUNCTION hr.fn(x INT64) AS (2);\n";
    let set = "SET @@dataset_id = 'x';\n";
    for (before, to, expected) in [
        (of("CREATE TEMP"), "fn", "exact"),
        (of("create or replace temporary"), "fn", "exact"),
        (of("CREATE TEMP AGGREGATE"), "fn", "exact"),
        // It comes before a persistent one, and before the selected dataset.
        (of("CREATE TEMP") + persistent, "fn", "exact"),
        (set.to_owned() + &of("CREATE TEMP"), "fn", "exact"),
        // These are persistent, and the caller has to write their dataset.
        (of("CREATE"), "fn", "name_only"),
        (persistent.to_owned(), "hr.fn", "name_only"),
    ] {
        let rows = bind(&[("bigquery/a.sql", &(before.clone() + run))], true).0;
        for from in ["hr.run", "hr.load"] {
            let calls = rows
                .iter()
                .filter(|r| r.starts_with(&format!("CALLS {from} ")));
            let edge = format!("CALLS {from} {to} {expected}");
            assert_eq!(calls.collect::<Vec<_>>(), [&edge], "{before}");
        }
    }
    // The script of another file is another session.
    let files = [
        ("bigquery/a.sql", &*of("CREATE TEMP")),
        ("bigquery/b.sql", run),
    ];
    let rows = bind(&files, true).0;
    assert!(rows.iter().all(|r| !r.ends_with(" exact")), "{rows:?}");
}

#[test]
fn databricks_looks_for_its_own_functions_before_the_current_schema() {
    let run = "CREATE FUNCTION other.run(x STRING) RETURNS STRING RETURN ";
    let of = |name: &str| format!("FUNCTION {name}(x STRING) RETURNS STRING RETURN x;\n");
    for (before, to, expected) in [
        ("USE SCHEMA hr;\n", "hr.upper", "name_only"),
        ("USE SCHEMA hr;\n", "hr.fn", "exact"),
        ("", "upper", "name_only"),
        ("", "default.upper", "name_only"),
        ("", "fn", "exact"),
        // The path says which one comes first.
        ("SET PATH = hr, system.builtin;\n", "hr.upper", "exact"),
        ("SET PATH = hr;\n", "hr.upper", "exact"),
        ("SET PATH = system.builtin, hr;\n", "hr.upper", "name_only"),
        ("SET PATH = SYSTEM_PATH, hr;\n", "hr.upper", "name_only"),
        ("SET PATH = DEFAULT_PATH, hr;\n", "hr.upper", "name_only"),
        ("SET PATH = SYSTEM_PATH, hr;\n", "hr.fn", "exact"),
    ] {
        let name = to.rsplit('.').next().unwrap_or(to);
        let sql = format!("{before}CREATE {}{run}{name}(x);\n", of(to));
        let rows = bind(&[("databricks/a.sql", &sql)], true).0;
        let edge = format!("DATA_FLOWS {to} other.run {expected}");
        assert!(rows.contains(&edge), "{before}{to} {rows:?}");
        // With its schema the name is certain.
        let sql = format!(
            "{before}CREATE {}{run}hr.{name}(x);\n",
            of(&format!("hr.{name}"))
        );
        let rows = bind(&[("databricks/a.sql", &sql)], true).0;
        let edge = format!("DATA_FLOWS hr.{name} other.run exact");
        assert!(rows.contains(&edge), "{before}{to} {rows:?}");
    }
    // CALL never means a function.
    let sql =
        "USE SCHEMA hr;\nCREATE PROCEDURE hr.upper(a INT) LANGUAGE SQL AS BEGIN SELECT 1; END;\n\
        CREATE PROCEDURE other.run(a INT) LANGUAGE SQL AS BEGIN CALL upper(a); END;\n";
    let rows = bind(&[("databricks/a.sql", sql)], true).0;
    assert!(
        rows.contains(&"DATA_FLOWS other.run hr.upper exact".into()),
        "{rows:?}"
    );
    // A temporary function comes before the one of the system.
    for create in ["CREATE TEMPORARY", "CREATE OR REPLACE TEMPORARY"] {
        let sql = format!("{create} {}{run}upper(x);\n", of("upper"));
        let rows = bind(&[("databricks/a.sql", &sql)], true).0;
        let edge = "DATA_FLOWS upper other.run exact".to_owned();
        assert!(rows.contains(&edge), "{create} {rows:?}");
    }
}
