//! What a file can cost the reader at most, in depth and in work.
use super::{uses, work, SqlDialect};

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
            SqlDialect::Databricks,
            chain(
                "CREATE STREAMING TABLE t\n",
                "FLOW AUTO CDC FROM s\n",
                "KEYS (",
            ),
        ),
        (SqlDialect::BigQuery, chain("", "UPDATE a SET (\n", "")),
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
            let found = uses(dialect, &short);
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
        // No query, but telling that takes a look at the whole chain.
        let text = format!("{}SELECT 1;", "WITH a (\n".repeat(20_000));
        assert_keeps_its_neighbours(SqlDialect::Trino, &text);
    });
}

// The shared grammar reads what this reader gives up on, and its deadline would
// cost the file all its symbols.
#[test]
fn a_statement_past_the_limit_is_hidden_from_the_grammar() {
    for (dialect, text) in other_chains(500) {
        let p = super::super::prepare(between_tables(&text).as_bytes(), dialect);
        let left = String::from_utf8_lossy(&p.masked);
        assert_eq!(left.trim(), "}", "{dialect:?} {}", &text[..20]);
    }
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
    // By default, and with a route that has the SQL family.
    assert!(crate::next::use_family("SQL"), "the route leaves out SQL");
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
            let named = |name: &str| {
                inv.files
                    .iter()
                    .flat_map(|f| &f.symbols)
                    .any(|s| s.name == name)
            };
            for kept in ["first_one", "last_one", "beside", "keep"] {
                assert!(named(kept), "{name} {form}: {kept}");
            }
            let failed: Vec<_> = inv.failures.iter().map(|f| f.file_path.as_str()).collect();
            assert_eq!(failed, [format!("{name}/a.sql")], "{name} {form}");
        }
    });
}

/// Tokens the reader visits for one file, each time anew.
fn visits(dialect: SqlDialect, sql: &str) -> usize {
    work::visits(|| drop(uses(dialect, sql)))
}

fn assert_linear(dialect: SqlDialect, form: &str, text: impl Fn(usize) -> String) {
    // A few links are enough to show a cost that doubles with each one.
    let few = text(24);
    let (bytes, cost) = (few.len(), visits(dialect, &few));
    assert!(cost < 200 * bytes, "{dialect:?} {form}: {cost} for {bytes}");
    let [once, twice] = [500, 1_000].map(|n| visits(dialect, &text(n)));
    assert!(
        twice * 10 < once * 23,
        "{dialect:?} {form}: {once}, then {twice}"
    );
}

/// What stands between the name of a procedure and its body.
fn head(dialect: SqlDialect) -> &'static str {
    match dialect {
        SqlDialect::Snowflake => "() RETURNS INT LANGUAGE SQL AS",
        SqlDialect::Redshift => "() AS",
        SqlDialect::Databricks => "() LANGUAGE SQL AS",
        SqlDialect::Hive => "() IS",
        _ => "()",
    }
}

/// A procedure up to the end of its first statement, in each dialect.
fn procedure(dialect: SqlDialect, n: usize) -> String {
    let head = head(dialect);
    let (start, end) = if dialect == SqlDialect::BigQuery {
        ("`", "`")
    } else {
        ("", "")
    };
    format!("CREATE PROCEDURE p{n}{head} BEGIN SELECT 1 FROM {start}t{n}{end};\n")
}

#[test]
fn procedures_without_an_end_cost_no_more_than_their_text() {
    for dialect in ALL {
        let text = |n: usize| (0..n).map(|n| procedure(dialect, n)).collect::<String>();
        assert_linear(dialect, "procedures", text);
        let temporary = |n: usize| {
            let table = "CREATE TEMPORARY TABLE x (a INT);\nSELECT 1 FROM x;\n";
            let text = (0..n).map(|n| procedure(dialect, n) + table);
            text.collect::<String>()
        };
        assert_linear(dialect, "temporary tables", temporary);
        // Each of them still has its symbol and its table.
        let (names, flagged) = read(dialect, &text(200));
        assert!(flagged, "{dialect:?}");
        let expected: Vec<_> = (0..200).map(|n| format!("p{n}")).collect();
        assert_eq!(names, expected, "{dialect:?}");
        let found = uses(dialect, &text(200));
        for n in 0..200 {
            let table = format!("{} read t{n}", n + 1).to_lowercase();
            let here = found.iter().any(|f| f.to_lowercase() == table);
            assert!(here, "{dialect:?} {table}: {found:?}");
        }
    }
}

// Here every block has its end, and the statement around it fails later.
#[test]
fn a_mistake_behind_a_block_costs_no_second_reading_of_its_content() {
    assert_linear(SqlDialect::Snowflake, "no body", |n| {
        let head = "CREATE PROCEDURE p() RETURNS INT LANGUAGE JAVASCRIPT AS BEGIN SELECT 1;\n";
        head.repeat(n) + &"END;\n".repeat(n)
    });
}

#[test]
fn a_literal_is_read_once() {
    assert_linear(SqlDialect::Snowflake, "literals", |n| {
        let head = "CREATE PROCEDURE p() AS BEGIN SELECT 1;\nEXECUTE IMMEDIATE ";
        // Deeper literals cost their length at each level up to the limit.
        let level = |n: usize| dollars(20, "SELECT 1 FROM t", head) + &"SELECT 1;\n".repeat(n % 2);
        (0..n.div_ceil(20)).map(level).collect()
    });
    let sql = "CREATE PROCEDURE p() AS BEGIN SELECT 1;\nEXECUTE IMMEDIATE $$SELECT 1 FROM t$$;";
    assert_eq!(uses(SqlDialect::Snowflake, sql), ["2 read T"]);
}

#[test]
fn a_sum_of_intervals_is_read_once() {
    for dialect in ALL {
        assert_linear(dialect, "sum", |n| {
            format!("SELECT a{} FROM t;", "\n+ INTERVAL '1 day'".repeat(n))
        });
        let sql = "SELECT a + INTERVAL '1 day' + INTERVAL '2 day' FROM t;";
        assert!(!read(dialect, sql).1, "{dialect:?}");
        // The sum belongs to the interval only if its unit follows.
        for (sum, flagged) in [
            ("b + 1 DAY", false),
            ("b + INTERVAL 1 DAY", false),
            ("b + interval DAY", false),
            ("b + 1", false),
            ("b + 1 c d", true),
        ] {
            let sql = format!("SELECT INTERVAL {sum} FROM t;");
            assert_eq!(read(dialect, &sql).1, flagged, "{dialect:?} {sql}");
        }
    }
}

// Each level has two ways to be read, and only the text in the middle shows
// which one is right.
#[test]
fn a_second_way_to_read_a_level_doubles_nothing() {
    let nested = |open: &'static str, core: &'static str, close: &'static str| {
        move |n: usize| {
            // Levels up to the limit, and then more statements.
            let statement = format!("{}{core}{};\n", open.repeat(30), close.repeat(30));
            statement.repeat(n.div_ceil(30))
        }
    };
    for (form, text) in [
        ("settings", nested("SET x = (* EXCEPT (a = ", "!", "))")),
        ("lists", nested("SELECT * EXCEPT ((a = ", "!", "))")),
        ("tables", nested("SELECT f(TABLE IDENTIFIER(", "a b", "))")),
        ("types", nested("SELECT a::t(b OPTIONS (c = ", "!", "))")),
    ] {
        assert_linear(SqlDialect::Databricks, form, text);
    }
}

#[test]
fn scans_do_not_start_over_for_each_statement() {
    let repeat = |text: &'static str| move |n: usize| text.repeat(n);
    for (dialect, text) in [
        (SqlDialect::BigQuery, "SELECT 1 FROM a.b AS c;\n"),
        (
            SqlDialect::Trino,
            "SELECT 1 FROM a MATCH_RECOGNIZE (PATTERN (;\n",
        ),
        (SqlDialect::Databricks, "1$é1$é"),
    ] {
        assert_linear(dialect, text, repeat(text));
    }
    let sql = "SELECT 1 FROM a MATCH_RECOGNIZE (PATTERN (b ; c) DEFINE b AS d > 1);";
    assert!(!read(SqlDialect::Trino, sql).1);
}

// A literal sees the temporary tables around it, and they stay after it.
#[test]
fn a_literal_leaves_the_temporary_tables_around_it() {
    let sql = "CREATE PROCEDURE p() AS BEGIN CREATE TEMP TABLE x (a INT);
EXECUTE IMMEDIATE $$SELECT 1 FROM x, t$$;
SELECT 1 FROM x, u;
END;";
    assert_eq!(uses(SqlDialect::Snowflake, sql), ["2 read T", "3 read U"]);
}

// What a failed attempt found is gone, and so is found again.
#[test]
fn a_second_way_finds_the_tables_of_the_first() {
    let sql = "CREATE TABLE a OPTIONS (b = (WITH FUNCTION f() BEGIN SELECT 1 FROM t; END SELECT 1 FROM u d e));";
    let found = uses(SqlDialect::BigQuery, sql);
    assert!(found.iter().any(|f| f == "1 read t"), "{found:?}");
}

// The block of a function in a query has aliases of its own.
#[test]
fn a_block_in_a_query_keeps_the_aliases_around_it() {
    let sql =
        "SELECT 1 FROM a x, (WITH FUNCTION f() BEGIN SELECT 1 FROM b y; END SELECT 1 FROM c, x.z);";
    for dialect in [SqlDialect::BigQuery, SqlDialect::Redshift] {
        let found = uses(dialect, sql);
        for table in ["a", "b", "c"] {
            let read = format!("1 read {table}");
            assert!(found.contains(&read), "{dialect:?} {found:?}");
        }
        assert!(!found.contains(&"1 read x.z".to_owned()), "{dialect:?}");
    }
}

// The reader remembers what it read in a procedure without an end. A temporary
// table there hides nothing from the procedures after it.
#[test]
fn a_temporary_table_hides_nothing_behind_a_procedure_without_an_end() {
    for dialect in ALL {
        let head = head(dialect);
        let sql = format!(
            "CREATE TABLE x (a INT);
CREATE PROCEDURE p0{head} BEGIN
CREATE TEMPORARY TABLE x (a INT);
SELECT 1;
CREATE PROCEDURE p1{head} BEGIN SELECT a FROM x; END;
CREATE PROCEDURE p2{head} BEGIN SELECT 1; SELECT a FROM x; END;
CREATE PROCEDURE p3{head} BEGIN CREATE TEMPORARY TABLE x (a INT); SELECT a FROM x; END;
CREATE VIEW v AS SELECT a FROM x;"
        );
        let mut found = uses(dialect, &sql);
        found.iter_mut().for_each(|f| *f = f.to_ascii_lowercase());
        assert_eq!(found, ["5 read x", "6 read x", "8 read x"], "{dialect:?}");
    }
}

// For every script of up to five of these pieces.
#[test]
fn what_is_remembered_changes_nothing() {
    let pieces = [
        "CREATE PROCEDURE p() AS BEGIN\n",
        "CREATE TEMP TABLE x (a INT);\n",
        "SELECT 1 FROM x;\n",
        "EXECUTE IMMEDIATE $$SELECT 1 FROM x$$;\n",
        "SELECT 1;\n",
        "END;\n",
    ];
    // A literal with procedures of its own, one of them without an end.
    let literal = "EXECUTE IMMEDIATE $a$CREATE PROCEDURE q() AS BEGIN
CREATE TEMP TABLE x (a INT); EXECUTE IMMEDIATE $$SELECT 1 FROM x$$;
CREATE PROCEDURE r() AS BEGIN SELECT 1 FROM x, y; END;$a$;\n";
    let with_literal = [pieces[0], pieces[1], literal, pieces[2], pieces[5]];
    let texts = super::super::shared::texts;
    for sql in texts(&pieces, 5).into_iter().chain(texts(&with_literal, 4)) {
        let read = || uses(SqlDialect::Snowflake, &sql);
        assert_eq!(read(), work::without_memory(read), "{sql}");
    }
}

/// Statements that hold `table` at some depth of their own.
fn holders(dialect: SqlDialect) -> Vec<(&'static str, Box<dyn Fn(&str) -> String>)> {
    let query = |levels: usize, table: &str| {
        let (open, close) = ("(".repeat(levels), ")".repeat(levels));
        format!("SELECT a FROM {open}SELECT a FROM {table}{close}")
    };
    let mut all: Vec<(_, Box<dyn Fn(&str) -> String>)> = vec![
        ("query", Box::new(move |t| query(40, t) + ";\n")),
        (
            "type or call",
            Box::new(move |t| format!("SELECT a::NUMBER + ({});\n", query(20, t))),
        ),
    ];
    // $$ is a path in Hive, and a quoted body there is no SQL.
    if matches!(dialect, SqlDialect::Snowflake | SqlDialect::Databricks) {
        for levels in [1, 12, 40] {
            let form = move |t: &str| format!("EXECUTE IMMEDIATE $${}$$;\n", query(levels, t));
            all.push(("literal", Box::new(form)));
        }
        // The reader does not come back to the first statement of a block.
        let inner = format!("CREATE PROCEDURE q{} BEGIN ", head(dialect));
        for head in ["", "IF a THEN "] {
            for tail in ["", " END x y z;"] {
                let open = format!("EXECUTE IMMEDIATE $${inner}{head}");
                let form = move |t: &str| format!("{open}{};{tail}$$;\n", query(40, t));
                all.push(("block in a literal", Box::new(form)));
            }
        }
        all.push((
            "literal in a literal",
            Box::new(move |t| {
                let inner = query(12, t);
                format!("EXECUTE IMMEDIATE $a$BEGIN EXECUTE IMMEDIATE $${inner}$$; END;$a$;\n")
            }),
        ));
    }
    all
}

// What the limit of depth cuts short inside many procedures without an end is
// read again where fewer of them are around it, once at each depth at most.
#[test]
fn procedures_without_an_end_lose_no_table_to_the_limit() {
    let assert_bounded = |dialect, form: &str, text: &dyn Fn(usize) -> String| {
        for n in [150, 600] {
            let text = text(n);
            let (bytes, cost) = (text.len(), visits(dialect, &text));
            assert!(cost < 250 * bytes, "{dialect:?} {form}: {cost} for {bytes}");
        }
    };
    for dialect in ALL {
        for (form, holder) in holders(dialect) {
            for closed in [false, true] {
                let text = |n: usize| {
                    let one = |n| {
                        let end = if closed && n % 2 == 1 { "END;\n" } else { "" };
                        procedure(dialect, n) + &holder(&format!("u{n}")) + end
                    };
                    (0..n).map(one).collect::<String>()
                };
                let found = uses(dialect, &text(150)).join(" ").to_lowercase();
                let found: std::collections::HashSet<_> = found.split(' ').collect();
                let lost: Vec<_> = (0..150)
                    .filter(|n| !found.contains(&*format!("u{n}")))
                    .collect();
                assert!(lost.is_empty(), "{dialect:?} {form} {closed}: {lost:?}");
                assert_bounded(dialect, form, &text);
            }
        }
        // The shared grammar does not get what is read again.
        let left = |n: usize| {
            let text: String = (0..n).map(|n| procedure(dialect, n)).collect();
            let masked = super::super::prepare(text.as_bytes(), dialect).masked;
            masked.iter().filter(|b| !b.is_ascii_whitespace()).count()
        };
        // One sign for each procedure, which marks the error.
        assert!(left(600) <= left(150) + 450, "{dialect:?}");
        // Too deep wherever it is read.
        for deep in ["EXPLAIN\n".repeat(200), "SELECT (".repeat(200)] {
            assert_bounded(dialect, "deep", &|n| {
                (0..n).map(|n| procedure(dialect, n)).collect::<String>() + &deep
            });
        }
    }
}

// Each level of literals is read again at less depth, and so is the next one in
// it. What is found out in a literal is kept for the whole file, so the work
// does not multiply with the levels.
#[test]
fn literals_in_literals_are_read_once_at_each_depth() {
    for dialect in [SqlDialect::Snowflake, SqlDialect::Databricks] {
        let core = |t: &str| {
            let (open, close) = ("(".repeat(60), ")".repeat(60));
            format!("SELECT a FROM {open}SELECT a FROM {t}{close};\n")
        };
        let nested = |levels: usize, each: usize| {
            (0..levels).fold(core("core"), |inner, level| {
                let procedures: String = (0..each).map(|n| procedure(dialect, n)).collect();
                let before = core(&format!("u{level}"));
                format!("{procedures}{before}EXECUTE IMMEDIATE $a{level}$\n{inner}$a{level}$;\n")
            })
        };
        for each in [20, 130] {
            for levels in [2, 4, 6] {
                let text = nested(levels, each);
                let found = uses(dialect, &text).join(" ").to_lowercase() + " ";
                for table in (0..levels)
                    .map(|n| format!("u{n}"))
                    .chain(["core".to_owned()])
                {
                    let read = format!(" read {table} ");
                    assert!(
                        found.contains(&read),
                        "{dialect:?} {levels} {table}: {found}"
                    );
                }
                let (bytes, cost) = (text.len(), visits(dialect, &text));
                assert!(
                    cost < 250 * bytes,
                    "{dialect:?} {each} {levels}: {cost} for {bytes}"
                );
            }
        }
    }
}

// A literal that is read again declares nothing twice.
#[test]
fn what_is_read_again_is_declared_once() {
    for dialect in [SqlDialect::Snowflake, SqlDialect::Databricks] {
        let procedures: String = (0..120).map(|n| procedure(dialect, n)).collect();
        let (open, close) = ("(".repeat(60), ")".repeat(60));
        let query = format!("SELECT a FROM {open}SELECT a FROM t{close}");
        let text = format!(
            "{procedures}EXECUTE IMMEDIATE $$CREATE TASK k WAREHOUSE = w AS SELECT 1;
CREATE VIEW v AS SELECT 1;
{query};$$;\n"
        );
        let declared = super::super::prepare(text.as_bytes(), dialect).ddl;
        let mut names: Vec<_> = declared.iter().map(|d| d.name.as_str()).collect();
        let all = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(all, names.len(), "{dialect:?} {all} symbols");
        let task = names.contains(&"k");
        assert_eq!(task, dialect == SqlDialect::Snowflake, "{dialect:?}");
    }
}
