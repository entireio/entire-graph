//! What a file can cost the reader at most, in depth and in work.
use super::SqlDialect;

/// A chain of `count` links around `core`.
type Chain = fn(count: usize, core: &str) -> String;

fn dollars(count: usize, core: &str, head: &str) -> String {
    let open: String = (0..count).map(|n| format!("{head}$a{n}$\n")).collect();
    let close: String = (0..count).rev().map(|n| format!("$a{n}$;\n")).collect();
    format!("{open}{core};\n{close}")
}

const EXPLAINS: Chain = |n, core| format!("{}{core};", "EXPLAIN\n".repeat(n));
const PREPARES: Chain = |n, core| format!("{}{core};", "PREPARE a AS\n".repeat(n));
const TASKS: Chain = |n, core| format!("{}{core};", "CREATE TASK a AS\n".repeat(n));
const SCHEDULES: Chain = |n, core| {
    let head = "CREATE SCHEDULED QUERY a CRON '1' AS\n";
    format!("{}{core};", head.repeat(n))
};
const IMMEDIATE: Chain = |n, core| dollars(n, core, "EXECUTE IMMEDIATE ");
const ROUTINES: Chain = |n, core| dollars(n, core, "CREATE PROCEDURE p() LANGUAGE SQL AS ");

const ALL: [SqlDialect; 6] = [
    SqlDialect::BigQuery,
    SqlDialect::Snowflake,
    SqlDialect::Redshift,
    SqlDialect::Databricks,
    SqlDialect::Hive,
    SqlDialect::Trino,
];

/// Each form that holds another statement, in every dialect that reads it.
fn statement_chains() -> Vec<(SqlDialect, &'static str, Chain)> {
    let mut found = Vec::new();
    for dialect in ALL {
        found.push((dialect, "EXPLAIN", EXPLAINS));
        found.push((dialect, "PREPARE", PREPARES));
        // $a$ is a path in Hive.
        if dialect != SqlDialect::Hive {
            found.push((dialect, "EXECUTE IMMEDIATE", IMMEDIATE));
            found.push((dialect, "routine", ROUTINES));
        }
    }
    found.push((SqlDialect::Snowflake, "TASK", TASKS));
    found.push((SqlDialect::Hive, "SCHEDULED QUERY", SCHEDULES));
    found
}

/// Other forms that hold themselves: the text, without a limit on its links.
fn other_chains(n: usize) -> Vec<(SqlDialect, String)> {
    let chain = |head: &str, link: &str, tail: &str| format!("{head}{}{tail};", link.repeat(n));
    vec![
        (SqlDialect::Hive, chain("", "IF a\n", "PRINT 1")),
        (SqlDialect::Hive, chain("", ".IF a THEN\n", ".QUIT")),
        (
            SqlDialect::Hive,
            chain("", "DECLARE EXIT HANDLER FOR a\n", "SELECT 1"),
        ),
        (
            SqlDialect::Snowflake,
            chain("", "WITH p AS PROCEDURE () CALL\n", "p()"),
        ),
        (
            SqlDialect::Databricks,
            chain(
                "CREATE STREAMING TABLE t\n",
                "FLOW AUTO CDC FROM s\n",
                "KEYS (",
            ),
        ),
        (SqlDialect::BigQuery, chain("", "UPDATE a SET (\n", "")),
        (SqlDialect::Trino, chain("", "WITH a (\n", "SELECT 1")),
        (
            SqlDialect::Trino,
            chain("SELECT a\n", "AT TIME ZONE b\n", ""),
        ),
        (SqlDialect::Redshift, chain("SELECT\n", "INTERVAL -\n", "1")),
        (
            SqlDialect::Databricks,
            chain("SELECT a\n", "COLLATE @a\n", ""),
        ),
    ]
}

/// The declarations, and whether the file has a diagnostic.
fn read(dialect: SqlDialect, sql: &str) -> (Vec<String>, bool) {
    let p = super::super::prepare(sql.as_bytes(), dialect);
    assert_eq!(p.masked.len(), sql.len());
    let names = p.ddl.iter().map(|e| e.name.clone()).collect();
    (names, super::super::clean_tree(&p.masked).is_none())
}

/// As small as the stack of a worker, so that the limit has to hold there.
fn on_a_small_stack(run: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(2 * 1024 * 1024);
    let handle = thread.spawn(run).expect("a thread");
    handle.join().expect("no panic");
}

fn between_tables(text: &str) -> String {
    format!("CREATE TABLE first_one (a INT);\n{text}\nCREATE TABLE last_one (a INT);\n")
}

fn assert_keeps_its_neighbours(dialect: SqlDialect, text: &str) {
    let (names, flagged) = read(dialect, &between_tables(text));
    let start = &text[..text.len().min(60)];
    assert!(flagged, "{dialect:?} {start}");
    let has = |name: &str| names.iter().any(|n| n == name);
    assert!(has("first_one"), "{dialect:?} {start}");
    assert!(has("last_one"), "{dialect:?} {start}");
}

#[test]
fn a_chain_of_statements_is_read_up_to_a_limit() {
    on_a_small_stack(|| {
        for (dialect, form, chain) in statement_chains() {
            let short = chain(20, "SELECT 1 FROM t");
            let (_, flagged) = read(dialect, &between_tables(&short));
            assert!(!flagged, "{dialect:?} {form}");
            let found = super::uses(dialect, &short);
            assert!(!found.is_empty(), "{dialect:?} {form}");
            assert_keeps_its_neighbours(dialect, &chain(8_000, "SELECT 1 FROM t"));
        }
    });
}

#[test]
fn every_form_that_holds_itself_has_a_limit() {
    on_a_small_stack(|| {
        for (dialect, text) in other_chains(20_000) {
            assert_keeps_its_neighbours(dialect, &text);
        }
    });
}

// A literal is read by a reader of its own, which goes on from the depth of
// the outer one.
#[test]
fn a_literal_adds_to_the_depth_around_it() {
    let sql = format!("{}{}", "EXPLAIN\n".repeat(70), {
        IMMEDIATE(1, &format!("{}SELECT 1", "EXPLAIN\n".repeat(70)))
    });
    assert!(read(SqlDialect::Snowflake, &sql).1);
    let sql = IMMEDIATE(1, &format!("{}SELECT 1", "EXPLAIN\n".repeat(70)));
    assert!(!read(SqlDialect::Snowflake, &sql).1);
}

// These hold no further level, however many follow each other.
#[test]
fn long_lists_have_no_limit() {
    on_a_small_stack(|| {
        for (dialect, sql) in [
            (
                SqlDialect::BigQuery,
                format!(
                    "DECLARE a INT64 DEFAULT 1{};",
                    ",\nb INT64 DEFAULT 2".repeat(5_000)
                ),
            ),
            (
                SqlDialect::Hive,
                format!("SET VAR x = c{};", "%FOUND".repeat(5_000)),
            ),
        ] {
            assert!(!read(dialect, &sql).1, "{dialect:?}");
        }
    });
}

#[test]
fn a_hostile_file_costs_no_other_file_its_symbols() {
    use crate::model::{File, Inventory};
    if !crate::next::use_family("SQL") {
        return;
    }
    on_a_small_stack(|| {
        for (dialect, form, chain) in statement_chains() {
            let name = format!("{dialect:?}").to_lowercase();
            let file = |path: String, language: &str, text: String| File {
                id: format!("file:{path}"),
                path,
                language: language.into(),
                content: text.into_bytes(),
                ..Default::default()
            };
            let hostile = between_tables(&chain(8_000, "SELECT 1"));
            let valid = "CREATE TABLE beside (a INT);\n".to_owned();
            let mut inv = Inventory {
                full: true,
                files: vec![
                    file(format!("{name}/a.sql"), "SQL", hostile),
                    file(format!("{name}/b.sql"), "SQL", valid),
                    file("c.py".into(), "Python", "def keep():\n    pass\n".into()),
                ],
                ..Default::default()
            };
            crate::populate(&mut inv);
            let named = |name: &str| inv.files.iter().flat_map(|f| &f.symbols).any(|s| s.name == name);
            for kept in ["first_one", "last_one", "beside", "keep"] {
                assert!(named(kept), "{name} {form}: {kept}");
            }
            let failed: Vec<_> = inv.failures.iter().map(|f| f.file_path.as_str()).collect();
            assert_eq!(failed, [format!("{name}/a.sql")], "{name} {form}");
        }
    });
}
