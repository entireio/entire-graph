use super::*;
use crate::model::Inventory;

fn file(path: &str, src: &str) -> File {
    File {
        id: format!("file:{path}"),
        path: path.into(),
        language: "SQL".into(),
        content: src.into(),
        ..Default::default()
    }
}

fn read_all(files: &[(&str, &str)]) -> Inventory {
    let mut inv = Inventory {
        full: true,
        files: files.iter().map(|(p, s)| file(p, s)).collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    inv
}

fn recorded(inv: &Inventory, path: &str) -> String {
    let f = inv.files.iter().find(|f| f.path == path);
    let dialect = f.and_then(File::recorded_dialect);
    dialect.unwrap_or_default().into_owned()
}

const PLAIN: &str = "CREATE TABLE plain (a int);";
const MYSQL: &str = "CREATE TABLE a (b int) ENGINE=InnoDB;";
const POSTGRES: &str = "ALTER TABLE ONLY a ADD COLUMN b int;";
const ORACLE: &str = "CREATE TABLE a (b int) INITRANS 2;";

#[test]
fn neighbours_that_agree_decide() {
    if !crate::next::use_family("SQL") {
        return;
    }
    let one = read_all(&[("db/a.sql", MYSQL), ("db/x.sql", PLAIN)]);
    assert_eq!(recorded(&one, "db/x.sql"), "", "one is too few");
    let two = read_all(&[
        ("db/a.sql", MYSQL),
        ("db/b.sql", MYSQL),
        ("db/x.sql", PLAIN),
        ("db/own.sql", POSTGRES),
        ("db/sub/y.sql", PLAIN),
    ]);
    // Two of three are not nine in ten.
    assert_eq!(recorded(&two, "db/x.sql"), "");
    assert_eq!(recorded(&two, "db/own.sql"), "postgresql");
    let three = read_all(&[
        ("db/a.sql", MYSQL),
        ("db/b.sql", MYSQL),
        ("db/c.sql", MYSQL),
        ("db/x.sql", PLAIN),
        ("other/deep/y.sql", PLAIN),
    ]);
    assert_eq!(recorded(&three, "db/a.sql"), "mysql");
    assert_eq!(recorded(&three, "db/x.sql"), "mysql:neighbors");
    assert_eq!(recorded(&three, "other/deep/y.sql"), "mysql:neighbors");
}

#[test]
fn a_dialect_does_not_spread_across_folders_that_differ() {
    if !crate::next::use_family("SQL") {
        return;
    }
    let files: Vec<(String, &str)> = [("one", MYSQL), ("two", POSTGRES), ("three", ORACLE)]
        .iter()
        .flat_map(|(d, src)| (0..3).map(move |i| (format!("db/{d}/{i}.sql"), *src)))
        .collect();
    let mut all: Vec<_> = files.iter().map(|(p, s)| (p.as_str(), *s)).collect();
    all.extend([
        ("db/x.sql", PLAIN),
        ("x.sql", PLAIN),
        ("db/one/x.sql", PLAIN),
        ("db/four/x.sql", PLAIN),
        ("db/four/one.sql", MYSQL),
    ]);
    let inv = read_all(&all);
    for path in ["db/x.sql", "x.sql", "db/four/x.sql"] {
        assert_eq!(recorded(&inv, path), "", "{path}");
    }
    assert_eq!(recorded(&inv, "db/one/x.sql"), "mysql:neighbors");
}

// What several dialects share is decided by the neighbours among them, and
// never against what the file says.
#[test]
fn neighbours_choose_only_among_what_a_file_leaves_open() {
    if !crate::next::use_family("SQL") {
        return;
    }
    let db2 = "RUNSTATS ON TABLE a.b;";
    let inv = read_all(&[
        ("a.sql", db2),
        ("b.sql", db2),
        ("c.sql", "CREATE TABLE t (a VARCHAR2(9));"),
    ]);
    assert_eq!(recorded(&inv, "c.sql"), "db2:neighbors");
    let inv = read_all(&[
        ("a.sql", db2),
        ("b.sql", db2),
        ("d.sql", "SELECT * FROM [e];"),
    ]);
    let d = recorded(&inv, "d.sql");
    assert!(!d.contains("db2"), "no Db2 reads brackets: {d}");
}

#[test]
fn a_rejected_guess_goes_back_to_the_generic_rules() {
    if !crate::next::use_family("SQL") {
        return;
    }
    let broken = "CREATE TABLE a (b int);\nCREATE TABLE c (d int;;\nSELECT FROM WHERE;";
    let inv = read_all(&[("a.sql", MYSQL), ("b.sql", MYSQL), ("x.sql", broken)]);
    assert_eq!(recorded(&inv, "x.sql"), "generic:rejected-mysql");
    assert_eq!(inv.failures.len(), 1);
    assert!(!inv.files[2].symbols.is_empty());
}

/// The files as a cache returns them: what was read and decided, no more.
fn cached(inv: Inventory, edit: impl FnOnce(&mut Vec<File>)) -> Inventory {
    let mut files: Vec<File> = inv
        .files
        .into_iter()
        .map(|f| File {
            decision: Decision::of(&f),
            cached: true,
            symbols: f.symbols,
            ..file(&f.path, std::str::from_utf8(&f.content).unwrap_or_default())
        })
        .collect();
    edit(&mut files);
    let mut inv = Inventory {
        full: true,
        files,
        ..Default::default()
    };
    crate::populate(&mut inv);
    inv
}

#[test]
fn a_cached_file_follows_its_neighbours() {
    if !crate::next::use_family("SQL") {
        return;
    }
    let all = || read_all(&[("a.sql", MYSQL), ("b.sql", MYSQL), ("x.sql", PLAIN)]);
    let reread = |inv: &Inventory| {
        let again = inv.files.iter().filter(|f| f.reread);
        again.map(|f| f.path.clone()).collect::<Vec<_>>()
    };
    let same = cached(all(), |_| {});
    assert!(reread(&same).is_empty());
    assert_eq!(recorded(&same, "x.sql"), "mysql:neighbors");
    // A neighbour is removed.
    let fewer = cached(all(), |files| drop(files.remove(0)));
    assert_eq!(reread(&fewer), ["x.sql"]);
    assert_eq!(recorded(&fewer, "x.sql"), "");
    assert_eq!(fewer.files[1].symbols.len(), 1);
    // One is added that disagrees.
    let more = cached(all(), |files| files.push(file("c.sql", POSTGRES)));
    assert_eq!(reread(&more), ["x.sql"]);
    assert_eq!(recorded(&more, "x.sql"), "");
    // One moves to another directory.
    let moved = cached(all(), |files| files[0] = file("sub/a.sql", MYSQL));
    assert_eq!(recorded(&moved, "x.sql"), "");
    // Without its decision a file is read again, never trusted.
    let unknown = cached(all(), |files| files[2].decision = None);
    assert_eq!(reread(&unknown), ["x.sql"]);
    assert_eq!(recorded(&unknown, "x.sql"), "mysql:neighbors");
}

#[test]
fn files_can_refute_the_name_of_their_directory() {
    if !crate::next::use_family("SQL") {
        return;
    }
    let at = |n: usize| format!("Oracle/examples/{n}.sql");
    let paths: Vec<_> = (0..5).map(at).collect();
    let files = |sources: [&'static str; 5]| -> Inventory {
        let all: Vec<_> = paths.iter().map(String::as_str).zip(sources).collect();
        read_all(&all)
    };
    let inv = files([MYSQL, MYSQL, MYSQL, PLAIN, PLAIN]);
    assert_eq!(recorded(&inv, &paths[0]), "mysql");
    assert_eq!(recorded(&inv, &paths[3]), "mysql:neighbors");
    // A cache follows when one of the files that refute it is gone.
    let same = cached(inv, |_| {});
    assert!(same.files.iter().all(|f| !f.reread));
    assert_eq!(recorded(&same, &paths[0]), "mysql");
    let fewer = cached(same, |files| drop(files.remove(0)));
    assert!(fewer.files.iter().all(|f| f.reread));
    assert_eq!(recorded(&fewer, &paths[3]), "oracle");
    // Two are too few, and one file that confirms the name is enough here.
    for sources in [
        [MYSQL, MYSQL, PLAIN, PLAIN, PLAIN],
        [MYSQL, MYSQL, MYSQL, ORACLE, PLAIN],
    ] {
        let inv = files(sources);
        assert_eq!(recorded(&inv, &paths[0]), "oracle");
        assert_eq!(recorded(&inv, &paths[4]), "oracle");
    }
}

/// Each is accepted by some reader, and each is what a slip leaves behind.
#[test]
fn a_trial_does_not_hide_damage() {
    for sql in [
        "ALTER TABLE a ADD COLUMN COLUMN b INT",
        "SELECT a, b FROM t GROUP BY a, ",
        "SELECT STRUCT('alpha', ) x",
        "SELECT a,, b FROM t",
        "SELECT a, FROM t",
        "SELECT count() FROM system. .parts;",
        "CREATE VIEW v AS SELECT (1",
        "ALTER VIEW v RENAME TO",
        "DROP TABLE; SELECT 1;",
    ] {
        assert!(damaged(sql.as_bytes()), "{sql}");
        let inv = read_all(&[("x.sql", sql)]);
        assert!(!recorded(&inv, "x.sql").ends_with(":trial"), "{sql}");
    }
    for sql in [
        "CREATE FUNCTION hr.f() AS (1);",
        "SELECT CASE WHEN a THEN CASE WHEN b THEN 1 END END FROM t;",
        "SELECT a::int, b -- , ,\nFROM t WHERE c = ',,' AND ((d));",
        "SELECT 1, 1;",
    ] {
        assert!(!damaged(sql.as_bytes()), "{sql}");
    }
    let inv = read_all(&[(
        "x.sql",
        "{% macro m(r) %}\nalter tabel {{ r }} rename to b\n{% endmacro %\n",
    )]);
    assert!(!recorded(&inv, "x.sql").contains("sqlserver"));
}

/// A type that a routine returns is no table that it reads.
#[test]
fn no_reader_takes_a_returned_type_for_a_table() {
    if !crate::next::use_family("SQL") {
        return;
    }
    let mut wrong = Vec::new();
    for dialect in SqlDialect::ALL {
        for sql in [
            "CREATE FUNCTION f() RETURNS INT RETURN 1;",
            "CREATE FUNCTION f(a INT) RETURNS INT RETURN a;",
            "CREATE FUNCTION f(a INT) RETURNS VARCHAR(10) RETURN a;",
            "CREATE FUNCTION f() RETURNS INTEGER AS 'SELECT 1';",
            "CREATE FUNCTION f() RETURNS INT AS $$ SELECT 1 $$ LANGUAGE sql;",
            "CREATE FUNCTION f() RETURN NUMBER IS BEGIN RETURN 1; END;",
            "CREATE FUNCTION f() RETURNS INT BEGIN RETURN 1; END;",
            "CREATE FUNCTION f() RETURNS INT DETERMINISTIC RETURN 1;",
            "CREATE FUNCTION f() RETURNS BIGINT LANGUAGE SQL RETURN 1;",
            "CREATE FUNCTION f(a TIMESTAMP WITH TIME ZONE, b DOUBLE PRECISION) RETURNS TEXT RETURN 1;",
        ] {
            let mut f = file("x.sql", sql);
            let detected: Detected = dialect.into();
            f.sql = detected.into();
            let entities = prepare(sql.as_bytes(), dialect).ddl;
            f.symbols = crate::symbols::records("", &f, entities);
            let _ = tables::references(&f, |s| {
                wrong.push(format!("{dialect:?} {sql}: {} {:?}", s.kind, s.table));
            });
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A body on the first line is a part of the signature in every dialect that has a reader.
#[test]
fn a_signature_keeps_the_body_on_its_line() {
    if !crate::next::use_family("SQL") {
        return;
    }
    let sql = "CREATE FUNCTION hr.fn() RETURNS INT RETURN 1;";
    for dialect in SqlDialect::ALL.into_iter().filter(|d| d.handled()) {
        let path = format!("{}/a.sql", dialect.names().map_or("", |n| n.0));
        let inv = read_all(&[(&path, sql)]);
        let parsed = &inv.files[0].symbols;
        for s in parsed.iter().filter(|s| s.kind == "function") {
            assert_eq!(s.signature, &sql[..sql.len() - 1], "{dialect:?}");
        }
    }
}

// Each reader takes the second statement and not the first.
#[test]
fn a_strict_grammar_reads_a_command_to_its_end() {
    for (dialect, broken, whole) in [
        (
            SqlDialect::SqlServer,
            "BACKUP MASTER KEY TO FILE = 'a';",
            "BACKUP MASTER KEY TO FILE = 'a' ENCRYPTION BY PASSWORD = 'b';",
        ),
        (SqlDialect::Oracle, "@ @plan\n", "@@plan\n@plan b\n"),
        (
            SqlDialect::PostgreSql,
            "\\ \\set a b\nSELECT 1;",
            "\\set a b\nSELECT 1 \\; SELECT 2;",
        ),
        (
            SqlDialect::PostgreSql,
            "SELECT * FROM (f(a => 'x'));",
            "SELECT * FROM ((a JOIN f(1) ON TRUE)) b;",
        ),
        (
            SqlDialect::PostgreSql,
            "SELECT 1 AS a \\",
            "SELECT 1 AS a \\gset\n",
        ),
    ] {
        super::super::postgresql::assert_rejects(dialect, broken);
        let masked = super::super::prepare(whole.as_bytes(), dialect).masked;
        assert!(super::super::clean_tree(&masked).is_some(), "{whole}");
    }
}
