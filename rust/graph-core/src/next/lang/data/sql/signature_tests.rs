//! The signature of a table, a view and an index in every reader. The expected
//! text is what the production route emits for the same statement.
use crate::model::{File, Inventory};

const TABLE: &str = "CREATE TABLE dbo.t (\n  a INT,\n\tb INT\n);\n";
const VIEW: &str = "CREATE VIEW v\nAS\nSELECT a,\n  b\nFROM t;\n";

/// The signatures of a file of `directory`'s dialect, which must be read whole.
fn signatures(directory: &str, sql: &str) -> Vec<String> {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:a.sql".into(),
            path: format!("{directory}/a.sql"),
            language: "SQL".into(),
            content: sql.into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{sql}: {:?}", inv.failures);
    let symbols = inv.files[0].symbols.iter();
    symbols.map(|s| s.signature.to_string()).collect()
}

/// A new column changes the signature, whichever line it is on.
fn whole(directory: &str) {
    if !crate::next::use_family("SQL") {
        return;
    }
    for (sql, expected, column, longer) in [
        (
            TABLE,
            "CREATE TABLE dbo.t ( a INT, b INT )",
            ("b INT", "b INT,\n  c INT"),
            "CREATE TABLE dbo.t ( a INT, b INT, c INT )",
        ),
        (
            VIEW,
            "CREATE VIEW v AS SELECT a, b FROM t",
            ("  b", "  b,\n  c"),
            "CREATE VIEW v AS SELECT a, b, c FROM t",
        ),
    ] {
        assert_eq!(signatures(directory, sql), [expected], "{directory}");
        let sql = sql.replace(column.0, column.1);
        assert_eq!(signatures(directory, &sql), [longer], "{directory}");
    }
}

#[test]
fn sqlserver_signs_a_table_and_a_view_with_all_their_lines() {
    whole("sqlserver");
}

#[test]
fn bigquery_signs_a_table_and_a_view_with_all_their_lines() {
    whole("bigquery");
}

#[test]
fn snowflake_signs_a_table_and_a_view_with_all_their_lines() {
    whole("snowflake");
}

#[test]
fn redshift_signs_a_table_and_a_view_with_all_their_lines() {
    whole("redshift");
}

#[test]
fn databricks_signs_a_table_and_a_view_with_all_their_lines() {
    whole("databricks");
}

#[test]
fn hive_signs_a_table_and_a_view_with_all_their_lines() {
    whole("hive");
}

#[test]
fn trino_signs_a_table_and_a_view_with_all_their_lines() {
    whole("trino");
}

#[test]
fn clickhouse_signs_a_table_and_a_view_with_all_their_lines() {
    whole("clickhouse");
}

#[test]
fn duckdb_signs_a_table_and_a_view_with_all_their_lines() {
    whole("duckdb");
}

#[test]
fn db2_signs_a_table_and_a_view_with_all_their_lines() {
    whole("db2");
}

#[test]
fn teradata_signs_a_table_and_a_view_with_all_their_lines() {
    whole("teradata");
}

#[test]
fn mysql_signs_a_table_and_a_view_with_all_their_lines() {
    whole("mysql");
}

#[test]
fn mariadb_signs_a_table_and_a_view_with_all_their_lines() {
    whole("mariadb");
}

#[test]
fn oracle_signs_a_table_and_a_view_with_all_their_lines() {
    whole("oracle");
}

#[test]
fn postgresql_signs_a_table_and_a_view_with_all_their_lines() {
    whole("postgresql");
}

#[test]
fn sqlite_signs_a_table_and_a_view_with_all_their_lines() {
    whole("sqlite");
}

#[test]
fn cockroachdb_signs_a_table_and_a_view_with_all_their_lines() {
    whole("cockroachdb");
}

#[test]
fn oracle_signs_a_view_with_modifiers_with_all_its_lines() {
    if crate::next::use_family("SQL") {
        let sql =
            "CREATE OR REPLACE FORCE EDITIONABLE VIEW v (a,\n b) AS\nSELECT a,\n  b\nFROM t;\n";
        let expected = "CREATE OR REPLACE FORCE EDITIONABLE VIEW v (a, b) AS SELECT a, b FROM t";
        assert_eq!(signatures("oracle", sql), [expected]);
    }
}

#[test]
fn an_index_is_signed_with_all_its_lines() {
    if !crate::next::use_family("SQL") {
        return;
    }
    for directory in [
        "sqlserver",
        "bigquery",
        "snowflake",
        "databricks",
        "hive",
        "trino",
        "duckdb",
        "db2",
    ] {
        let found = signatures(directory, "CREATE INDEX i\nON t\n(a,\n b);\n");
        assert_eq!(found, ["CREATE INDEX i ON t (a, b)"], "{directory}");
    }
}

/// Another return type or parameter changes the signature, whichever line it
/// is on. Each statement is in the dialect of its folder.
fn routine(directory: &str, sql: &str, expected: &str) {
    if crate::next::use_family("SQL") {
        assert_eq!(signatures(directory, sql), [expected], "{directory}: {sql}");
    }
}

const RETURN: &str = "CREATE FUNCTION s.f(\n  a INT,\n  b INT\n)\nRETURNS BIGINT\nRETURN a;\n";
const SIGNED: &str = "CREATE FUNCTION s.f( a INT, b INT ) RETURNS BIGINT";

#[test]
fn databricks_hive_and_trino_sign_a_function_with_its_whole_header() {
    for directory in ["databricks", "hive", "trino"] {
        routine(directory, RETURN, SIGNED);
    }
    for directory in ["hive", "trino"] {
        let sql = "CREATE FUNCTION s.f(a INT)\nRETURNS INT\nBEGIN\n  RETURN a;\nEND;\n";
        routine(directory, sql, "CREATE FUNCTION s.f(a INT) RETURNS INT");
    }
    let sql = "CREATE FUNCTION s.f(a INT)\nRETURNS TABLE (x INT)\nRETURN SELECT a;\n";
    let expected = "CREATE FUNCTION s.f(a INT) RETURNS TABLE (x INT)";
    routine("databricks", sql, expected);
}

#[test]
fn bigquery_snowflake_and_redshift_sign_a_function_with_its_whole_header() {
    for (sql, expected) in [
        (
            "CREATE FUNCTION s.f(a INT64)\nRETURNS INT64\nAS (a + 1);\n",
            "CREATE FUNCTION s.f(a INT64) RETURNS INT64",
        ),
        (
            "CREATE FUNCTION s.f(a INT64)\nRETURNS INT64\nLANGUAGE js\nAS \"\"\"\n  return a;\n\"\"\";\n",
            "CREATE FUNCTION s.f(a INT64) RETURNS INT64 LANGUAGE js",
        ),
        (
            "CREATE PROCEDURE s.p(\n  a INT64)\nBEGIN\n  SELECT 1;\nEND;\n",
            "CREATE PROCEDURE s.p( a INT64)",
        ),
    ] {
        routine("bigquery", sql, expected);
    }
    let sql = "CREATE FUNCTION s.f(a INT)\nRETURNS INT\nLANGUAGE SQL\nAS 'SELECT ''x''';\n";
    for directory in ["snowflake", "redshift"] {
        routine(directory, sql, "CREATE FUNCTION s.f(a INT) RETURNS INT LANGUAGE SQL");
    }
    let sql = "CREATE FUNCTION s.f(a INT)\nRETURNS INT\nLANGUAGE JAVA\nHANDLER = 'A.b'\nIMPORTS = ('@s/a.jar');\n";
    let expected =
        "CREATE FUNCTION s.f(a INT) RETURNS INT LANGUAGE JAVA HANDLER = 'A.b' IMPORTS = ('@s/a.jar')";
    routine("snowflake", sql, expected);
    // The production route signs a body in dollars like this too.
    let sql = "CREATE FUNCTION s.f(a INT)\nRETURNS INT\nLANGUAGE SQL\nAS $$ SELECT a $$;\n";
    for directory in ["snowflake", "redshift"] {
        routine(directory, sql, "CREATE FUNCTION s.f(a INT)");
    }
}

#[test]
fn db2_teradata_and_cockroachdb_sign_a_function_with_its_whole_header() {
    for directory in ["db2", "teradata"] {
        routine(directory, RETURN, SIGNED);
        let sql = "CREATE PROCEDURE s.p(\n  IN a INT)\nBEGIN\n  SET a = 1;\nEND;\n";
        routine(directory, sql, "CREATE PROCEDURE s.p( IN a INT)");
        // The label belongs to the body.
        let sql = "CREATE PROCEDURE s.p(\n  IN a INT)\np1:\nBEGIN\n  SET a = 1;\nEND p1;\n";
        routine(directory, sql, "CREATE PROCEDURE s.p( IN a INT)");
    }
    let sql = "CREATE FUNCTION s.f(a INT)\nRETURNS INT\nEXTERNAL NAME 'x!y'\nLANGUAGE C;\n";
    let expected = "CREATE FUNCTION s.f(a INT) RETURNS INT EXTERNAL NAME 'x!y' LANGUAGE C";
    routine("db2", sql, expected);
    let sql = "CREATE FUNCTION s.f(a INT)\nRETURNS INT\nLANGUAGE SQL\nBEGIN ATOMIC\n  SELECT a;\nEND;\n";
    let expected = "CREATE FUNCTION s.f(a INT) RETURNS INT LANGUAGE SQL";
    for directory in ["db2", "cockroachdb"] {
        routine(directory, sql, expected);
    }
}

/// The calls and flows of one file.
fn relations(path: &str, sql: &str) -> Vec<String> {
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
    assert!(inv.failures.is_empty(), "{sql}: {:?}", inv.failures);
    let mut found = Vec::new();
    let keep = |r: &crate::model::Relation| matches!(r.kind.as_ref(), "CALLS" | "DATA_FLOWS");
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if keep(&r) {
                found.push(format!("{} {} {}", r.kind, r.to_id, r.resolution));
            }
        },
        None,
    );
    found
}

/// `a` is a column. The call binds, but nothing is handed on from a parameter.
#[test]
fn a_view_a_table_and_a_trigger_have_no_parameters_to_forward() {
    if !crate::next::use_family("SQL") {
        return;
    }
    for (path, sql) in [
        (
            "mysql/a.sql",
            "CREATE FUNCTION f(a INT) RETURNS INT RETURN a;\nCREATE VIEW v\nAS\nSELECT f(a)\nFROM t;\n",
        ),
        (
            "postgresql/a.sql",
            "CREATE FUNCTION f(a int) RETURNS int LANGUAGE sql AS 'SELECT a';\nCREATE VIEW v\nAS\nSELECT f(a)\nFROM t;\n",
        ),
        (
            "duckdb/a.sql",
            "CREATE MACRO f(a) AS a + 1;\nCREATE VIEW v\nAS\nSELECT f(a)\nFROM t;\n",
        ),
        (
            "postgresql/a.sql",
            "CREATE FUNCTION f(a int) RETURNS int LANGUAGE sql AS 'SELECT a';\nCREATE TABLE v (\n  a int CHECK (f(a))\n);\n",
        ),
        // Here the grammar declares the view and the table.
        (
            "oracle/a.sql",
            "CREATE FUNCTION f(a INT) RETURN INT IS BEGIN RETURN a; END;\n/\nCREATE VIEW v AS SELECT f(a) FROM t;\n",
        ),
        (
            "oracle/a.sql",
            "CREATE FUNCTION f(a INT) RETURN INT IS BEGIN RETURN a; END;\n/\nCREATE TABLE v (a INT, CHECK (f(a) > 0));\n",
        ),
        (
            "cockroachdb/a.sql",
            "CREATE FUNCTION f(a int) RETURNS int LANGUAGE sql AS 'SELECT a';\nCREATE VIEW v AS SELECT f(a) FROM t;\n",
        ),
        (
            "a.sql",
            "CREATE FUNCTION pub.f(a INT) RETURNS INT LANGUAGE sql AS 'SELECT a';\nCREATE VIEW pub.v AS SELECT pub.f(a) FROM t;\n",
        ),
        (
            "mysql/a.sql",
            "CREATE FUNCTION f(a INT) RETURNS INT RETURN a;\nCREATE TRIGGER g AFTER INSERT ON t FOR EACH ROW SET @x = f(a);\n",
        ),
        (
            "mariadb/a.sql",
            "CREATE FUNCTION f(a INT) RETURNS INT RETURN a;\nCREATE TRIGGER g AFTER INSERT ON t FOR EACH ROW SET @x = f(a);\n",
        ),
        (
            "db2/a.sql",
            "CREATE FUNCTION f(a INT) RETURNS INT RETURN a + 1;\nCREATE TRIGGER g AFTER INSERT ON t FOR EACH ROW SET @x = f(a);\n",
        ),
    ] {
        let found = relations(path, sql);
        assert_eq!(found.len(), 1, "{sql}: {found:?}");
        assert!(found[0].starts_with("CALLS ") && found[0].contains("f exact"), "{found:?}");
    }
}

/// The rule above is only for what has no parameters: a routine still hands its
/// own on.
#[test]
fn a_function_forwards_its_parameter() {
    if !crate::next::use_family("SQL") {
        return;
    }
    let sql = "CREATE FUNCTION f(a INT) RETURNS INT RETURN a;\nCREATE FUNCTION g(a INT) RETURNS INT RETURN f(a);\n";
    let found = relations("mysql/a.sql", sql);
    for kind in ["CALLS", "DATA_FLOWS"] {
        let of = |r: &&String| r.starts_with(kind) && r.contains(":f ") && r.ends_with(" exact");
        assert_eq!(found.iter().filter(of).count(), 1, "{kind}: {found:?}");
    }
}
