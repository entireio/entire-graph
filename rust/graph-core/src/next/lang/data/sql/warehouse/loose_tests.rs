//! Statements with one token missing, doubled or misspelt, each beside the
//! valid form that it came from or that looks like it.
use super::super::postgresql::assert_rejects;
use super::super::SqlDialect::{self, *};

fn assert_accepts(dialect: SqlDialect, sql: &str) {
    let masked = super::super::prepare(sql.as_bytes(), dialect).masked;
    let text = String::from_utf8_lossy(&masked);
    assert!(super::super::clean_tree(&masked).is_some(), "{sql}: {text}");
}

fn check(cases: &[(SqlDialect, &str, &str)]) {
    for (dialect, broken, whole) in cases {
        assert_accepts(*dialect, whole);
        assert_rejects(*dialect, broken);
    }
}

#[test]
fn a_call_in_from_is_a_table_function_of_the_dialect() {
    check(&[
        (Trino, "SELECT * FROM f(a);", "SELECT * FROM TABLE(f(a));"),
        (
            Hive,
            "INSERT INTO a SELECT * FROM vaules (1);",
            "INSERT INTO a VALUES (1);",
        ),
        (
            Hive,
            "SELECT * FROM f(1);",
            "SELECT * FROM t('a'='true') ORDER BY b;",
        ),
    ]);
    assert_accepts(Databricks, "SELECT * FROM range(1);");
}

#[test]
fn a_list_of_column_names_needs_the_name_of_its_table() {
    check(&[
        (
            Databricks,
            "SELECT * FROM u AS (a, b);",
            "SELECT * FROM u AS t (a, b);",
        ),
        (
            Databricks,
            "SELECT * FROM (VALUES (1, 2)) AS t (a b);",
            "SELECT * FROM (VALUES (1, 2)) AS t (a, b);",
        ),
    ]);
    // A type of the user's own is fine where an object is made.
    assert_accepts(Trino, "CREATE TYPE a AS (b c);");
}

#[test]
fn create_reads_its_words_once_and_in_full() {
    check(&[
        (
            Snowflake,
            "CREATE REPLACE TABLE a (b INT);",
            "CREATE OR REPLACE TABLE a (b INT);",
        ),
        (
            Hive,
            "CREATE EXTERNAL EXTERNAL TABLE a (b INT);",
            "CREATE EXTERNAL TABLE a (b INT);",
        ),
        (
            Snowflake,
            "CREATE FILE a TYPE = CSV;",
            "CREATE FILE FORMAT a TYPE = CSV;",
        ),
        (
            Hive,
            "CREATE TABLE IF NOT a (b INT);",
            "CREATE TABLE IF NOT EXISTS a (b INT);",
        ),
        (
            Hive,
            "CREATE TABLE TABLE IF NOT EXISTS a (b INT);",
            "CREATE TABLE a (b INT);",
        ),
        (
            Snowflake,
            "CREATE INDEX i ON t USING f();",
            "CREATE INDEX i ON t (a);",
        ),
        (
            Trino,
            "CREATE FUNCTION f(a INT) RETURNS INT;",
            "CREATE FUNCTION f(a INT) RETURNS INT RETURN a;",
        ),
        (
            Redshift,
            "CREATE EXTERNAL TABLE a STORED AS parquet LOCATION 's3://a';",
            "CREATE EXTERNAL TABLE a STORED AS parquet LOCATION 's3://a' AS SELECT 1 FROM b;",
        ),
    ]);
}

#[test]
fn an_insert_names_its_target_in_full() {
    check(&[
        (
            Hive,
            "INSERT OVERWRITE a SELECT 1;",
            "INSERT OVERWRITE TABLE a SELECT 1;",
        ),
        (
            Databricks,
            "INSERT INTO a b SELECT 1;",
            "INSERT INTO a AS b SELECT 1;",
        ),
    ]);
    for sql in [
        "CREATE FLOW f AS INSERT INTO ONCE a BY NAME SELECT 1;",
        "CREATE FLOW f AS INSERT INTO once BY NAME SELECT 1;",
    ] {
        assert_accepts(Databricks, sql);
    }
}

#[test]
fn only_a_row_names_its_parts_without_as() {
    check(&[(
        Hive,
        "SELECT 1 FROM a JOIN b ON (a.c = b.c c);",
        "SELECT 1 FROM a JOIN b ON (a.c = b.c);",
    )]);
}

#[test]
fn an_argument_is_no_bare_query() {
    for dialect in [BigQuery, Redshift, Databricks, Hive, Trino] {
        check(&[(dialect, "SELECT f (SELECT 1);", "SELECT f((SELECT 1));")]);
        assert_accepts(dialect, "SELECT 1 WHERE EXISTS (SELECT 1);");
    }
    assert_accepts(Databricks, "INSERT INTO t REPLACE ON t.a = s.a (SELECT 1);");
    check(&[(
        Hive,
        "SELECT a. in (SELECT 1);",
        "SELECT a.b in (SELECT 1);",
    )]);
}

#[test]
fn arguments_and_numbers_need_commas_between_them() {
    check(&[
        (
            Trino,
            "SELECT a IN (1999 (1999 + 1));",
            "SELECT a IN (1999, (1999 + 1));",
        ),
        (
            Hive,
            "SELECT object('a' 1, 'b', 2);",
            "SELECT object('a', 1, 'b', 2);",
        ),
        (Snowflake, "SELECT a + .1e5 .9e2;", "SELECT a + .1e5;"),
        (
            Databricks,
            "SELECT concat(a FOR b);",
            "SELECT substring(a FROM 1 FOR 2);",
        ),
    ]);
}

#[test]
fn an_index_or_member_is_never_empty() {
    check(&[
        (
            Databricks,
            "SELECT f(a)['b'][] AS c;",
            "SELECT f(a)['b'][0] AS c;",
        ),
        (
            BigQuery,
            "SELECT * FROM TABLE(a.b.(c => 1));",
            "SELECT a.(b.c).d FROM t;",
        ),
    ]);
    assert_accepts(Databricks, "SELECT a[*], ARRAY[1];");
}

#[test]
fn a_question_mark_follows_a_value_only_in_a_cast() {
    check(&[
        (
            Databricks,
            "SELECT 1 FROM t WHERE a ? AND b = ?;",
            "SELECT 1 FROM t WHERE a = ? AND b = ?;",
        ),
        (
            Databricks,
            "SELECT ? LIKE ANY (?, ?) ?;",
            "SELECT a?::INT, a ?::INT;",
        ),
    ]);
}

#[test]
fn a_column_has_a_default_only_after_the_word() {
    check(&[
        (
            Databricks,
            "CREATE TABLE a (b INT -15);",
            "CREATE TABLE a (b INT DEFAULT -15);",
        ),
        (
            Redshift,
            "CREATE TABLE a (b TIMESTAMP GETDATE());",
            "CREATE TABLE a (b TIMESTAMP DEFAULT GETDATE());",
        ),
    ]);
}

#[test]
fn partition_columns_all_have_a_type_or_none() {
    check(&[(
        Hive,
        "CREATE TABLE a (b INT) PARTITIONED BY (year STRING, month);",
        "CREATE TABLE a (b INT) PARTITIONED BY (year STRING COMMENT 'c', month INT);",
    )]);
    // Athena, and CREATE TABLE AS
    for sql in [
        "CREATE TABLE a (b INT) PARTITIONED BY (bucket(16, b), c);",
        "CREATE TABLE a PARTITIONED BY (b, c) AS SELECT 1 b, 2 c;",
    ] {
        assert_accepts(Hive, sql);
    }
}

#[test]
fn a_table_option_is_read_in_full() {
    check(&[
        (
            Hive,
            "CREATE TABLE a (b INT) ROW DELIMITED FIELDS TERMINATED BY ',';",
            "CREATE TABLE a (b INT) ROW FORMAT DELIMITED FIELDS TERMINATED BY ',';",
        ),
        (
            Hive,
            "CREATE TABLE a (b INT) ROW FORMAT LINES TERMINATED BY ',';",
            "CREATE TABLE a (b INT) ROW FORMAT DELIMITED LINES TERMINATED BY ',';",
        ),
        (
            Hive,
            "CREATE TABLE a (b INT) ROW FORMAT DELIMITED FIELDS;",
            "CREATE TABLE a (b INT) ROW FORMAT SERDE 'c';",
        ),
        (
            Hive,
            "CREATE TABLE a (b INT) STORED 'c.Handler';",
            "CREATE TABLE a (b INT) STORED BY 'c.Handler';",
        ),
        (
            Hive,
            "CREATE TABLE a (b INT) STORED AS LOCATION 'c';",
            "CREATE TABLE a (b INT) STORED AS ORC LOCATION 'c';",
        ),
        (
            Hive,
            "CREATE TABLE a LIKE b ('c' = 'd');",
            "CREATE TABLE a LIKE b TBLPROPERTIES ('c' = 'd');",
        ),
        (
            Hive,
            "CREATE TABLE a (b INT) COMMENT 'c' LOCATION;",
            "CREATE TABLE a (b INT) COMMENT 'c' LOCATION 'd';",
        ),
        (
            Redshift,
            "CREATE TABLE a (b INT) INTERLEAVED (b);",
            "CREATE TABLE a (b INT) INTERLEAVED SORTKEY (b);",
        ),
        (
            Redshift,
            "CREATE TABLE a DISTSTYLE AS SELECT 1 b;",
            "CREATE TABLE a DISTSTYLE EVEN AS SELECT 1 b;",
        ),
        (
            Redshift,
            "CREATE VIEW a AS SELECT 1 b WITH NO SCHEMA;",
            "CREATE VIEW a AS SELECT 1 b WITH NO SCHEMA BINDING;",
        ),
        (
            Redshift,
            "CREATE DATABASE a FROM DATASHARE OF NAMESPACE 'b';",
            "CREATE DATABASE a FROM DATASHARE c OF NAMESPACE 'b';",
        ),
        (
            Hive,
            "SELECT TRANSFORM (a) USING 'b' AS c ROW FORMAT SERDE 'd' WITH;",
            "SELECT TRANSFORM (a) USING 'b' AS c ROW FORMAT SERDE 'd' FROM t;",
        ),
    ]);
    assert_accepts(Snowflake, "ALTER TASK a MODIFY AS SELECT 1;");
}

#[test]
fn alter_says_what_it_changes() {
    check(&[
        (
            Redshift,
            "ALTER USER a RENAME b;",
            "ALTER USER a RENAME TO b;",
        ),
        (
            Snowflake,
            "ALTER USER a 'b';",
            "ALTER USER a SET PASSWORD = 'b';",
        ),
        (
            BigQuery,
            "ALTER TABLE a ALTER COLUMN IF EXISTS b;",
            "ALTER TABLE a DROP COLUMN IF EXISTS b;",
        ),
    ]);
    assert_accepts(Hive, "ALTER USER MAPPING 'a' IN b TO c;");
}

#[test]
fn a_command_names_its_object() {
    check(&[
        (Snowflake, "SHOW FROM a;", "SHOW TABLES IN a;"),
        (
            Databricks,
            "EXPLAIN USING SELECT 1;",
            "EXPLAIN EXTENDED SELECT 1;",
        ),
        (
            Redshift,
            "GRANT CREATE USER TO ROLE;",
            "GRANT CREATE USER TO ROLE a;",
        ),
        (Hive, "DFS -ls ${system:a", "DFS -ls ${system:a}/b/*;"),
    ]);
    for sql in ["RESET SESSION a.b;", "RESET SESSION AUTHORIZATION;"] {
        assert_accepts(Trino, sql);
    }
}
