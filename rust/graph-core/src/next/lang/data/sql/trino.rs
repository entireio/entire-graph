//! Trino and Presto: names with up to three levels, connector properties,
//! lambdas, pattern matching and SQL routines.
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
    return_body: true,
    digit_names: true,
    metadata_tables: true,
    // Quoted names ignore case as well.
    fold: Fold::Lower,
    modifiers: &["TEMPORARY", "MATERIALIZED", "VECTOR"],
    kinds: &[("INDEX", "index")],
    objects: &["BRANCH", "CATALOG", "ROLE", "SCHEMA", "TYPE"],
    commands: &[
        "ANALYZE",
        "COMMENT",
        "COMMIT",
        "DEALLOCATE",
        "DENY",
        "DESC",
        "DESCRIBE",
        "DROP",
        "EXECUTE",
        "GRANT",
        "REFRESH",
        "RESET",
        "REVOKE",
        "ROLLBACK",
        "SHOW",
        "START",
        "USE",
    ],
    ..warehouse::BASE
};

#[test]
fn trino_tables_and_views() {
    warehouse::assert_reads(
        SqlDialect::Trino,
        &[
            (
                "CREATE TABLE IF NOT EXISTS \"hive\".\"Shop\".orders (id bigint NOT NULL COMMENT 'a\\', r row(a int, b varchar), LIKE hive.shop.base INCLUDING PROPERTIES) COMMENT 'x' WITH (format = 'ORC', partitioned_by = ARRAY['d']);",
                &["table hive.Shop.orders"],
                &["1 read hive.shop.base"],
            ),
            (
                "CREATE TABLE a (x, y) WITH (format = 'ORC') AS (SELECT 1, 2 FROM hive.\"SHOP\".orders) WITH NO DATA;\nCREATE OR REPLACE MATERIALIZED VIEW m GRACE PERIOD INTERVAL '1' HOUR SECURITY INVOKER AS TABLE hive.shop.orders;",
                &["table a", "view m"],
                &["1 read hive.shop.orders", "2 read hive.shop.orders"],
            ),
            (
                "CREATE VIEW hive.shop.v SECURITY DEFINER AS\nWITH RECURSIVE t(n) AS (VALUES (1) UNION ALL SELECT n + 1 FROM t), u AS (SELECT * FROM hive.shop.users)\nSELECT reduce(prices, 0e0, (s, x) -> s + x, s -> s), count(*) FILTER (WHERE n > 1), try_cast(x AS decimal(10, 2)) AT TIME ZONE 'UTC', o.r.a, U&'d\\0061t'\nFROM hive.shop.orders FOR VERSION AS OF 3 AS o CROSS JOIN UNNEST(o.prices, o.b) WITH ORDINALITY AS p (x, n) NATURAL JOIN u CROSS JOIN LATERAL (SELECT * FROM hive.shop.seen s WHERE s.id = o.id)\nWHERE o.a IS DISTINCT FROM 1 GROUP BY GROUPING SETS ((a), ()) OFFSET 2 ROWS FETCH FIRST 1 ROW ONLY;",
                &["view hive.shop.v"],
                &[
                    "2 read hive.shop.users",
                    "4 read hive.shop.orders",
                    "4 read hive.shop.seen",
                ],
            ),
            (
                "SELECT * FROM orders MATCH_RECOGNIZE (PARTITION BY c ORDER BY d MEASURES A.x AS x ONE ROW PER MATCH PATTERN (A B+ C?) DEFINE B AS B.x < PREV(B.x)) AS m;\nSELECT * FROM TABLE(topn(input => TABLE(users) PARTITION BY (id), n => 3));",
                &[],
                &["1 read orders", "2 read users"],
            ),
        ],
    );
}

#[test]
fn trino_routines_and_writes() {
    let sql = "CREATE FUNCTION hive.shop.doubled(x bigint) RETURNS bigint DETERMINISTIC RETURN x * 2;
CREATE OR REPLACE FUNCTION fib(n bigint) RETURNS bigint
BEGIN
  DECLARE a, b bigint DEFAULT 1;
  top: REPEAT
    SET a = doubled(a);
    IF a > 9 THEN LEAVE top; ELSEIF a = 1 THEN SET b = 2; ELSE ITERATE top; END IF;
    CASE a WHEN 1 THEN SET b = 1; ELSE SET b = 3; END CASE;
  UNTIL a > 5 END REPEAT;
  RETURN a;
END;
CREATE FUNCTION py(x bigint) RETURNS bigint LANGUAGE PYTHON WITH (handler = 'f') AS $$
def f(x): return fake(x)  # it's
$$;
INSERT INTO hive.shop.orders (id) VALUES (1), (2);
MERGE INTO hive.shop.orders o USING hive.shop.users u ON o.id = u.id WHEN MATCHED AND u.x THEN DELETE WHEN NOT MATCHED THEN INSERT (id) VALUES (u.id);
CALL system.create_empty_partition('a', ARRAY['x']);
EXPLAIN ANALYZE SELECT fib(3) FROM hive.shop.users;";
    warehouse::assert_reads(
        SqlDialect::Trino,
        &[(
            sql,
            &["function hive.shop.doubled", "function fib", "function py"],
            &[
                "15 write hive.shop.orders",
                "16 write hive.shop.orders",
                "16 read hive.shop.users",
                "18 read hive.shop.users",
            ],
        )],
    );
    let calls = warehouse::calls(&SPEC, sql);
    assert!(calls.contains("doubled(a)") && calls.contains("fib(3)"));
    assert!(!calls.contains("fake"));
}

#[test]
fn trino_grammar_forms() {
    warehouse::assert_reads(
        SqlDialect::Trino,
        &[
            ("WITH FUNCTION twice(x bigint) RETURNS bigint RETURN x * 2 FUNCTION f() RETURNS int BEGIN IF true THEN RETURN 1; END IF; END\nSELECT twice(a) FROM t;", &[], &["2 read t"]),
            ("WITH SESSION hive.a = 'b' WITH c AS (SELECT * FROM t) SELECT * FROM c;", &[], &["1 read t"]),
            ("INSERT INTO t @ audit SELECT * FROM u FOR VERSION BEFORE 3;\nDELETE FROM t @ audit WHERE a = 1;\nPREPARE q FROM SELECT * FROM v WHERE a = ?;", &[], &["1 write t", "1 read u", "2 write t", "3 read v"]),
            ("SELECT CASE a WHEN > 1 THEN 2 WHEN IS NULL THEN 3 END FROM t EXCEPT CORRESPONDING BY (a) SELECT a FROM u;", &[], &["1 read t", "1 read u"]),
            ("SELECT a, count(*) OVER (ORDER BY b ROWS CURRENT ROW PATTERN (A+ B*? ^C$) DEFINE A AS x > 1) FROM t;", &[], &["1 read t"]),
        ],
    );
}
