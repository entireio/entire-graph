//! SQL Server (T-SQL): bracketed names, `GO` batches and procedures whose
//! parameters and bodies the grammar does not read.
use super::*;
use crate::next::pattern::bytes::Regex;

pub(super) const RULES: SqlRules = SqlRules {
    quoting,
    boundaries,
    routines,
    ..SqlRules::DEFAULT
};

fn quoting(view: &mut SqlView) {
    static BRACKET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[a-zA-Z_#][\w$#@ -]*\]"));
    let (code, masked) = (&view.code, &mut *view.masked);
    if code.contains(&b'[') {
        for m in BRACKET.find_iter(code) {
            // Only reached during error recovery. Keep unambiguous
            // PostgreSQL array constructors and adjacent subscripts.
            let prefix = &code[..m.start()];
            let previous = prefix.trim_ascii_end();
            let word = previous
                .rsplit(|&b| !keyword_char(b))
                .next()
                .unwrap_or_default();
            if word.eq_ignore_ascii_case(b"array")
                || (prefix.len() == previous.len()
                    && previous
                        .last()
                        .is_some_and(|&b| keyword_char(b) || matches!(b, b')' | b']' | b'"')))
            {
                continue;
            }
            masked[m.start()] = b'"';
            masked[m.end() - 1] = b'"';
        }
    }
}

// A procedure may run to the end of its batch, so record each separator.
fn boundaries(view: &mut SqlView) {
    static GO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?im)^[ \t]*(go)[ \t]*\r?$"));
    for cap in GO.captures_iter(&view.code) {
        let Some(go) = cap.get(1) else {
            continue;
        };
        view.batches.push(go.start());
        let terminated = matches!(
            view.masked[..go.start()].trim_ascii_end().last(),
            None | Some(b';')
        );
        replacement(
            &mut view.masked[go.range()],
            if terminated { b"" } else { b";" },
        );
    }
    view.code = view.dialect.scan(view.masked, Mask::Literals);
}

fn routines(view: &mut SqlView) {
    static PROCEDURE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?ix)
            \bcreate\s+(?:or\s+alter\s+)?proc(?:edure)?\s+
            ((?:\w+|"\s+")(?:\s*\.\s*(?:\w+|"\s+"))*)
            (?:\s+@\w+\s+\w+(?:\s*\(\s*\d+\s*\))?
                (?:\s*,\s*@\w+\s+\w+(?:\s*\(\s*\d+\s*\))?)*)?
            \s+as\s+(begin|select)\b
        "#,
        )
    });
    static PARAM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@\w+"));
    static QUOTED_ALIAS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bas\s+('\s*')"));
    static NOCOUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bset\s+nocount\s+on\s*;"));
    let SqlView {
        src,
        masked,
        code,
        batches,
        declarations,
        ..
    } = view;
    for cap in PROCEDURE.captures_iter(code) {
        let Some(head) = cap.get(0) else {
            continue;
        };
        // Keep the body in the grammar so invalid SQL still fails. The
        // original declaration range includes END, never the next batch.
        let Some(keyword) = cap.get(2) else {
            continue;
        };
        let limit = batches
            .get(batches.partition_point(|&at| at < head.end()))
            .copied()
            .unwrap_or(code.len());
        let (body_start, body_end, decl_end) = if keyword.as_bytes().eq_ignore_ascii_case(b"begin")
        {
            let Some((end, nested)) = procedure_end(&code[..limit], head.end()) else {
                continue;
            };
            if code[head.end()..end.start()].trim_ascii().is_empty() {
                continue;
            }
            for span in nested {
                blank(&mut masked[span]);
            }
            blank(&mut masked[end.start()..end.start() + 3]);
            if code[head.end()..end.start()]
                .trim_ascii_end()
                .ends_with(b";")
            {
                let stop = if end.end() == limit && masked.get(limit) == Some(&b';') {
                    limit + 1
                } else {
                    end.end()
                };
                blank(&mut masked[end.start()..stop]);
            }
            (head.end(), end.start(), end.start() + 3)
        } else {
            // SQL Server uses a batch delimiter to close a procedure.
            // A semicolon terminates only one statement in the body.
            let batch = code[..limit].trim_ascii_end();
            let end = batch
                .strip_suffix(b";")
                .unwrap_or(batch)
                .trim_ascii_end()
                .len();
            (keyword.start(), limit, end)
        };
        let Some(cap_match1) = cap.get(1) else {
            continue;
        };
        let name = String::from_utf8_lossy(&src[cap_match1.range()])
            .split('.')
            .map(|s| s.trim().trim_matches(['[', ']', '"']))
            .collect::<Vec<_>>()
            .join(".");
        declarations.push(entity(src, head.start(), decl_end, "function", name));
        blank(&mut masked[head.start()..body_start]);
        let body = &mut masked[body_start..body_end];
        // SQL Server permits a string literal as a column alias. The
        // literal-free view keeps its delimiters and hides escaped quotes.
        // Project only the alias, preserving all following table offsets.
        for alias in QUOTED_ALIAS.captures_iter(&code[body_start..body_end]) {
            let Some(alias_group1) = alias.get(1) else {
                continue;
            };
            replacement(&mut body[alias_group1.range()], b"x");
        }
        for m in PARAM.find_iter(&code[body_start..body_end]) {
            body[m.start()] = b'_';
        }
        for m in NOCOUNT.find_iter(&code[body_start..body_end]) {
            blank(&mut body[m.range()]);
        }
    }
}

// Match the procedure's outer END in the literal-free batch. Keep CASE
// expressions for the SQL parser. Project nested statement blocks only
// after finding the closing delimiter of the entire procedure.
fn procedure_end(
    code: &[u8],
    start: usize,
) -> Option<(regex::bytes::Match<'_>, Vec<std::ops::Range<usize>>)> {
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:begin|case|end)\b"));
    static CLOSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bend\s*(?:;|$)"));
    let mut blocks = Vec::new();
    let mut nested = Vec::new();
    for token in BLOCK.find_iter(&code[start..]) {
        let range = start + token.start()..start + token.end();
        if token.as_bytes().eq_ignore_ascii_case(b"case") {
            blocks.push(false);
        } else if token.as_bytes().eq_ignore_ascii_case(b"begin") {
            blocks.push(true);
            nested.push(range);
        } else {
            match blocks.pop() {
                None => {
                    return CLOSE
                        .find_at(code, range.start)
                        .filter(|m| m.start() == range.start)
                        .map(|m| (m, nested))
                }
                Some(false) => (),
                Some(true) => {
                    let mut end = range.end;
                    let tail = &code[end..];
                    let next = tail.trim_ascii_start();
                    if code[..range.start].trim_ascii_end().ends_with(b";")
                        && next.starts_with(b";")
                    {
                        end += tail.len() - next.len() + 1;
                    }
                    nested.push(range.start..end);
                }
            }
        }
    }
    None
}

#[test]
fn brackets_are_names_except_after_an_array_expression() {
    let projected = |sql: &str| {
        let mut masked = sql.as_bytes().to_vec();
        guess(
            SqlDialect::Generic,
            sql.as_bytes(),
            &mut masked,
            &mut Vec::new(),
        );
        String::from_utf8(masked).expect("SQL")
    };
    for sql in [
        "EXEC [dbo].[p]",
        "ALTER TABLE t ADD [c] INT",
        "CASE WHEN [x] = 1 THEN [y] ELSE [z] END",
        "NOT [x]",
        "INSERT [t]",
        "SELECT TOP (10) [Name]",
        "SELECT TOP 10 [x]",
        "COUNT(*) [Total]",
        "WITH [cte] AS",
        "DELETE [t]",
        "x BETWEEN [a] AND [b]",
        "CROSS APPLY [f]",
        "IF [x]",
    ] {
        assert_eq!(projected(sql), sql.replace(['[', ']'], "\""));
    }
    for sql in [
        "SELECT ARRAY [foo]",
        "SELECT items[idx]",
        "SELECT (items)[idx]",
        "SELECT items[foo][idx]",
    ] {
        assert_eq!(projected(sql), sql);
    }
}

#[test]
fn go_ends_a_statement_only_on_its_own_line() {
    let src = b"SELECT 1\nGO\nSELECT 2;\n  go  \r\nSELECT go FROM t;";
    let mut masked = src.to_vec();
    guess(SqlDialect::Generic, src, &mut masked, &mut Vec::new());
    assert_eq!(
        String::from_utf8_lossy(&masked),
        "SELECT 1\n; \nSELECT 2;\n      \r\nSELECT go FROM t;"
    );
}

#[test]
fn procedures_keep_their_names_and_leave_bodies_to_the_grammar() {
    for (sql, expected) in [
        (
            "CREATE PROCEDURE [dbo].[GetOne] @Id INT AS BEGIN SET NOCOUNT ON; SELECT * FROM [dbo].[Foo] WHERE id = @Id; END;\nGO\n",
            &["function dbo.GetOne"][..],
        ),
        ("CREATE OR ALTER PROC [dbo].[Rank] AS BEGIN SELECT 1; END\nGO", &["function dbo.Rank"]),
        ("CREATE PROC [dbo].[Read] AS SELECT 1\nGO\n", &["function dbo.Read"]),
        (
            "CREATE PROC p AS BEGIN SELECT CASE WHEN 1=1 THEN 1 ELSE 0 END; END;",
            &["function p"],
        ),
        ("CREATE PROC nested AS BEGIN BEGIN SELECT 1; END; SELECT 2; END;", &["function nested"]),
        (
            "CREATE TABLE [dbo].[Foo] ([id] INT);\nGO\nCREATE PROCEDURE [dbo].[GetFoo] AS BEGIN SELECT * FROM [dbo].[Foo]; END;\nGO\n",
            &["table dbo.Foo", "function dbo.GetFoo"],
        ),
    ] {
        assert_symbols(sql, expected);
    }
    for sql in [
        "CREATE PROC Bad AS BEGIN SELECT 1;\nGO\nCREATE PROC Good AS BEGIN SELECT 2; END;",
        "CREATE TABLE [dbo].[Foo] ([id] INT);\nGO\nSELECT * FROM ;",
    ] {
        assert_invalid(sql);
    }
}

#[test]
fn procedure_without_a_block_runs_to_the_end_of_its_batch() {
    for (sql, line, text) in [
        (
            "CREATE TABLE [dbo].[Items] ([id] INT)\r\nGO\r\nCREATE PROC [dbo].[Read] AS SELECT * FROM [dbo].[Items]\r\nGO\r\n",
            3,
            "CREATE PROC [dbo].[Read] AS SELECT * FROM [dbo].[Items]",
        ),
        (
            "CREATE PROC p AS SELECT 1;\nSELECT 2; -- note\nGO\nSELECT 3;",
            1,
            "CREATE PROC p AS SELECT 1;\nSELECT 2",
        ),
    ] {
        let inv = inventory(sql);
        assert!(inv.failures.is_empty(), "{sql}: {:?}", inv.failures);
        let routine = inv.files[0]
            .symbols
            .iter()
            .find(|s| s.kind == "function")
            .expect("procedure");
        assert_eq!(routine.start_line, line);
        assert_eq!(&sql[routine.source_start_byte..routine.source_end_byte], text);
    }
}

#[test]
fn quoted_column_alias_does_not_hide_the_body() {
    for body in [
        "SELECT name AS 'Customer' FROM dbo.clients;",
        "BEGIN SELECT name AS 'Customer' FROM dbo.clients; DELETE FROM dbo.clients; END;",
    ] {
        let inv = inventory(&format!("CREATE PROCEDURE fetch_clients AS {body}"));
        assert!(inv.failures.is_empty(), "{body}: {:?}", inv.failures);
        let mut sites = Vec::new();
        assert!(
            tables::references(&inv.files[0], |s| sites.push((s.table.join("."), s.kind))).is_ok()
        );
        let mut expected = vec![("dbo.clients".to_owned(), "sql_read")];
        if body.contains("DELETE") {
            expected.push(("dbo.clients".to_owned(), "sql_write"));
        }
        assert_eq!(sites, expected, "{body}");
    }
}

#[test]
fn nested_blocks_without_semicolons_do_not_invalidate_a_procedure() {
    // The grammar needs a semicolon after the nested block and after its last
    // statement, and cannot read a block within that one. SQL Server can.
    for body in [
        "BEGIN SELECT 1; END SELECT 2;",
        "SELECT 1; BEGIN SELECT 2 END;",
        "BEGIN BEGIN SELECT 1; END; END;",
    ] {
        assert_symbols(
            &format!("CREATE PROC p AS BEGIN {body} END;"),
            &["function p"],
        );
    }
}

// The grammar also accepts `@name` in these places, so this pins the projected
// text. No published record is known to depend on it.
#[test]
fn parameters_in_a_body_become_plain_names() {
    let sql = "CREATE PROC p @Id INT AS BEGIN SELECT * FROM @rows WHERE id = @Id; END;";
    let p = super::prepare(sql.as_bytes(), SqlDialect::Generic);
    assert_eq!(
        String::from_utf8_lossy(&p.masked).trim(),
        "SELECT * FROM _rows WHERE id = _Id;"
    );
}
