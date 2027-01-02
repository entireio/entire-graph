//! What a mistake costs, what an edit breaks, and names per dialect.
use super::{assert_reads, uses, SqlDialect};

const ALL: [SqlDialect; 6] = [
    SqlDialect::BigQuery,
    SqlDialect::Snowflake,
    SqlDialect::Redshift,
    SqlDialect::Databricks,
    SqlDialect::Hive,
    SqlDialect::Trino,
];

/// Each file must report a diagnostic and still yield these facts.
fn assert_flagged(dialect: SqlDialect, cases: &[(&str, &[&str], &[&str])]) {
    for (sql, declared, used) in cases {
        let p = super::super::prepare(sql.as_bytes(), dialect);
        assert!(super::super::clean_tree(&p.masked).is_none(), "{sql}");
        assert_eq!(p.masked.len(), sql.len());
        let found: Vec<_> = p
            .ddl
            .iter()
            .map(|e| format!("{} {}", e.kind, e.name))
            .collect();
        assert_eq!(found, *declared, "{sql}");
        assert_eq!(uses(dialect, sql), *used, "{sql}");
    }
}

fn is_flagged(dialect: SqlDialect, sql: &str) -> bool {
    let p = super::super::prepare(sql.as_bytes(), dialect);
    super::super::clean_tree(&p.masked).is_none()
}

// A statement the reader gives up on must report it, although the shared
// grammar accepts some of these, and keep the symbol and the earlier tables.
#[test]
fn a_mistake_is_reported_and_keeps_what_was_read() {
    for dialect in ALL {
        // Snowflake folds bare names to upper case, so these are quoted.
        let q = match dialect {
            SqlDialect::BigQuery | SqlDialect::Hive | SqlDialect::Databricks => "`",
            _ => "\"",
        };
        let named = |sql: &str| sql.replace('#', q);
        assert_flagged(
            dialect,
            &[
                (
                    &named("SELECT 1 FROM #a# JOIN #b# y ON x = = y;"),
                    &[],
                    &["1 read a", "1 read b"],
                ),
                (
                    &named("CREATE VIEW v AS SELECT x FROM #a# WHERE;"),
                    &["view v"],
                    &["1 read a"],
                ),
                (
                    &named("SELECT 1 FROM #a# WHERE x = ;\nSELECT 1 FROM #b#;"),
                    &[],
                    &["1 read a", "2 read b"],
                ),
            ],
        );
    }
}

#[test]
fn a_mistake_in_a_quoted_body_is_reported() {
    let body = "AS $$ BEGIN DELETE FROM a; DELETE FROM b WEHRE c = 1; END; $$";
    assert_flagged(
        SqlDialect::Snowflake,
        &[(
            &format!("CREATE PROCEDURE p() RETURNS INT LANGUAGE SQL {body};"),
            &["function p"],
            &["1 write A", "1 write B"],
        )],
    );
    assert_flagged(
        SqlDialect::Redshift,
        &[(
            &format!("CREATE PROCEDURE p() {body} LANGUAGE plpgsql;"),
            &["function p"],
            &["1 write a", "1 write b"],
        )],
    );
}

// What an edit typically leaves behind: a missing, doubled or misspelled
// word, an open delimiter, half a statement.
#[test]
fn damage_is_reported() {
    for dialect in ALL {
        for sql in [
            "SELECT a b c FROM t;",
            "SELECT a,, b FROM t;",
            "SELECT a + FROM t;",
            "SELECT FROM t;",
            "SELECT a FRMO t;",
            "SELECT a FROM t WHERE b = 1 AND;",
            "SELECT a FROM t WEHRE b = 1;",
            "SELECT (a FROM t;",
            "SELECT 'a FROM t;",
            "SELECT 1 /* a",
            "SELECT a FROM t ORDER a;",
            "SELECT a FROM (SELETC a FROM t);",
            "SELECT CASE WHEN a THEN 1 FROM t;",
            "CREATE TABEL t (a INT);",
            "CREATE TABLE t (a INT b INT);",
            "CREATE TABLE t (a INT, b);",
            "CREATE TABLE t (a INT",
            "CREATE VIEW v AS;",
            "CREATE VIEW v AS AS SELECT 1;",
            "INSERT INTO INTO t SELECT 1;",
            "INSERT INTO t (a) VLAUES (1);",
            "INSERT INTO t VALUES (1) (2);",
            "UPDATE t SET a = 1, WHERE b = 2;",
            "UPDATE t SET SET a = 1;",
            "DELETE DELETE FROM t;",
            "ALTER TABEL t ADD COLUMN a INT;",
            "ALTER TABLE t;",
            "ALTER TABLE t ADD COLUMN;",
            "DROP TALBE t;",
            "DROP TABLE;",
            "DROP TABLE t t;",
            "GRANT SELECT ON t;",
            "MERGE INTO t USING s ON t.a = s.a WHEN MATCHED UPDATE SET a = 1;",
        ] {
            assert!(is_flagged(dialect, sql), "{sql}");
        }
    }
    for (dialect, sql) in [
        (SqlDialect::Redshift, "COPY t FROM 's3://a';"),
        (SqlDialect::Snowflake, "COPY INTO 's3://a';"),
        (SqlDialect::Redshift, "COMMENT NO TABLE t IS 'a';"),
        (SqlDialect::BigQuery, "CREATE INDEX i ON t;"),
        (SqlDialect::Trino, "SET SESSION a;"),
        (
            SqlDialect::Snowflake,
            "CREATE FUNCTION f() RETURNS INT LANGUAGE PYTHON;",
        ),
        (SqlDialect::BigQuery, "SELECT 1;;"),
    ] {
        assert!(is_flagged(dialect, sql), "{sql}");
    }
}

// A name that was cut short must not take the next word for its rest.
#[test]
fn half_a_name_declares_nothing() {
    for dialect in ALL {
        let sql = "CREATE VIEW hr. AS SELECT 1 FROM t;";
        assert_flagged(dialect, &[(sql, &[], &[])]);
    }
}

// Code in another language is neither SQL nor broken SQL.
#[test]
fn bodies_in_other_languages_yield_nothing() {
    let code = "q = 'DELETE FROM a'; g(1) -- SELECT * FROM b (";
    let cases = [
        (
            SqlDialect::BigQuery,
            format!("CREATE FUNCTION f(x INT64) RETURNS INT64 LANGUAGE js AS r\"\"\"{code}\"\"\";"),
        ),
        (
            SqlDialect::Snowflake,
            format!("CREATE FUNCTION f(x INT) RETURNS INT LANGUAGE PYTHON HANDLER = 'h' AS $${code}$$;"),
        ),
        (
            SqlDialect::Redshift,
            format!("CREATE FUNCTION f(x INT) RETURNS INT STABLE AS $${code}$$ LANGUAGE plpythonu;"),
        ),
        (
            SqlDialect::Databricks,
            format!("CREATE FUNCTION f(x INT) RETURNS INT LANGUAGE PYTHON AS $${code}$$;"),
        ),
        (
            SqlDialect::Hive,
            "CREATE FUNCTION f AS 'com.example.DeleteFromA' USING JAR 'hdfs:///a.jar';".to_owned(),
        ),
        (
            SqlDialect::Trino,
            format!("CREATE FUNCTION f(x int) RETURNS int LANGUAGE PYTHON WITH (handler = 'h') AS $${code}$$;"),
        ),
    ];
    for (dialect, sql) in cases {
        assert_reads(dialect, &[(&sql, &["function f"], &[])]);
        let calls = (dialect.pipeline().base.calls)(&sql);
        assert!(!calls.contains("g("), "{calls}");
    }
}

// Both sides of a relation use these parts, so each dialect must split and
// fold a name the same way in a declaration and in a use.
#[test]
fn a_name_has_the_same_parts_everywhere() {
    for (dialect, name, parts) in [
        (
            SqlDialect::BigQuery,
            "`acme-prod.shop.users`",
            "acme-prod|shop|users",
        ),
        (
            SqlDialect::BigQuery,
            "acme-prod.shop.users",
            "acme-prod|shop|users",
        ),
        (
            SqlDialect::BigQuery,
            "`acme-prod`.shop.`users`",
            "acme-prod|shop|users",
        ),
        (
            SqlDialect::BigQuery,
            "`acme-prod.shop`.Users",
            "acme-prod|shop|Users",
        ),
        (SqlDialect::Snowflake, "db.shop.users", "DB|SHOP|USERS"),
        (
            SqlDialect::Snowflake,
            "db.\"Shop.x\".\"a\"\"b\"",
            "DB|Shop.x|a\"b",
        ),
        (
            SqlDialect::Snowflake,
            "IDENTIFIER('db.shop.users')",
            "DB|SHOP|USERS",
        ),
        (SqlDialect::Snowflake, "IDENTIFIER('\"users\"')", "users"),
        (SqlDialect::Redshift, "Shop.\"Users\"", "shop|users"),
        (
            SqlDialect::Databricks,
            "main.`Shop.x`.Users",
            "main|shop.x|users",
        ),
        (SqlDialect::Hive, "`Shop`.Users", "shop|users"),
        (SqlDialect::Trino, "hive.Shop.\"Users\"", "hive|shop|users"),
    ] {
        let parts: Vec<_> = parts.split('|').map(str::to_owned).collect();
        let used = uses(dialect, &format!("SELECT 1 FROM {name}"));
        assert_eq!(used, [format!("1 read {}", parts.join("."))], "{name}");
        let sql = format!("CREATE TABLE {name} (a INT); CREATE VIEW v AS SELECT 1 FROM {name};");
        let path = format!("{}/a.sql", dialect.names().expect("name").0);
        assert_eq!(super::super::table_edges(&path, &sql).len(), 1, "{name}");
    }
}

#[test]
fn rare_forms_are_read() {
    assert_reads(
        SqlDialect::BigQuery,
        &[(
            "FROM a |> RECURSIVE UNION ALL WITH DEPTH AS d MAX 5 (|> JOIN b USING (x)) AS r;",
            &[],
            &["1 read a", "1 read b"],
        )],
    );
    assert_reads(
        SqlDialect::BigQuery,
        &[
            (
                "SELECT ARRAY(SELECT x FROM GROUP ROWS) FROM t GROUP BY y;",
                &[],
                &["1 read t"],
            ),
            ("SELECT AS a.Message x FROM t;", &[], &["1 read t"]),
        ],
    );
    assert_reads(
        SqlDialect::Snowflake,
        &[
            ("SELECT left, join, outer, left(s, 1) FROM t;", &[], &["1 read T"]),
            ("CREATE TABLE t (a INT, join INT);", &["table t"], &[]),
            (
                "CREATE EXTERNAL FUNCTION f(a INT) RETURNS INT API_INTEGRATION = i AS 'https://a.example/b';",
                &["function f"],
                &[],
            ),
        ],
    );
    let cursor = "DECLARE c CURSOR FOR SELECT x FROM a;\nOPEN c;\nFETCH c INTO y;\nCLOSE c;";
    for dialect in [
        SqlDialect::Databricks,
        SqlDialect::Redshift,
        SqlDialect::Hive,
    ] {
        assert_reads(dialect, &[(cursor, &[], &["1 read a"])]);
    }
    for dialect in [SqlDialect::Databricks, SqlDialect::Hive] {
        assert_reads(
            dialect,
            &[
                ("SELECT 1 FROM t WHERE a IS !NULL AND b !LIKE 'c' AND d !IN (1);", &[], &["1 read t"]),
                ("SELECT 1 FROM t GROUP BY a, GROUPING SETS (GROUPING SETS ((a), ()), b);", &[], &["1 read t"]),
                ("DESCRIBE FUNCTION +;\nDESC FUNCTION EXTENDED <=>;\nDESC SELECT a, b + 1 FROM t;", &[], &["3 read t"]),
            ],
        );
    }
    assert_reads(
        SqlDialect::Databricks,
        &[
            (
                "CREATE FUNCTION f(x ARRAY<INT>, y MAP<INT, INT>) RETURNS INT RETURN g(x);",
                &["function f"],
                &[],
            ),
            ("FROM t |> EVAL x = 1, y = x + 2;", &[], &["1 read t"]),
            (
                "CREATE TABLE t (a INT) USING csv OPTIONS (From '1', 'b' 2, c.d = 3);",
                &["table t"],
                &[],
            ),
            ("SELECT a AS IDENTIFIER('b') FROM t;", &[], &["1 read t"]),
        ],
    );
    assert_reads(
        SqlDialect::Redshift,
        &[
            (
                "ALTER DEFAULT PRIVILEGES GRANT SELECT ON TABLES TO PUBLIC;",
                &[],
                &[],
            ),
            (
                "COPY t FROM 's3://a' IAM_ROLE 'b' SSH;",
                &[],
                &["1 write t"],
            ),
        ],
    );
    assert_reads(
        SqlDialect::Hive,
        &[
            ("SELECT 1 FROM noop(ON t PARTITION BY a ORDER BY b) x JOIN u;", &[], &["1 read t", "1 read u"]),
            ("SELECT 1 FROM noop(ON noopwithmap(ON t PARTITION BY a) PARTITION BY b);", &[], &["1 read t"]),
            ("ALTER TABLE t NOT SORTED;\nABORT TRANSACTIONS 1 2;\nRELOAD FUNCTIONS;\nSHOW TABLES IN a 'b*';\nDESCRIBE `t` `c`;", &[], &[]),
        ],
    );
    assert_reads(
        SqlDialect::Trino,
        &[
            ("SELECT a@b, c:d FROM t@x;", &[], &["1 read t@x"]),
            (
                "SELECT 1 FROM hive.s.\"t$partitions\";",
                &[],
                &["1 read hive.s.t"],
            ),
            ("SELECT 1 FROM \"t$other\";", &[], &["1 read t$other"]),
        ],
    );
}

// Objects that run a statement, or show the changes of a table, have kinds of
// their own. None is a trigger or a view.
#[test]
fn kinds_say_what_an_object_is() {
    assert_reads(
        SqlDialect::Snowflake,
        &[
            (
                "CREATE TASK t WAREHOUSE = w SCHEDULE = '5 MINUTE' AS INSERT INTO a SELECT * FROM b;",
                &["task t"],
                &["1 write A", "1 read B"],
            ),
            (
                "CREATE ALERT l WAREHOUSE = w IF (EXISTS (SELECT 1 FROM a)) THEN DELETE FROM b;",
                &["alert l"],
                &["1 read A", "1 write B"],
            ),
            ("CREATE STREAM s ON TABLE a;", &["stream s"], &["1 read A"]),
            (
                "CREATE SEMANTIC VIEW v TABLES (o AS a PRIMARY KEY (id)) METRICS (o.n AS COUNT(id));",
                &["semantic_view v"],
                &["1 read A"],
            ),
        ],
    );
    assert_reads(
        SqlDialect::Hive,
        &[(
            "CREATE SCHEDULED QUERY q CRON '0 0 * * * ? *' AS INSERT INTO a SELECT 1;",
            &["scheduled_query q"],
            &["1 write a"],
        )],
    );
}

// Hplsql.g4: every form that declares or calls a routine or uses a table.
#[test]
fn procedural_hive_is_read() {
    assert_reads(
        SqlDialect::Hive,
        &[
            (
                "CREATE PROCEDURE p a INT, OUT b STRING IS BEGIN DELETE FROM t; END;",
                &["function p"],
                &["1 write t"],
            ),
            (
                "CREATE FUNCTION f(a INT) RETURN INT IS RETURN a;",
                &["function f"],
                &[],
            ),
            ("IF a = 1\n  EXEC p 1, 2;\nELSE\n  CALL q(3);", &[], &[]),
            (
                "WHILE a < 3 BEGIN UPDATE t SET b = 1; END",
                &[],
                &["1 write t"],
            ),
            (".IF a = 1 THEN DELETE FROM t;", &[], &["1 write t"]),
            (
                "FOR r IN 1..9 STEP 2 LOOP DELETE FROM t; END LOOP;",
                &[],
                &["1 write t"],
            ),
            ("TYPE l IS TABLE OF t%ROWTYPE INDEX BY INT;", &[], &[]),
            ("CMP SUM a WHERE x = 1, b AT remote;", &[], &["1 read a"]),
            ("SUMMARY TOP 3 FOR t WHERE a = 1;", &[], &["1 read t"]),
            ("COPY (SELECT * FROM a) TO b AT remote;", &[], &["1 read a"]),
            ("COLLECT STATISTICS ON t COLUMN (a);", &[], &["1 read t"]),
            (
                "CREATE VOLATILE TABLE t, NO LOG, NO FALLBACK (a INT);",
                &["table t"],
                &[],
            ),
            (
                "DECLARE GLOBAL TEMPORARY TABLE t (a INT);",
                &["table t"],
                &[],
            ),
            (
                "MERGE INTO a USING b ON a.x = b.x WHEN MATCHED THEN DELETE ELSE IGNORE;",
                &[],
                &["1 write a", "1 read b"],
            ),
            ("(a, b) = (SELECT x, y FROM t);", &[], &["1 read t"]),
            ("PRINT a\nDELETE FROM t;", &[], &["2 write t"]),
        ],
    );
    let calls = |sql| (SqlDialect::Hive.pipeline().base.calls)(sql);
    assert!(calls("IF a = 1\n  EXEC p 1;\n").contains("p"));
    // Any word could be an expression, so one alone is a mistake.
    for sql in ["a + 1;", "DELTE;", "a;"] {
        assert!(is_flagged(SqlDialect::Hive, sql), "{sql}");
    }
}

// Without the real names the linker reads them from the first line, where
// SELECT g(id) would make id a parameter of this scheduled query.
#[test]
fn parameters_are_named() {
    for (dialect, sql, names) in [
        (
            SqlDialect::Hive,
            "CREATE SCHEDULED QUERY q CRON '0' AS INSERT INTO a SELECT g(id) FROM b;",
            "",
        ),
        (
            SqlDialect::Hive,
            "CREATE TEMPORARY MACRO f(x INT) g(x) + h(y, z);",
            "x",
        ),
        (
            SqlDialect::Hive,
            "CREATE PROCEDURE f a INT, OUT b STRING IS BEGIN CALL g(c); END;",
            "a b",
        ),
        (
            SqlDialect::Redshift,
            "CREATE FUNCTION f(INT, x INT) RETURNS INT STABLE AS $$ SELECT g($1) $$ LANGUAGE sql;",
            "x",
        ),
        (
            SqlDialect::BigQuery,
            "CREATE PROCEDURE f(OUT n INT64) BEGIN CALL g(n, m); DROP FUNCTION h; END;",
            "n",
        ),
        (
            SqlDialect::Snowflake,
            "CREATE VIEW v (a) AS SELECT g(a) FROM b;",
            "",
        ),
    ] {
        let p = super::super::prepare(sql.as_bytes(), dialect);
        assert_eq!(p.ddl.len(), 1, "{sql}");
        let found = p.ddl[0].parameter_names.as_ref().map(|n| n.join(" "));
        assert_eq!(found.as_deref(), Some(names), "{sql}");
    }
}

// A word that starts a part of a join but not a whole one ended nothing and
// read nothing, for ever.
#[test]
fn half_a_join_ends() {
    assert!(is_flagged(
        SqlDialect::Databricks,
        "SELECT 1 FROM a JOIN b ON x = y PIVOT;"
    ));
}

// The mark of a mistake replaces a whole letter.
#[test]
fn a_mistake_keeps_the_text_valid() {
    for sql in ["SELECT a b é", "SELECT 1 FROM t WEHRE 名前", "é é é"] {
        for dialect in ALL {
            let p = super::super::prepare(sql.as_bytes(), dialect);
            assert!(super::super::clean_tree(&p.masked).is_none(), "{sql}");
            assert!(String::from_utf8(p.masked).is_ok(), "{sql}");
        }
    }
}

#[test]
fn valid_forms_that_look_unfinished() {
    for (dialect, sql) in [
        (SqlDialect::BigQuery, "SELECT a, FROM t"),
        (SqlDialect::BigQuery, "SELECT (SELECT AS STRUCT a, b,) FROM t"),
        (SqlDialect::BigQuery, "SELECT a, b, FROM t; SELECT 1,"),
        (
            SqlDialect::BigQuery,
            "CREATE INDEX a.i ON t x UNNEST(a) UNNEST(x.b) AS c WITH OFFSET d (a, c) OPTIONS (e = 1);",
        ),
        (SqlDialect::BigQuery, "CREATE SEARCH INDEX i ON t (ALL COLUMNS);"),
        (SqlDialect::Redshift, "SELECT 1 FROM t;;"),
        (SqlDialect::Hive, "SELECT 1 FROM t;;\n;"),
    ] {
        assert!(!is_flagged(dialect, sql), "{sql}");
        assert_eq!(uses(dialect, sql), ["1 read t"], "{sql}");
    }
    for (dialect, sql) in [
        (SqlDialect::BigQuery, "SELECT a,, FROM t;"),
        (
            SqlDialect::BigQuery,
            "SELECT 1 FROM t PIVOT(x FOR y IN (0,));",
        ),
        (SqlDialect::BigQuery, "CREATE INDEX i ON t UNNEST (a);"),
        (SqlDialect::BigQuery, "CREATE INDEX i ON t x y (a);"),
        // The guide of Redshift has no comma at the end of a list.
        (SqlDialect::Redshift, "SELECT a, b, FROM t;"),
        (SqlDialect::Redshift, "SELECT a, WHERE b;"),
        (SqlDialect::Redshift, "SELECT a,;"),
        (SqlDialect::Trino, "SELECT a, FROM t;"),
    ] {
        assert!(is_flagged(dialect, sql), "{sql}");
    }
}

// The path names the dialect, so this covers everything up to the linker.
#[test]
fn relations_follow_the_names_of_each_dialect() {
    use super::super::table_edges;
    for (path, sql, edges) in [
        // The new kinds own what they use.
        (
            "snowflake/a.sql",
            "CREATE TABLE a (x INT); CREATE STREAM s ON TABLE a; CREATE TASK t AS DELETE FROM A; CREATE ALERT l IF (EXISTS (SELECT 1 FROM a)) THEN DELETE FROM a; CREATE SEMANTIC VIEW v TABLES (a) METRICS (a.m AS SUM(x));",
            &["s > a", "t > a", "l > a", "v > a"][..],
        ),
        (
            "hive/a.sql",
            "CREATE TABLE a (x INT); CREATE SCHEDULED QUERY q CRON '0' AS INSERT INTO a SELECT 1;",
            &["q > a"],
        ),
        // Names that are not written as such.
        (
            "snowflake/a.sql",
            "CREATE TABLE s.\"Or.ders\" (x INT); CREATE TABLE s.b (x INT); SELECT 1 FROM IDENTIFIER('S.b'); CREATE VIEW v AS SELECT 1 FROM db.s.\"Or.ders\";",
            &["a.sql > s.b", "v > s.Or.ders"],
        ),
        (
            "trino/a.sql",
            "CREATE TABLE s.a (x INT); CREATE VIEW v AS SELECT 1 FROM hive.s.\"a$partitions\";",
            &["v > s.a"],
        ),
        (
            "databricks/a.sql",
            "CREATE TABLE a (x INT); CREATE VIEW v AS SELECT 1 FROM LIVE.a; CREATE VIEW w AS SELECT 1 FROM \"a\";",
            &["v > a", "w > a"],
        ),
        (
            "bigquery/a.sql",
            "CREATE TABLE `p-x.d.a` (x INT64); CREATE VIEW v AS SELECT 1 FROM d.a; CREATE VIEW w AS SELECT 1 FROM p-x.d.a; CREATE VIEW u AS SELECT 1 FROM d.A;",
            &["v > p-x.d.a", "w > p-x.d.a"],
        ),
        // An escaped quote does not end the literal, so the second USE counts.
        (
            "hive/a.sql",
            "CREATE TABLE a.t (x INT); CREATE TABLE b.t (x INT);\nUSE a;\nSELECT 'it\\'s';\nUSE b;\nCREATE VIEW v AS SELECT 1 FROM t;",
            &["v > b.t"],
        ),
    ] {
        assert_eq!(table_edges(path, sql), edges, "{sql}");
    }
}
