//! BigQuery (GoogleSQL): names in backticks that hold a whole path, dashes in
//! project names, literals in three quotes, scripts, routines and pipes.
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
    hash_comments: true,
    backslash: true,
    double_quoted_literals: true,
    triple_quotes: true,
    raw_literals: true,
    quoted_paths: true,
    correlated_paths: true,
    trailing_commas: true,
    joined_literals: true,
    fold: Fold::Exact,
    modifiers: &[
        "TEMP",
        "TEMPORARY",
        "EXTERNAL",
        "MATERIALIZED",
        "RECURSIVE",
        "SNAPSHOT",
        "AGGREGATE",
        "PUBLIC",
        "PRIVATE",
        "LIVE",
        "AI",
        "UNIQUE",
        "NULL_FILTERED",
        "SEARCH",
        "VECTOR",
    ],
    kinds: &[("INDEX", "index"), ("ROW", "policy")],
    objects: &[
        "SCHEMA",
        "MODEL",
        "CAPACITY",
        "RESERVATION",
        "ASSIGNMENT",
        "CONNECTION",
        "DATA",
        "PROPERTY",
        "CONSTANT",
        "DATABASE",
        "SEQUENCE",
        "DATA_POLICY",
        "LOCALITY",
        "PRIVILEGE",
    ],
    commands: &[
        "ABORT", "ANALYZE", "DEFINE", "DESC", "DESCRIBE", "GRAPH", "IMPORT", "MODULE", "RENAME",
        "RUN", "SHOW", "START", "DROP", "UNDROP", "GRANT", "REVOKE", "COMMIT", "ROLLBACK",
        "ASSERT", "EXECUTE", "RAISE", "BREAK", "LEAVE", "CONTINUE", "ITERATE",
    ],
    ..warehouse::BASE
};

#[test]
fn bigquery_tables_and_views() {
    warehouse::assert_reads(
        SqlDialect::BigQuery,
        &[
            (
                "CREATE OR REPLACE TABLE `my-proj.shop.orders` (id INT64 NOT NULL OPTIONS(description='the \\'id\\''), tags ARRAY<STRUCT<k STRING, v INT64>>, PRIMARY KEY (id) NOT ENFORCED, FOREIGN KEY (id) REFERENCES shop.users(id) NOT ENFORCED,)\nPARTITION BY RANGE_BUCKET(id, GENERATE_ARRAY(0, 9, 1)) CLUSTER BY id OPTIONS(labels=[('a', 'b')]);",
                &["table my-proj.shop.orders"],
                &["1 foreign_key shop.users"],
            ),
            (
                "CREATE TEMP TABLE a AS SELECT * EXCEPT (x) FROM my-proj-1.shop.orders;\nCREATE TABLE b CLONE shop.orders FOR SYSTEM_TIME AS OF CURRENT_TIMESTAMP();\nCREATE SNAPSHOT TABLE c CLONE shop.orders;\nCREATE TABLE d LIKE shop.orders;\nCREATE TABLE e COPY shop.orders;\nCREATE EXTERNAL TABLE f OPTIONS (format = \"CSV\", uris = ['gs://b/*.csv']);",
                &["table a", "table b", "table c", "table d", "table e", "table f"],
                &[
                    "1 read my-proj-1.shop.orders",
                    "2 read shop.orders",
                    "3 read shop.orders",
                    "4 read shop.orders",
                    "5 read shop.orders",
                ],
            ),
            (
                "CREATE VIEW v AS WITH o AS (SELECT * FROM shop.orders), users AS (SELECT * FROM shop.users)\nSELECT o.id, t.k, ARRAY(SELECT x FROM UNNEST([1, 2]) AS x WITH OFFSET AS offset ORDER BY offset), STRUCT<a INT64>(1).a\nFROM o JOIN users USING (id), o.tags AS t, UNNEST(o.tags) u LEFT JOIN `p.d.events_*` e ON e.id = o.id AND e.x IS NOT DISTINCT FROM 1\nWHERE o.id IN (SELECT id FROM shop.seen) QUALIFY ROW_NUMBER() OVER (PARTITION BY id ORDER BY k DESC) = 1;",
                &["view v"],
                &["1 read shop.orders", "1 read shop.users", "3 read p.d.events_*", "4 read shop.seen"],
            ),
            (
                "CREATE MATERIALIZED VIEW shop.m PARTITION BY d OPTIONS(enable_refresh=true) AS (SELECT d, COUNT(*) AS n, FROM shop.orders GROUP BY ALL);\nCREATE VIEW p AS FROM shop.orders |> WHERE id > 1 |> JOIN shop.users USING (id) |> AGGREGATE SUM(x) AS x GROUP BY id |> SELECT id, x;",
                &["view shop.m", "view p"],
                &["1 read shop.orders", "2 read shop.orders", "2 read shop.users"],
            ),
            (
                "CREATE SEARCH INDEX i ON shop.orders(ALL COLUMNS);\nCREATE ROW ACCESS POLICY p ON shop.orders GRANT TO ('user:a@b.c') FILTER USING (region = 'x');\nCREATE MODEL shop.m OPTIONS(model_type='x') AS SELECT * FROM shop.orders;\nSELECT * FROM ML.PREDICT(MODEL shop.m, TABLE shop.users);",
                &["index i", "policy p"],
                &["1 read shop.orders", "3 read shop.orders", "4 read shop.users"],
            ),
        ],
    );
}

#[test]
fn bigquery_literals_and_comments() {
    for literal in [
        "'''it's \"x\" ; '''",
        "\"\"\"say \"hi\" ; \"\"\"",
        r"r'\d;\''",
        r#"rb"\\;""#,
        r"'a\';'",
        r"'\\'",
        r#""it's; -- no""#,
    ] {
        warehouse::assert_reads(
            SqlDialect::BigQuery,
            &[(
                &format!("# it's a note\nCREATE VIEW v AS SELECT {literal} AS a FROM t; /* /* */"),
                &["view v"],
                &["2 read t"],
            )],
        );
    }
}

#[test]
fn bigquery_routines_and_scripts() {
    let sql = r#"CREATE TEMP FUNCTION doubled(x INT64) RETURNS INT64 AS (x * 2);
CREATE FUNCTION shop.total(k ANY TYPE) AS ((SELECT SUM(doubled(n)) FROM shop.orders WHERE id = k));
CREATE FUNCTION shop.js(x STRING) RETURNS STRING LANGUAGE js OPTIONS (library=['gs://a/b.js']) AS r"""
  if (x) { return "it's"; } helper(x); // FROM nowhere
""";
CREATE TABLE FUNCTION shop.recent(n INT64) AS SELECT * FROM shop.orders LIMIT n;
CREATE OR REPLACE PROCEDURE shop.refresh(IN day DATE, OUT n INT64) OPTIONS(strict_mode=false)
BEGIN
  DECLARE i INT64 DEFAULT 0;
  CREATE TEMP TABLE recent AS SELECT * FROM shop.orders;
  WHILE i < 3 DO
    IF EXISTS (SELECT 1 FROM shop.seen) THEN CALL shop.log(i); ELSE SET i = (SELECT MAX(id) FROM recent); END IF;
    SET i = i + 1;
  END WHILE;
  FOR r IN (SELECT id FROM shop.users) DO
    MERGE shop.stats s USING (SELECT 1 AS id) x ON s.id = x.id WHEN MATCHED AND x.id > 0 THEN UPDATE SET n = 1 WHEN NOT MATCHED THEN INSERT ROW;
  END FOR;
EXCEPTION WHEN ERROR THEN
  ROLLBACK TRANSACTION;
END;
DECLARE z INT64;
BEGIN INSERT shop.stats (id) VALUES (1), (2); END;
CALL `acme-x.shop.refresh`(CURRENT_DATE(), z);
DROP FUNCTION IF EXISTS shop.total;"#;
    warehouse::assert_reads(
        SqlDialect::BigQuery,
        &[(
            sql,
            &[
                "function doubled",
                "function shop.total",
                "function shop.js",
                "function shop.recent",
                "function shop.refresh",
            ],
            &[
                "2 read shop.orders",
                "6 read shop.orders",
                "10 read shop.orders",
                "12 read shop.seen",
                "15 read shop.users",
                "16 write shop.stats",
                "22 write shop.stats",
            ],
        )],
    );
    let calls = warehouse::calls(&SPEC, sql);
    assert_eq!(calls.len(), sql.len());
    assert!(calls.contains("doubled(n)") && calls.contains(" shop.log(i)"));
    assert!(calls.contains("`acme-x.shop.refresh`(CURRENT_DATE()"));
    assert!(!calls.contains("helper") && !calls.contains("nowhere"));
}

// A statement the reader cannot follow stays visible, so it is still an error.
#[test]
fn bigquery_mistakes_stay_visible() {
    for bad in [
        "CREATE VIEW v AS SELECT a FROM;",
        "CREATE TABLE t (a INT64;",
        "CREATE VIEW v AS SELECT 'open FROM t;",
        "CREATE PROCEDURE p() BEGIN SELECT 1;",
        "CREATE VIEW v AS SELECT a + FROM t;",
    ] {
        let p = super::prepare(bad.as_bytes(), SqlDialect::BigQuery);
        assert!(clean_tree(&p.masked).is_none(), "{bad}");
    }
    for valid in ["CREATE VIEW v AS SELECT a, FROM t;", "SELECT 1"] {
        let p = super::prepare(valid.as_bytes(), SqlDialect::BigQuery);
        assert!(p.masked.trim_ascii().is_empty(), "{valid}");
    }
}

#[test]
fn bigquery_grammar_forms() {
    warehouse::assert_reads(
        SqlDialect::BigQuery,
        &[
            ("SELECT a FROM t FULL OUTER UNION ALL BY NAME ON (a) SELECT a FROM u EXCEPT DISTINCT STRICT CORRESPONDING BY (a) SELECT a FROM v;", &[], &["1 read t", "1 read u", "1 read v"]),
            ("SELECT @{hint=1} a + ? FROM t @{FORCE_INDEX=i} JOIN @{x=1} u USING (a) GROUP @{y=2} BY a;", &[], &["1 read t", "1 read u"]),
            ("WITH a AS (SELECT 1 FROM t),\nSELECT WITH DIFFERENTIAL_PRIVACY OPTIONS (epsilon = 1) b, 1. FROM a;", &[], &["1 read t"]),
            ("FROM t |> UNION ALL (FROM u), (FROM v) |> TEE (|> SELECT a |> CREATE TABLE w) |> IF a THEN (|> WHERE b) ELSE (|> DISTINCT) |> INSERT INTO x;", &["table w"], &["1 read t", "1 read u", "1 read v", "1 write x"]),
            ("SELECT g.a FROM GRAPH_TABLE(finance MATCH (a)-[e]->{1,3}(b) RETURN a.id) AS g JOIN t ON TRUE;", &[], &["1 read t"]),
            ("CLONE DATA INTO t FROM u WHERE a = 1 UNION ALL v;", &[], &["1 write t", "1 read u", "1 read v"]),
        ],
    );
}
