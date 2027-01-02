//! Each construct comes from the sources that `detect.rs` names.
use super::super::assert_linear;
use super::SqlDialect::*;
use super::*;
use crate::model::{File, Inventory};

fn of(path: &str, src: &str) -> SqlDialect {
    detect(path, src.as_bytes()).dialect
}

fn content(src: &str) -> SqlDialect {
    of("db/changes.sql", src)
}

#[test]
fn every_dialect_by_content() {
    for (expected, src) in [
        (PostgreSql, "CREATE EXTENSION citext;"),
        (PostgreSql, "ALTER TABLE ONLY public.a ADD COLUMN b int;"),
        (
            PostgreSql,
            "CREATE FUNCTION f() RETURNS trigger AS $$ BEGIN RETURN NEW; END $$ LANGUAGE plpgsql;",
        ),
        (PostgreSql, "\\connect app\nSELECT 1;"),
        (PostgreSql, "\\c - - - :port\nSELECT 1;"),
        (PostgreSql, "SELECT 1;\n\\d+ a"),
        (Generic, "SELECT 1\n\\c\nSELECT 2;"),
        (PostgreSql, "CREATE TABLE a (b jsonb, c timestamptz);"),
        (PostgreSql, "SELECT 1 AS x \\gset\n"),
        (PostgreSql, "\\warn done\nSELECT 1;"),
        (PostgreSql, "SELECT 'a'::regtype;"),
        (
            PostgreSql,
            "CREATE AGGREGATE a (int) (sfunc = int4pl, stype = int);",
        ),
        (
            Sqlite,
            "CREATE TABLE a (id INTEGER PRIMARY KEY AUTOINCREMENT);",
        ),
        (
            Sqlite,
            "CREATE TABLE a (id INTEGER PRIMARY KEY, b TEXT) WITHOUT ROWID;",
        ),
        (Sqlite, "PRAGMA foreign_keys = ON;"),
        (Sqlite, "CREATE TABLE a (b INT) STRICT;"),
        (
            SqlServer,
            "CREATE TABLE a (b int)\nGO\nCREATE TABLE c (d int)\nGO\n",
        ),
        (SqlServer, ":out log.txt\nSELECT 1;"),
        (SqlServer, "CREATE TABLE [dbo].[a] ([b] int);"),
        (SqlServer, "DECLARE @a int = 1; SELECT @a;"),
        (
            SqlServer,
            "IF OBJECT_ID(N'dbo.a', N'U') IS NOT NULL DROP TABLE a;",
        ),
        (MySql, "CREATE TABLE a (b int) ENGINE=InnoDB;"),
        (MySql, "CREATE TABLE a (b int AUTO_INCREMENT PRIMARY KEY);"),
        (
            MySql,
            "DELIMITER $$\nCREATE PROCEDURE p() BEGIN SELECT 1; END$$\nDELIMITER ;\n",
        ),
        (MySql, "/*!40101 SET NAMES utf8 */;"),
        (MySql, "SELECT a, b INTO @x, @y FROM t;"),
        (MySql, "CREATE TABLE a (b int, UNIQUE KEY c (b));"),
        (MySql, "\\. other.sql\nSELECT 1;"),
        (
            MariaDb,
            "/*M!999999\\- enable the sandbox mode */\n/*!40101 SET NAMES utf8 */;",
        ),
        (
            MariaDb,
            "CREATE TABLE a (b int AUTO_INCREMENT) ENGINE=Aria;",
        ),
        (
            Oracle,
            "CREATE OR REPLACE PACKAGE BODY p AS PROCEDURE f IS BEGIN NULL; END; END p;\n/\n",
        ),
        (Oracle, "CREATE TABLE a (b VARCHAR2(10 CHAR));"),
        (
            Oracle,
            "PROMPT Creating the schema's tables\nCREATE TABLE a (b int);",
        ),
        (Oracle, "set pages 100\nSELECT 1;"),
        (Oracle, "column name format a20\nSELECT 1;"),
        (Oracle, "define owner = app\nSELECT 1;"),
        (Oracle, "accept pw char prompt 'x'\nSELECT 1;"),
        (Oracle, "connect / as sysdba\nSELECT 1;"),
        (Oracle, "BEGIN dbms_output.put_line('a'); END;\n/\n"),
        (BigQuery, "SELECT SAFE_CAST(a AS INT64) FROM `p.d.t`;"),
        (BigQuery, "SELECT * FROM `my-project.sales.orders`;"),
        (Snowflake, "CREATE OR REPLACE WAREHOUSE w;"),
        (
            Snowflake,
            "SELECT f.value FROM t, LATERAL FLATTEN(INPUT => t.a) f;",
        ),
        (
            Redshift,
            "CREATE TABLE a (b int) DISTSTYLE KEY DISTKEY (b) SORTKEY (b);",
        ),
        (Redshift, "CREATE TABLE a (b timestamptz ENCODE az64);"),
        (Databricks, "-- Databricks notebook source\nSELECT 1;"),
        (Databricks, "CREATE TABLE a (b INT) USING DELTA;"),
        (
            Hive,
            "CREATE TABLE a (b INT) STORED AS ORC TBLPROPERTIES ('x'='y');",
        ),
        (Hive, "INSERT OVERWRITE TABLE a SELECT 1;"),
        (Trino, "CREATE TABLE a WITH (format = 'ORC') AS SELECT 1 b;"),
        (
            ClickHouse,
            "CREATE TABLE a (b LowCardinality(String)) ENGINE = MergeTree ORDER BY b;",
        ),
        (
            DuckDb,
            "INSTALL httpfs; SELECT * FROM read_parquet('a.parquet');",
        ),
        (Db2, "--#SET TERMINATOR @\nCREATE TABLE a (b int)@"),
        (Db2, "CONNECT TO sample;\nSELECT 1;\nCONNECT RESET;"),
        (Db2, "RUNSTATS ON TABLE a.b;"),
        (Db2, "CREATE NICKNAME a.b FOR c.d.e;"),
        (
            Db2,
            "LOAD FROM a.del OF DEL MODIFIED BY coldelx INSERT INTO a;",
        ),
        (Db2, "SELECT 1 FROM sysibm.sysdummy1;"),
        (Teradata, "SELECT 1;\n.IF ERRORCODE <> 0 THEN .QUIT 1"),
        (Teradata, ".IMPORT VARTEXT ',' FILE = a\nSELECT 1;"),
        (
            Teradata,
            "CREATE MULTISET TABLE a, NO FALLBACK (b INT) PRIMARY INDEX (b);",
        ),
        (CockroachDb, "UPSERT INTO a VALUES (1);"),
        (
            CockroachDb,
            "ALTER TABLE a CONFIGURE ZONE USING gc.ttlseconds = 600;",
        ),
    ] {
        assert_eq!(content(src), expected, "{src}");
    }
    for dialect in SqlDialect::ALL {
        assert!(dialect.names().is_some());
    }
}

#[test]
fn a_placeholder_in_brackets_is_no_evidence() {
    for (expected, src) in [
        (
            Teradata,
            "REPLACE VIEW [DATA_DB].v AS SELECT a FROM [VIEW_DB].t;",
        ),
        (Generic, "INSERT INTO [DATA_DB].t VALUES (1);"),
        // Names as SQL Server scripts have them.
        (SqlServer, "SELECT a FROM [DATA_DB].[dbo].[t];"),
        (SqlServer, "SELECT GETDATE() FROM [Sales].t;"),
        (Generic, "SELECT GETDATE() FROM [DATA_DB].t;"),
    ] {
        assert_eq!(content(src), expected, "{src}");
    }
}

#[test]
fn every_dialect_by_directory() {
    for (directory, expected) in [
        ("postgres", PostgreSql),
        ("postgresql", PostgreSql),
        ("sqlite", Sqlite),
        ("sqlite3", Sqlite),
        ("mssql", SqlServer),
        ("SQL Server", SqlServer),
        ("sql-server", SqlServer),
        ("mysql", MySql),
        ("mariadb", MariaDb),
        ("oracle", Oracle),
        ("bigquery", BigQuery),
        ("snowflake", Snowflake),
        ("redshift", Redshift),
        ("databricks", Databricks),
        ("spark", Databricks),
        ("hive", Hive),
        ("trino", Trino),
        ("presto", Trino),
        ("clickhouse", ClickHouse),
        ("duckdb", DuckDb),
        ("db2", Db2),
        ("teradata", Teradata),
        ("cockroachdb", CockroachDb),
    ] {
        let sql = "SELECT 1;";
        assert_eq!(of(&format!("db/{directory}/a.sql"), sql), expected);
        assert_eq!(of(&format!("{directory}/v1/a.sql"), sql), expected);
        // Only a directory, and only its whole name.
        assert_eq!(of(&format!("{directory}.sql"), sql), Generic);
        assert_eq!(of(&format!("old-{directory}/a.sql"), sql), Generic);
        assert_eq!(of(&format!("db/a.{directory}.sql"), sql), expected);
    }
    assert_eq!(of("mysql/postgres/a.sql", ""), MySql);
    assert_eq!(of("src/schema-mysql.sql", ""), MySql);
    assert_eq!(of("src/data-postgresql.sql", ""), PostgreSql);
    assert_eq!(of("src/move-to-mysql.sql", ""), Generic);
}

#[test]
fn extensions_name_a_dialect() {
    for (extension, expected) in [
        ("pkb", Oracle),
        ("PKS", Oracle),
        ("pls", Oracle),
        ("plsql", Oracle),
        ("prc", Oracle),
        ("fnc", Oracle),
        ("trg", Oracle),
        ("tps", Oracle),
        ("tpb", Oracle),
        ("pck", Oracle),
        ("hql", Hive),
        ("pgsql", PostgreSql),
        ("mysql", MySql),
        ("tsql", SqlServer),
        ("db2", Db2),
        ("sqlite.sql", Sqlite),
        ("sql", Generic),
    ] {
        assert_eq!(of(&format!("a.{extension}"), ""), expected, "{extension}");
    }
}

#[test]
fn an_extension_precedes_a_path_and_a_path_precedes_content() {
    let mysql = "CREATE TABLE a (b int) ENGINE=InnoDB;";
    assert_eq!(of("db/a.sql", mysql), MySql);
    assert_eq!(of("postgres/a.sql", mysql), PostgreSql);
    assert_eq!(of("postgres/a.sqlite.sql", mysql), Sqlite);
    assert_eq!(of("postgres/a.pkb", mysql), Oracle);
}

#[test]
fn a_shared_construct_never_decides_alone() {
    for src in [
        "",
        "CREATE TABLE a (b int);",
        // SQL Server and MySQL.
        "SET @a = 1;",
        // SQL Server, Redshift and Snowflake.
        "CREATE TABLE a (b int IDENTITY(1,1));",
        // SQLite and DuckDB.
        "INSERT OR REPLACE INTO a VALUES (1);",
        // No system accepts both.
        "CREATE TABLE a (b VARCHAR2(9)) ENGINE=InnoDB;",
        // A cast in eight systems and a static method in two more.
        "SELECT a::int FROM b;",
        "INSERT INTO a VALUES (1) ON CONFLICT (b) DO NOTHING;",
        "SELECT COUNTIF(a) FROM b;",
        // A table variable in SQL Server, a stage in Snowflake.
        "INSERT INTO @a SELECT 1;",
        "SELECT 1\nINSERT INTO @a VALUES (1);",
        // Settings and columns with the names of a client's.
        "SET lines = 1;",
        "CREATE TABLE a (\ncolumn int,\nsource text\n);",
        // Names, not constructs.
        "CREATE TABLE a (object_id int, KEY object_id (object_id));",
        "CREATE TABLE a (b int); -- CREATE OR ALTER",
        // A command of MySQL's client, and of Hive's.
        "source other.sql\nSELECT 1;",
        "CREATE TRIGGER a AFTER CREATE OR ALTER ON DATABASE SELECT 1;",
        "SELECT * FROM a AS\ngo\nWHERE go.b = 1;",
    ] {
        assert_eq!(content(src), Generic, "{src}");
    }
    // A weak one never contradicts a stronger one, and can complete it.
    for (dialect, src) in [
        (
            MySql,
            "SELECT a::int; CREATE TABLE a (b int) ENGINE=InnoDB;",
        ),
        (
            Trino,
            "CREATE TABLE a WITH (format = 'ORC') AS SELECT b ILIKE 'c' FROM d;",
        ),
        (
            DuckDb,
            "CREATE TABLE a (b uint8); INSERT INTO a VALUES (1) ON CONFLICT (b) DO NOTHING;",
        ),
        (
            Sqlite,
            "INSERT OR IGNORE INTO a VALUES (1); SELECT 1 FROM sqlite_schema WHERE b::c;",
        ),
    ] {
        assert_eq!(content(src), dialect, "{src}");
    }
    // Two that are each shared can leave one.
    assert_eq!(
        content("SET @a = 1; CREATE TABLE b (c int IDENTITY(1,1));"),
        SqlServer
    );
}

#[test]
fn comments_and_data_are_not_evidence() {
    for src in [
        "-- ENGINE=InnoDB\nSELECT 1;",
        "/* CREATE EXTENSION x; */ SELECT 1;",
        "SELECT 'ENGINE=InnoDB';",
        "SELECT 'it''s', 'ENGINE=InnoDB';",
        "SELECT 'it\\'s ENGINE=InnoDB';",
        "SELECT \"ENGINE=InnoDB\";",
        "{% set a = 'ENGINE=InnoDB' %}SELECT 1;",
        "{# ENGINE=InnoDB #}SELECT 1;",
    ] {
        assert_eq!(content(src), Generic, "{src}");
    }
    // A literal that ends with a backslash does not hide what follows.
    assert_eq!(
        content("SELECT 'C:\\', 1; CREATE TABLE a (b int) ENGINE=InnoDB;"),
        MySql
    );
    // Rows between COPY and its end marker are data.
    assert_eq!(
        content("COPY a (b) FROM stdin;\nENGINE=InnoDB it's\n\\.\nSELECT 1;"),
        PostgreSql
    );
    // A dollar sign in DELIMITER does not open a literal.
    assert_eq!(
        content("DELIMITER $$\nSELECT 1$$\nCREATE PACKAGE p$$\n"),
        MariaDb
    );
}

#[test]
fn template_tags_are_a_property_beside_the_dialect() {
    let dbt =
        b"{{ config(materialized='view') }}\nSELECT SAFE_CAST(a AS STRING) FROM {{ ref('b') }}";
    let found = detect("models/a.sql", dbt);
    assert_eq!((found.dialect, found.templated), (BigQuery, true));
    for (src, templated) in [
        ("SELECT 1 FROM {{ ref('b') }}", true),
        ("{% if a %}SELECT 1{% endif %}", true),
        ("SELECT '{{ var(\"a\") }}'", true),
        ("SELECT '{{1,2},{3,4}}'::int[]", false),
        ("SELECT 1 -- {{ a }}", false),
        ("SELECT 1", false),
    ] {
        assert_eq!(
            detect("a.sql", src.as_bytes()).templated,
            templated,
            "{src}"
        );
    }
}

#[test]
fn neighbours_that_differ_decide_nothing() {
    let mut inv = Inventory::default();
    for (path, src) in [
        ("db/a.sql", "CREATE TABLE a (b int) ENGINE=InnoDB;"),
        ("db/b.sql", "CREATE EXTENSION citext;"),
        ("db/c.sql", "CREATE TABLE c (d int);"),
    ] {
        inv.files.push(File {
            id: format!("file:{path}"),
            path: path.into(),
            language: "SQL".into(),
            content: src.into(),
            ..Default::default()
        });
    }
    crate::populate(&mut inv);
    let dialects: Vec<_> = inv.files.iter().map(File::recorded_dialect).collect();
    let dialects: Vec<_> = dialects.iter().map(Option::as_deref).collect();
    assert_eq!(dialects, [Some("mysql"), Some("postgresql"), None]);
}

// Every dialect still gets the same rules, so output cannot show a reader that
// forgot to ask. The lookups themselves do.
#[test]
fn declarations_calls_and_table_references_read_one_dialect() {
    use crate::syntax::{families, sql::dialects::ASKED, ParseMode};
    let src = "CREATE FUNCTION f() RETURNS int AS BEGIN SELECT g() FROM a; END;
CREATE TABLE a (b VARCHAR2(9));";
    let undetermined = src.replace("VARCHAR2", "VARCHAR");
    for (path, src, expected) in [
        ("a.sql", undetermined.as_str(), Generic),
        ("a.sql", src, Oracle),
        ("mysql/a.sql", src, MySql),
        ("a.duckdb.sql", src, DuckDb),
    ] {
        let mut file = File {
            path: path.into(),
            language: "SQL".into(),
            content: src.into(),
            ..Default::default()
        };
        let asked = |expected: SqlDialect| {
            let asked = ASKED.take();
            assert!(
                !asked.is_empty() && asked.iter().all(|d| *d == expected),
                "{asked:?}"
            );
        };
        ASKED.take();
        let parsed = families::view(path, "SQL", src.as_bytes(), ParseMode::Source, None);
        assert_eq!(
            parsed.and_then(|p| p.sql).map(|s| s.dialect),
            Some(expected)
        );
        asked(expected);
        crate::syntax::call_sites::filtered(&file, src);
        asked(expected);
        file.symbols.push(crate::model::Symbol {
            kind: "function".into(),
            source_end_byte: src.find("\nCREATE").unwrap_or_default(),
            ..Default::default()
        });
        let mut tables = Vec::new();
        assert!(crate::syntax::sql_tables::references(&file, |s| tables.push(s.table)).is_ok());
        if expected.rules().tables.is_some() {
            // Its own reader finds them, without another rule.
            assert!(ASKED.take().is_empty());
            // DuckDB has no such function, so its reader takes nothing from it.
            assert_eq!(tables.is_empty(), expected == DuckDb, "{path}");
            continue;
        }
        // The file's own rules, then the unquoted body of its function.
        assert_eq!(ASKED.with_borrow(Vec::len), 2);
        asked(expected);
    }
}

// Table entries that could never match would be silent.
#[test]
fn every_phrase_matches_its_own_text() {
    let all = PHRASES.iter().chain(WEAK).map(|(set, p)| (*set, *p));
    let all = all.chain(LED.iter().map(|(_, set, p)| (*set, *p)));
    let all = all.chain(FOREIGN.iter().map(|(_, p)| (Set(0), *p)));
    for (set, phrases) in all {
        for phrase in phrases {
            let (head, text) = match phrase.split_once(": ") {
                Some(("table", text)) => ("CREATE TABLE a ", text),
                Some(("external", text)) => ("CREATE EXTERNAL TABLE a ", text),
                Some(("macro", text)) => ("CREATE MACRO a ( ", text),
                Some(("function", text)) => ("CREATE FUNCTION a ( ", text),
                Some(("select", text)) => ("SELECT a ", text),
                _ if phrase.starts_with("^ ") => ("", *phrase),
                // A line can start with the command of a client.
                _ => ("x ", *phrase),
            };
            let tokens: Vec<_> = text.trim_start_matches("^ ").split(' ').collect();
            assert!(tokens.len() <= WINDOW, "{phrase}");
            let most = tokens
                .iter()
                .map(|t| t.split('|').count())
                .max()
                .unwrap_or(1);
            for i in 0..most {
                let text: Vec<_> = tokens
                    .iter()
                    .map(|t| match *t {
                        "*" => "x",
                        "\\*" => "*",
                        "#" => "1",
                        "'*'" => "'x'",
                        "$$" => "$$ $$",
                        "|" => "|",
                        "`*`" => "`x`",
                        "'file" => "'file://x'",
                        t => t.split('|').nth(i).or(t.split('|').next()).unwrap_or(t),
                    })
                    .collect();
                // Marks are read one at a time, as in `|>`.
                let text = format!("{head}{} x", text.join(" "));
                let mut reader = Reader::new(text.as_bytes());
                reader.read();
                let matched = match set {
                    Set(0) => reader.foreign.is_some(),
                    set => reader.found.0 & reader.weak.0 & !set.0 == 0,
                };
                assert!(matched, "{phrase}: {text}");
            }
        }
    }
}

// Nothing here may take work that grows with the square of the text.
#[test]
fn unclosed_text_stays_linear() {
    for piece in [
        "a @ ",
        "a \\ ",
        "@",
        "\\",
        "@       ",
        "a . / : ",
        "a \\gset",
        "\\gse ",
        "a # b",
        "$a ",
        "$a$ ",
        "{{ ",
        "{% ",
        "COPY a FROM stdin; ",
        "'\\' ",
        "\n/\n",
        "`",
    ] {
        // Up to eight searches for an end may fail and read all of it.
        assert_linear(piece, 16, |text| {
            detect("a.sql", text.as_bytes());
        });
    }
    // A delimiter is compared at every token.
    assert_linear(";", 2 * DELIMITER, |text| {
        let half = &text[text.len() / 2..];
        detect("a.sql", format!("DELIMITER {half}\n{half}").as_bytes());
    });
}

/// What the scans above stop at.
#[test]
fn a_terminator_ends_its_line_and_a_psql_command_its_word() {
    let found = |sql: &str| detect("a.sql", sql.as_bytes()).dialect;
    let routine = "CREATE PROCEDURE p() BEGIN SELECT 1; END";
    for end in ["@", "@\n", "@  \t\r\n", " @ \nSELECT 1"] {
        assert_eq!(
            found(&format!("{routine}{end}")),
            SqlDialect::Db2,
            "{end:?}"
        );
    }
    for end in ["@ x", "@  \t;\n"] {
        assert_eq!(
            found(&format!("{routine}{end}")),
            SqlDialect::Generic,
            "{end:?}"
        );
    }
    for end in ["\\gset", "\\gset\n", "\\gset p_ \nSELECT 2;"] {
        let sql = format!("SELECT 1 {end}");
        assert_eq!(found(&sql), SqlDialect::PostgreSql, "{end:?}");
    }
    assert_eq!(found("SELECT 1 \\gsets"), SqlDialect::Generic);
}

fn codes(path: &str, sql: &str) -> (Vec<String>, usize) {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: format!("file:{path}"),
            path: path.into(),
            language: "SQL".into(),
            content: sql.into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    (
        inv.failures.iter().map(|f| f.code.clone()).collect(),
        inv.files[0].symbols.len(),
    )
}

const BROKEN: &str = "CREATE TABLE a (b int);\nCREATE TABLE c (d int;;\nSELECT FROM WHERE;";

#[test]
fn an_unsupported_dialect_replaces_a_parse_error_and_nothing_else() {
    for dialect in SqlDialect::ALL {
        let Some((name, _)) = dialect.names() else {
            continue;
        };
        let path = format!("{name}/a.sql");
        assert_eq!(
            codes(&path, "CREATE TABLE a (b int);"),
            (vec![], 1),
            "{name}"
        );
        let expected = if dialect.handled() {
            "E_PARSE_ERROR"
        } else {
            "E_UNSUPPORTED_DIALECT"
        };
        let (found, symbols) = codes(&path, BROKEN);
        assert_eq!(found, [expected], "{name}");
        assert!(symbols > 0, "{name}");
    }
    assert_eq!(codes("a.sql", BROKEN).0, ["E_PARSE_ERROR"]);
}

#[test]
fn other_diagnostics_keep_their_code_in_every_dialect() {
    let mut failures: Vec<_> = ["E_PARSE_TIMEOUT", "E_PARSE_DEPTH_EXCEEDED", "E_BINARY"]
        .map(|code| crate::model::Diagnostic {
            code: code.into(),
            ..Default::default()
        })
        .into();
    super::super::name_unhandled_dialect(Oracle.into(), &mut failures);
    assert_eq!(
        failures.iter().map(|f| f.code.as_str()).collect::<Vec<_>>(),
        ["E_PARSE_TIMEOUT", "E_PARSE_DEPTH_EXCEEDED", "E_BINARY"]
    );
}

// The suite runs with every route. Without the data family each file is read
// alike, so no dialect reaches a diagnostic, a record or a rule.
#[test]
fn no_dialect_leaves_the_data_route() {
    let file = File {
        path: "oracle/a.pkb".into(),
        language: "SQL".into(),
        content: "CREATE PACKAGE p AS".into(),
        ..Default::default()
    };
    let expected = if crate::next::use_family("SQL") {
        Oracle
    } else {
        Generic
    };
    assert_eq!(file.sql().dialect, expected);
    assert_eq!(
        file.recorded_dialect().as_deref(),
        expected.names().map(|n| n.0)
    );
    let code = if expected.handled() {
        "E_PARSE_ERROR"
    } else {
        "E_UNSUPPORTED_DIALECT"
    };
    assert_eq!(codes("oracle/a.sql", BROKEN).0, [code]);
}

// Each was read as a dialect that is not the only one to have the construct.
#[test]
fn a_construct_names_every_dialect_that_has_it() {
    for (src, not) in [
        (
            "CREATE RULE range_rule AS @range >= $1000 AND @range < $20000;",
            PostgreSql,
        ),
        ("SELECT 1\n@@ERROR", Oracle),
        ("IF a\nSELECT\n@@ERROR;", Oracle),
        ("CREATE APPLICATION ROLE r;", SqlServer),
        ("CREATE AUTHENTICATION POLICY p;", SqlServer),
        ("SET @@system_variable = 1;", MySql),
        ("SET GLOBAL x = 1;", MySql),
        ("SELECT * FROM sqlserver.dbo.t;", SqlServer),
        (
            "WITH `a.b.c` AS (SELECT 1) SELECT * FROM `a.b.c`;",
            BigQuery,
        ),
        ("CREATE TABLE a (b timestamptz);", PostgreSql),
        ("CREATE TABLE a (b int) ENGINE = Memory;", MySql),
        ("INSERT OR IGNORE INTO a VALUES (1);", Sqlite),
        ("SELECT * FROM [a];", SqlServer),
        ("SELECT * EXCLUDE (a) FROM b;", DuckDb),
        ("ATTACH 'a.db' AS b;", DuckDb),
        ("SET NAMES utf8;", MySql),
        ("FROM a SELECT b;", DuckDb),
        ("SELECT * FROM range(10);", DuckDb),
    ] {
        assert_ne!(content(src), not, "{src}");
    }
    // What is left stays possible, for the neighbours and for a trial.
    for (src, possible) in [
        ("SELECT * FROM [a];", vec![Sqlite, SqlServer]),
        ("ATTACH 'a.db' AS b;", vec![Sqlite, DuckDb]),
        ("SELECT * FROM range(10);", vec![Databricks, DuckDb]),
        ("CREATE FUNCTION hr.f() AS (1);", vec![BigQuery, DuckDb]),
        ("FROM a |> WHERE b;", vec![BigQuery, Databricks]),
    ] {
        let found = detect("a.sql", src.as_bytes()).possible;
        let found: Vec<_> = SqlDialect::ALL
            .into_iter()
            .filter(|d| found.has(*d))
            .collect();
        assert_eq!(found, possible, "{src}");
    }
    // A package is Oracle's, and yet three more could be meant.
    let package = detect(
        "a.sql",
        b"CREATE PACKAGE BODY counters AS PROCEDURE p IS BEGIN NULL; END; END;",
    );
    assert_eq!(package.dialect, Oracle);
    assert!([MariaDb, Db2, Hive]
        .into_iter()
        .all(|d| package.possible.has(d)));
    let plpgsql = detect(
        "a.sql",
        b"CREATE FUNCTION f() RETURNS int LANGUAGE plpgsql AS $$ $$;",
    );
    assert!(plpgsql.dialect == PostgreSql && plpgsql.possible.has(CockroachDb));
    // An alias is not a schema, and outweighs nothing.
    let alias = "SELECT 1 FROM a dbo JOIN b ON dbo.c = b.c; CREATE TABLE d (e int) ENGINE=InnoDB;";
    assert_eq!(content(alias), MySql);
}

#[test]
fn constructs_that_say_which_dialect_it_is() {
    for (expected, src) in [
        (
            SqlServer,
            "SELECT * FROM sys.dm_os_waits x JOIN sys.objects o ON 1 = 1;",
        ),
        (SqlServer, "CREATE TABLE a (b nvarchar(20));"),
        (SqlServer, "CREATE TABLE a (b uniqueidentifier);"),
        (SqlServer, "CREATE TABLE a (b datetime2);"),
        (SqlServer, "CREATE APPLICATION ROLE r WITH PASSWORD = 'x';"),
        (MySql, "INSERT IGNORE INTO a VALUES (1);"),
        (MySql, "FLUSH PRIVILEGES;"),
        (MySql, "GRANT SELECT ON *.* TO 'a'@'localhost';"),
        (
            BigQuery,
            "CREATE TABLE a (b INT64) OPTIONS (description = 'x');",
        ),
        (BigQuery, "CREATE TABLE a (b INT64) OPTIONS(x = 1);"),
        (Redshift, "COPY a FROM 's3://b' IAM_ROLE 'c';"),
        (Redshift, "CREATE DATASHARE s;"),
        (Snowflake, "ALTER WAREHOUSE w SUSPEND;"),
        (Snowflake, "COPY INTO @a FROM b;"),
        (
            Snowflake,
            "CREATE DYNAMIC TABLE a TARGET_LAG = '1 day' AS SELECT 1;",
        ),
        (Snowflake, "CREATE OR ALTER TABLE a (b int);"),
        (Hive, "CREATE TABLE a (b INT) STORED AS ORC;"),
        (
            Hive,
            "CREATE EXTERNAL TABLE a (b INT) STORED AS ORC LOCATION '/x';",
        ),
        // Redshift has this one too.
        (
            Generic,
            "CREATE EXTERNAL TABLE a (b INT) STORED AS ORC LOCATION 's3://x';",
        ),
        (Hive, "CREATE FUNCTION hr.f AS 'com.example.Fn';"),
        (Db2, "CREATE PROCEDURE p()\nBEGIN\n  SET x = 1;\nEND@\n"),
        (DuckDb, "CREATE MACRO m(x) AS TABLE SELECT 1;"),
        (DuckDb, "CREATE MACRO hr.f() AS 1;"),
        (ClickHouse, "SELECT toStartOfMonth(a), b FROM c;"),
        (ClickHouse, "CREATE TABLE a (b UInt64);"),
        (ClickHouse, "SELECT * FROM numbers(10);"),
        (ClickHouse, "SELECT 1 SETTINGS max_threads = 1;"),
        (Db2, "SELECT 1 FROM FINAL TABLE (INSERT INTO a VALUES (1));"),
    ] {
        assert_eq!(content(src), expected, "{src}");
    }
}

// The outermost directory owns what is below it. Only the text picks another.
#[test]
fn nested_directories() {
    for (path, src, expected) in [
        ("mysql/Oracle/examples/a.sql", "SELECT 1;", MySql),
        (
            "mariadb/suite/compat/oracle/a.sql",
            "CREATE PACKAGE p AS END;",
            MariaDb,
        ),
        (
            "hive/upgrade/oracle/a.sql",
            "CREATE TABLE a (b int) INITRANS 1;",
            Oracle,
        ),
        (
            "spark/compat/mysql/a.sql",
            "CREATE TABLE a (b int) ENGINE=InnoDB;",
            MySql,
        ),
        // One contradiction can be a mistake, two are not.
        (
            "postgres/a.sql",
            "CREATE TABLE a (b int) ENGINE=InnoDB;",
            PostgreSql,
        ),
        (
            "trino/a.sql",
            "LOCK TABLES a WRITE; INSERT IGNORE INTO a VALUES (1);",
            MySql,
        ),
    ] {
        assert_eq!(of(path, src), expected, "{path}");
    }
}

#[test]
fn a_dialect_without_a_reader_is_named() {
    for (path, src, name) in [
        ("informix/a.sql", "SELECT 1;", "informix"),
        ("src/schema-h2.sql", "SELECT 1;", "h2"),
        ("db/a.hsqldb.sql", "SELECT 1;", "hsqldb"),
        ("a.sql", "SET TERM ^ ;\nSELECT 1;", "firebird"),
        ("a.sql", "CREATE TABLE a (b int) LOCK DATAROWS;", "sybase"),
        (
            "a.sql",
            "CREATE TABLE a (b int) UNSEGMENTED ALL NODES;",
            "vertica",
        ),
        (
            "a.sql",
            "CREATE TABLE a (b DATETIME YEAR TO SECOND);",
            "informix",
        ),
    ] {
        let found = detect(path, src.as_bytes());
        assert_eq!(
            (found.foreign, found.dialect),
            (Some(name), Generic),
            "{src}"
        );
    }
    // Words that directories have for other reasons.
    for path in ["access/a.sql", "informix.sql", "old-h2/a.sql"] {
        assert_eq!(detect(path, b"SELECT 1;").foreign, None, "{path}");
    }
    assert_eq!(
        codes("informix/a.sql", "CREATE TABLE a (b int);"),
        (vec![], 1)
    );
    if crate::next::use_family("SQL") {
        let (found, symbols) = codes("informix/a.sql", BROKEN);
        assert_eq!(found, ["E_UNSUPPORTED_DIALECT"]);
        assert!(symbols > 0);
    }
}

/// The columns of a table expression in a routine are not the routine's.
#[test]
fn a_table_expression_says_nothing_about_its_routine() {
    for (sql, dialect) in [
        (
            "CREATE FUNCTION dbo.f() RETURNS TABLE AS RETURN WITH c(n) AS (SELECT 1) SELECT n FROM c;\nGO\nSELECT 1;",
            SqlDialect::SqlServer,
        ),
        ("CREATE FUNCTION f(a INT64) AS (a + 1);", SqlDialect::Generic),
    ] {
        let found = detect("a.sql", sql.as_bytes());
        assert_eq!(found.dialect, dialect, "{sql}");
        assert!(found.possible != Set(0), "{sql}");
    }
    let found = detect("a.sql", b"CREATE FUNCTION f(a INT64) AS (a + 1);");
    assert_eq!(
        found.possible,
        set(&[SqlDialect::BigQuery, SqlDialect::DuckDb])
    );
}

/// HPL/SQL runs scripts that were written for Teradata.
#[test]
fn hplsql_shares_what_it_takes_from_teradata() {
    let open = |src: &str| {
        let found = detect("a.sql", src.as_bytes());
        (found.dialect, found.possible)
    };
    for src in [
        "CREATE TABLE a, NO LOG, NO FALLBACK AS (SELECT b FROM c);",
        "CREATE SET VOLATILE TABLE a AS (SELECT b FROM c) WITH DATA;",
        "CREATE MULTISET VOLATILE TABLE a (b INT);",
        "CREATE TABLE a (b INT) PRIMARY INDEX (b);",
        "REPLACE PROCEDURE p() BEGIN END;",
        "COLLECT STATISTICS ON a COLUMN (b);",
        "SET QUERY_BAND = 'a=b;' FOR SESSION;",
        "SEL b FROM a;",
        ".IF ERRORCODE = 0 THEN .QUIT ERRORCODE",
    ] {
        assert_eq!(open(src), (Teradata, set(&[Teradata, Hive])), "{src}");
    }
    for src in [
        "CREATE MULTISET TABLE a (b INT);",
        "REPLACE VIEW a AS SELECT 1;",
        "COLLECT STATISTICS COLUMN (b) ON a;",
        "COLLECT STATS (b) ON a;",
        "LOCKING ROW FOR ACCESS SELECT 1;",
    ] {
        assert_eq!(open(src), (Teradata, set(&[Teradata])), "{src}");
    }
    let volatile = open("CREATE VOLATILE TABLE a (b INT);").1;
    assert_eq!(volatile, set(&[Teradata, Snowflake, Hive]));
}

/// `hplsql/` names Hive's language as `plsql/` names Oracle's.
#[test]
fn a_directory_of_hplsql_is_hives() {
    for src in [
        "CREATE TABLE a, NO LOG, NO FALLBACK AS (SELECT b FROM c);",
        "CREATE TABLE a (b VARCHAR2(3));",
    ] {
        assert_eq!(of("hplsql/queries/a.sql", src), Hive, "{src}");
    }
    assert_eq!(
        of(
            "hplsql/queries/a.sql",
            "REPLACE VIEW a AS SEL 1; CREATE MULTISET TABLE b (c INT);"
        ),
        Teradata
    );
}

/// The query of a connector's test runs on Trino, not on what it connects to.
#[test]
fn a_test_header_names_the_system_before_the_directory_does() {
    let query = "--!\nselect * from mysql.test.workers\n--!\n";
    for (path, header, expected) in [
        (
            "connectors/mysql/a.sql",
            "-- database: presto; groups: mysql",
            Trino,
        ),
        ("connectors/sqlserver/a.sql", "-- database: trino;", Trino),
        ("a.sql", "-- database: presto_tpcds; tables: a", Trino),
        // The name of a database, or of another connection.
        ("mysql/a.sql", "-- Database: presto", MySql),
        ("mysql/a.sql", "-- database: presto", MySql),
        ("mysql/a.sql", "-- database: prestoshop; groups: a", MySql),
        ("mysql/a.sql", "-- database: mysql; groups: a", MySql),
        ("mysql/a.sql", "SELECT 1;\n-- database: presto; x", MySql),
        ("a.sql", "-- Database: presto; x", Generic),
    ] {
        assert_eq!(
            of(path, &format!("{header}\n{query}")),
            expected,
            "{path} {header}"
        );
    }
}
