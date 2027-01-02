//! Each `mysql-*` folder of the SQL probes against its `expected.txt`, and the
//! rules of both servers one by one.
use super::*;
use std::collections::BTreeSet;

fn walk(node: Node, visit: &mut dyn FnMut(Node)) {
    visit(node);
    for child in node.children() {
        walk(child, visit);
    }
}

/// The text around the first syntax error.
fn error(masked: &[u8]) -> Option<String> {
    if clean_tree(masked).is_some() {
        return None;
    }
    let mut parser = Parser::new(unsafe { tree_sitter_sql() });
    let tree = parser.parse(masked).expect("tree");
    let mut node = unsafe { ts_tree_root_node(tree.0) };
    while let Some(child) = node.children().into_iter().find(|c| c.has_error()) {
        node = child;
    }
    let end = (node.end() + 80).min(masked.len());
    let text = String::from_utf8_lossy(&masked[node.start()..end]);
    Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// `(kind, name, range)` of every declaration, in the order of the file.
fn declared(
    src: &str,
    dialect: SqlDialect,
) -> (Vec<(String, String, Range<usize>)>, Option<String>) {
    let p = super::super::prepare(src.as_bytes(), dialect);
    assert_eq!(p.masked.len(), src.len());
    let breaks = |s: &[u8]| s.iter().map(|b| *b == b'\n').collect::<Vec<_>>();
    assert!(
        breaks(&p.masked) == breaks(src.as_bytes()),
        "moved a line break"
    );
    let mut found: Vec<_> = p
        .ddl
        .iter()
        .map(|e| {
            (
                e.kind.clone(),
                e.name.clone(),
                e.source_start_byte..e.source_end_byte,
            )
        })
        .collect();
    let mut parser = Parser::new(unsafe { tree_sitter_sql() });
    let tree = parser.parse(&p.masked).expect("tree");
    walk(unsafe { ts_tree_root_node(tree.0) }, &mut |n| {
        let (kind, name) = match n.ty() {
            b"create_table" => ("table", b"object_reference".as_slice()),
            b"create_index" => ("index", b"identifier".as_slice()),
            _ => return,
        };
        let name = n
            .children()
            .into_iter()
            .find(|c| c.ty() == name)
            .expect("name");
        let name = String::from_utf8_lossy(name.text(src.as_bytes())).into_owned();
        found.push((
            kind.into(),
            name.trim_matches(['`', '"']).into(),
            n.start()..n.end(),
        ));
    });
    found.sort_by_key(|(_, _, r)| r.start);
    (found, error(&p.masked))
}

fn flavor(dialect: SqlDialect) -> Flavor {
    if dialect == SqlDialect::MySql {
        Flavor::MySql
    } else {
        Flavor::MariaDb
    }
}

fn sites(src: &[u8], flavor: Flavor) -> Vec<tables::Site> {
    super::sites(src, flavor).sites
}

/// The symbols, relations and diagnostics of files that lie in the folder of
/// a dialect, as the graph has them.
fn linked(folder: &str, files: &[(&str, &str)]) -> (Vec<String>, BTreeSet<String>, Vec<String>) {
    let file = |(name, sql): &(&str, &str)| File {
        id: format!("file:{folder}/{name}"),
        path: format!("{folder}/{name}"),
        language: "SQL".into(),
        content: sql.as_bytes().into(),
        ..Default::default()
    };
    let mut inv = Inventory {
        full: true,
        files: files.iter().map(file).collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let all = || inv.files.iter().flat_map(|f| &f.symbols);
    let symbols = all().map(|s| format!("{} {}", s.kind, s.qualified_name));
    let symbols: Vec<_> = symbols.collect();
    let names: std::collections::HashMap<_, _> = all()
        .map(|s| (s.id.clone(), s.qualified_name.clone()))
        .collect();
    let name = |id: &String| names.get(id).map_or("file", String::as_str).to_owned();
    let failures = inv.failures.iter().map(|f| f.code.clone()).collect();
    let mut edges = BTreeSet::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if matches!(r.kind.as_str(), "USES_TYPE" | "CALLS") {
                edges.insert(format!(
                    "{} {} -> {}",
                    r.kind,
                    name(&r.from_id),
                    name(&r.to_id)
                ));
            }
        },
        None,
    );
    (symbols, edges, failures)
}

fn edges(src: &str, dialect: SqlDialect) -> BTreeSet<String> {
    let folder = dialect.names().expect("dialect").0;
    linked(folder, &[("a.sql", src)]).1
}

fn fixture(folder: &str, dialect: SqlDialect) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/phase2/families/data/sql-dialects")
        .join(folder);
    let read = |name: &str| std::fs::read_to_string(root.join(name)).expect(name);
    let name = match folder {
        "mysql-dump" => "dump.sql",
        // A package alone looks like Oracle.
        "mysql-mariadb-oracle" => "shop.mariadb.sql",
        _ => "shop.sql",
    };
    let (src, expected) = (read(name), read("expected.txt"));
    let dialect = dialect.names().expect("dialect").0;
    let detected = super::super::detect(name, src.as_bytes()).dialect;
    assert_ne!(detected, SqlDialect::Generic, "{folder}");
    let (mut found, edges, failures) = linked(dialect, &[(name, &src)]);
    let (relations, mut symbols): (Vec<_>, Vec<_>) = expected
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(str::to_owned)
        .partition(|l| l.contains(" -> "));
    assert!(failures.is_empty(), "{folder}: {failures:?}");
    found.sort();
    symbols.sort();
    assert_eq!(found, symbols, "{folder}");
    assert_eq!(edges, relations.into_iter().collect(), "{folder}");
}

#[test]
fn mysql_delimiters() {
    fixture("mysql-delimiters", SqlDialect::MySql);
}

#[test]
fn mysql_routines() {
    fixture("mysql-routines", SqlDialect::MySql);
}

#[test]
fn mysql_triggers_and_events() {
    fixture("mysql-triggers-events", SqlDialect::MySql);
}

#[test]
fn mysql_dump() {
    fixture("mysql-dump", SqlDialect::MySql);
}

#[test]
fn mysql_literals() {
    fixture("mysql-literals", SqlDialect::MySql);
}

#[test]
fn mysql_tables() {
    fixture("mysql-tables", SqlDialect::MySql);
}

#[test]
fn mysql_queries() {
    fixture("mysql-queries", SqlDialect::MySql);
}

#[test]
fn mariadb_additions() {
    fixture("mysql-mariadb", SqlDialect::MariaDb);
}

#[test]
fn mariadb_oracle_mode() {
    fixture("mysql-mariadb-oracle", SqlDialect::MariaDb);
}

#[test]
fn statements_the_grammar_lacks() {
    for sql in [
        "SELECT * FROM (a JOIN b ON a.x = b.x) LEFT JOIN (c, d) ON c.x = a.x CROSS JOIN e ON e.x = a.x;",
        "SELECT 1 FROM a JOIN b ON a.x = b.x, c WHERE EXISTS (SELECT 1 FROM (d, e));",
        "SELECT TRIM(LEADING 'x' FROM y), POSITION('a' IN b) FROM t GROUP BY a ASC, b DESC;",
        "(SELECT a FROM t) UNION (SELECT b FROM u) ORDER BY 1 LIMIT 2;",
        "SELECT @r := @r + 1 AS n, b - INTERVAL (a + 1) DAY FROM t WHERE d = DATE '2020-01-01';",
        "INSERT INTO t() VALUES(); INSERT t (a) VALUE (1); INSERT INTO t TABLE u;",
        "UPDATE t, u SET t.a := u.a WHERE t.id = u.id; DELETE t.* FROM t JOIN u;",
        "ALTER TABLE t DROP COLUMN b, ADD FOREIGN KEY (a) REFERENCES u (id);",
        "CREATE TABLE t(a INT,KEY(a)); VALUES ROW(1, 2); XA START 'x';",
        "CREATE FUNCTION g(a INT) RETURNS INT LANGUAGE JAVASCRIPT AS $$ let x = 'a;'; return x; $$;",
    ] {
        assert_eq!(declared(sql, SqlDialect::MySql).1, None, "{sql}");
    }
}

// Each line is a rule of sql/sql_yacc.yy or sql/sql_lex.cc that the first
// version of the reader got wrong. notes/sql-mysql.md names the rules.
#[test]
fn rules_of_both_servers() {
    for sql in [
        "SELECT 1 AS a WHERE 1 GROUP BY a HAVING a ORDER BY a DESC LIMIT 0;",
        "((SELECT a FROM t ORDER BY a LIMIT 1)) UNION (SELECT 2 UNION SELECT 3) ORDER BY 1;",
        "WITH c AS (SELECT 1) (SELECT a FROM c) LIMIT 1; SELECT 1 UNION VALUES ROW(1), ROW(2);",
        "SELECT * FROM (VALUES ROW(1, 2)) AS v JOIN (TABLE t) AS x; SELECT a IN (TABLE t) FROM u;",
        "SELECT x.* FROM ((SELECT * FROM t) AS x JOIN u ON x.a = u.a); SELECT * FROM { OJ t LEFT JOIN u ON 1 };",
        "SELECT a FROM t TABLESAMPLE SYSTEM (10) GROUP BY GROUPING SETS ((a), ());",
        "SELECT RANK() OVER (w ORDER BY a) r FROM t WINDOW w AS (), x AS (w) QUALIFY r < 3 ORDER BY a LIMIT 2 OFFSET x;",
        "SELECT NTH_VALUE(a, 2) FROM FIRST IGNORE NULLS OVER w FROM t WHERE MATCH a, b AGAINST ('x');",
        "SELECT CHARSET(a), _ucs2 0x61, \\N, 1.e-3 AS 1e, a LIKE 'b' ESCAPE (SELECT 'c'), !a FROM t;",
        "SELECT CAST(a AT TIME ZONE '+00:00' AS NATIONAL CHAR(3)), f(a AS b), CONVERT(a, BINARY) FROM t;",
        "SELECT JSON_VALUE(a, '$' RETURNING INT DEFAULT 1 ON EMPTY NULL ON ERROR) FROM t LOCK IN SHARE MODE;",
        "CREATE JSON DUALITY VIEW v AS SELECT JSON_DUALITY_OBJECT(WITH (INSERT) 'a' : a) FROM t;",
        "INSERT INTO t value(1,1),(2,f(3, 4)); INSERT INTO t (t.a) SELECT a FROM u;",
        "CREATE TABLE t (t.a INT, FOREIGN KEY (a) REFERENCES u); ALTER TABLE t ADD FOREIGN KEY (a) REFERENCES u;",
        "CREATE SPATIAL REFERENCE SYSTEM 4120 NAME 'x'; CREATE MASKING POLICY m (c) c; RESTART; UNINSTALL PLUGIN p;",
        "UPDATE (SELECT a FROM t) x JOIN u ON x.a = u.a SET u.b = 1;",
    ] {
        assert_eq!(declared(sql, SqlDialect::MySql).1, None, "{sql}");
    }
    for sql in [
        "SELECT a FROM t ORDER BY a OFFSET 1 ROW FETCH NEXT 2 ROWS WITH TIES; SELECT a FROM t LIMIT ROWS EXAMINED 9;",
        "SELECT 2 MOD (a), a IS NOT JSON ARRAY WITH UNIQUE KEYS FROM t, u WHERE t.a = u.a(+);",
        "SELECT TO_DATE(a DEFAULT 'x' ON CONVERSION ERROR, 'Y'), COLUMN_GET(a, 'x' AS INT) FROM t PROCEDURE ANALYSE();",
        "WITH RECURSIVE c AS (SELECT a FROM t) CYCLE a RESTRICT SELECT * FROM c; CREATE TABLE z AS VALUES (1), (2);",
        "DELETE HISTORY FROM t BEFORE SYSTEM_TIME '2020-01-01'; DENY SELECT (a) ON t TO r;",
        "SET sql_mode=ORACLE; SELECT a FROM t MINUS SELECT b FROM u;",
    ] {
        assert_eq!(declared(sql, SqlDialect::MariaDb).1, None, "{sql}");
    }
}

#[test]
fn tables_in_every_part_of_a_statement() {
    let tables = "CREATE TABLE t (a INT); CREATE TABLE u (a INT); CREATE TABLE w (a INT);\n";
    let cases = [
        // A query without FROM, and the clauses after the rows.
        (
            "INSERT INTO w SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM t);",
            "file -> t, file -> w",
        ),
        (
            "INSERT INTO w VALUES (1) ON DUPLICATE KEY UPDATE a = (SELECT 1 FROM t);",
            "file -> t, file -> w",
        ),
        (
            "INSERT INTO w VALUES (1) RETURNING (SELECT 1 FROM t);",
            "file -> t, file -> w",
        ),
        (
            "WITH c AS (SELECT a FROM t) DELETE FROM u USING u JOIN c;",
            "file -> t, file -> u",
        ),
        ("SELECT * FROM (SELECT a AS b FROM t) AS x;", "file -> t"),
        ("EXPLAIN FORMAT=JSON SELECT 1 FROM t;", "file -> t"),
        ("CREATE VIEW v AS TABLE t;", "v -> t"),
        (
            "CREATE VIEW v AS (SELECT a FROM t) UNION (SELECT a FROM u);",
            "v -> t, v -> u",
        ),
        (
            "ALTER VIEW v AS SELECT a FROM t; ALTER EVENT e DO DELETE FROM u;",
            "file -> t, file -> u",
        ),
        // `end` names a variable, and a body can be one query in parentheses.
        (
            "CREATE PROCEDURE p() BEGIN DECLARE end INT; SET end = 1; CREATE TEMPORARY TABLE x AS (SELECT a FROM t); END;",
            "p -> t",
        ),
        ("CREATE PROCEDURE p() (SELECT a FROM t);", "p -> t"),
        (
            "DELIMITER $$\nDROP PROCEDURE p; CREATE PROCEDURE p() BEGIN DELETE FROM t; END$$",
            "p -> t",
        ),
        (
            "CREATE PROCEDURE p() BEGIN OPEN c FOR SELECT a FROM t; END;",
            "p -> t",
        ),
        (
            "FOR r IN (SELECT a FROM t) DO INSERT INTO u VALUES (r.a); END FOR;",
            "file -> t, file -> u",
        ),
    ];
    for (sql, expected) in cases {
        let src = format!("{tables}{sql}");
        assert_eq!(declared(&src, SqlDialect::MariaDb).1, None, "{sql}");
        let found: Vec<_> = edges(&src, SqlDialect::MariaDb).into_iter().collect();
        assert_eq!(
            found.join(", ").replace("USES_TYPE ", ""),
            expected,
            "{sql}"
        );
    }
}

// MariaDB has packages in every sql_mode, without an AS outside of ORACLE.
#[test]
fn mariadb_packages_in_the_default_mode() {
    let sql = "CREATE TABLE t (a INT);\nDELIMITER $$\n\
        CREATE DEFINER=user@host PACKAGE k COMMENT 'x' PROCEDURE p(); FUNCTION f() RETURNS INT; END$$\n\
        CREATE PACKAGE BODY k FUNCTION f() RETURNS INT RETURN (SELECT 1 FROM t); \
        PROCEDURE p() BEGIN SELECT f(); END; END$$";
    let (found, error) = declared(sql, SqlDialect::MariaDb);
    assert_eq!(error, None);
    let names: Vec<_> = found.iter().map(|(k, n, _)| format!("{k} {n}")).collect();
    let members = ["module k", "function k.p", "function k.f"];
    for name in members {
        assert_eq!(names.iter().filter(|n| *n == name).count(), 2, "{names:?}");
    }
    assert_eq!(
        edges(sql, SqlDialect::MariaDb)
            .into_iter()
            .collect::<Vec<_>>(),
        ["CALLS k.p -> k.f", "USES_TYPE k.f -> t"]
    );
}

fn called(src: &str, flavor: Flavor) -> String {
    String::from_utf8(scan(src.as_bytes(), Mask::Calls, flavor)).expect("text")
}

/// Each table with the kind of its evidence, then the calls, in both servers.
fn read(src: &str) -> String {
    let of = |flavor| {
        let tables = sites(src.as_bytes(), flavor).into_iter().map(|s| {
            let alter = s.alter.map_or(String::new(), |t| t.join(".") + ">");
            format!(
                "{} {alter}{}",
                s.kind.trim_start_matches("sql_"),
                s.table.join(".")
            )
        });
        let text = called(src, flavor);
        let pattern = regex::Regex::new(r"[\w$]+\(").expect("pattern");
        let called = pattern.find_iter(&text).map(|m| m.as_str().to_owned());
        tables.chain(called).collect::<Vec<_>>().join(", ")
    };
    let (mysql, mariadb) = (of(Flavor::MySql), of(Flavor::MariaDb));
    assert_eq!(mysql, mariadb, "{src}");
    for dialect in [SqlDialect::MySql, SqlDialect::MariaDb] {
        assert_eq!(declared(src, dialect).1, None, "{src}");
    }
    mysql
}

// Tables and calls that the rewritten text of the first version lost without
// a diagnostic.
#[test]
fn tables_that_no_rewrite_keeps() {
    for (sql, expected) in [
        // A reference without columns, and the query TABLE t.
        ("CREATE TABLE a (b INT REFERENCES t, FOREIGN KEY (b) REFERENCES u);", "foreign_key t, foreign_key u"),
        ("ALTER TABLE a ADD FOREIGN KEY (b) REFERENCES t;", "foreign_key a>t"),
        ("TABLE t ORDER BY a LIMIT 1;", "read t"),
        ("SELECT 1 UNION TABLE t;", "read t"),
        ("(TABLE t) UNION (TABLE u);", "read t, read u"),
        ("SELECT EXISTS (TABLE t);", "read t"),
        // The table of a trigger is no query.
        ("CREATE TRIGGER g AFTER INSERT ON t FOR EACH ROW DELETE FROM u;", "trigger_table t, write u"),
        (
            "CREATE TRIGGER d.g AFTER INSERT ON d.t FOR EACH ROW SET @a = 1;",
            "trigger_table d.t",
        ),
        // Queries where the grammar has none.
        ("(SELECT 1) ORDER BY (SELECT a FROM t);", "read t"),
        ("DELETE FROM u ORDER BY (SELECT a FROM t) LIMIT 1;", "write u, read t"),
        ("SELECT 1 FROM (a JOIN b ON a.x = (SELECT f(x) FROM t)) LEFT JOIN (c, d) ON c.x IN (SELECT x FROM u);", "read a, read b, read t, read c, read d, read u, f("),
        // Foreign keys of a table in a body, or with a query after them.
        ("CREATE PROCEDURE p() CREATE TABLE x (a INT, FOREIGN KEY (a) REFERENCES t (a));", "foreign_key t"),
        ("CREATE TABLE x (a INT REFERENCES t (a)) AS SELECT a FROM u;", "foreign_key t, read u"),
        // Names with dollars, and quotes after the scope of a variable.
        ("SELECT * FROM a$b$c JOIN $x$ ON 1;", "read a$b$c, read $x$"),
        ("SELECT @@global.`x y`, f(1) FROM t;", "read t, f("),
        // What DELETE names is what it writes.
        ("DELETE x, u FROM t AS x JOIN u JOIN w;", "write t, write u, read w"),
    ] {
        assert_eq!(read(sql), expected, "{sql}");
    }
    let parameter = "CREATE PROCEDURE p(a INT DEFAULT (SELECT 1 FROM t)) SELECT 1;";
    let found = sites(parameter.as_bytes(), Flavor::MariaDb);
    assert_eq!(found.len(), 1);
    for name in ["a$b$c", "1a"] {
        let (found, error) = declared(&format!("CREATE TABLE {name} (a INT);"), SqlDialect::MySql);
        assert_eq!((found[0].1.as_str(), error), (name, None));
    }
}

// MySQL 8 reserved names that the files of older versions use.
#[test]
fn names_of_older_versions() {
    let sql = "CREATE TABLE groups (rank INT, system INT); SELECT rank, row FROM groups;";
    assert_eq!(declared(sql, SqlDialect::MySql).1, None);
    assert_eq!(sites(sql.as_bytes(), Flavor::MySql).len(), 1);
    assert!(declared("SELECT key FROM groups;", SqlDialect::MySql)
        .1
        .is_some());
}

// A file can rely on a server that runs in the Oracle mode.
#[test]
fn mariadb_oracle_mode_without_its_setting() {
    let sql = "CREATE PROCEDURE p AS c t.a%TYPE; BEGIN DELETE FROM t; END; SELECT 1 FROM u;";
    assert_eq!(declared(sql, SqlDialect::MariaDb).1, None);
    assert_eq!(sites(sql.as_bytes(), Flavor::MariaDb).len(), 2);
    assert!(declared(sql, SqlDialect::MySql).1.is_some());
}

// The server ends a statement where its rules do, under any delimiter.
#[test]
fn routines_end_where_their_block_does() {
    for (sql, expected) in [
        (
            "CREATE PROCEDURE p() IF a THEN DELETE FROM t; END IF; SELECT 1 FROM u;",
            "p:write t, :read u",
        ),
        (
            "CREATE PROCEDURE p() WHILE a DO DELETE FROM t; SET a = 0; END WHILE; SELECT 1 FROM u;",
            "p:write t, :read u",
        ),
        (
            "CREATE PROCEDURE p() l: LOOP DELETE FROM t; LEAVE l; END LOOP l; SELECT 1 FROM u;",
            "p:write t, :read u",
        ),
        (
            "CREATE PROCEDURE p() REPEAT DELETE FROM t; UNTIL a END REPEAT; SELECT 1 FROM u;",
            "p:write t, :read u",
        ),
        (
            "CREATE PROCEDURE p() CASE a WHEN 1 THEN DELETE FROM t; END CASE; SELECT 1 FROM u;",
            "p:write t, :read u",
        ),
        (
            "DELIMITER $$\nCREATE PROCEDURE p() BEGIN DELETE FROM t; END; SELECT 1 FROM u;\n$$",
            "p:write t, :read u",
        ),
        (
            "DELIMITER $$\nCREATE PROCEDURE p() IF a THEN DELETE FROM t; END IF; CALL p$$",
            "p:write t",
        ),
    ] {
        for dialect in [SqlDialect::MySql, SqlDialect::MariaDb] {
            let (found, error) = declared(sql, dialect);
            assert_eq!(error, None, "{sql}");
            assert_eq!(found.len(), 1, "{sql}");
            let sites: Vec<_> = sites(sql.as_bytes(), flavor(dialect))
                .into_iter()
                .map(|s| {
                    let owner = if found[0].2.contains(&s.offset) {
                        "p"
                    } else {
                        ""
                    };
                    format!("{owner}:{} {}", &s.kind[4..], s.table.join("."))
                })
                .collect();
            assert_eq!(sites.join(", "), expected, "{sql}");
        }
    }
}

// What an edit breaks is reported, and what stands around it is still read.
#[test]
fn broken_statements_keep_their_diagnostic() {
    for (sql, expected) in [
        ("SELEC 1;", ""),
        ("SELECT a FROM t WHERE;", "read t"),
        ("SELECT a b c FROM t;", "read t"),
        (
            "WITH c AS (SELECT 1) SELECT a b d FROM c JOIN t ON 1;",
            "read t",
        ),
        ("CREATE TABLE a (b INT;", "table a"),
        (
            "CREATE TABLE a (b INT c INT, d INT REFERENCES t);",
            "table a",
        ),
        ("CREATE TABLE a (b, c INT);", "table a"),
        ("CREATE TABLE a (b INT,, c INT);", "table a"),
        ("CREATE TABLE a (b INT NOTT NULL);", "table a"),
        ("CREATE TABLE a (b INT,);", "table a"),
        ("CREATE TABLE a (b VARCHAR(10);", "table a"),
        ("CREATE TABLE a (b INT) ENGIN InnoDB;", "table a"),
        ("CREATE TABLE a (b INT) ENGINE=;", "table a"),
        ("ALTER TABLE a ADD COLUMN b INT NOT;", ""),
        (
            "SELECT 1 FROM (a JOIN t ON) LEFT JOIN (c, d) ON 1;",
            "read a, read t, read c, read d",
        ),
        ("SELECT 1 FROM t WHERE a BETWEEN 1 AND;", "read t"),
        ("INSERT INTO t VALUES (1, 2;", "write t"),
        ("CREATE THING t;", ""),
        (
            "CREATE TRIGGER g AFTER INSERT ON t SELECT 1;",
            "trigger_table t, trigger g",
        ),
        (
            "CREATE PROCEDURE p() BEGIN DELETE FROM t;",
            "write t, function p",
        ),
        (
            "CREATE PROCEDURE p() BEGIN SELEC 1; DELETE FROM t; END; SELECT 1 FROM u;",
            "write t, read u, function p",
        ),
        (
            "CREATE PROCEDURE p() BEGIN SELECT 1;\nCREATE PROCEDURE q() DELETE FROM t;",
            "write t, function p, function q",
        ),
        (
            "DELIMITER $$\nCREATE PROCEDURE p() SELECT 1\nDELIMITER ;\nDELETE FROM t;",
            "write t, function p",
        ),
        ("SELECT @@session.;", ""),
        ("SELECT 'a FROM t;", ""),
        ("SELECT 1 FROM t; /* a", "read t"),
        ("SELECT 1 FROM t /*! WHERE 1;", "read t"),
    ] {
        for dialect in [SqlDialect::MySql, SqlDialect::MariaDb] {
            let (found, error) = declared(sql, dialect);
            assert!(error.is_some(), "{sql}");
            let sites = sites(sql.as_bytes(), flavor(dialect)).into_iter();
            let names = found.iter().map(|(kind, name, _)| format!("{kind} {name}"));
            let all: Vec<_> = sites
                .map(|s| format!("{} {}", &s.kind[4..], s.table.join(".")))
                .chain(names)
                .collect();
            assert_eq!(all.join(", "), expected, "{sql}");
        }
    }
}

// Forms that the reader once took for damage.
#[test]
fn rare_forms_that_the_servers_accept() {
    for sql in [
        "ALTER TABLE t;",
        "SELECT my_udf(a b, c AS 'd') FROM t;",
        "SELECT select.a FROM t.select;",
        "GRANT ALL ON t TO 'a'@'%'IDENTIFIED BY 'b';",
        "USE `a\nb`; SELECT 1;",
    ] {
        for dialect in [SqlDialect::MySql, SqlDialect::MariaDb] {
            if !(sql.starts_with("GRANT") && dialect == SqlDialect::MySql) {
                assert_eq!(declared(sql, dialect).1, None, "{sql}");
            }
        }
    }
    for sql in [
        "SELECT oracle_schema.TRIM(LEADING 'x' FROM a), oracle_schema.SUBSTR(a FROM 1 FOR 2) FROM t;",
        "SET sql_mode=ORACLE; BEGIN <<elseif>> NULL; END;",
        "CHANGE MASTER TO master_ssl = FALSE;",
    ] {
        assert_eq!(declared(sql, SqlDialect::MariaDb).1, None, "{sql}");
    }
    // No built-in function takes an alias, so this lost a comma.
    assert!(declared("SELECT concat(a b) FROM t;", SqlDialect::MySql)
        .1
        .is_some());
}

// Most evidence is common to both servers, and then MySQL stands for them.
#[test]
fn mariadb_without_its_name() {
    for sql in [
        "CREATE TABLE t (a INT) WITH SYSTEM VERSIONING;",
        "BEGIN NOT ATOMIC SELECT 1; END;",
        "DELETE FROM t WHERE a = 1 RETURNING a;",
    ] {
        assert_eq!(declared(sql, SqlDialect::MySql).1, None, "{sql}");
    }
    // Here it is more likely that something is missing or misspelled.
    for sql in ["CREATE TABLE t (a INT) ENGIEN=InnoDB;", "SELECT a FROM .t;"] {
        assert!(declared(sql, SqlDialect::MySql).1.is_some(), "{sql}");
        assert_eq!(declared(sql, SqlDialect::MariaDb).1, None, "{sql}");
    }
}

// The server may run with ANSI_QUOTES although no file says so.
#[test]
fn double_quotes_around_names_without_the_setting() {
    let sql = "CREATE TABLE \"t\" (\"a\" INT); SELECT \"a\" FROM \"t\";";
    assert_eq!(declared(sql, SqlDialect::MySql).1, None);
    assert_eq!(sites(sql.as_bytes(), Flavor::MySql)[0].table, ["\"t\""]);
}

// What the binder and the index of names make of the text.
#[test]
fn calls_and_tables_across_files() {
    let other = "CREATE TABLE `Order Items` (a INT); CREATE TABLE plain (a INT);\n\
        DELIMITER $$\nCREATE PROCEDURE Refresh_All() SELECT 1$$\nCREATE FUNCTION l() RETURNS INT RETURN 1$$";
    for (sql, expected) in [
        ("CREATE PROCEDURE p() CALL refresh_all;", "CALLS p -> Refresh_All"),
        ("CREATE PROCEDURE p() CALL `REFRESH_all`();", "CALLS p -> Refresh_All"),
        ("DELIMITER $$\nCREATE PROCEDURE p() CALL refresh_all$$", "CALLS p -> Refresh_All"),
        ("SELECT `PLAIN`.a FROM `plain` JOIN `order items`;", "USES_TYPE file -> Order Items, USES_TYPE file -> plain"),
        ("DELIMITER $$\nSELECT 1 FROM plain$$", "USES_TYPE file -> plain"),
        ("CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO DELETE FROM plain;", "USES_TYPE e -> plain"),
        (
            "CREATE PROCEDURE p() CREATE TABLE x (a INT, FOREIGN KEY (a) REFERENCES plain (a));",
            "USES_TYPE p -> plain",
        ),
        ("CREATE TRIGGER g AFTER INSERT ON plain FOR EACH ROW SET @a = l();", "CALLS g -> l, USES_TYPE g -> plain"),
        (
            "CREATE TABLE `a``b` (a INT); CREATE PROCEDURE `p``q`() SELECT 1 FROM `a``b`; CREATE PROCEDURE r() CALL `p``q`();",
            "CALLS r -> p`q, USES_TYPE p`q -> a`b",
        ),
        // A label, a literal and a column list call nothing.
        (
            "CREATE PROCEDURE p() BEGIN l: LOOP SELECT 'l()', \"l()\"; LEAVE l; END LOOP l; INSERT INTO l (a) VALUES (1); END;",
            "",
        ),
    ] {
        let (_, edges, failures) = linked("mysql", &[("a.sql", other), ("b.sql", sql)]);
        assert!(failures.is_empty(), "{sql}: {failures:?}");
        let edges: Vec<_> = edges.into_iter().collect();
        assert_eq!(edges.join(", "), expected, "{sql}");
    }
}

// `$$` ends a statement here, and a hash opens a comment.
#[test]
fn the_scan_shows_what_the_client_sends() {
    let sql =
        "USE shop;\nDELIMITER $$\nSELECT 'it\\'s', /*!50000 a */ b# it's\n$$\nDELIMITER ;\nUSE x";
    let text = |mask| String::from_utf8(scan(sql.as_bytes(), mask, Flavor::MySql)).expect("text");
    let words = |text: String| text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(
        words(text(Mask::Comments)),
        "USE shop; SELECT 'it\\'s', a b ; USE x"
    );
    assert_eq!(
        words(text(Mask::Literals)),
        "USE shop; SELECT ' ', a b ; USE x"
    );
}

// Other routes read every file as before.
#[test]
fn only_detected_files_reach_the_reader() {
    for (path, dialect) in [
        ("mysql/a.sql", SqlDialect::MySql),
        ("a.mariadb.sql", SqlDialect::MariaDb),
        ("a.sql", SqlDialect::Generic),
    ] {
        assert_eq!(super::super::detect(path, b"SELECT 1;").dialect, dialect);
    }
}

#[test]
fn every_rule_of_the_table_is_known() {
    assert!(syntax::unknown().is_empty(), "{:?}", syntax::unknown());
}

// A server takes some hundred levels, and a hostile file has any number.
#[test]
fn nesting_has_a_stack_of_its_own() {
    for (open, close) in [("(", ")"), ("f(", ")"), ("(SELECT ", ")")] {
        let sql = |n: usize| format!("SELECT {}1{};", open.repeat(n), close.repeat(n));
        assert_eq!(declared(&sql(400), SqlDialect::MariaDb).1, None, "{open}");
        let sql = open.repeat(20_000);
        assert!(declared(&format!("SELECT {sql}"), SqlDialect::MariaDb)
            .1
            .is_some());
    }
}

#[test]
fn versioned_comments_follow_the_server() {
    let sql = "/*!50701 CREATE TABLE a (x INT) */; /*M!100100 CREATE TABLE b (x INT) */;";
    for (dialect, name) in [(SqlDialect::MySql, "a"), (SqlDialect::MariaDb, "b")] {
        let (found, error) = declared(sql, dialect);
        assert_eq!(error, None);
        assert_eq!(
            found.iter().map(|(_, n, _)| n.as_str()).collect::<Vec<_>>(),
            [name]
        );
    }
}

#[test]
fn comments_follow_the_client_and_the_lexer() {
    for (sql, dialect) in [
        // The client skips a line that starts with -- between statements.
        (
            "--- a 'note'\n--disable_warnings\nSELECT 1;",
            SqlDialect::MySql,
        ),
        // Six digits need a space after them, and one comment can nest.
        (
            "SELECT a /*!080100 , b */ /*!801000 , c */ /*!999999 x /* y */ z */ FROM t;",
            SqlDialect::MySql,
        ),
        // Reversed comments run on the servers before that version.
        (
            "CREATE /*!100000 OR REPLACE */ TABLE /*!!100000 IF NOT EXISTS */ t (a INT);",
            SqlDialect::MariaDb,
        ),
    ] {
        assert_eq!(declared(sql, dialect).1, None, "{sql}");
    }
}

#[test]
fn ranges_hold_the_whole_statement() {
    let sql = "CREATE TABLE t (a INT) ENGINE=InnoDB COMMENT='x';\nDELIMITER //\nCREATE PROCEDURE p()\nBEGIN\n  SELECT 1;\nEND //\n";
    let (found, _) = declared(sql, SqlDialect::MySql);
    let text: Vec<_> = found.iter().map(|(_, _, r)| &sql[r.clone()]).collect();
    assert!(text[0].starts_with("CREATE TABLE") && text[0].ends_with("COMMENT='x'"));
    assert!(text[1].starts_with("CREATE PROCEDURE") && text[1].ends_with("END"));
}

// An unterminated literal or block must not panic, hang or move a line.
#[test]
fn truncated_files_keep_their_shape() {
    let sql = "DELIMITER $$\nCREATE PROCEDURE `p`(a INT)\nBEGIN\n  CASE a WHEN 1 THEN CALL `q`; END CASE;\n  INSERT INTO t VALUES ('x\\'\n', \"y\", @`z`);\nEND$$\nSELECT * FROM (a, b) JOIN c$$";
    for end in 0..sql.len() {
        let src = &sql[..end];
        for dialect in [SqlDialect::MySql, SqlDialect::MariaDb] {
            declared(src, dialect);
            for mask in [Mask::Comments, Mask::Literals, Mask::Calls] {
                let text = scan(src.as_bytes(), mask, flavor(dialect));
                let breaks = |s: &[u8]| s.iter().map(|b| *b == b'\n').collect::<Vec<_>>();
                assert_eq!(breaks(&text), breaks(src.as_bytes()));
            }
        }
    }
}

/// The expected text is what the production route emits for the functions that
/// it can read.
#[test]
fn a_routine_is_signed_with_its_whole_header() {
    let signatures = |sql: &str, dialect| {
        let p = super::super::prepare(sql.as_bytes(), dialect);
        let found = p.ddl.iter().map(|e| (e.name.clone(), e.signature.clone()));
        found.collect::<Vec<_>>()
    };
    for (sql, expected) in [
        (
            "CREATE FUNCTION f(a INT)\nRETURNS INT\nDETERMINISTIC\nRETURN a;\n",
            "CREATE FUNCTION f(a INT) RETURNS INT DETERMINISTIC",
        ),
        (
            "CREATE FUNCTION f(\n  a INT,\n  b INT\n)\nRETURNS BIGINT\nBEGIN\n  RETURN a;\nEND;\n",
            "CREATE FUNCTION f( a INT, b INT ) RETURNS BIGINT",
        ),
        (
            "CREATE FUNCTION f(a INT)\nRETURNS INT\nIF a = 1 THEN\n  RETURN 1;\nEND IF;\n",
            "CREATE FUNCTION f(a INT) RETURNS INT",
        ),
        (
            "CREATE FUNCTION f\nRETURNS STRING\nSONAME 'udf.so';\n",
            "CREATE FUNCTION f RETURNS STRING",
        ),
        (
            "CREATE PROCEDURE f(\n  IN a INT,\n  OUT b INT)\nBEGIN\n  SELECT 1;\nEND;\n",
            "CREATE PROCEDURE f( IN a INT, OUT b INT)",
        ),
        // So does the production route with a body in dollars.
        (
            "CREATE FUNCTION f(a INT)\nRETURNS INT\nLANGUAGE JAVASCRIPT\nAS $$\n  return a;\n$$;\n",
            "CREATE FUNCTION f(a INT)",
        ),
        // The body starts on the first line.
        (
            "CREATE FUNCTION f() RETURNS INT BEGIN\n  RETURN 1;\nEND;\n",
            "CREATE FUNCTION f() RETURNS INT BEGIN",
        ),
    ] {
        for dialect in [SqlDialect::MySql, SqlDialect::MariaDb] {
            let expected = ("f".to_owned(), expected.to_owned());
            assert_eq!(signatures(sql, dialect), [expected], "{sql}");
        }
    }
    let package = "SET sql_mode=ORACLE;\nDELIMITER //\nCREATE PACKAGE BODY p AS\n  FUNCTION f(a INT)\n  RETURN INT\n  AS\n  BEGIN\n    RETURN a;\n  END;\nEND;\n//\n";
    let found = signatures(package, SqlDialect::MariaDb);
    let member = found.iter().find(|(name, _)| name == "p.f");
    assert_eq!(member.expect("p.f").1, "FUNCTION f(a INT) RETURN INT");
}
