use super::*;
use SqlDialect::*;

const ALL: [SqlDialect; 9] = [
    Generic, PostgreSql, Redshift, Snowflake, BigQuery, Databricks, Trino, Hive, MySql,
];

fn called(sql: &str, dialect: SqlDialect) -> bool {
    let mut code = sql.as_bytes().to_vec();
    drop_lists(&mut code, sql.as_bytes(), dialect);
    assert_eq!(code.len(), sql.len());
    let text = String::from_utf8(code).expect("UTF-8");
    let rules = names::Rules::of(dialect);
    names::sites(&text, &rules).iter().any(|p| p.last() == "f")
}

#[test]
fn lists_of_columns_call_nothing() {
    for dialect in ALL {
        for sql in [
            "WITH f (a) AS (SELECT 1) SELECT a FROM f;",
            "WITH g AS (SELECT 1), f (a) AS MATERIALIZED (SELECT 2) SELECT 1 FROM f;",
            "SELECT 1 FROM (SELECT 1) AS f (a);",
            "SELECT 1 FROM (SELECT 1) f (a);",
            "SELECT 1 FROM t AS f (a);",
            "SELECT 1 FROM t JOIN hr.u f (a) ON true;",
            "CREATE UNIQUE INDEX i ON f (id);",
            "CREATE INDEX i ON ONLY hr.f (id);",
            "INSERT INTO hr.f (a) VALUES (1);",
            "CREATE TABLE IF NOT EXISTS f (a int);",
            "CREATE VIEW f (a) AS SELECT 1;",
            "CREATE TABLE z (a int REFERENCES f (id), FOREIGN KEY (a) REFERENCES hr.f (id));",
            "COPY f (a) FROM stdin;",
            "CREATE TYPE f (input = x);",
            "SELECT a::f(3);",
            "CREATE AGGREGATE f (int) (sfunc = g);",
        ] {
            assert!(!called(sql, dialect), "{dialect:?} {sql}");
        }
    }
}

#[test]
fn ddl_names_a_routine_without_calling_it() {
    for dialect in ALL
        .into_iter()
        .chain([ClickHouse, DuckDb, Db2, Teradata, CockroachDb])
    {
        for sql in [
            "DROP FUNCTION IF EXISTS f (int);",
            "DROP FUNCTION g(int), hr.f (int);",
            "COMMENT ON FUNCTION f (int) IS 'x';",
            "GRANT EXECUTE ON FUNCTION f (int) TO x;",
            "ALTER FUNCTION hr.f (int) OWNER TO x;",
            "ALTER EXTENSION e ADD FUNCTION f (int);",
            "ANALYZE f (a);",
            "VACUUM (FULL) t, f (a);",
            "CREATE PUBLICATION p FOR TABLE t, f (a);",
            "BEGIN DROP FUNCTION f (int); END;",
            "BEGIN IF a = 0 THEN DROP FUNCTION f (int); END IF; END;",
        ] {
            assert!(!called(sql, dialect), "{dialect:?} {sql}");
        }
    }
}

#[test]
fn calls_near_such_lists_stay() {
    for dialect in
        ALL.into_iter()
            .chain([ClickHouse, DuckDb, Db2, Teradata, CockroachDb, SqlServer])
    {
        for sql in [
            "SELECT f (1);",
            "SELECT 1 FROM f(1);",
            "SELECT 1 FROM t JOIN f(1) ON true;",
            "SELECT 1 FROM t, LATERAL f(1) AS g (a);",
            "CREATE TRIGGER x AFTER INSERT ON t FOR EACH ROW EXECUTE FUNCTION f();",
            "CREATE INDEX i ON t (f(a));",
            "CREATE INDEX i ON t (a) WHERE f(a) = 1;",
            "ALTER TABLE t ADD COLUMN a int DEFAULT f(1);",
            "CREATE TABLE z (a int DEFAULT f(1), b int CHECK (f(b) > 1));",
            "INSERT INTO t (a) VALUES (f(1));",
            "SELECT 1 FROM t JOIN u ON f(t.a) = 1;",
            "DELETE FROM t USING f(1) g;",
            "SELECT DISTINCT ON (a) f(b) FROM t;",
            "ANALYZE SELECT f(1);",
            "WITH g (a) AS (SELECT f(1)) SELECT 1 FROM g;",
            "CREATE TEMPORARY MACRO m (x int) f(x);",
            "SELECT 1 FROM t LATERAL VIEW f(a) g AS b;",
            "DROP TABLE #t SELECT f(1);",
            "SELECT 1 FROM t WHERE f(1) = 1;",
            "SELECT 1 FROM   JOIN f(1) ON true;",
            "SELECT 1 FROM t JOIN   ON f(1) = 1;",
        ] {
            assert!(called(sql, dialect), "{dialect:?} {sql}");
        }
    }
}

#[test]
fn a_body_that_is_one_call_calls() {
    for (sql, code) in [
        (
            "CREATE FUNCTION g() RETURNS INT AS $$ f() $$;",
            "CREATE FUNCTION g() RETURNS INT AS    f()   ;",
        ),
        (
            "CREATE FUNCTION g() RETURNS INT AS 'hr.f(1)';",
            "CREATE FUNCTION g() RETURNS INT AS  hr.f(1) ;",
        ),
    ] {
        let mut code = code.as_bytes().to_vec();
        drop_lists(&mut code, sql.as_bytes(), Snowflake);
        let text = String::from_utf8(code).expect("UTF-8");
        let sites = names::sites(&text, &names::Rules::of(Snowflake));
        assert!(sites.iter().any(|p| p.last() == "f"), "{sql}");
    }
}

#[test]
fn brackets_on_one_line_take_work_that_grows_with_it() {
    for piece in ["[ ", "[", "[a] ", "[\n", "\" ", "a[ ", "/* "] {
        assert_linear(piece, 6, |text| {
            tokens(text.as_bytes());
        });
    }
}

/// The same brackets as when the end of each is searched for anew.
#[test]
fn a_bracket_closes_on_its_line() {
    for text in texts(&["[", "]", "a", " ", ".", "\n"], 6) {
        let src = text.as_bytes();
        let found = tokens(src).spans;
        for (i, span) in found.iter().enumerate() {
            let before = i.checked_sub(1).map(|b| &found[b]);
            let name = before.is_none_or(|b| b.end < span.start || src[b.end - 1] == b'.');
            if src[span.start] != b'[' || !name {
                continue;
            }
            let rest = &src[span.start..];
            let end = rest.iter().position(|c| matches!(c, b']' | b'\n'));
            let len = end.filter(|&i| rest[i] == b']').map_or(1, |i| i + 1);
            assert_eq!(span.len(), len, "{text:?} at {}", span.start);
        }
    }
}
