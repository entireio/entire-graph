//! Hive: storage clauses, FROM before INSERT, lateral views, macros, scheduled
//! queries and functions that name a Java class.
use super::dialects::Pipeline;
use super::warehouse::{self, Fold, Spec};
use super::*;

pub(super) const PIPELINE: Pipeline = warehouse::pipeline(&BaseRules {
    inline_data: |_, _| {},
    routines: |view| warehouse::declarations(&SPEC, view),
    calls: |src| warehouse::calls(&SPEC, src),
});

pub(super) const RULES: SqlRules = SqlRules {
    scan: Some(|src, mode| warehouse::scan(&SPEC, src, mode)),
    tables: Some(|src| warehouse::sites(&SPEC, src)),
    ..SqlRules::DEFAULT
};

pub(super) const SPEC: Spec = Spec {
    table_calls: false,
    backslash: true,
    double_quoted_literals: true,
    nested_comments: true,
    declare_section: true,
    digit_names: true,
    literal_names: true,
    bare_tables: true,
    transform: true,
    procedural: true,
    joined_literals: true,
    fold: Fold::Lower,
    modifiers: &[
        "TEMPORARY",
        "TRANSACTIONAL",
        "EXTERNAL",
        "MANAGED",
        "MATERIALIZED",
        "LOCAL",
        "SET",
        "MULTISET",
        "VOLATILE",
        "UNIQUE",
    ],
    kinds: &[("INDEX", "index"), ("SCHEDULED", "scheduled_query")],
    // TRIGGER here moves or kills queries in a resource plan.
    objects: &[
        "APPLICATION",
        "CATALOG",
        "CONNECTOR",
        "DATABASE",
        "DATACONNECTOR",
        "GROUP",
        "POOL",
        "REMOTE",
        "RESOURCE",
        "ROLE",
        "BRANCH",
        "TAG",
        "SCHEMA",
        "TRIGGER",
        "USER",
    ],
    commands: &[
        "ABORT",
        "ADD",
        "ALLOCATE",
        "ASSOCIATE",
        "CMP",
        "COLLECT",
        "COPY",
        "INCLUDE",
        "MAP",
        "QUIT",
        "SUMMARY",
        "ANALYZE",
        "COMMENT",
        "COMMIT",
        "COMPILE",
        "DELETE",
        "DESC",
        "DESCRIBE",
        "DFS",
        "DISABLE",
        "DROP",
        "ENABLE",
        "EXECUTE",
        "GRANT",
        "IMPORT",
        "KILL",
        "LIST",
        "LOCK",
        "MSCK",
        "RELOAD",
        "REPL",
        "RESET",
        "REVOKE",
        "ROLLBACK",
        "SHOW",
        "SOURCE",
        "START",
        "UNLOCK",
        "USE",
    ],
    ..warehouse::BASE
};

#[test]
fn hive_tables_and_views() {
    warehouse::assert_reads(
        SqlDialect::Hive,
        &[
            (
                "set hive.exec.dynamic.partition=true;\nCREATE EXTERNAL TABLE IF NOT EXISTS ${db}.Orders (id BIGINT COMMENT \"it's\", skus ARRAY<STRING>, m MAP<STRING,ARRAY<INT>>)\nCOMMENT 'x' PARTITIONED BY (day STRING) CLUSTERED BY (id) SORTED BY (id ASC) INTO 4 BUCKETS\nROW FORMAT DELIMITED FIELDS TERMINATED BY '\\;' STORED AS INPUTFORMAT 'a' OUTPUTFORMAT 'b' LOCATION '/x' TBLPROPERTIES (\"a\"=\"b\");",
                &["table ${db}.Orders"],
                &[],
            ),
            (
                "CREATE TABLE a STORED AS ORC AS SELECT * FROM shop.orders;\nCREATE TABLE b LIKE `shop`.`orders` STORED AS ORC;\nCREATE TABLE c LIKE FILE ORC '/x';\nCREATE TABLE d (id INT, CONSTRAINT k FOREIGN KEY (id) REFERENCES users(id) DISABLE NOVALIDATE);",
                &["table a", "table b", "table c", "table d"],
                &["1 read shop.orders", "2 read shop.orders", "4 foreign_key users"],
            ),
            (
                "CREATE VIEW IF NOT EXISTS v (id COMMENT 'x') PARTITIONED ON (day) AS SELECT id, sku FROM shop.orders o LATERAL VIEW OUTER explode(skus) t AS sku LEFT SEMI JOIN users u ON (o.id = u.id) DISTRIBUTE BY id SORT BY id;\nCREATE MATERIALIZED VIEW m DISABLE REWRITE STORED AS ORC AS SELECT 1 FROM users;",
                &["view v", "view m"],
                &["1 read shop.orders", "1 read users", "2 read users"],
            ),
            (
                "FROM (SELECT id, day FROM shop.orders) o\nINSERT OVERWRITE TABLE a PARTITION (day) SELECT id, day WHERE id > 1\nINSERT INTO TABLE b SELECT id GROUP BY id\nINSERT OVERWRITE LOCAL DIRECTORY '/x' ROW FORMAT DELIMITED SELECT TRANSFORM(id) USING 'cat' AS (x);\nLOAD DATA LOCAL INPATH '/x' OVERWRITE INTO TABLE a PARTITION (day='1');\nWITH q AS (SELECT * FROM users) INSERT INTO b SELECT * FROM q;",
                &[],
                &[
                    "1 read shop.orders",
                    "2 write a",
                    "3 write b",
                    "5 write a",
                    "6 read users",
                    "6 write b",
                ],
            ),
        ],
    );
}

#[test]
fn hive_routines() {
    let sql = "CREATE TEMPORARY MACRO plus_one(x INT) x + 1;
CREATE TEMPORARY MACRO twice(x INT) plus_one(x) * 2;
CREATE FUNCTION shop.clean AS 'com.example.Clean' USING JAR 'hdfs:///x.jar';
CREATE SCHEDULED QUERY nightly CRON '0 0 * * *' AS INSERT INTO log SELECT twice(id) FROM shop.orders;
DROP TEMPORARY MACRO IF EXISTS plus_one;";
    warehouse::assert_reads(
        SqlDialect::Hive,
        &[(
            sql,
            &[
                "function plus_one",
                "function twice",
                "function shop.clean",
                "scheduled_query nightly",
            ],
            &["4 write log", "4 read shop.orders"],
        )],
    );
    assert!(warehouse::calls(&SPEC, sql).contains("plus_one(x) * 2"));
}

#[test]
fn hive_procedural_sql() {
    warehouse::assert_reads(
        SqlDialect::Hive,
        &[
            ("CREATE OR REPLACE PROCEDURE p (a IN INT, b OUT STRING) IS\n  n INT := 0;\n  CURSOR c IS SELECT id FROM t;\nBEGIN\n  n = n + 1;\n  FOR r IN (SELECT id FROM u) LOOP\n    PRINT r.id;\n    q(r.id);\n  END LOOP;\n  INSERT INTO v SELECT * FROM t;\nEXCEPTION WHEN OTHERS THEN\n  NULL;\nEND;\nEXEC p(1, s);", &["function p"], &["3 read t", "6 read u", "10 write v", "10 read t"]),
            ("FUNCTION f(a INT) RETURN INT AS\n  b INT;\nBEGIN\n  RETURN a;\nEND;\nREPLACE PROC g BEGIN\n  DECLARE EXIT HANDLER FOR SQLEXCEPTION\n    DELETE FROM t;\n  EXEC f(1);\nEND;", &["function f", "function g"], &["8 write t"]),
            ("CREATE PACKAGE k AS\n  n INT := 0;\n  PROCEDURE p(a INT);\nEND;\nCREATE PACKAGE BODY k AS\n  PROCEDURE p(a INT) IS BEGIN DELETE FROM t; END;\nEND k;\nPACKAGE z AS n INT; END;", &["module k", "function k.p", "module k", "function k.p", "module z"], &["6 write t"]),
        ],
    );
}

#[test]
fn hive_grammar_forms() {
    warehouse::assert_reads(
        SqlDialect::Hive,
        &[
            ("SELECT a.x FROM UNIQUEJOIN PRESERVE t a (a.x), u b (b.x);\nFROM (FROM t MAP t.a USING 'cat' AS b) m REDUCE m.b USING 'wc' AS n;", &[], &["1 read t", "1 read u", "2 read t"]),
            ("CREATE TABLE 2020_sales STORED BY 'x';\nCREATE TABLE \"a/b\" (x INT);\nPREPARE q FROM SELECT * FROM t WHERE a = ?;\nDELETE JAR a.jar;", &["table 2020_sales", "table a/b"], &["3 read t"]),
            ("/* a /* b */ FROM x */ SELECT 1 FROM t;", &[], &["1 read t"]),
        ],
    );
}

/// HPL/SQL takes the options of Teradata's tables, in any order.
#[test]
fn hplsql_reads_what_it_takes_from_teradata() {
    warehouse::assert_reads(
        SqlDialect::Hive,
        &[
            (
                "CREATE SET VOLATILE TABLE a, NO LOG, NO FALLBACK AS (SELECT b, MAX(c) AS c FROM t GROUP BY 1) WITH DATA PRIMARY INDEX (b, c)\n  ON COMMIT PRESERVE ROWS;",
                &["table a"],
                &["1 read t"],
            ),
            (
                "CREATE TABLE a, NO FALLBACK AS (SELECT b FROM t);\nCREATE VOLATILE TABLE d AS (SELECT b FROM u) ON COMMIT DELETE ROWS UNIQUE PRIMARY INDEX (b);",
                &["table a", "table d"],
                &["1 read t", "2 read u"],
            ),
            ("SET CURRENT SCHEMA = default;\nSET SCHEMA 'a' || 'b';", &[], &[]),
        ],
    );
    for sql in [
        "CREATE VOLATILE TABLE a AS (SELECT b FROM t) WITH DATA PRIMARY INDEX;",
        "CREATE VOLATILE TABLE a AS (SELECT b FROM t) WITH DATA PRIMARY (b);",
        "CREATE VOLATILE TABLE a AS (SELECT b FROM t) WITH DATA PRIMARY INDEX (b,);",
        "CREATE VOLATILE TABLE a AS (SELECT b FROM t) WITH DATA ON COMMIT ROWS;",
        "CREATE VOLATILE TABLE a AS (SELECT b FROM t) WITH DATA ON PRESERVE ROWS;",
        "SET CURRENT SCHEMA SCHEMA = a;",
        "SET CURRENT a = b;",
    ] {
        super::postgresql::assert_rejects(SqlDialect::Hive, sql);
    }
}
