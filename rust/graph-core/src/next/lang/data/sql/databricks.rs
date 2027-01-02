//! Databricks and Spark: names in backticks with up to three levels, Delta
//! clauses, pipeline datasets, lateral views and SQL routines.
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
    name: Some(|text| warehouse::name_in_pipeline(&SPEC, text)),
    declared_name: Some(|text, _| warehouse::declared_name(&SPEC, text)),
    tables: Some(|src| warehouse::sites(&SPEC, src)),
    ..SqlRules::DEFAULT
};

pub(super) const SPEC: Spec = Spec {
    return_body: true,
    nested_comments: true,
    backslash: true,
    double_quoted_literals: true,
    raw_literals: true,
    live_schema: true,
    identifier_clause: true,
    digit_names: true,
    literal_names: true,
    bare_tables: true,
    transform: true,
    joined_literals: true,
    fold: Fold::Lower,
    modifiers: &[
        "TEMP",
        "TEMPORARY",
        "GLOBAL",
        "EXTERNAL",
        "MATERIALIZED",
        "STREAMING",
        "LIVE",
        "REFRESH",
        "PRIVATE",
        "BLOOMFILTER",
    ],
    kinds: &[("INDEX", "index")],
    objects: &[
        "CATALOG",
        "CONNECTION",
        "DATABASE",
        "WIDGET",
        "FLOW",
        "FOREIGN",
        "GROUP",
        "LOCATION",
        "NAMESPACE",
        "POLICY",
        "RECIPIENT",
        "ROLE",
        "SCHEMA",
        "SERVER",
        "SHARE",
        "STORAGE",
        "VOLUME",
    ],
    commands: &[
        "ADD",
        "ANALYZE",
        "APPLY",
        "CLEAR",
        "COMMENT",
        "COMMIT",
        "CONSTRAINT",
        "CONVERT",
        "UNSET",
        "DENY",
        "DESC",
        "DESCRIBE",
        "DFS",
        "DROP",
        "EXECUTE",
        "FSCK",
        "GENERATE",
        "GET",
        "GRANT",
        "IMPORT",
        "LIST",
        "LOCK",
        "MSCK",
        "OPTIMIZE",
        "PUT",
        "REFRESH",
        "REMOVE",
        "REORG",
        "REPAIR",
        "RESET",
        "RESTORE",
        "REVOKE",
        "ROLLBACK",
        "SHOW",
        "SOURCE",
        "START",
        "SYNC",
        "UNCACHE",
        "UNDROP",
        "UNLOCK",
        "USE",
        "VACUUM",
    ],
    ..warehouse::BASE
};

#[test]
fn databricks_tables_and_views() {
    warehouse::assert_reads(
        SqlDialect::Databricks,
        &[
            (
                "CREATE TABLE IF NOT EXISTS `my-cat`.shop.Orders (id BIGINT GENERATED ALWAYS AS IDENTITY, items ARRAY<STRUCT<sku: STRING COMMENT \"it's\", price: DOUBLE>>, CONSTRAINT fk FOREIGN KEY (id) REFERENCES shop.users) USING DELTA PARTITIONED BY (id) CLUSTER BY (id) TBLPROPERTIES ('a' = 'b') COMMENT 'x' LOCATION 's3://b/x';",
                &["table my-cat.shop.Orders"],
                &["1 foreign_key shop.users"],
            ),
            (
                "CREATE OR REPLACE TABLE a USING delta AS SELECT * EXCEPT (x) FROM shop.orders VERSION AS OF 3 o;\nREPLACE TABLE b SHALLOW CLONE shop.orders;\nCREATE TABLE c LIKE shop.orders;\nCREATE TABLE d SELECT raw:a.b[0]::int FROM json.`/mnt/it's.json`;\nCREATE OR REFRESH STREAMING TABLE e AS SELECT * FROM STREAM(live.Orders);",
                &["table a", "table b", "table c", "table d", "table e"],
                &[
                    "1 read shop.orders",
                    "2 read shop.orders",
                    "3 read shop.orders",
                    "4 read json./mnt/it's.json",
                    "5 read orders",
                ],
            ),
            (
                "CREATE OR REPLACE GLOBAL TEMPORARY VIEW v (a COMMENT 'x') TBLPROPERTIES ('k'='v') AS\nSELECT id, transform(xs, x -> x + 1), map('a', 1)['a'] FROM shop.orders LATERAL VIEW OUTER explode(items) t AS item LATERAL VIEW posexplode(xs) p AS i, x\nLEFT ANTI JOIN shop.seen TABLESAMPLE (10 PERCENT) s ON s.id = id\nPIVOT (sum(a) FOR b IN (1, 2)) CLUSTER BY id;",
                &["view v"],
                &["2 read shop.orders", "3 read shop.seen"],
            ),
            (
                "CREATE TEMP VIEW csv USING CSV OPTIONS (path '/x');\nCREATE MATERIALIZED VIEW m SCHEDULE EVERY 1 HOUR AS FROM shop.orders SELECT id WHERE id > r'\\d';\nCREATE VIEW k WITH METRICS LANGUAGE YAML AS $$ source: it's $$;",
                &["view csv", "view m", "view k"],
                &["2 read shop.orders"],
            ),
        ],
    );
}

#[test]
fn databricks_routines_and_writes() {
    let sql = r#"CREATE OR REPLACE FUNCTION doubled(x DOUBLE DEFAULT 1) RETURNS DOUBLE COMMENT 'it\'s' DETERMINISTIC RETURN x * 2;
CREATE FUNCTION recent(n INT) RETURNS TABLE (id INT) RETURN SELECT id FROM shop.orders WHERE doubled(id) > n;
CREATE FUNCTION py(s STRING) RETURNS STRING LANGUAGE PYTHON AS $$ return fake(s) $$;
CREATE TEMPORARY FUNCTION jar AS 'com.example.Fake' USING JAR '/x.jar';
CREATE PROCEDURE shop.run(IN a INT) LANGUAGE SQL SQL SECURITY INVOKER AS BEGIN
  DECLARE n INT DEFAULT 0;
  DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN SET n = 1; END;
  FOR r AS SELECT id FROM shop.users DO
    MERGE INTO shop.stats AS t USING shop.orders AS s ON t.id = s.id WHEN MATCHED THEN UPDATE SET * WHEN NOT MATCHED THEN INSERT *;
  END FOR;
  lbl: WHILE n < 3 DO SET n = doubled(n); END WHILE lbl;
END;
INSERT OVERWRITE TABLE shop.stats PARTITION (d = '1') SELECT * FROM shop.orders;
INSERT INTO shop.stats REPLACE WHERE d = 1 SELECT 1;
CACHE TABLE c AS SELECT * FROM shop.orders;
OPTIMIZE shop.orders ZORDER BY (id);
SET spark.sql.shuffle.partitions = 5;
CALL shop.run(1);
"#;
    warehouse::assert_reads(
        SqlDialect::Databricks,
        &[(
            sql,
            &[
                "function doubled",
                "function recent",
                "function py",
                "function jar",
                "function shop.run",
            ],
            &[
                "2 read shop.orders",
                "8 read shop.users",
                "9 write shop.stats",
                "9 read shop.orders",
                "13 write shop.stats",
                "13 read shop.orders",
                "14 write shop.stats",
                "15 read shop.orders",
            ],
        )],
    );
    let calls = warehouse::calls(&SPEC, sql);
    assert!(calls.contains("doubled(id)") && calls.contains("CALL shop.run(1)"));
    assert!(!calls.contains("fake"));
}

#[test]
fn databricks_grammar_forms() {
    warehouse::assert_reads(
        SqlDialect::Databricks,
        &[
            ("-- Databricks notebook source\nSELECT * FROM t\n\n-- COMMAND ----------\n\nSELECT * FROM u", &[], &["2 read t", "6 read u"]),
            ("FROM t JOIN u ON t.a = u.a INSERT INTO v SELECT b INSERT OVERWRITE w SELECT c;", &[], &["1 read t", "1 read u", "1 write v", "1 write w"]),
            ("CREATE TABLE IDENTIFIER('main.a') (x INT);\nSELECT * FROM IDENTIFIER('main').b, IDENTIFIER(:c);", &["table main.a"], &["2 read main.b"]),
            ("SELECT * FROM t@v5 SYSTEM_VERSION AS OF 3 JOIN STREAM u WATERMARK ts DELAY OF INTERVAL 1 MINUTE AS x JOIN v APPROX NEAREST 2 BY DISTANCE a - b;", &[], &["1 read t", "1 read u", "1 read v"]),
            ("WITH RECURSIVE r (n) MAX RECURSION LEVEL 9 AS (SELECT 1 UNION ALL SELECT n + 1 FROM r), c (x) MATERIALIZED (SELECT 1 FROM t) SELECT * FROM r, c AS d (y);", &[], &["1 read t"]),
            ("SELECT TRANSFORM (a) USING 'cat' AS (b) FROM t;\nFROM u MAP a, b USING 'cat' REDUCE c USING 'wc';", &[], &["1 read t", "2 read u"]),
            ("CREATE FLOW f AS AUTO CDC ONCE INTO t FROM STREAM(u) KEYS (id) SEQUENCE BY n;\nCREATE FLOW g AS INSERT ONCE INTO v BY NAME SELECT * FROM STREAM w;", &[], &["1 write t", "1 read u", "2 write v", "2 read w"]),
            ("SELECT * FROM VALUES now(), now() AS t (a);\nSELECT * FROM (DESCRIBE HISTORY t);\nSET;", &[], &[]),
        ],
    );
}
