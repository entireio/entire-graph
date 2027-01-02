//! Redshift: PostgreSQL 8 with distribution and sort keys, external tables,
//! `SELECT INTO`, and routines in SQL, PL/pgSQL, Python or Lambda.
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
    nested_comments: true,
    backslash: true,
    correlated_paths: true,
    declare_section: true,
    select_into: true,
    hash_names: true,
    // Unless enable_case_sensitive_identifier is on.
    fold: Fold::Lower,
    modifiers: &["TEMP", "TEMPORARY", "LOCAL", "EXTERNAL", "MATERIALIZED"],
    kinds: &[("RLS", "policy"), ("MASKING", "policy")],
    objects: &[
        "DATABASE",
        "DATASHARE",
        "GROUP",
        "IDENTITY",
        "LIBRARY",
        "MODEL",
        "ROLE",
        "SCHEMA",
        "USER",
        "FUNCTION",
    ],
    commands: &[
        "ABORT",
        "ANALYSE",
        "ANALYZE",
        "ATTACH",
        "CANCEL",
        "CLOSE",
        "COMMENT",
        "COMMIT",
        "DEALLOCATE",
        "DESC",
        "DESCRIBE",
        "DETACH",
        "DROP",
        "EXECUTE",
        "FETCH",
        "GRANT",
        "LOCK",
        "REFRESH",
        "RESET",
        "REVOKE",
        "ROLLBACK",
        "SHOW",
        "START",
        "USE",
        "VACUUM",
    ],
    ..warehouse::BASE
};

#[test]
fn redshift_tables_and_views() {
    warehouse::assert_reads(
        SqlDialect::Redshift,
        &[
            (
                "CREATE TABLE IF NOT EXISTS shop.\"Orders\" (id BIGINT IDENTITY(1,1) ENCODE az64 DISTKEY SORTKEY, u INT REFERENCES users (id), LIKE base INCLUDING DEFAULTS) BACKUP NO DISTSTYLE KEY DISTKEY (id) COMPOUND SORTKEY (id, u);",
                &["table shop.Orders"],
                &["1 foreign_key users", "1 read base"],
            ),
            (
                "CREATE TEMP TABLE a DISTKEY(id) AS SELECT TOP 10 * FROM shop.orders;",
                &["table a"],
                &["1 read shop.orders"],
            ),
            (
                "CREATE EXTERNAL TABLE ext.sales (id INT) PARTITIONED BY (d DATE) ROW FORMAT DELIMITED FIELDS TERMINATED BY '\\t' STORED AS TEXTFILE LOCATION 's3://b/x/' TABLE PROPERTIES ('numRows'='1');\nSELECT id INTO TEMP TABLE picked FROM ext.sales;\nALTER TABLE picked ADD CONSTRAINT fk FOREIGN KEY (id) REFERENCES shop.orders (id);",
                &["table ext.sales", "table picked"],
                &["2 read ext.sales", "3 foreign_key shop.orders"],
            ),
            (
                "CREATE OR REPLACE VIEW v AS WITH c AS (SELECT * FROM shop.orders o, o.items i) SELECT c.id::int, LISTAGG(x, ',') WITHIN GROUP (ORDER BY x) FROM c LEFT JOIN (users u JOIN regions r ON u.r = r.id) ON u.id = c.id WITH NO SCHEMA BINDING;\nCREATE MATERIALIZED VIEW m BACKUP NO SORTKEY (id) AUTO REFRESH YES AS SELECT id FROM shop.orders UNION ALL (SELECT id FROM old LIMIT 5);",
                &["view v", "view m"],
                &[
                    "1 read shop.orders",
                    "1 read users",
                    "1 read regions",
                    "2 read shop.orders",
                    "2 read old",
                ],
            ),
        ],
    );
}

#[test]
fn redshift_routines() {
    let sql = r"CREATE OR REPLACE PROCEDURE shop.run(a IN INTEGER, b INOUT refcursor) NONATOMIC AS $body$
DECLARE
  n INT := 0;
  r RECORD;
BEGIN
  SELECT INTO n COUNT(*) FROM shop.orders;
  SELECT MAX(id) INTO n FROM users;
  <<outer>>
  FOR r IN SELECT id FROM regions LOOP
    EXIT WHEN r.id > 3;
    PERFORM area(1);
    CALL helper(a);
  END LOOP;
  EXECUTE 'DROP TABLE ' || quote_ident('it''s');
  OPEN b FOR SELECT * FROM seen;
  RAISE INFO 'n=%', n;
EXCEPTION WHEN OTHERS THEN RAISE;
END;
$body$ LANGUAGE plpgsql SECURITY DEFINER;
CREATE FUNCTION area(float) RETURNS float STABLE AS $$ SELECT $1 * pi() $$ LANGUAGE sql;
CREATE FUNCTION py(a float) RETURNS float IMMUTABLE AS $$ return fake(a) $$ LANGUAGE plpythonu;
CREATE EXTERNAL FUNCTION l(INT) RETURNS INT STABLE LAMBDA 'x' IAM_ROLE default;
COPY shop.orders (id) FROM 's3://b/x' IAM_ROLE default CSV;
UNLOAD ('SELECT * FROM t') TO 's3://b/y' IAM_ROLE default;
DELETE FROM shop.orders USING users WHERE orders.id = users.id;
CALL shop.run(1, 'c');";
    warehouse::assert_reads(
        SqlDialect::Redshift,
        &[(
            sql,
            &[
                "function shop.run",
                "function area",
                "function py",
                "function l",
            ],
            &[
                "6 read shop.orders",
                "7 read users",
                "9 read regions",
                "15 read seen",
                "23 write shop.orders",
                "24 read t",
                "25 write shop.orders",
                "25 read users",
            ],
        )],
    );
    let calls = warehouse::calls(&SPEC, sql);
    assert!(calls.contains("area(1)") && calls.contains("CALL helper(a)"));
    assert!(!calls.contains("fake"));
}

#[test]
fn redshift_grammar_forms() {
    warehouse::assert_reads(
        SqlDialect::Redshift,
        &[
            ("CREATE TABLE #recent (id INT);\nINSERT INTO #recent SELECT id FROM t;", &["table #recent"], &["2 write #recent", "2 read t"]),
            ("UNLOAD ('SELECT * FROM t WHERE a = ''x''') TO 's3://b/c' IAM_ROLE default;", &[], &["1 read t"]),
            ("MERGE INTO t USING u ON t.a = u.a REMOVE DUPLICATES;\nPREPARE q (INT) AS SELECT * FROM v WHERE a = $1;\nALTER TABLE t APPEND FROM u;\nCOPY JOB RUN j;", &[], &["1 write t", "1 read u", "2 read v", "3 write t", "3 read u"]),
            ("SELECT k, v FROM t AS a, a.b[0].c AS d AT i, UNPIVOT a.o AS v AT k;", &[], &["1 read t"]),
            ("CREATE PROCEDURE p() AS $$\nDECLARE r RECORD; n INT;\nBEGIN\n  SELECT INTO r * FROM t;\n  n = 1;\nEND;\n$$ LANGUAGE plpgsql;", &["function p"], &["4 read t"]),
        ],
    );
}
