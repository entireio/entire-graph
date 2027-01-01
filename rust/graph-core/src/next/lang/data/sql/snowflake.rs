//! Snowflake: bare names in upper case, `$$` bodies in several languages,
//! Snowflake Scripting, and the streams and tasks beside tables and views.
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
    declared_name: Some(|text, _| warehouse::declared_name(&SPEC, text)),
    tables: Some(|src| warehouse::sites(&SPEC, src)),
    ..SqlRules::DEFAULT
};

pub(super) const SPEC: Spec = Spec {
    slash_comments: true,
    nested_comments: true,
    backslash: true,
    recursive: true,
    declare_section: true,
    identifier_clause: true,
    flow: true,
    trailing_commas: true,
    fold: Fold::Upper,
    modifiers: &[
        "TEMP",
        "TEMPORARY",
        "LOCAL",
        "GLOBAL",
        "VOLATILE",
        "TRANSIENT",
        "EXTERNAL",
        "SECURE",
        "RECURSIVE",
        "MATERIALIZED",
        "DYNAMIC",
        "HYBRID",
        "ICEBERG",
        "EVENT",
        "INTERACTIVE",
        "AGGREGATE",
        "DATA",
        "METRIC",
        "VERSIONED",
        "READ",
        "ONLY",
    ],
    // A stream holds the changed rows of one table and is read like a view. A
    // task or alert runs its statement when a schedule or condition fires.
    kinds: &[
        ("STREAM", "stream"),
        ("SEMANTIC", "semantic_view"),
        ("TASK", "task"),
        ("ALERT", "alert"),
        ("INDEX", "index"),
    ],
    objects: &[
        "ACCESS",
        "ACCOUNT",
        "AGENT",
        "AGGREGATION",
        "API",
        "APPLICATION",
        "AUTHENTICATION",
        "CATALOG",
        "COMPUTE",
        "CONNECTION",
        "CORTEX",
        "DATABASE",
        "DBT",
        "DCM",
        "DATASET",
        "FAILOVER",
        "FILE",
        "GIT",
        "IMAGE",
        "MANAGED",
        "MASKING",
        "MCP",
        "MODEL",
        "NETWORK",
        "NOTEBOOK",
        "NOTIFICATION",
        "ORGANIZATION",
        "PACKAGES",
        "PASSWORD",
        "PIPE",
        "PRIVACY",
        "PROJECTION",
        "REPLICATION",
        "RESOURCE",
        "ROLE",
        "ROW",
        "SCHEMA",
        "SECRET",
        "SECURITY",
        "SEQUENCE",
        "SERVICE",
        "SESSION",
        "SHARE",
        "SNOWFLAKE",
        "STAGE",
        "STORAGE",
        "STREAMLIT",
        "TAG",
        "USER",
        "VOLUME",
        "WAREHOUSE",
    ],
    commands: &[
        "ATTACH", "EXEC", "DROP", "UNDROP", "GRANT", "REVOKE", "COMMENT", "COMMIT", "ROLLBACK",
        "USE", "UNSET", "SHOW", "DESC", "DESCRIBE", "START", "EXECUTE", "PUT", "GET", "LIST", "LS",
        "REMOVE", "RM", "AWAIT", "CANCEL",
    ],
    ..warehouse::BASE
};

#[test]
fn snowflake_tables_and_views() {
    warehouse::assert_reads(
        SqlDialect::Snowflake,
        &[
            (
                "create or replace transient table db.shop.\"Orders\" (id number(38,0) autoincrement start 1 increment 1, d variant, constraint fk foreign key (id) references shop.users (id)) cluster by (id) data_retention_time_in_days = 1 comment = 'it\\'s; // x';",
                &["table db.shop.Orders"],
                &["1 foreign_key SHOP.USERS"],
            ),
            (
                "CREATE TABLE a CLONE orders AT (OFFSET => -60);\nCREATE TABLE b LIKE db..orders;\nCREATE TABLE c USING TEMPLATE (SELECT ARRAY_AGG(x) FROM TABLE(INFER_SCHEMA(LOCATION=>'@s', FILE_FORMAT=>'f')));\nCREATE TABLE d COPY GRANTS AS SELECT $1 x, t.$2 FROM @stage/path/f.csv.gz (FILE_FORMAT => 'f') t;\nCREATE DYNAMIC TABLE e TARGET_LAG = '1 minute' WAREHOUSE = w AS SELECT * EXCLUDE (x) FROM orders;\nCREATE EXTERNAL TABLE f (x VARCHAR AS (value:c1::varchar)) WITH LOCATION = @s/p/ FILE_FORMAT = (TYPE = PARQUET);",
                &["table a", "table b", "table c", "table d", "table e", "table f"],
                &["1 read ORDERS", "2 read DB.ORDERS", "5 read ORDERS"],
            ),
            (
                "CREATE SECURE VIEW v (a COMMENT 'x') COMMENT = 'y' AS\nSELECT o.d:items[0].sku::string, i.value:x, CASE WHEN a THEN 1 END // note\nFROM orders o SAMPLE (10), LATERAL FLATTEN(input => o.d:items) i, TABLE(FLATTEN(o.d)) f\nASOF JOIN quotes q MATCH_CONDITION (o.t >= q.t) ON o.id = q.id\nLEFT OUTER JOIN \"Users\" AS u ON u.id = o.id\nQUALIFY ROW_NUMBER() OVER (PARTITION BY o.id ORDER BY 1) = 1;",
                &["view v"],
                &["3 read ORDERS", "4 read QUOTES", "5 read Users"],
            ),
            (
                "CREATE MATERIALIZED VIEW m AS SELECT * FROM s PIVOT (SUM(a) FOR m IN ('x', 'y')) AS p (a, b) MINUS SELECT * FROM r START WITH a = 1 CONNECT BY PRIOR a = b;\nCREATE RECURSIVE VIEW w AS WITH t (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t) SELECT * FROM t;",
                &["view m", "view w"],
                &["1 read S", "1 read R"],
            ),
            (
                "CREATE SEMANTIC VIEW sv TABLES (o AS shop.orders PRIMARY KEY (id) WITH SYNONYMS ('a', 'b'), users) RELATIONSHIPS (o (id) REFERENCES users) METRICS (o.n AS COUNT(id));",
                &["semantic_view sv"],
                &["1 read SHOP.ORDERS", "1 read USERS"],
            ),
        ],
    );
}

#[test]
fn snowflake_routines_tasks_and_streams() {
    let sql = r#"CREATE OR REPLACE PROCEDURE helper(a NUMBER) RETURNS VARCHAR LANGUAGE SQL EXECUTE AS CALLER AS
$$
DECLARE
  n INT DEFAULT 0;
  c CURSOR FOR SELECT id FROM users;
BEGIN
  LET x := (SELECT MAX(id) FROM seen);
  n := x + area(2);
  DELETE FROM orders WHERE id = :a;
  FOR r IN c DO INSERT INTO log (id) SELECT r.id FROM orders; END FOR;
  IF (n > 1) THEN CALL other(1); ELSEIF (n = 0) THEN RETURN 'it''s'; END IF;
  RETURN TABLE(rs);
EXCEPTION
  WHEN OTHER THEN RAISE;
END;
$$;
CREATE FUNCTION area(r FLOAT) RETURNS FLOAT AS 'SELECT ''a'', pi() * r FROM shapes';
CREATE PROCEDURE bare() RETURNS INT LANGUAGE SQL AS BEGIN UPDATE orders SET id = 1 FROM users u WHERE u.id = 2; RETURN 1; END;
CREATE FUNCTION js(a VARIANT) RETURNS VARIANT LANGUAGE JAVASCRIPT AS $$ return fake("it's", `SELECT 1 FROM x`); $$;
CREATE PROCEDURE py() RETURNS STRING LANGUAGE PYTHON RUNTIME_VERSION = '3.11' PACKAGES = ('snowflake-snowpark-python') HANDLER = 'run' AS 'def run(s): return fake()';
CREATE STREAM changes ON TABLE shop.orders APPEND_ONLY = TRUE;
CREATE TASK nightly WAREHOUSE = w SCHEDULE = 'USING CRON 0 0 * * * UTC' WHEN SYSTEM$STREAM_HAS_DATA('changes') AS CALL helper(1);
CREATE TASK child AFTER nightly AS BEGIN INSERT INTO log SELECT * FROM changes; CALL helper(2); END;
CREATE ALERT late WAREHOUSE = w SCHEDULE = '1 minute' IF (EXISTS (SELECT 1 FROM orders)) THEN INSERT INTO log VALUES (1);
INSERT ALL WHEN a > 1 THEN INTO log (id) VALUES (a) ELSE INTO seen SELECT a FROM orders;
COPY INTO orders FROM (SELECT $1 FROM @stage) FILE_FORMAT = (TYPE = CSV);
COPY INTO @stage/out FROM orders;
CREATE PIPE p AUTO_INGEST = TRUE AS COPY INTO orders FROM @stage;
EXECUTE IMMEDIATE $$ BEGIN TRUNCATE TABLE log; END; $$;
DROP FUNCTION area(FLOAT);
"#;
    warehouse::assert_reads(
        SqlDialect::Snowflake,
        &[(
            sql,
            &[
                "function helper",
                "function area",
                "function bare",
                "function js",
                "function py",
                "stream changes",
                "task nightly",
                "task child",
                "alert late",
            ],
            &[
                "5 read USERS",
                "7 read SEEN",
                "9 write ORDERS",
                "10 write LOG",
                "10 read ORDERS",
                "17 read SHAPES",
                "18 write ORDERS",
                "18 read USERS",
                "21 read SHOP.ORDERS",
                "23 write LOG",
                "23 read CHANGES",
                "24 read ORDERS",
                "24 write LOG",
                "25 write LOG",
                "25 write SEEN",
                "25 read ORDERS",
                "26 write ORDERS",
                "27 read ORDERS",
                "28 write ORDERS",
                "29 write LOG",
            ],
        )],
    );
    let calls = warehouse::calls(&SPEC, sql);
    assert_eq!(calls.len(), sql.len());
    assert!(calls.contains("area(2)") && calls.contains("CALL other(1)"));
    assert!(calls.contains("CALL helper(2)") && calls.contains("pi()"));
    assert!(!calls.contains("fake") && !calls.contains("area(FLOAT)"));
}

#[test]
fn snowflake_names_fold_to_upper_case() {
    for (name, same) in [("orders", 1), ("\"ORDERS\"", 1), ("\"orders\"", 0)] {
        let sql = format!("CREATE TABLE Orders (x INT); CREATE VIEW v AS SELECT 1 FROM {name};");
        assert_eq!(
            super::table_edges("snowflake/a.sql", &sql).len(),
            same,
            "{name}"
        );
    }
}

#[test]
fn snowflake_grammar_forms() {
    warehouse::assert_reads(
        SqlDialect::Snowflake,
        &[
            ("DEFINE TABLE a (x INT);\nDEFINE VIEW v AS SELECT x FROM a;\nCREATE EVENT TABLE e;\nCREATE TASK k CLONE j;", &["table a", "view v", "table e", "task k"], &["2 read A"]),
            ("SHOW TABLES ->> SELECT \"name\" FROM $1 JOIN t ON TRUE ->> INSERT INTO u SELECT * FROM $1;", &[], &["1 read T", "1 write U"]),
            ("SELECT a:data:from::STRING FROM t DIRECTED JOIN u ON t.a = u.a LEFT DIRECTED JOIN v USING (a);", &[], &["1 read T", "1 read U", "1 read V"]),
            ("SELECT * FROM IDENTIFIER('shop.orders') JOIN IDENTIFIER($name);\nCOPY INTO t;\nBEGIN WORK NAME b;", &[], &["1 read SHOP.ORDERS", "2 write T"]),
            ("WITH p AS PROCEDURE (a INT) RETURNS INT LANGUAGE SQL AS $$ BEGIN DELETE FROM t; END; $$ CALL p(1);", &[], &["1 write T"]),
        ],
    );
}
