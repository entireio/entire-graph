//! Whether a text has the marks of an edit that went wrong. A trial asks this
//! before it lets any reader that accepts a text call it clean: some dialect
//! takes nearly each of these, so that one of them does is no reason to.

use super::visited;
use ahead::Ahead;

/// Text that counts each look at it. `tokens` has no other way to its bytes, so
/// a scan that it repeats for every token cannot hide from the tests.
mod ahead {
    use super::super::visited;

    #[derive(Clone, Copy)]
    pub(super) struct Ahead<'a>(&'a [u8]);

    impl<'a> Ahead<'a> {
        pub fn new(src: &'a [u8]) -> Self {
            Self(src)
        }

        pub fn from(self, at: usize) -> Self {
            Self(&self.0[at..])
        }

        pub fn first(self) -> Option<u8> {
            self.bytes().next().copied()
        }

        pub fn bytes(self) -> impl Iterator<Item = &'a u8> {
            self.0.iter().inspect(|_| visited(1))
        }

        pub fn text(self, len: usize) -> &'a [u8] {
            visited(len);
            &self.0[..len]
        }

        pub fn starts_with(self, text: &[u8]) -> bool {
            visited(text.len());
            self.0.starts_with(text)
        }

        /// The end of the first `close` from `from` on, or of everything.
        pub fn until(self, from: usize, close: &[u8]) -> usize {
            let rest = &self.0[from..];
            let end = match rest.windows(close.len()).position(|w| w == close) {
                Some(i) => i + close.len(),
                None => rest.len(),
            };
            visited(end);
            from + end
        }
    }
}

struct Token<'a> {
    text: &'a [u8],
    /// Whether nothing stands between it and the token before.
    touches: bool,
    /// For `@`, whether more follows on the line than white space.
    inside: bool,
}

/// Words that need something after them.
const OPEN: [&str; 35] = [
    "select",
    "from",
    "where",
    "and",
    "or",
    "not",
    "on",
    "to",
    "as",
    "set",
    "by",
    "into",
    "values",
    "join",
    "table",
    "view",
    "in",
    "is",
    "like",
    "using",
    "with",
    "create",
    "alter",
    "drop",
    "insert",
    "update",
    "delete",
    "grant",
    "returns",
    "exists",
    "column",
    "constraint",
    "if",
    "add",
    "rename",
];
/// Keywords whose misspelling can read as a name.
const OFTEN: [&str; 12] = [
    "select", "from", "where", "table", "values", "create", "insert", "update", "delete", "join",
    "function", "view",
];
/// Words that are close to one of them, but are words themselves.
const ALIKE: [&str; 4] = ["value", "here", "able", "tale"];
/// What can follow the star of a list.
const STARRED: [&str; 17] = [
    "from",
    "into",
    "except",
    "exclude",
    "replace",
    "rename",
    "ilike",
    "like",
    "apply",
    "columns",
    "union",
    "intersect",
    "minus",
    "order",
    "limit",
    "as",
    "qualify",
];
/// What can stand before a query in parentheses that is no table expression.
const BEFORE: [&str; 9] = [
    "array", "exists", "not", "any", "all", "some", "lateral", "in", "table",
];

const UNITS: [&str; 7] = ["year", "month", "week", "day", "hour", "minute", "second"];
/// What a statement that starts with FROM goes on to do.
const QUERIES: [&str; 4] = ["select", "insert", "map", "reduce"];

/// Whether DEFAULT is the value of what comes before it.
fn valued(before: &[u8]) -> bool {
    !word(before) || is(before, &["set", "drop", "to", "as", "is"])
}

fn is(text: &[u8], words: &[&str]) -> bool {
    words
        .iter()
        .any(|w| text.eq_ignore_ascii_case(w.as_bytes()))
}

fn in_word(c: &u8) -> bool {
    c.is_ascii_alphanumeric() || *c == b'_' || !c.is_ascii()
}

fn word(text: &[u8]) -> bool {
    text.first().is_some_and(in_word) && !text[0].is_ascii_digit()
}

fn quoted(text: &[u8]) -> bool {
    matches!(text.first(), Some(b'\'' | b'"' | b'`'))
}

/// Whether `text` is one of `OFTEN` without an inner letter, or with two
/// neighbouring letters exchanged.
fn slip(text: &[u8]) -> bool {
    let text = text.to_ascii_lowercase();
    !is(&text, &ALIKE)
        && OFTEN.iter().any(|right| {
            let right = right.as_bytes();
            let same = text.iter().zip(right).take_while(|(a, b)| a == b).count();
            let (rest, wanted) = (&text[same..], &right[same..]);
            let missing = text.len() + 1 == right.len() && rest == &wanted[1..];
            let swapped = text.len() == right.len()
                && rest.len() > 1
                && (rest[0], rest[1]) == (wanted[1], wanted[0])
                && rest[2..] == wanted[2..];
            missing || swapped
        })
}

fn tokens(src: &[u8]) -> Vec<Token<'_>> {
    let src = Ahead::new(src);
    let (mut tokens, mut at, mut end) = (Vec::new(), 0, 0);
    while let Some(first) = src.from(at).first() {
        let rest = src.from(at);
        let (len, skip) = match first {
            c if c.is_ascii_whitespace() => (1, true),
            b'-' if rest.starts_with(b"--") => (rest.until(2, b"\n"), true),
            b'/' if rest.starts_with(b"/*") => (rest.until(2, b"*/"), true),
            b'{' if rest.starts_with(b"{#") => (rest.until(2, b"#}"), true),
            q @ (b'\'' | b'"' | b'`') => (rest.until(1, &[q]), false),
            c if in_word(&c) => (rest.bytes().take_while(|c| in_word(c)).count(), false),
            _ => (1, false),
        };
        if !skip {
            // Only up to the first byte that is not a blank. Reading each line
            // to its end for every token takes the square of its length.
            let inside = || {
                let after = rest.from(1);
                after.first() == Some(b' ')
                    && after
                        .bytes()
                        .take_while(|c| **c != b'\n')
                        .any(|c| !c.is_ascii_whitespace())
            };
            tokens.push(Token {
                text: rest.text(len),
                touches: at == end && at > 0,
                inside: first == b'@' && inside(),
            });
            end = at + len;
        }
        at += len;
    }
    tokens
}

/// For each token, whether FROM follows before the next closing parenthesis.
/// From the end, so that nested `(BOTH` do not each read the rest of the text.
fn before_from(tokens: &[Token]) -> Vec<bool> {
    let mut found = false;
    let mut all: Vec<_> = tokens
        .iter()
        .rev()
        .inspect(|_| visited(1))
        .map(|t| {
            found = t.text != b")" && (found || is(t.text, &["from"]));
            found
        })
        .collect();
    all.reverse();
    all
}

/// What one level of parentheses holds so far of a query.
#[derive(Clone, Copy, Default)]
struct Level<'a> {
    /// What stands before its parenthesis.
    before: &'a [u8],
    /// Hive: FROM t SELECT a WHERE b
    first: bool,
    select: bool,
    from: bool,
}

pub(super) fn damaged(src: &[u8]) -> bool {
    let halfway = |t: &[u8]| matches!(t, b"," | b"=" | b"." | b"+" | b"(" | b"<") || is(t, &OPEN);
    let tokens = tokens(src);
    let before_from = before_from(&tokens);
    let at = |i: Option<usize>| i.and_then(|i| tokens.get(i)).map_or(&b";"[..], |t| t.text);
    let mut levels = vec![Level::default()];
    for (i, token) in tokens.iter().enumerate() {
        let text = token.text;
        let [last, before] = [1, 2].map(|k| at(i.checked_sub(k)));
        let [next, after] = [1, 2].map(|k| at(Some(i + k)));
        let twice = text.eq_ignore_ascii_case(last)
            && if word(text) {
                !is(text, &["end"])
            } else {
                // The literals of one list can be equal, but a comma divides them.
                matches!(text, b"," | b";") && i > 0
                    || quoted(text) && !token.touches
                    || !token.touches
                        && (b"=.:%!+*<>|&/?".contains(&text[0]) || text[0].is_ascii_digit())
            };
        // `table@` needs the name of an index. Alone at the end of a line it is
        // a terminator.
        let torn = text == b"@" && token.inside
            || last == b"(" && text == b","
            || last == b","
                && (matches!(text, b")" | b";")
                    || is(text, &["from", "where", "having"])
                    || is(text, &["order", "group"]) && is(next, &["by"]))
            || text == b";" && i > 0 && halfway(last);
        let named = word(next) && !is(next, &["as", "from", "in", "is", "and", "or", "like", "on"]);
        let misspelt = word(text)
            && last != b"."
            && (named || next == b"(" || quoted(next) || next == b"*")
            && slip(text);
        // SELECT * FROM t without FROM, and SELECT count(*) without count
        let star = text == b"*" && is(last, &["select"]) && word(next) && !is(next, &STARRED)
            || text == b"*"
                && last == b"("
                && next == b")"
                && (!(word(before) || quoted(before)) || is(before, &["select"]));
        // f(1) as a statement, and WITH a (SELECT 1)
        let bare = text == b"(" && word(last) && before == b";" && !is(last, &OPEN);
        let table = text == b"("
            && is(next, &["select"])
            && word(last)
            && !is(last, &BEFORE)
            && !is(last, &OPEN)
            && (is(before, &["with"]) || before == b"," && at(i.checked_sub(3)) == b")");
        let delete = is(text, &["where"]) && (is(before, &["delete"]))
            || is(text, &["delete"])
                && word(next)
                && word(after)
                && is(at(Some(i + 3)), &["where"])
                && !is(next, &["from"]);
        // a.b LIKE 'c' without LIKE, and ADD COLUMN a without its type
        let lone = text[0] == b'\'' && word(last) && before == b"." && !token.touches;
        let untyped = (text == b";" || i + 1 == tokens.len()) && {
            let end = i + usize::from(text != b";");
            let back = |k: usize| at(end.checked_sub(k));
            word(back(1)) && is(back(2), &["column", "constraint"]) && is(back(3), &["add"])
        };
        let level = *levels.last().unwrap_or(&Level::default());
        let operator = |t: &[u8]| {
            matches!(t, b"+" | b"-" | b"*" | b"/" | b"<" | b">" | b"=" | b"(")
                || is(t, &["select", "then", "else", "when", "and", "or", "where"])
        };
        let apart = |t: &[u8]| !word(t) && !quoted(t);
        let broken = [
            // SELECT (1 AS int)
            is(text, &["as"]) && !level.select && levels.len() > 1 && operator(level.before),
            // a."b" 'c', = "a" "b" and CAST("a" "b" AS int)
            quoted(text)
                && quoted(last)
                && !token.touches
                && (text[0] == b'\'' && last[0] != b'\''
                    || matches!(before, b"=" | b"<" | b">")
                    || word(level.before)
                        && !level.select
                        && !is(level.before, &OPEN)
                        && matches!(before, b"(" | b"." | b",")
                        && is(next, &["as"])),
            // GROUP a
            level.select
                && is(text, &["group"])
                && !is(next, &["by"])
                && !is(last, &["within"])
                && (word(next) || next == b"("),
            // INTERVAL without an amount
            is(text, &["interval"])
                && (operator(last) || is(last, &["from"]))
                && (apart(next)
                    && !matches!(next, b"(" | b"-" | b"+" | b"?" | b"$" | b":" | b"@" | b"{")
                    || is(next, &UNITS)),
            // a0.5 from a * 0.5
            text == b"."
                && word(last)
                && token.touches
                && next[0].is_ascii_digit()
                && before != b".",
            // (DISTINCT a), and TRIM(BOTH a)
            is(text, &["distinct"]) && last == b"(" && !word(before) && !quoted(before)
                || is(text, &["distinct"]) && last == b"(" && is(before, &["select"]),
            is(text, &["both", "leading", "trailing"]) && last == b"(" && !before_from[i],
            // FROM (VALUES (1)) AS (a)
            text == b"("
                && is(last, &["as"])
                && before == b")"
                && level.select
                && level.from
                && !is(next, &["select", "with", "values"])
                && next != b"(",
            // SELECT a t ORDER BY b
            is(text, &["order"])
                && is(next, &["by"])
                && level.select
                && !level.from
                && levels.len() == 1,
            // FROM t WHERE a
            is(text, &["from"])
                && last == b";"
                && !tokens[i..]
                    .iter()
                    .inspect(|_| visited(1))
                    .take_while(|t| t.text != b";")
                    .any(|t| is(t.text, &QUERIES)),
            // VARCHAR(), DEFAULT, and FROM .a
            text == b")" && last == b"(" && is(before, &["varchar", "char", "decimal", "numeric"]),
            is(text, &["default"])
                && matches!(next, b"," | b")")
                && (word(last) && !valued(last) || last == b")"),
            text == b"," && is(last, &["select", "distinct"])
                || text == b"." && is(last, &["from", "join", "into", "table", "select"])
                || text == b"=" && (is(last, &OPEN) || is(last, &["when", "then"])),
            // a int DEFAULT
            (text == b";" && is(last, &["default"]) && !valued(before))
                || i + 1 == tokens.len() && is(text, &["default"]) && !valued(last),
        ];
        if broken.contains(&true)
            || twice
            || torn
            || misspelt
            || star
            || bare
            || table
            || delete
            || lone
            || untyped
        {
            return true;
        }
        let Some(level) = levels.last_mut() else {
            return true;
        };
        if text == b"(" {
            levels.push(Level {
                before: last,
                ..Level::default()
            });
        } else if text == b")" {
            levels.pop();
            if levels.is_empty() {
                return true;
            }
        } else if text == b";" {
            *level = Level::default();
        } else if is(text, &["select"]) {
            level.select = true;
            level.from = level.first;
        } else if is(text, &["from"]) {
            level.first |= !level.select;
            level.from = true;
        } else if is(text, &["where"]) || is(text, &["group"]) && is(next, &["by"]) {
            // SELECT a t WHERE b
            if level.select && !level.from {
                return true;
            }
        }
    }
    levels.len() != 1 || halfway(at(tokens.len().checked_sub(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_edit_leaves_marks() {
        for sql in [
            "SELECT 1;; SELECT 2",
            "SELECT a ! ! = 0 FROM t",
            "SELECT 'a' 'a'",
            "ALTER TABLE t DROP CONSTRAINT",
            "slect ((a))",
            "DELETE form hits WHERE a",
            "JOIN (vaules ('a', 1))",
            "SELECT * foo WHERE a = 1",
            "SELECT ( * ) FROM t",
            "f ( 1 )",
            "WITH a AS (SELECT 1), b (SELECT 2) SELECT 3",
            "WITH a (SELECT 1) SELECT 2",
            "DELETE accounts WHERE a",
            "SELECT a clicks GROUP BY a",
            "SELECT a clicks WHERE a",
            "SELECT a FROM t WHERE t.b 'c%'",
            "ALTER TABLE t ADD COLUMN a",
            "ALTER TABLE t ADD COLUMN a int DEFAULT",
            "SELECT (1 AS int)",
            "SELECT '1' - ('a' AS date)",
            "SELECT 1 FROM t WHERE \"a\".\"b\" 'c'",
            "SELECT 1 FROM t WHERE \"a\" = \"b\" \"c\"",
            "SELECT a FROM t GROUP a",
            "SELECT EXTRACT(year FROM INTERVAL)",
            "SELECT a FROM t GROUP BY a, ORDER BY b",
            "SELECT a0.20",
            "SELECT (DISTINCT a) FROM t",
            "SELECT TRIM(BOTH a) FROM t",
            "SELECT * FROM VALUES (1) AS (a)",
            "SELECT 1 1",
            "CREATE TABLE t (a varchar(), b int)",
            "CREATE TABLE t (a int DEFAULT, b int)",
            "SELECT DISTINCT, a FROM t",
            "SELECT a FROM .t",
            "SELECT CASE WHEN = 1 THEN 2 END",
            "ALTER TABLE t ADD CONSTRAINT a",
            "FROM t WHERE a",
        ] {
            assert!(damaged(sql.as_bytes()), "{sql}");
        }
        for sql in [
            "SELECT 1; SELECT 2;",
            "SELECT form, value, a.form b FROM t WHERE a IN ('a', 'a')",
            "SELECT count(*), sum(a) FILTER (WHERE a > 1) FROM t GROUP BY b",
            "WITH a (b) AS (SELECT 1), c AS (SELECT 2) SELECT * EXCEPT (a) FROM c",
            "SELECT f(1), ARRAY(SELECT 1)",
            "SELECT \"count\"(*) FROM t",
            "FROM t INSERT INTO u SELECT a WHERE b",
            "UPDATE t SET a = 1 WHERE b = 2",
            "DELETE FROM t WHERE a",
            "CREATE TABLE t (a int REFERENCES u ON DELETE SET NULL)",
            "SELECT a || b, a::int FROM t",
            "SELECT CAST(a AS int), TRIM(BOTH ' ' FROM b) FROM (SELECT 1 AS a) AS t (a)",
            "SELECT \"a\" \"b\", INTERVAL '1' DAY, t.a * 0.5 FROM t GROUP BY 1",
            "ALTER TABLE t ALTER a SET DEFAULT 1; ALTER TABLE t ALTER a DROP DEFAULT",
            "CREATE FUNCTION f() AS (1)",
            "INSERT INTO t VALUES (DEFAULT, 1, DEFAULT)",
        ] {
            assert!(!damaged(sql.as_bytes()), "{sql}");
        }
    }

    /// The text of a whole file can be one line.
    #[test]
    fn a_long_line_takes_work_that_grows_with_its_length() {
        for piece in [
            ", a",
            "a @ ",
            "@",
            "@       ",
            "(BOTH ",
            "a LEADING (TRAILING ",
            "FROM a;",
        ] {
            assert_linear(piece, 12, |text| {
                // FROM at the end, so that no mark stops the pass.
                damaged(format!("SELECT a{text} FROM t").as_bytes());
            });
        }
    }

    #[test]
    fn what_follows_on_the_line_decides() {
        for (sql, expected) in [
            ("SELECT a FROM t@\nSELECT 1", false),
            ("SELECT a FROM t@  \t\nSELECT 1", false),
            ("SELECT a FROM t@", false),
            ("SELECT a FROM t@i", false),
            ("SELECT a FROM t@ WHERE b", true),
            ("SELECT TRIM(BOTH a FROM b), TRIM(LEADING c) FROM t", true),
            (
                "SELECT TRIM(BOTH a FROM b), TRIM(LEADING c FROM d) FROM t",
                false,
            ),
        ] {
            assert_eq!(damaged(sql.as_bytes()), expected, "{sql}");
        }
    }

    use super::super::assert_linear;
    use super::super::postgresql::assert_rejects;
    use super::super::SqlDialect::{self, *};
    use super::super::{clean_tree, prepare};

    const CLOUD: [SqlDialect; 6] = [BigQuery, Snowflake, Redshift, Databricks, Hive, Trino];

    /// The reader of each dialect reports what the generic rules report.
    #[test]
    fn every_reader_reports_broken_commands() {
        for sql in [
            "ALTER VIEW IF EXISTS n1",
            "ALTER VIEW IF EXISTS n1 TO n2",
            "ALTER TABLE n1 ALTER COLUMN n1",
            "ALTER TABLE n1 DROP COLUMN IF",
            "ALTER TABLE n1 DROP CONSTRAINT",
            "ALTER TABLE EXISTS n1 RENAME TO n2",
            "ALTER TABLE n1 COLUMN n1 DROP NOT NULL",
            "DROP SCHEMA IF",
            "SELECT a FROM t UNION ALL ALL SELECT 1",
        ] {
            for dialect in SqlDialect::ALL {
                assert_rejects(dialect, &format!("{sql};"));
            }
        }
        for sql in [
            "alter event rename to n2",
            "ALTER FUNCTION f(int)",
            "GRANT SELECT n1 TO u",
            "GRANT all ON TABLE TO r",
            "CREATE FUNCTION f() INT RETURN 1",
            "CREATE VIEW IF EXISTS v AS SELECT 1",
            "CREATE VIEW v SELECT 1 AS a",
            "CREATE OR REPLACE REPLACE TABLE t (a INT)",
            "SELECT a, (x) OVER (ORDER BY a) FROM t",
            "SELECT a, (x) FILTER (WHERE a > 1) FROM t",
            "SELECT * FROM a b ON b.x = a.x",
            "DROP TABLE DROP TABLE a",
            "COMMENT ON TABLE IS 'a'",
            "EXPLAIN",
        ] {
            for dialect in CLOUD {
                assert_rejects(dialect, &format!("{sql};"));
            }
        }
        for (dialect, sql) in [
            (Hive, "CREATE TABLE t (a STRING) STORED RCFILE"),
            (Hive, "CREATE TABLE t (a STRING) STORED"),
            (Hive, "CREATE TABLE t FORMAT SERDE 'a'"),
            (Hive, "INSERT OVERWRITE tabel t SELECT 1"),
            (Hive, "SHOW PARTITIONS"),
            (Databricks, "SET .sql.a = 1"),
            (Databricks, "SET spark.a a = 1"),
            (Redshift, "COPY t FROM 's3://a' IAM_ROLE 'b' MAXERROR"),
            (Redshift, "COPY t FROM 's3://a' IAM_ROLE 'b' FIXEDWIDTH"),
            (Redshift, "COPY t FROM 's3://a' IAM_ROLE 'b' JSON"),
            (
                Snowflake,
                "CREATE FUNCTION f() RETURNS INT LANGUAGE JAVASCRIPT IMMUTABLE",
            ),
            (Db2, "CONNECT sample"),
            (ClickHouse, "TRUNCATE TABLE"),
            (ClickHouse, "SELECT * foo WHERE a = 1"),
            (ClickHouse, "GRANT SELECT n1 TO u"),
            (CockroachDb, "GRANT SELECT n1 TO u"),
            (Teradata, "ALTER TABLE n1"),
            (Teradata, "COMMENT ON TABLE t IS"),
            (Sqlite, "SELECT * FROM a b ON b.x = a.x"),
            (PostgreSql, "\\ Use \"ALTER EXTENSION\""),
        ] {
            assert_rejects(dialect, &format!("{sql};"));
        }
    }

    /// What those checks must still let through.
    #[test]
    fn every_reader_takes_the_whole_commands() {
        for (dialect, sql) in [
            (
                Hive,
                "CREATE TABLE t (a STRING) ROW FORMAT SERDE 'a' STORED AS RCFILE",
            ),
            (Hive, "SELECT * FROM a, b ON b.x = a.x"),
            (Hive, "INSERT OVERWRITE TABLE t SELECT 1"),
            (Databricks, "SET spark.sql.a = true"),
            (Databricks, "SET TAG ON CATALOG c `a` = `b`"),
            (
                Databricks,
                "SELECT listagg(a) WITHIN GROUP (ORDER BY a) OVER (PARTITION BY b) FROM t",
            ),
            (Redshift, "DROP SCHEMA a DROP EXTERNAL DATABASE RESTRICT"),
            (Snowflake, "SELECT ? OVER (ORDER BY ?)"),
            (Snowflake, "GRANT SELECT ON t TO ROLE r"),
            (Db2, "CONNECT RESET"),
            (ClickHouse, "ALTER TABLE t MODIFY COLUMN a Int32 FIRST"),
            (ClickHouse, "GRANT SELECT(a) ON t TO u"),
            (PostgreSql, "DROP SCHEMA IF EXISTS a"),
        ] {
            let read = prepare(format!("{sql};").as_bytes(), dialect).masked;
            assert!(clean_tree(&read).is_some(), "{sql}");
        }
    }
}
