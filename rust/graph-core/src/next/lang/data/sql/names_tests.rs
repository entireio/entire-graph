use super::*;
use SqlDialect::*;

/// The dialect that the first folder of a test's path names.
pub(super) fn dialect(path: &str) -> Option<SqlDialect> {
    let (folder, _) = path.split_once('/')?;
    [
        Generic, PostgreSql, SqlServer, MySql, Oracle, BigQuery, Snowflake, Trino, Db2, MariaDb,
        ClickHouse, DuckDb, Redshift, Databricks, Sqlite,
    ]
    .into_iter()
    .find(|d| format!("{d:?}").eq_ignore_ascii_case(folder))
}

fn inventory(files: &[&str]) -> Inventory {
    let mut inv = Inventory {
        full: true,
        files: files
            .iter()
            .enumerate()
            .map(|(i, sql)| File {
                id: format!("file:{i}.sql"),
                path: format!("{i}.sql"),
                language: "SQL".into(),
                content: sql.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    inv
}

/// What `name` means to the routine `run`, as `kind qualified_name` with a
/// question mark when a schema had to be assumed.
fn resolve(dialect: SqlDialect, files: &[&str], name: &str) -> Vec<String> {
    let inv = inventory(files);
    let rules = Rules::of(dialect);
    let index = Index::with(&inv, |_| rules);
    let (file, owner) = inv
        .files
        .iter()
        .find_map(|f| Some((f, f.symbols.iter().find(|s| s.name == "run")?)))
        .expect("run");
    let path = path_at(name.as_bytes(), 0, &rules).expect("name");
    let at = Use {
        file: &file.path,
        at: owner.source_start_byte,
        owner: Some(owner),
    };
    let found = index.find(&path.parts, at, &rules, &|d| d.symbol.kind == "function");
    let mark = if found.sure { "" } else { "?" };
    found
        .defs
        .iter()
        .map(|d| format!("{}{mark}", d.symbol.qualified_name))
        .collect()
}

fn function(name: &str) -> String {
    format!("CREATE FUNCTION {name}() RETURNS int LANGUAGE sql AS $$ SELECT 1; $$;\n")
}

fn parts(sql: &str, dialect: SqlDialect) -> Vec<String> {
    path_at(sql.as_bytes(), 0, &Rules::of(dialect))
        .map_or_else(Vec::new, |p| p.parts.into_iter().map(|s| s.text).collect())
}

#[test]
fn quoted_parts_stay_whole() {
    for (sql, dialect, expected) in [
        (r#""hr.eu".fn("#, Generic, &["hr.eu", "fn"][..]),
        ("[hr.eu] . [a]]b] (", SqlServer, &["hr.eu", "a]b"]),
        ("`hr.eu`.`a``b`", MySql, &["hr.eu", "a`b"]),
        ("hr /* x */ . -- y\n \"a\"\"b\"", Generic, &["hr", "a\"b"]),
        ("`my-p.d.t`", BigQuery, &["my-p", "d", "t"]),
        ("my-p.d.t", BigQuery, &["my-p", "d", "t"]),
        ("`p.d.t`", Databricks, &["p.d.t"]),
        ("db..fn", SqlServer, &["db", "", "fn"]),
        ("a..b", Oracle, &["a"]),
        ("@extschema@.fn", PostgreSql, &["@extschema@", "fn"]),
        ("été.fn", Generic, &["été", "fn"]),
        ("t.*", Generic, &["t"]),
        ("1.fn", Generic, &[]),
        // Transact-SQL syntax conventions: up to two parts can be left out.
        ("srv...t", SqlServer, &["srv", "", "", "t"]),
        ("srv..hr.t", SqlServer, &["srv", "", "hr", "t"]),
        ("db..t", Snowflake, &["db", "", "t"]),
        ("hr.get@x", SqlServer, &["hr", "get@x"]),
        // DIGIT_IDENTIFIER in Trino's SqlBase.g4, IDENTIFIER in Spark's.
        ("hr.2024_t", Trino, &["hr", "2024_t"]),
        ("2024_t", Hive, &["2024_t"]),
        ("2024_t", PostgreSql, &[]),
        ("1e5", MySql, &[]),
        ("0xFF", MySql, &[]),
        ("/* a /* b */ c */ hr.fn", PostgreSql, &[]),
        ("hr /* a /* b */ c */ .fn", PostgreSql, &["hr", "fn"]),
    ] {
        assert_eq!(parts(sql, dialect), expected, "{sql}");
    }
}

#[test]
fn sites_are_whole_names_before_an_argument_list() {
    let sql = r#"SELECT a.b(1), [x].[y] (2), ARRAY[f(3)], t[g(4)], "s(u)", ${v}.h(5), @n.m(6), 1..k(7), @j(8)"#;
    let names: Vec<_> = sites(sql, &Rules::of(Generic))
        .iter()
        .map(|p| {
            assert!(sql[p.at()..].starts_with(p.last()));
            p.parts
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join(".")
        })
        .collect();
    assert_eq!(names, ["a.b", "x.y", "f", "g", "k", "j"]);
}

#[test]
fn case_folds_as_in_each_dialect() {
    for (dialect, a, b, expected) in [
        (PostgreSql, "Fn", "\"fn\"", true),
        (PostgreSql, "Fn", "\"Fn\"", false),
        (Oracle, "Fn", "\"FN\"", true),
        (Oracle, "Fn", "\"fn\"", false),
        (SqlServer, "Fn", "[FN]", true),
        (MySql, "`Fn`", "fn", true),
        (BigQuery, "Fn", "fn", false),
        (Generic, "Fn", "fN", true),
        (Generic, "Fn", "[fn]", true),
        (Generic, "\"Fn\"", "fn", false),
    ] {
        let rules = Rules::of(dialect);
        let part = |sql: &str| {
            path_at(sql.as_bytes(), 0, &rules)
                .expect(sql)
                .parts
                .remove(0)
        };
        assert_eq!(
            rules.same(&part(a), &part(b)),
            expected,
            "{dialect:?} {a} {b}"
        );
    }
}

#[test]
fn a_qualifier_must_match_in_every_dialect() {
    for dialect in [
        Generic,
        PostgreSql,
        SqlServer,
        MySql,
        MariaDb,
        Oracle,
        BigQuery,
        Snowflake,
        Redshift,
        Databricks,
        Hive,
        Trino,
        ClickHouse,
        DuckDb,
        Db2,
        Teradata,
        CockroachDb,
    ] {
        let (hr, other, run) = (function("hr.fn"), function("other.fn"), function("run"));
        let dotted = function("\"hr.eu\".fn");
        let one = format!("{hr}{other}{dotted}{run}");
        for files in [&[one.as_str()][..], &[&hr, &other, &dotted, &run]] {
            for (name, expected) in [
                ("hr.fn", &["hr.fn"][..]),
                ("other.fn", &["other.fn"]),
                ("\"hr.eu\".fn", &["hr.eu.fn"]),
                ("hr.eu.fn", &[]),
                ("missing.fn", &[]),
            ] {
                assert_eq!(
                    resolve(dialect, files, name),
                    expected,
                    "{dialect:?} {name}"
                );
            }
        }
        let none = format!("{other}{run}");
        assert!(resolve(dialect, &[&none], "hr.fn").is_empty());
    }
}

#[test]
fn bare_names_follow_the_search_order() {
    let all = ["hr.fn", "other.fn", "dbo.fn"].map(function).concat();
    let other = function("other.fn");
    for (dialect, sql, expected) in [
        // The caller's own schema, then the default one. Without a dialect
        // nobody knows whether the caller's schema counts.
        (
            SqlServer,
            format!("{all}{}", function("hr.run")),
            &["hr.fn"][..],
        ),
        (Generic, format!("{all}{}", function("hr.run")), &["hr.fn?"]),
        (
            SqlServer,
            format!("{all}{}", function("x.run")),
            &["dbo.fn"],
        ),
        // Any schema can be on a PostgreSQL search path, but not elsewhere.
        (
            PostgreSql,
            format!("{other}{}", function("hr.run")),
            &["other.fn"],
        ),
        (SqlServer, format!("{other}{}", function("hr.run")), &[]),
        (MySql, format!("{other}{}", function("hr.run")), &[]),
        // Two others are ambiguous.
        (PostgreSql, format!("{all}{}", function("x.run")), &[]),
        // Statements that select a schema.
        (
            MySql,
            format!("{all}USE other;\n{}", function("run")),
            &["other.fn"],
        ),
        (
            PostgreSql,
            format!("{all}SET search_path TO x, 'other';\n{}", function("run")),
            &["other.fn"],
        ),
        (
            Oracle,
            format!(
                "{all}ALTER SESSION SET CURRENT_SCHEMA = other;\n{}",
                function("run")
            ),
            &["other.fn"],
        ),
        // The routine's own clause comes first and is complete.
        (
            PostgreSql,
            format!(
                "{all}{}",
                function("hr.run").replace(" AS", " SET search_path = other AS")
            ),
            &["other.fn"],
        ),
        (
            PostgreSql,
            format!(
                "{all}{}",
                function("hr.run").replace(" AS", " SET search_path = '' AS")
            ),
            &[],
        ),
    ] {
        assert_eq!(
            resolve(dialect, &[&sql], "fn"),
            expected,
            "{dialect:?} {sql}"
        );
    }
}

#[test]
fn the_callers_schema_counts_only_where_the_dialect_searches_it() {
    let defs = function("hr.fn") + &function("public.fn") + &function("other.fn");
    for (dialect, expected) in [
        (Oracle, "hr.fn"),
        (SqlServer, "hr.fn"),
        (MySql, "hr.fn"),
        (MariaDb, "hr.fn"),
        (Snowflake, "hr.fn"),
        // `public` is on the path unless someone takes it off.
        (PostgreSql, "public.fn?"),
        (Redshift, "public.fn?"),
        // These have another default schema or none.
        (DuckDb, "hr.fn?"),
        (Sqlite, "hr.fn?"),
        (Trino, "hr.fn?"),
        (Databricks, "hr.fn?"),
        (ClickHouse, "hr.fn?"),
        (BigQuery, "hr.fn?"),
        (Db2, "hr.fn?"),
        (Generic, "hr.fn?"),
    ] {
        let run = function("hr.run");
        assert_eq!(
            resolve(dialect, &[&format!("{defs}{run}")], "fn"),
            [expected],
            "{dialect:?}"
        );
        // One in another file counts as well.
        let (near, far) = (function("hr.fn") + &run, function("other.fn"));
        let found = resolve(dialect, &[&near, &far], "fn");
        assert_eq!(found[0].trim_end_matches('?'), "hr.fn", "{dialect:?}");
        assert_eq!(
            found[0].ends_with('?'),
            expected.ends_with('?'),
            "{dialect:?}"
        );
        // The only one of its name is certain where most names of the system are
        // known, or the caller's schema comes first.
        let known = matches!(dialect, PostgreSql | CockroachDb | Redshift | Generic)
            || !expected.ends_with('?');
        let only = if known { "hr.fn" } else { "hr.fn?" };
        assert_eq!(resolve(dialect, &[&near], "fn"), [only], "{dialect:?}");
        // So is one in another schema, but only in PostgreSQL.
        let elsewhere = function("hr.fn") + &function("x.run");
        for hit in resolve(dialect, &[&elsewhere], "fn") {
            assert_eq!(hit == "hr.fn", dialect == PostgreSql, "{dialect:?} {hit}");
        }
    }
}

#[test]
fn definitions_take_the_schema_in_force() {
    let sql = format!(
        "USE hr;\n{}USE other;\n{}{}",
        function("fn"),
        function("fn"),
        function("run")
    );
    let inv = inventory(&[&sql]);
    let index = Index::with(&inv, |_| Rules::of(MySql));
    let full: Vec<_> = index.defs.iter().map(|d| d.full[0].text.as_str()).collect();
    assert_eq!(full, ["hr", "other", "other"]);
    // A bare definition is probably in the default schema, and a guess in any other.
    let bare = function("fn") + &function("run");
    assert_eq!(resolve(SqlServer, &[&bare], "dbo.fn"), ["fn?"]);
    assert_eq!(resolve(SqlServer, &[&bare], "hr.fn"), ["fn?"]);
    assert!(resolve(SqlServer, &[&bare], "sys.fn").is_empty());
    // The database is more than the definition says.
    let dbo = function("dbo.fn") + &function("run");
    assert_eq!(resolve(SqlServer, &[&dbo], "db.dbo.fn"), ["dbo.fn?"]);
    assert_eq!(resolve(SqlServer, &[&dbo], "db..fn"), ["dbo.fn?"]);
}

#[test]
fn synonyms_name_another_schema() {
    let sql = format!(
        "{}{}CREATE OR REPLACE PUBLIC SYNONYM alias_fn FOR hr.fn;\n{}",
        function("hr.fn"),
        function("other.fn"),
        function("run")
    );
    assert_eq!(resolve(Oracle, &[&sql], "alias_fn"), ["hr.fn"]);
    assert!(resolve(Oracle, &[&sql], "missing").is_empty());
}

#[test]
fn the_stamp_covers_what_symbols_leave_out() {
    let stamp = |sql: &str| super::stamp(&inventory(&[sql]).files[0]);
    let fun = function("fn");
    let base = stamp(&format!("USE ab;\n{fun}"));
    assert_eq!(base, stamp(&format!("USE ab;\n{fun}")));
    assert_ne!(base, stamp(&format!("USE cd;\n{fun}")));
    assert_ne!(stamp(&function("\"a.b\".fn")), stamp(&function("  a.b.fn")));
    // The type before this one, and the dialect of the file.
    let under = |parent: &str| stamp(&format!("CREATE TYPE t UNDER {parent} (a INT);\n/\n"));
    assert_ne!(under("ab"), under("cd"));
    let typed = |own: &str| stamp(&format!("{fun}{own}"));
    assert_ne!(typed("-- x\nSELECT 1;"), typed("PRAGMA foreign_keys = ON;"));
}

#[test]
fn names_become_readable_in_place() {
    for (dialect, sql, expected) in [
        (
            SqlServer,
            "SELECT '[a].b', a[1] FROM [hr.eu] . [t x] -- [c].d\n",
            "SELECT '     ', a\"1\" FROM \"hr.eu\" . \"t x\"         \n",
        ),
        (SqlServer, "FROM db..[a]]b];", "FROM db. \"a__b\";"),
        (SqlServer, "FROM srv...t;", "FROM srv.  t;"),
        (SqlServer, "FROM [s 1].db.dbo.t;", "FROM _s_1__db.dbo.t;"),
        (BigQuery, "FROM my-p.d.t;", "FROM my_p.d.t;"),
        (BigQuery, "FROM `my-p.d.t`;", "FROM `my-p.d.t`;"),
        (Hive, "FROM 1t_a x;", "FROM _t_a x;"),
        (DuckDb, "FROM \"a\"\"b\".t;", "FROM \"a__b\".t;"),
    ] {
        let code = scan(sql.as_bytes(), Mask::RoutineBody);
        let mut masked = code.clone();
        project(&code, &mut masked, &Rules::of(dialect));
        assert_eq!(String::from_utf8_lossy(&masked), expected);
        let query = expected.replace(
            "FROM",
            if sql.contains("SELECT") {
                "FROM"
            } else {
                "SELECT id FROM"
            },
        );
        assert!(
            clean_tree(query.replace(", a\"1\"", "").as_bytes()).is_some(),
            "{query}"
        );
    }
}

#[test]
fn calls_need_no_argument_list() {
    let called = |sql: &str, dialect| -> Vec<String> {
        sites(sql, &Rules::of(dialect))
            .iter()
            .map(|p| {
                let parts: Vec<_> = p.parts.iter().map(|s| s.text.as_str()).collect();
                parts.join(".")
            })
            .collect()
    };
    for (dialect, sql, expected) in [
        // execute_statement in TSqlParser.g4.
        (SqlServer, "EXEC hr.p @a = 1", &["hr.p"][..]),
        (SqlServer, "EXECUTE p", &["p"]),
        (SqlServer, "EXEC @rc = [hr].p 1, 2", &["hr.p"]),
        (
            SqlServer,
            "GRANT EXECUTE ON hr.p TO x; EXECUTE AS USER",
            &[],
        ),
        // A fourth part names a linked server.
        (SqlServer, "EXEC srv.db.hr.p", &[]),
        (Generic, "EXEC srv.db.hr.p", &[]),
        // execute_stat in TeradataSQLDMLParser.g4 runs a macro.
        (Teradata, "EXEC hr.m; EXECUTE m2;", &["hr.m", "m2"]),
        // call_stmt in sql_yacc.yy.
        (MySql, "CALL hr.p; CALL q", &["hr.p", "q"]),
        (PostgreSql, "EXECUTE plan; EXECUTE IMMEDIATE x", &[]),
        (
            PostgreSql,
            "FOR EACH ROW EXECUTE FUNCTION hr.f()",
            &["hr.f"],
        ),
        // call_statement in PlSqlParser.g4.
        (
            Oracle,
            "BEGIN hr.p; IF a THEN pkg.q; END IF; r; NULL; COMMIT; END hr;",
            &["hr.p", "pkg.q", "r"],
        ),
        (Oracle, "x := hr.fn@remote(1); y := fn@far", &[]),
        (Oracle, "x := a.b; RETURN hr.c;", &[]),
    ] {
        assert_eq!(called(sql, dialect), expected, "{sql}");
    }
}

#[test]
fn statements_select_schemas_as_documented() {
    let all = ["hr.fn", "other.fn"].map(function).concat();
    let run = function("run");
    for (dialect, select, expected) in [
        // CREATE SCHEMA and USE db.schema in Snowflake, which USE db resets.
        (Snowflake, "CREATE SCHEMA other;", &["other.fn"][..]),
        (Snowflake, "USE db.other;", &["other.fn"]),
        (Snowflake, "USE SCHEMA other; USE DATABASE db;", &[]),
        // SET PATH in Db2, Trino and Spark.
        (Db2, "SET PATH = SYSTEM PATH, OTHER, hr;", &["other.fn"]),
        (Db2, "SET CURRENT PATH = other;", &["other.fn"]),
        (Trino, "SET PATH other, hr;", &["other.fn"]),
        (
            Databricks,
            "SET PATH = system.builtin, cat.other;",
            &["other.fn"],
        ),
        // SET search_path in DuckDB holds the list in one string.
        (DuckDb, "SET search_path = 'none,other';", &["other.fn"]),
        (DuckDb, "SET schema = 'db.other';", &["other.fn"]),
        (Teradata, "SET SESSION DATABASE other;", &["other.fn"]),
        (BigQuery, "SET @@dataset_id = 'other';", &["other.fn"]),
        // set_config and RESET in PostgreSQL.
        (
            PostgreSql,
            "SELECT pg_catalog.set_config('search_path', 'x, other', false);",
            &["other.fn"],
        ),
        (
            PostgreSql,
            "SET search_path = other; RESET search_path;",
            &[],
        ),
    ] {
        let sql = format!("{all}{select}\n{run}");
        assert_eq!(
            resolve(dialect, &[&sql], "fn"),
            expected,
            "{dialect:?} {select}"
        );
    }
    // ALTER FUNCTION sets the clause after the fact.
    let alter = format!("{all}{run}ALTER FUNCTION run() SET search_path = other, pg_temp;");
    assert_eq!(resolve(PostgreSql, &[&alter], "fn"), ["other.fn"]);
}

#[test]
fn create_schema_holds_its_tables() {
    let sql = "CREATE SCHEMA hr AUTHORIZATION joe CREATE TABLE t (id int) CREATE VIEW v AS SELECT 1;\nCREATE TABLE t2 (id int);";
    let inv = inventory(&[sql]);
    let facts = Facts::read(&inv.files[0], Rules::of(PostgreSql));
    let at = |word: &str| {
        facts
            .selected(sql.find(word).unwrap())
            .map(|l| l[0][0].text.clone())
    };
    assert_eq!(at("t (id").as_deref(), Some("hr"));
    assert_eq!(at("v AS").as_deref(), Some("hr"));
    assert_eq!(at("t2"), None);
}

#[test]
fn synonyms_follow_the_documented_order() {
    let base = ["hr.fn", "other.fn"].map(function).concat();
    let run = function("x.run");
    let public = "CREATE PUBLIC SYNONYM s FOR hr.fn;\n";
    let private = "CREATE SYNONYM x.s FOR other.fn;\n";
    // Oracle looks in the schema first and at public synonyms last.
    let both = format!("{base}{public}{private}{run}");
    assert_eq!(resolve(Oracle, &[&both], "s"), ["other.fn"]);
    let one = format!("{base}{public}{run}");
    assert_eq!(resolve(Oracle, &[&one], "s"), ["hr.fn"]);
    assert_eq!(resolve(Oracle, &[&one], "\"PUBLIC\".s"), ["hr.fn"]);
    assert!(resolve(Oracle, &[&one], "x.s").is_empty());
    // alias_designator and table_alias in Db2Parser.g4.
    let alias = format!("{base}CREATE ALIAS x.s FOR TABLE hr.fn;\n{run}");
    assert_eq!(resolve(Db2, &[&alias], "s"), ["hr.fn"]);
}

#[test]
fn names_that_the_grammar_cuts_are_read_whole() {
    let sql = "CREATE TABLE #tmp (id int);\nCREATE TABLE 2024_t (id int);";
    let inv = inventory(&[sql]);
    let index = Index::with(&inv, |_| Rules::of(Generic));
    let names: Vec<_> = index.defs.iter().map(|d| d.full[0].text.as_str()).collect();
    assert_eq!(names, ["#tmp", "2024_t"]);
}

#[test]
fn two_dots_in_a_column_stay_a_mistake() {
    for (sql, readable) in [
        ("SELECT id FROM sales..orders;", true),
        ("SELECT MAX(s..id) FROM s;", false),
        ("SELECT 1 FROM s JOIN e ON e..id = s.id;", false),
    ] {
        for dialect in [SqlServer, Snowflake] {
            let mut text = sql.as_bytes().to_vec();
            project(sql.as_bytes(), &mut text, &Rules::of(dialect));
            assert_eq!(clean_tree(&text).is_some(), readable, "{dialect:?} {sql}");
        }
    }
}

// Names that the readers of the dialects declare, without a hook of theirs.
#[test]
fn declared_names_need_no_hook() {
    for (dialect, sql, name, parts) in [
        (
            SqlServer,
            "CREATE TABLE [Sales].[Or.ders] (a int)",
            "Sales.Or.ders",
            &["sales", "or.ders"][..],
        ),
        // CREATE SCHEMA supplies the schema.
        (SqlServer, "CREATE TABLE a (x int)", "s.a", &["s", "a"]),
        (
            MySql,
            "CREATE TABLE `shop`.`Or ders` (a int)",
            "shop.Or ders",
            &["shop", "or ders"],
        ),
        (
            Oracle,
            "CREATE TABLE \"ORDERS\" (a int)",
            "ORDERS",
            &["ORDERS"],
        ),
        (Oracle, "CREATE TABLE orders (a int)", "orders", &["ORDERS"]),
        (
            Oracle,
            "CREATE TABLE &owner..t (a int)",
            "&owner.t",
            &["&OWNER", "T"],
        ),
        (
            BigQuery,
            "CREATE TABLE `my-p.Ds.T` (a int)",
            "my-p.Ds.T",
            &["my-p", "Ds", "T"],
        ),
        (
            Snowflake,
            "CREATE TABLE db.\"Sch\".t (a int)",
            "db.Sch.t",
            &["DB", "Sch", "T"],
        ),
        (
            Teradata,
            "CREATE TABLE \"Db\".T, NO LOG (x INT)",
            "Db.T",
            &["db", "t"],
        ),
        (
            ClickHouse,
            "CREATE TABLE {db:Identifier}.T (x Int8)",
            "T",
            &["T"],
        ),
        (
            CockroachDb,
            "CREATE TABLE Db.Public.\"T.x\" (x INT)",
            "Db.Public.T.x",
            &["db", "public", "T.x"],
        ),
        // One part has gone.
        (PostgreSql, "CREATE TABLE hr..t (x int)", "hr.t", &["", "t"]),
    ] {
        let f = File {
            content: sql.into(),
            ..Default::default()
        };
        let s = Symbol {
            qualified_name: name.into(),
            source_end_byte: sql.len(),
            ..Default::default()
        };
        let rules = Rules::of(dialect);
        let found: Vec<_> = read(&f, &s, &rules, 0)
            .0
            .iter()
            .map(|p| rules.fold(p))
            .collect();
        assert_eq!(found, parts, "{sql}");
    }
}

/// A repository of test scripts can define one name in every file. Each lookup
/// has to read a few of them only, or linking takes the square of their number.
#[test]
fn many_definitions_of_one_name_stay_cheap() {
    let _alone = READS.lock();
    let files: Vec<String> = (0..200)
        .map(|i| {
            let same = "CREATE TABLE hr.t (id int);\nCREATE TABLE t (id int);\n".repeat(25);
            format!("{same}CREATE TABLE s{i}.t (id int);\n")
        })
        .collect();
    let files: Vec<_> = files.iter().map(String::as_str).collect();
    let inv = inventory(&files);
    let rules = Rules::of(Generic);
    let index = Index::with(&inv, |_| rules);
    assert!(index.defs.len() > 10_000);
    for (i, f) in inv.files.iter().enumerate() {
        for name in ["hr.t", "t", &format!("s{i}.t"), "missing.t", "public.t"] {
            let path = path_at(name.as_bytes(), 0, &rules).expect("name");
            let at = Use {
                file: &f.path,
                at: 0,
                owner: None,
            };
            let read = std::cell::Cell::new(0);
            let found = index.find_here(&path.parts, at, &rules, &|_| {
                read.set(read.get() + 1);
                true
            });
            assert!(read.get() < 100, "{name} read {} definitions", read.get());
            assert!(found.defs.len() < 10);
            read.set(0);
            index.find(&path.parts, at, &rules, &|_| {
                read.set(read.get() + 1);
                true
            });
            // All those in the same file count.
            assert!(read.get() < 400, "{name} read {} definitions", read.get());
        }
        let twins = f
            .symbols
            .iter()
            .map(|s| index.twins(s, &rules, false).len());
        assert!(twins.max() < Some(20));
    }
}

/// A file can be one line, and then every name has all others before it. `Text`
/// counts itself when `batch` takes it as a plain slice, so a scan of the whole
/// line fails here without a counter of its own. This does not guard `unclosed`:
/// a plain scan for the end of a bracket there would go unseen.
#[test]
fn names_on_one_line_take_work_that_grows_with_it() {
    for dialect in [Generic, SqlServer] {
        let rules = Rules::of(dialect);
        for piece in [
            "a @ ", "a, ", "go ", "go 5 ", "a go\n", "go\na ", "1 a ", "é ", " ", "$", "@", "1",
            "#",
        ] {
            assert_linear(piece, 8, |text| {
                sites(&format!("SELECT {text}"), &rules);
            });
        }
    }
}

#[test]
fn open_brackets_take_work_that_grows_with_the_text() {
    for dialect in [Generic, SqlServer, PostgreSql] {
        let rules = Rules::of(dialect);
        for piece in ["[\n", "[ ", "[(", "[ (\n", "([", "[]] "] {
            for end in ["", "]", "\n]", "(1)]", ";]"] {
                assert_linear(piece, 6, |text| {
                    sites(&format!("SELECT {text}{end}"), &rules);
                });
            }
        }
    }
}

/// `last_go` only looks at the end of a line, and has to agree with a search of
/// all of it.
#[test]
fn only_a_line_with_go_alone_ends_a_batch() {
    let go = Regex::new(r"(?im)^[ \t]*go(?:[ \t]+\d+)?[ \t\r]*$");
    let mut found = 0;
    for text in texts(&["go", "G", "o", "5", "٥", "é", " ", "\t", "\n"], 5) {
        let before = text.as_bytes().trim_ascii_end();
        let line = before.rsplit(|c| *c == b'\n').next().unwrap_or_default();
        let start = last_go(&Text(before), before.len());
        let short = start.is_some_and(|line| go.is_match(&before[line..]));
        assert_eq!(short, go.is_match(line), "{text:?}");
        found += usize::from(short);
    }
    assert!(found > 100);
    let called = |sql: &str| {
        let calls = sites(sql, &Rules::of(SqlServer)).into_iter();
        calls
            .map(|p| {
                p.parts
                    .iter()
                    .map(|s| s.text.as_str())
                    .collect::<Vec<_>>()
                    .join(".")
            })
            .collect::<Vec<_>>()
    };
    for sql in ["SELECT 1\nGO\nhr.p @x", "SELECT 1\n go 5 \n\n hr.p @x"] {
        assert!(called(sql).contains(&"hr.p".to_owned()), "{sql}");
    }
    for sql in ["SELECT 1\na go\nhr.p @x", "SELECT 1\ngo5\nhr.p @x"] {
        assert!(!called(sql).contains(&"hr.p".to_owned()), "{sql}");
    }
}

/// What one bracket shows about the next ones is what each would find.
#[test]
fn brackets_say_the_same_together_as_alone() {
    for dialect in [Generic, SqlServer] {
        let rules = Rules::of(dialect);
        for text in texts(&["[", "]", "(", "a", ";", "\n"], 6) {
            let src = text.as_bytes();
            let mut brackets = Brackets::default();
            for at in (0..src.len()).filter(|i| src[*i] == b'[') {
                let name = path_at(src, at, &rules).is_some();
                if at < brackets.barren {
                    assert!(!name, "{text:?} at {at}");
                } else if !name {
                    brackets.failed(src, at, &rules);
                }
                let mut rest = src[at..].iter().take_while(|c| **c != b';');
                let open = !rest.any(|c| *c == b']');
                assert_eq!(brackets.unclosed(src, at), open, "{text:?} at {at}");
            }
        }
    }
}

/// Without a semicolon every statement of a line can have all others before it,
/// and all others behind it. As above, `Text` counts a plain scan. The file has no
/// routine, so this does not guard the searches in `Spans`, in `clause` and among
/// the doubtful paths.
#[test]
fn statements_on_one_line_take_work_that_grows_with_it() {
    for dialect in [Generic, SqlServer, MySql, PostgreSql, Snowflake] {
        for piece in [
            "USE a; ",
            "USE a ",
            "USE a\n",
            "\\ USE a ",
            "go USE a ",
            "SET search_path = a; ",
            "SET SCHEMA a / ",
            "ALTER FUNCTION a / ",
            "\\ ALTER FUNCTION a ",
            "CREATE SCHEMA a CREATE TABLE b / ",
            "CREATE TYPE a UNDER b ",
        ] {
            assert_linear(piece, 12, |text| {
                // A file without any of these words is not searched.
                let content = format!("USE search_path; {text}").into_bytes();
                let file = File {
                    language: "SQL".into(),
                    content,
                    ..Default::default()
                };
                Facts::read(&file, Rules::of(dialect));
            });
        }
    }
}

/// `Lines` goes through a text once, and has to agree with a look at each line.
#[test]
fn a_statement_starts_where_a_plain_search_says() {
    let plain = |code: &[u8], at: usize| {
        let before = code[..at].trim_ascii_end();
        let line = before.rsplit(|&b| b == b'\n').next().unwrap_or_default();
        let line = line.trim_ascii();
        matches!(before.last(), None | Some(b';' | b'/'))
            || line.starts_with(b"\\")
            || line.eq_ignore_ascii_case(b"go")
    };
    for text in texts(&["go", "a", "\\", ";", "/", " ", "\n"], 5) {
        let (code, mut lines) = (text.as_bytes(), Lines::default());
        for at in 0..=code.len() {
            let start = lines.statement_start(&Text(code), at);
            assert_eq!(start, plain(code, at), "{text:?} at {at}");
        }
    }
}

#[test]
fn a_change_of_schema_ends_with_its_statement() {
    let clauses = |sql: &str| {
        let file = File {
            language: "SQL".into(),
            content: sql.as_bytes().to_vec(),
            ..Default::default()
        };
        let facts = Facts::read(&file, Rules::of(PostgreSql));
        facts
            .alters
            .iter()
            .map(|(name, _)| name[0].text.clone())
            .collect::<Vec<_>>()
    };
    let sql = "ALTER FUNCTION a() SET search_path = x;\nALTER FUNCTION b() OWNER TO o;\n\
        ALTER FUNCTION c() OWNER TO o SET search_path = y;\nALTER FUNCTION d() OWNER TO o;";
    assert_eq!(clauses(sql), ["a", "c"]);
}

#[test]
fn a_bracket_never_reads_far() {
    for piece in [
        "USE [ / ",
        "USE a.[ / ",
        "USE [a]] / ",
        "USE [( / ",
        "ALTER TABLE [ ",
    ] {
        for end in ["", "]"] {
            // Each of them reads 1024 bytes, whatever the size of the text.
            assert_linear(piece, 2048 / piece.len(), |text| {
                let file = File {
                    language: "SQL".into(),
                    content: format!("USE b; {text}{end}").into_bytes(),
                    ..Default::default()
                };
                Facts::read(&file, Rules::of(SqlServer));
            });
        }
    }
    let name = |size: usize| parts(&format!("[{}]", "a".repeat(size)), SqlServer).len();
    assert_eq!((name(128), name(1000), name(2000)), (1, 1, 0));
}
