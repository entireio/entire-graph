//! SQL Server (T-SQL): bracketed names, `GO` batches and procedures whose
//! parameters and bodies the grammar does not read.
//!
//! An undetermined file gets `RULES`, which project that syntax in place. A
//! file known to be T-SQL gets `PIPELINE`, which reads it with the lexer and
//! the statement reader in `sqlserver_reader.rs` instead.
use super::dialects::{Pipeline, MARK};
use super::*;
use crate::next::pattern::bytes::Regex;
use reader::Script;

#[path = "sqlserver_grammar.rs"]
mod grammar;
#[path = "sqlserver_reader.rs"]
mod reader;

pub(super) const PIPELINE: Pipeline = Pipeline {
    base: &BaseRules {
        // The grammar reads none of the file. See `read`.
        inline_data: |_, masked| blank(masked),
        routines: read,
        // `scan` answers for calls.
        calls: shared::calls,
    },
    guesses: &[],
    clauses: &[],
};

/// Declare what the script defines. The grammar gets blank text, with a stray
/// parenthesis wherever the script is not valid so that it reports the error.
fn read(view: &mut BaseView) {
    let script = Script::new(view.src);
    let mut found: Vec<(&str, String, std::ops::Range<usize>)> = Vec::new();
    for (name, span) in script.tables() {
        found.push(("table", name.join("."), span));
    }
    for (name, span) in script.indexes() {
        found.push(("index", name.join("."), span));
    }
    // ALTER repeats the whole definition. It declares the module only if the
    // file does not create it as well.
    let key = |m: &reader::Module| (m.kind, m.name.join(".").to_lowercase());
    let created: std::collections::HashSet<_> = script
        .modules
        .iter()
        .filter(|m| !m.alter)
        .map(key)
        .collect();
    for m in &script.modules {
        if !m.parameter() && (!m.alter || !created.contains(&key(m))) {
            let schema = m.schema.iter().filter(|_| m.name.len() == 1);
            let name: Vec<&str> = schema.chain(&m.name).map(String::as_str).collect();
            found.push((m.kind, name.join("."), m.span.clone()));
        }
    }
    found.sort_by_key(|(_, _, span)| span.start);
    let (mut cursor, mut line) = (0, 1);
    for (kind, name, span) in found {
        line += view.src[cursor..span.start]
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        cursor = span.start;
        view.declarations
            .push(entity_at(view.src, span.start, span.end, line, kind, name));
    }
    view.skipped.extend(script.skipped);
    for &at in &script.errors {
        view.masked[at] = if view.src[at] == MARK { MARK } else { b')' };
    }
}

/// The table references of a T-SQL file.
fn references(src: &[u8]) -> Vec<tables::Site> {
    let (mut cursor, mut line) = (0, 1);
    Script::new(src)
        .references()
        .into_iter()
        .map(|site| {
            line += src[cursor..site.offset]
                .iter()
                .filter(|b| **b == b'\n')
                .count();
            cursor = site.offset;
            tables::Site {
                offset: site.offset,
                line,
                table: site.table,
                kind: site.kind,
                alter: site.alter,
            }
        })
        .collect()
}

pub(super) const RULES: SqlRules = SqlRules {
    quoting,
    boundaries,
    routines,
    scan: Some(reader::scan),
    tables: Some(|src| TableSites {
        sites: references(src),
        ..TableSites::default()
    }),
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

/// What a file known to be T-SQL yields: symbols, and whether it is valid.
#[cfg(test)]
fn known(sql: &str) -> (Vec<String>, bool) {
    let p = super::prepare(sql.as_bytes(), SqlDialect::SqlServer);
    assert_eq!(p.masked.len(), sql.len());
    let breaks = |s: &[u8]| -> Vec<usize> { (0..s.len()).filter(|&i| s[i] == b'\n').collect() };
    assert_eq!(breaks(&p.masked), breaks(sql.as_bytes()));
    let found = p.ddl.iter().map(|e| format!("{} {}", e.kind, e.name));
    (found.collect(), clean_tree(&p.masked).is_some())
}

#[cfg(test)]
fn sites(sql: &str) -> Vec<String> {
    references(sql.as_bytes())
        .into_iter()
        .map(|s| {
            format!(
                "{} {}",
                s.kind.trim_start_matches("sql_"),
                s.table.join(".")
            )
        })
        .collect()
}

/// The names that the binder takes for calls.
#[cfg(test)]
fn called(sql: &str) -> Vec<String> {
    let text = reader::scan(sql.as_bytes(), Mask::Calls);
    assert_eq!(text.len(), sql.len());
    let text = String::from_utf8(text).expect("UTF-8");
    let rules = names::Rules::of(SqlDialect::SqlServer);
    let name = |p: &names::Path| {
        assert_eq!(sql[p.start..p.end], text[p.start..p.end]);
        let parts: Vec<_> = p.parts.iter().map(|s| s.text.as_str()).collect();
        parts.join(".")
    };
    names::sites(&text, &rules).iter().map(name).collect()
}

/// The relations of one SQL Server file, apart from DEFINES.
#[cfg(test)]
fn related(sql: &str) -> Vec<String> {
    let (found, failures) = linked(sql);
    assert!(failures.is_empty(), "{sql}: {failures:?}");
    found
}

#[cfg(test)]
fn linked(sql: &str) -> (Vec<String>, Vec<Diagnostic>) {
    let (found, failures) = resolved(sql);
    (found.into_iter().map(|(edge, _)| edge).collect(), failures)
}

/// Each relation with its resolution.
#[cfg(test)]
fn resolved(sql: &str) -> (Vec<(String, String)>, Vec<Diagnostic>) {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:sqlserver/a.sql".into(),
            path: "sqlserver/a.sql".into(),
            language: "SQL".into(),
            content: sql.into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let failures = std::mem::take(&mut inv.failures);
    let short = |id: &str| id.rsplit([':', '/']).next().unwrap_or(id).to_owned();
    let mut found = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind != "DEFINES" {
                let edge = format!("{} {} {}", r.kind, short(&r.from_id), short(&r.to_id));
                found.push((edge, r.resolution.to_string()));
            }
        },
        None,
    );
    found.sort();
    (found, failures)
}

#[test]
fn modules_keep_their_headers_out_of_the_grammar() {
    for (sql, expected) in [
        (
            "CREATE OR ALTER PROC [dbo].[p] (@a AS int = 1, @b nvarchar(max) = N'x' OUTPUT, @t dbo.Ids READONLY)\nWITH RECOMPILE, EXECUTE AS OWNER AS\nSET NOCOUNT ON\nSELECT 1",
            "function dbo.p",
        ),
        (
            "CREATE FUNCTION dbo.f (@a int) RETURNS TABLE WITH SCHEMABINDING AS RETURN (SELECT 1 AS x)",
            "function dbo.f",
        ),
        ("CREATE FUNCTION f() RETURNS int BEGIN RETURN 1 END", "function f"),
        (
            "CREATE FUNCTION f() RETURNS @r TABLE (a int) AS BEGIN INSERT @r SELECT 1 RETURN END",
            "function f",
        ),
        ("CREATE FUNCTION f(@x int) RETURNS int AS EXTERNAL NAME a.[b.c].d", "function f"),
        ("CREATE TRIGGER g ON DATABASE FOR DROP_TABLE, ALTER_TABLE AS PRINT 'no' ROLLBACK", "trigger g"),
        ("CREATE VIEW [s].[v] (a) WITH SCHEMABINDING AS SELECT 1 WITH CHECK OPTION", "view s.v"),
        ("ALTER PROCEDURE p AS RETURN 0", "function p"),
        ("CREATE PROC p AS THROW 50000, 'x', 1", "function p"),
        ("CREATE PROC p;2 AS SELECT 1", "function p"),
        ("CREATE FUNCTION dbo.f (@a int) AS EXTERNAL FUNCTION s.g;", "function dbo.f"),
        (
            "CREATE MATERIALIZED VIEW dbo.v WITH (DISTRIBUTION = HASH(a)) AS SELECT a FROM t GROUP BY a",
            "view dbo.v",
        ),
    ] {
        assert_eq!(known(sql), (vec![expected.to_owned()], true), "{sql}");
    }
    assert_eq!(
        known("CREATE PROC p AS RETURN 0\nGO\nALTER PROC p AS RETURN 1")
            .0
            .len(),
        1
    );
}

#[test]
fn batches_and_odd_names_do_not_hide_what_follows() {
    let sql = "USE [shop]\nGO\n/*\nGO\n*/\nCREATE TABLE [it's] ([a\"b] int IDENTITY(1,1), c AS (a * 2) PERSISTED,)\ngo 5 -- again\nCREATE TABLE [x--y].[a]]b] (id int)\nGO\nCREATE TABLE #t (id int)\nDECLARE @v TABLE (id int)\n:r other.sql\nCREATE UNIQUE CLUSTERED INDEX [ix] ON [it's] ([a\"b]) WITH (FILLFACTOR = 80) ON [PRIMARY]";
    assert_eq!(
        known(sql),
        (
            ["table it's", "table x--y.a]b", "index ix"]
                .map(String::from)
                .to_vec(),
            true
        )
    );
    assert_eq!(
        known("CREATE PROC a AS SELECT 1;\nGO\n\nCREATE PROC b AS SELECT 2")
            .0
            .len(),
        2
    );
    let p = super::prepare(
        b"CREATE PROC a AS SELECT 1;\nGO\n\nCREATE PROC b AS BEGIN\nSELECT 2 END;",
        SqlDialect::SqlServer,
    );
    assert_eq!(
        (
            p.ddl[0].source_end_byte,
            p.ddl[1].start_line,
            p.ddl[1].end_line
        ),
        (25, 4, 5)
    );
}

#[test]
fn statements_need_no_terminator() {
    for sql in [
        "SET ANSI_NULLS ON\nSET QUOTED_IDENTIFIER ON\nIF OBJECT_ID(N'dbo.p', 'P') IS NOT NULL DROP PROCEDURE dbo.p\nPRINT 'x'",
        "BEGIN TRY BEGIN TRAN UPDATE t SET a += 1 COMMIT TRAN END TRY BEGIN CATCH ROLLBACK; THROW; END CATCH",
        "WHILE @@FETCH_STATUS = 0 BEGIN FETCH NEXT FROM c INTO @a, @b IF @a > 1 BREAK ELSE CONTINUE END",
        "DECLARE c CURSOR LOCAL FOR SELECT a FROM t OPEN c CLOSE c DEALLOCATE c",
        "SELECT TOP (5) WITH TIES @a = x.b, [n] = 1, N'é' 'l' FROM s.t AS x WITH (NOLOCK) OUTER APPLY x.d.nodes('/a') AS n(v) WHERE x.b !< 1 ORDER BY 1 OPTION (RECOMPILE)",
        "SELECT CAST(a AS nvarchar(max)), SUM(b) OVER (PARTITION BY c), d.value('.', 'int') FROM t FOR XML PATH(''), TYPE",
        "SELECT a INTO #x FROM t PIVOT (SUM(b) FOR c IN ([1], [2])) AS p ORDER BY a OFFSET 5 ROWS FETCH NEXT 5 ROWS ONLY SELECT 2",
        "DELETE TOP (1) x OUTPUT deleted.a INTO @o FROM t x INNER HASH JOIN u ON u.a = x.a WHERE u.b = 1",
        "INSERT t (a, b) OUTPUT inserted.a VALUES (1, DEFAULT), (2, 0x1F) INSERT INTO t EXEC p INSERT t DEFAULT VALUES",
        "WITH a AS (SELECT 1 AS x), b (y) AS (SELECT x FROM a) INSERT INTO t SELECT y FROM b UNION ALL SELECT 2",
        "MERGE INTO t WITH (HOLDLOCK) AS d USING (VALUES (1, 2)) AS s (a, b) ON d.a = s.a WHEN MATCHED AND s.b > 1 THEN UPDATE SET b = s.b WHEN NOT MATCHED BY TARGET THEN INSERT (a) VALUES (s.a) WHEN NOT MATCHED BY SOURCE THEN DELETE OUTPUT $action;",
        "ALTER TABLE t WITH CHECK ADD CONSTRAINT k FOREIGN KEY (a) REFERENCES u (a) ON DELETE SET NULL ALTER TABLE t DROP CONSTRAINT j ALTER TABLE t ALTER COLUMN a int",
        "GRANT SELECT, INSERT, EXECUTE ON s.t TO r WITH GRANT OPTION CREATE SYNONYM y FOR s.t CREATE SEQUENCE q START WITH 1 GOTO done done: RETURN",
        "sp_help 't'",
        "INSERT t SELECT * FROM (DELETE FROM u OUTPUT deleted.a) AS d SELECT SUM(a) OVER w FROM t WHERE MATCH(a-(b)->c) WINDOW w AS (ORDER BY a)",
        // Forms taken from the grammars and the reference, one group per area.
        "SELECT\u{a0}.5, 0xab\\\ncd, 'a\\\nb' SELECT\u{200b}1",
        "FROM t SELECT a (SELECT 1) UNION (SELECT 2) ORDER BY 1 ((SELECT 1)) SELECT 1 EXCEPT ALL SELECT 2",
        "SELECT receive, revert AS throw, CAST(a AS int), LEFT(b, 1), {fn now()}, a || b, hex::f() FROM t",
        "SELECT a FROM t GROUP BY GROUPING SETS (ROLLUP (a, b), CUBE (a), ()), () SELECT b FROM t GROUP BY a WITH CUBE",
        "SELECT LAG(a) IGNORE NULLS OVER (ORDER BY b), (SELECT 1) FROM OPENJSON((SELECT 1)) WITH (a int) AS j",
        "SELECT 1 FROM t INNER LOCAL HASH JOIN u HOLDLOCK ON t.a = u.a WHERE t.a IS NOT DISTINCT FROM u.a AND a = ANY (SELECT 1)",
        "WITH XMLNAMESPACES ('u' AS n), c AS (SELECT 1 a) DELETE t FROM t x",
        "INSERT t VALUES ((SELECT 1), (SELECT 2), 0) SELECT 1 INSERT INTO t (a) (SELECT 1)",
        "MERGE t USING u ON 1 = 1 WHEN NOT MATCHED THEN INSERT DEFAULT VALUES;",
        "BULK INSERT t FROM 'f' WITH (FIRSTROW = 2) COPY INTO t FROM 'f' TRUNCATE TABLE t",
        "ADD SIGNATURE TO p BY CERTIFICATE c ADD SENSITIVITY CLASSIFICATION TO t.a WITH (LABEL = 'x') RENAME OBJECT t TO u",
        "CREATE SECURITY POLICY p ADD BLOCK PREDICATE s.f(a) ON s.t AFTER INSERT ALTER PARTITION FUNCTION f() MERGE RANGE (1)",
    ] {
        assert_eq!(known(sql), (vec![], true), "{sql}");
    }
}

#[test]
fn invalid_statements_are_reported() {
    for sql in [
        "SELECT * FROM ;",
        "SELECT a,, b FROM t",
        "CREATE PROC p AS BEGIN SELECT 1;\nGO\nSELECT 2",
        "CREATE TABLE t (a int,, b int)",
        "CREATE TABLE t (a int",
        "SELECT 1\nGO\nselekt 2 FROM t; nonsense here",
        "SELECT 'open",
        "SELECT 1 END",
    ] {
        assert!(!known(sql).1, "{sql}");
    }
    let deep = format!("SELECT {}1{}", "(".repeat(20_000), ")".repeat(20_000));
    // Valid nesting has no limit.
    assert!(known(&deep).1);
    assert!(!known(&deep[..deep.len() - 1]).1);
}

#[test]
fn references_read_every_statement_of_a_body() {
    for (sql, expected) in [
        (
            "CREATE PROC p AS UPDATE o SET a = 1 FROM [dbo].[Orders] o JOIN s.Lines AS l ON l.a = o.a",
            &["write dbo.orders", "read dbo.orders", "read s.lines"][..],
        ),
        ("DELETE FROM dbo.T WHERE a IN (SELECT a FROM u, [V w] x)", &["write dbo.t", "read u", "read v w"]),
        ("INSERT dbo.t (a) SELECT a FROM #tmp, @v JOIN dbo.fn(1) ON 1 = 1", &["write dbo.t"]),
        ("WITH c AS (SELECT 1 a) SELECT * INTO dbo.n FROM c CROSS JOIN (d JOIN e ON 1 = 1)", &["write dbo.n", "read d", "read e"]),
        ("MERGE t USING u AS s ON 1 = 1 WHEN MATCHED THEN DELETE;", &["write t", "read u"]),
        ("IF EXISTS (SELECT 1 FROM a) TRUNCATE TABLE b", &["read a", "write b"]),
        ("USE shop SELECT 1 FROM Shop.dbo.a, other.dbo.b, shop..c (NOLOCK)", &["read shop.dbo.a", "read other.dbo.b", "read shop.dbo.c"]),
        ("CREATE TRIGGER g ON dbo.T AFTER INSERT AS INSERT INTO log SELECT a FROM inserted", &["trigger_table dbo.t", "write log"]),
        ("CREATE TABLE t (a int REFERENCES dbo.[U] (a))", &["foreign_key dbo.u"]),
        ("CREATE TABLE #n WITH (HEAP) AS WITH c AS (SELECT a FROM t) SELECT a FROM c", &["read t"]),
        ("CREATE MATERIALIZED VIEW v WITH (HEAP) AS SELECT a FROM t", &["read t"]),
        ("FROM t SELECT a WHERE b IS DISTINCT FROM c", &["read t"]),
        ("BULK INSERT s.t FROM 'f' SELECT a FROM srv...u", &["write s.t", "read srv.dbo.dbo.u"]),
        ("CREATE TABLE #t (a int) INSERT #t EXEC p FETCH NEXT FROM c UPDATE x SET a = 1 FROM #t x", &[]),
    ] {
        assert_eq!(sites(sql), expected, "{sql}");
    }
    let site = &references(b"ALTER TABLE [dbo].[A] ADD\n FOREIGN KEY (b) REFERENCES B (b)")[0];
    assert_eq!(
        (site.line, site.alter.clone()),
        (2, Some(vec!["dbo".into(), "a".into()]))
    );
}

#[test]
fn execute_and_schema_functions_are_calls() {
    for (sql, expected) in [
        ("CREATE PROC p AS EXEC dbo.helper @a", &["dbo.helper"][..]),
        (
            "CREATE PROC p AS EXECUTE @rc = [dbo].[helper]",
            &["dbo.helper"],
        ),
        ("EXEC a\nEXEC b\nEXEC\nc\nGO", &["a", "b", "c"]),
        (
            "EXEC (@sql) EXEC @proc EXECUTE AS USER = 'x' EXEC srv.db.dbo.p",
            &[],
        ),
        ("INSERT t (a) EXEC s.p;", &["s.p"]),
        ("EXEC s.p;2 EXEC s.q", &["s.p", "s.q"]),
        (
            "SELECT dbo.f(a), ISNULL(a, 1), n.value('.', 'int') FROM g(1) n, dbo.t (NOLOCK)",
            &["dbo.f", "g"],
        ),
        ("dbo.setup 1", &["dbo.setup"]),
        ("PRINT 'EXEC x' -- EXEC y", &[]),
    ] {
        assert_eq!(called(sql), expected, "{sql}");
    }
}

// Each of these broke a call while the text had its names without brackets.
#[test]
fn called_names_stay_as_they_are_written() {
    for (sql, expected) in [
        ("EXEC [dbo].[my proc] @a = 1", &["dbo.my proc"][..]),
        (
            "EXEC s.p\nSELECT 1 a INTO #t WHERE dbo.f(1) = 1",
            &["s.p", "dbo.f"],
        ),
        (
            "SELECT 1\nGO\nhr.q\nGO 5 -- again\n [hr].[r] 'x'",
            &["hr.q", "hr.r"],
        ),
        ("EXEC p\nGO\n  hr.q 1", &["p", "hr.q"]),
        ("INSERT t EXEC other..p", &["other..p"]),
        (
            "EXEC[my proc];\nEXECUTE[dbo].[a (b)] 1",
            &["my proc", "dbo.a (b)"],
        ),
        ("CREATE PROC p AS EXEC a.b; THROW; EXEC c", &["a.b", "c"]),
        (
            "SELECT * FROM[dbo].[f](1) x JOIN\"s\".g(2) y ON 1 = 1",
            &["dbo.f", "s.g"],
        ),
    ] {
        assert_eq!(called(sql), expected, "{sql}");
    }
    let text = reader::scan(b"EXEC[dbo].[p]\nEXECUTE[q]", Mask::Calls);
    assert_eq!(String::from_utf8_lossy(&text), "EXEC[dbo].[p]\nEXECUTE[q]");
}

#[test]
fn scans_follow_the_quoting_of_sql_server() {
    let sql = "a [it's] N'x''y' \"b'c\" /* /* ' */ */ -- '\nGO -- '\n:r f\nd 'e";
    for (mode, expected) in [
        (
            Mask::Comments,
            "a [it's] N'x''y' \"b'c\"                   \nGO     \n    \nd 'e",
        ),
        (
            Mask::Literals,
            "a [    ] N'    ' \"   \"                   \nGO     \n    \nd ' ",
        ),
        (
            Mask::RoutineBody,
            "a [it's] N'    ' \"b'c\"                   \nGO     \n    \nd ' ",
        ),
    ] {
        assert_eq!(
            String::from_utf8_lossy(&reader::scan(sql.as_bytes(), mode)),
            expected
        );
    }
}

#[test]
fn relations_bind_through_the_shared_linker() {
    for (sql, expected) in [
        // Case, brackets, a batch without EXEC, and the default schema.
        (
            "CREATE PROC dbo.helper AS RETURN 1\nGO\nCREATE PROC dbo.run AS EXEC DBO.[Helper]\nGO\nhelper",
            &["CALLS a.sql dbo.helper", "CALLS dbo.run dbo.helper"][..],
        ),
        // What a function returns flows out of it.
        (
            "CREATE FUNCTION dbo.f() RETURNS int AS BEGIN RETURN 1 END\nGO\n\
             CREATE FUNCTION dbo.g() RETURNS int AS BEGIN DECLARE @v int; SET @v = dbo.f() RETURN @v END\nGO\n\
             CREATE FUNCTION dbo.h() RETURNS int AS BEGIN DECLARE @v int = dbo.f() SET @v = 2 RETURN @v END",
            &["CALLS dbo.g dbo.f", "CALLS dbo.h dbo.f", "DATA_FLOWS dbo.f dbo.g"],
        ),
        // An alias, a name with a quote in it, and a key in a routine.
        (
            "CREATE TABLE dbo.[it's] (a int PRIMARY KEY)\nGO\n\
             CREATE PROC dbo.p AS UPDATE o SET a = 1 FROM [DBO].[It's] o\nGO\n\
             ALTER TABLE dbo.[it's] ADD b int\nGO\nCREATE TABLE dbo.c (a int)\nGO\n\
             ALTER TABLE dbo.c ADD FOREIGN KEY (a) REFERENCES [it's] (a)\nGO\n\
             CREATE TRIGGER dbo.g ON dbo.c AFTER INSERT AS EXEC dbo.p",
            &[
                "CALLS dbo.g dbo.p",
                "USES_TYPE dbo.c dbo.it's",
                "USES_TYPE dbo.g dbo.c",
                "USES_TYPE dbo.p dbo.it's",
            ],
        ),
    ] {
        assert_eq!(related(sql), expected, "{sql}");
    }
}

/// The text after a broken tag can be a part of it, so that it calls nothing.
#[test]
fn a_broken_tag_is_no_reason_for_a_call() {
    if !crate::next::use_family("SQL") {
        return;
    }
    let helper = "CREATE PROC dbo.helper AS RETURN 1\nGO\n";
    for sql in [
        "{{ config(x) }\nhelper {{ y }}\n",
        "{% if x }\nhelper\n{% endif %}\n",
        "{{ config(x }}\nhelper\n",
    ] {
        let sql = format!("{helper}{sql}");
        let (found, failures) = linked(&sql);
        assert_eq!(found, [""; 0], "{sql}");
        assert_eq!(failures.len(), 1, "{sql}");
    }
    let sql = format!("{helper}{{{{ config(x) }}}}\nhelper\n");
    assert_eq!(related(&sql), ["CALLS a.sql dbo.helper"], "{sql}");
}

/// Each script is valid until the edit that the second column shows.
#[test]
fn edit_damage_is_reported() {
    for (sql, edit) in [
        // Statements that are not queries.
        ("CREATE TABLE t (a int NOT NULL, b int)", ("NOT", "NTO")),
        ("CREATE TABLE t (a int, b int)", (",", "")),
        ("CREATE TABLE t (a int PRIMARY KEY)", ("KEY", "")),
        (
            "CREATE INDEX i ON t (a) WITH (ONLINE = ON)",
            ("ONLINE", "ONLNE"),
        ),
        (
            "ALTER TABLE t ADD CONSTRAINT k CHECK (a > 1)",
            ("ADD", "AD"),
        ),
        ("CREATE SEQUENCE q AS int START WITH 1", ("WITH 1", "")),
        ("DROP TABLE IF EXISTS t", ("EXISTS", "EXIST")),
        ("SET NOCOUNT ON", ("NOCOUNT", "NOCONT")),
        ("GRANT SELECT ON t TO r", ("TO", "")),
        ("DECLARE @a int = 1", ("int", "")),
        ("FETCH NEXT FROM c INTO @a", ("FROM", "FORM")),
        (
            "ALTER DATABASE d SET RECOVERY SIMPLE",
            ("RECOVERY", "RECOVRY"),
        ),
        ("CREATE LOGIN l WITH PASSWORD = 'x'", ("=", "= =")),
        ("BACKUP DATABASE d TO DISK = 'x'", ("TO", "")),
        ("ALTER ROLE r ADD MEMBER m", ("MEMBER", "")),
        ("EXEC p @a = 1, @b = 2", (",", ",,")),
        ("ALTER PROC p AS SELECT 1", ("PROC", "PRC")),
        (
            "BEGIN TRY SELECT 1 END TRY BEGIN CATCH THROW END CATCH",
            ("TRY BEGIN", "TRY"),
        ),
        ("IF @a = 1 SELECT 1 ELSE SELECT 2", ("SELECT 1", "")),
        (
            "CREATE FUNCTION f() RETURNS TABLE AS RETURN (SELECT 1 a)",
            ("TABLE", "TABEL"),
        ),
        (
            "CREATE TABLE t (a int) WITH (DATA_COMPRESSION = PAGE)",
            ("=", ""),
        ),
        (
            "UPDATE STATISTICS t WITH FULLSCAN, NORECOMPUTE",
            (",", "FULLSCAN,"),
        ),
        // Clauses that hold no names of their own.
        (
            "SELECT SUM(a) OVER (PARTITION BY b ORDER BY c) FROM t",
            ("BY b", "b"),
        ),
        (
            "SELECT SUM(a) OVER (ORDER BY c ROWS 1 PRECEDING) FROM t",
            ("ROWS", "ROW"),
        ),
        ("SELECT CAST(a AS int) FROM t", ("AS", "")),
        ("SELECT CONVERT(varchar(10), a, 1) FROM t", ("10", "")),
        ("SELECT a FROM t WITH (NOLOCK)", ("NOLOCK", "NOLOK")),
        (
            "SELECT a FROM t OPTION (RECOMPILE)",
            ("RECOMPILE", "RECOMPLE"),
        ),
        // The first word of a batch can also be the name of a procedure.
        ("SELECT a FROM t", ("SELECT", "SELCT")),
        ("USE d", ("USE", "UES")),
    ] {
        assert!(known(sql).1, "{sql}");
        let damaged = sql.replacen(edit.0, edit.1, 1);
        assert!(!known(&damaged).1, "{damaged}");
    }
    // A misspelled statement is not a call.
    assert_eq!(called("SELCT a\nGO\nhelper 1"), ["helper"]);
}

#[test]
fn blocks_and_batches_follow_the_grammar() {
    for sql in [
        "BEGIN END",
        "ELSE SELECT 1",
        "BEGIN TRY SELECT 1 END TRY SELECT 2",
        "SELECT 1 CREATE PROC p AS SELECT 1",
        "SELECT 1 CREATE SCHEMA s",
    ] {
        assert!(!known(sql).1, "{sql}");
    }
}

#[test]
fn names_inside_casts_and_windows_are_read() {
    let sql = "SELECT CAST((SELECT MAX(a) FROM dbo.Inner1) AS int), \
         SUM(a) OVER (PARTITION BY dbo.Part(b) ORDER BY (SELECT 1 FROM dbo.Inner2)), \
         TRIM('x' FROM a) FROM dbo.T";
    assert!(known(sql).1);
    assert_eq!(
        sites(sql),
        ["read dbo.inner1", "read dbo.inner2", "read dbo.t"]
    );
    assert_eq!(called(sql), ["dbo.Part"]);
}

#[test]
fn create_schema_owns_its_elements() {
    let sql = "CREATE SCHEMA s AUTHORIZATION o \
         CREATE TABLE a (x int REFERENCES b (x)) \
         CREATE VIEW v AS SELECT x FROM a \
         GRANT SELECT ON v TO r\nGO\nCREATE TABLE c (x int)";
    assert!(known(sql).1);
    assert_eq!(known(sql).0, ["table s.a", "view s.v", "table c"]);
    assert_eq!(sites(sql), ["foreign_key b", "read a"]);
    assert_eq!(related(sql), ["USES_TYPE s.v s.a"],);
}

#[test]
fn rare_forms_of_the_grammar_are_valid() {
    for sql in [
        "SELECT a FROM t (1) SELECT a FROM t x (1)",
        "SELECT a FROM MATCH(1) AS m",
        "SET OFFSETS SELECT, FROM ON",
        "EXEC p $-5, $ 5",
    ] {
        assert!(known(sql).1, "{sql}");
    }
    assert_eq!(called("SELECT a FROM MATCH(1) AS m"), ["MATCH"]);
    // The colon is valid only in the grammars of old versions.
    assert!(!known("SELECT a FROM: t").1);
}

#[test]
fn go_with_a_semicolon_separates_and_is_reported() {
    let sql = "CREATE PROC p AS SELECT a FROM t\nGO;\nCREATE PROC q AS EXEC p";
    assert!(!known(sql).1);
    assert!(known(&sql.replace("GO;", "GO")).1);
    assert_eq!(known(sql).0, ["function p", "function q"]);
    assert_eq!(
        (sites(sql), called(sql)),
        (vec!["read t".into()], vec!["p".into()])
    );
}

#[test]
fn templates_keep_what_their_parameters_do_not_name() {
    let sql = "CREATE TABLE <name, sysname, T> (a int)\nGO\n\
         CREATE PROC dbo.P @a <type, , int> = <value, , 0> AS \
         SELECT a FROM dbo.T JOIN <other, sysname, U> ON 1 = 1 \
         EXEC dbo.Q EXEC <proc, sysname, R>\nGO\nCREATE TABLE dbo.V (a int)";
    assert!(!known(sql).1);
    assert_eq!(known(sql).0, ["function dbo.P", "table dbo.V"]);
    assert_eq!(
        (sites(sql), called(sql)),
        (vec!["read dbo.t".into()], vec!["dbo.Q".into()])
    );
}

/// Aliases mean nothing outside the query that declares them.
#[test]
fn an_alias_in_a_subquery_never_names_the_written_table() {
    let setup = "CREATE TABLE dbo.Orders (id int)\nGO\nCREATE TABLE dbo.Customers (id int)\nGO\n\
         CREATE TABLE dbo.Lines (id int)\nGO\nCREATE PROC dbo.p AS ";
    // A name without a schema binds by name only.
    for (sql, expected, linked) in [
        (
            "DELETE FROM Orders WHERE EXISTS (SELECT 1 FROM dbo.Customers AS Orders WHERE 1=1)",
            &["write orders", "read dbo.customers"][..],
            &[("Customers", "exact"), ("Orders", "name_only")][..],
        ),
        (
            "UPDATE o SET id = (SELECT COUNT(*) FROM dbo.Lines o) FROM dbo.Orders o",
            &["write dbo.orders", "read dbo.lines", "read dbo.orders"],
            &[("Lines", "exact"), ("Orders", "exact")],
        ),
        (
            "UPDATE Orders SET id = 1 WHERE id IN (SELECT 1 FROM dbo.Customers AS Orders)",
            &["write orders", "read dbo.customers"],
            &[("Customers", "exact"), ("Orders", "name_only")],
        ),
        (
            "INSERT INTO Orders (id) SELECT Orders.id FROM dbo.Customers Orders",
            &["write orders", "read dbo.customers"],
            &[("Customers", "exact"), ("Orders", "name_only")],
        ),
        (
            "MERGE Orders AS t USING dbo.Customers AS Orders ON t.id=Orders.id WHEN MATCHED THEN DELETE;",
            &["write orders", "read dbo.customers"],
            &[("Customers", "exact"), ("Orders", "name_only")],
        ),
    ] {
        assert_eq!(sites(sql), expected, "{sql}");
        let linked: Vec<_> = linked
            .iter()
            .map(|(t, how)| (format!("USES_TYPE dbo.p dbo.{t}"), how.to_string()))
            .collect();
        let (found, failures) = resolved(&format!("{setup}{sql}"));
        assert!(failures.is_empty(), "{sql}: {failures:?}");
        assert_eq!(found, linked, "{sql}");
    }
    for (sql, expected) in [
        // Parentheses around a join stay in the FROM clause of the statement.
        (
            "DELETE o FROM ((dbo.Orders o JOIN dbo.Lines l ON 1=1) JOIN dbo.Customers c ON 1=1)",
            &["write dbo.orders", "read dbo.orders", "read dbo.lines", "read dbo.customers"][..],
        ),
        // Derived tables, table variables and other queries have aliases too.
        (
            "DELETE Orders FROM dbo.Lines l JOIN (SELECT 1 a FROM (dbo.Customers Orders JOIN @v Orders ON 1=1)) d ON 1=1",
            &["write orders", "read dbo.lines", "read dbo.customers"],
        ),
        ("DELETE d FROM (SELECT id FROM dbo.Orders) d", &["read dbo.orders"]),
        ("DELETE v FROM @v v", &[]),
        // The name after TOP (1) is the target, not an alias.
        ("UPDATE TOP (1) Orders SET id = 1", &["write orders"]),
        ("DELETE TOP (1) Orders", &["write orders"]),
        // A common table expression hides the target only at the top.
        (
            "DELETE FROM Orders WHERE id IN (WITH Orders AS (SELECT 1 id) SELECT id FROM Orders)",
            &["write orders"],
        ),
        ("WITH Orders AS (SELECT id FROM dbo.Lines) DELETE FROM Orders", &["read dbo.lines"]),
    ] {
        assert_eq!(sites(sql), expected, "{sql}");
    }
}

/// What a module holds ends before a statement that cannot be a part of it.
#[test]
fn a_view_or_function_ends_before_a_statement_it_cannot_hold() {
    // corpus/case-1261
    let sql = "CREATE VIEW dbo.CtlView AS\nSELECT Id FROM dbo.Orders;\n\n\
         CREATE TABLE dbo.CtlTable (Id INT PRIMARY KEY);\n";
    let p = super::prepare(sql.as_bytes(), SqlDialect::SqlServer);
    let found: Vec<_> = p
        .ddl
        .iter()
        .map(|e| (e.kind.as_ref(), e.name.as_str(), e.start_line, e.end_line))
        .collect();
    assert_eq!(
        found,
        [
            ("view", "dbo.CtlView", 1, 2),
            ("table", "dbo.CtlTable", 4, 4)
        ]
    );
    assert!(!known(sql).1);
    assert!(known(&sql.replace("\n\nC", "\nGO\nC")).1);

    let function = "CREATE FUNCTION f() RETURNS int AS BEGIN RETURN 1 END";
    let inline = "CREATE FUNCTION f() RETURNS TABLE AS RETURN (SELECT 1 a)";
    let external = "CREATE FUNCTION f(@x int) RETURNS int AS EXTERNAL NAME a.b.c";
    let procedure = "CREATE PROC f AS EXTERNAL NAME a.b.c";
    let open = "CREATE FUNCTION f() RETURNS int AS BEGIN RETURN 1";
    for module in [function, inline, external, procedure, open] {
        let sql = format!("{module} CREATE TABLE t (a int) CREATE INDEX i ON t (a)");
        assert_eq!(
            known(&sql),
            (
                ["function f", "table t", "index i"]
                    .map(String::from)
                    .to_vec(),
                false
            ),
            "{sql}"
        );
    }
    for next in [
        "INSERT INTO t VALUES (1)",
        "GRANT SELECT ON v TO r",
        "EXEC q",
        "IF 1 = 1 DROP TABLE u",
    ] {
        let sql = format!("CREATE VIEW v AS SELECT 1 a {next} CREATE TABLE t (a int)");
        let expected = ["view v", "table t"].map(String::from).to_vec();
        assert_eq!(known(&sql), (expected, false), "{sql}");
    }
    // A table in a procedure exists only when that runs.
    assert_eq!(
        known("CREATE PROC p AS SELECT 1 CREATE TABLE t (a int)"),
        (vec!["function p".into()], true)
    );
    // A second query can be a damaged part of the view.
    let sql = "CREATE VIEW v AS SELECT a FROM t UNOIN SELECT b FROM u";
    let p = super::prepare(sql.as_bytes(), SqlDialect::SqlServer);
    assert_eq!(p.ddl[0].source_end_byte, sql.len());
}

/// The setup, then `sql`: each module or table of `sql` with the lines it
/// spans there, the relations that begin in it, and the lines with errors.
#[cfg(test)]
fn outline(sql: &str) -> (Vec<String>, Vec<String>, Vec<usize>) {
    let setup = "CREATE TABLE dbo.O (id int)\nGO\nCREATE TABLE dbo.L (id int)\nGO\n\
         CREATE PROC dbo.q AS SELECT 1\nGO\n";
    let whole = format!("{setup}{sql}");
    let p = super::prepare(whole.as_bytes(), SqlDialect::SqlServer);
    let symbols = p.ddl.iter().filter(|e| e.start_line > 6).map(|e| {
        let (first, last) = (e.start_line - 6, e.end_line - 6);
        format!("{} {first}-{last}", e.name)
    });
    let mut errors: Vec<_> = Script::new(sql.as_bytes())
        .errors
        .iter()
        .map(|&at| sql[..at].matches('\n').count() + 1)
        .collect();
    errors.sort_unstable();
    errors.dedup();
    let edges = resolved(&whole).0.into_iter();
    let edges = edges.map(|(edge, _)| edge.replace("USES_TYPE", "USES"));
    (symbols.collect(), edges.collect(), errors)
}

#[test]
fn a_damaged_query_stays_in_its_view() {
    let edges = ["USES dbo.v dbo.L", "USES dbo.v dbo.O"];
    for list in [
        "id, IF(id=1, 2, 3) AS z",
        "id IF(id=1, 2, 3) AS z",
        "o.id, open, close",
        "o.id, delete",
        "o.id, load, backup",
        "o.id +, drop",
    ] {
        for head in ["VIEW dbo.v AS", "FUNCTION dbo.v() RETURNS TABLE AS RETURN"] {
            let sql = format!(
                "CREATE {head} SELECT {list}\nFROM dbo.O o JOIN dbo.L l ON l.id=o.id\n\
                 CREATE TABLE dbo.T (id int)"
            );
            let (symbols, found, errors) = outline(&sql);
            // The statement after the damaged query still ends it.
            assert_eq!(symbols, ["dbo.v 1-2", "dbo.T 3-3"], "{sql}");
            assert_eq!(found, edges, "{sql}");
            assert!(!errors.is_empty(), "{sql}");
        }
    }
    // What follows a word such as DELETE is still a query.
    let sql = "CREATE VIEW v AS SELECT o.id, delete FROM dbo.O o";
    assert_eq!(sites(sql), ["read dbo.o"]);
    // A semicolon ends the query, so a second one is no part of the view.
    let (symbols, found, errors) =
        outline("CREATE VIEW dbo.v AS SELECT id FROM dbo.O;\nSELECT id FROM dbo.L");
    assert_eq!(symbols, ["dbo.v 1-1"]);
    assert_eq!(found, ["USES a.sql dbo.L", "USES dbo.v dbo.O"]);
    assert_eq!(errors, [2]);
}

#[test]
fn a_forbidden_statement_in_a_block_does_not_end_the_function() {
    let edges = ["CALLS dbo.f dbo.q", "USES dbo.f dbo.L", "USES dbo.f dbo.O"];
    for forbidden in [
        "CREATE TABLE #t (id int);",
        "CREATE TABLE dbo.inner1 (id int)",
        "IF 1=1 BEGIN TRUNCATE TABLE #x END",
        "IF 1=1 TRUNCATE TABLE #x ELSE DROP TABLE #x",
        "SELECT @x = CASE WHEN 1=1 THEN 2; CREATE TABLE #t (id int)",
    ] {
        let sql = format!(
            "CREATE FUNCTION dbo.f() RETURNS int AS BEGIN\nDECLARE @x int;\n\
             SELECT @x = MAX(id) FROM dbo.L;\n{forbidden}\n\
             INSERT INTO #t SELECT id FROM dbo.O;\nEXEC dbo.q;\nRETURN @x\nEND"
        );
        let (symbols, found, errors) = outline(&sql);
        assert_eq!(symbols, ["dbo.f 1-8"], "{sql}");
        assert_eq!(found, edges, "{sql}");
        // The mistake is the statement, not the BEGIN of the function.
        assert_eq!(errors, [4], "{sql}");
    }
}

/// Counts tokens, not time.
#[test]
fn the_ends_of_functions_are_found_in_linear_work() {
    let work = |sql: &str| {
        reader::WORK.with(|work| work.set(0));
        Script::new(sql.as_bytes());
        reader::WORK.with(|work| work.get())
    };
    for (head, unit) in [
        // No END, so that each scan could run to the end of the file.
        ("", "CREATE FUNCTION f() RETURNS int AS BEGIN RETURN 1 "),
        (
            "",
            "CREATE FUNCTION f() RETURNS int AS BEGIN RETURN 1 END PRINT 1 ",
        ),
        (
            "CREATE FUNCTION f() RETURNS int AS BEGIN ",
            "CREATE TABLE #t (a int) ",
        ),
        ("CREATE VIEW v AS SELECT a", ", close, drop"),
        ("CREATE VIEW v AS SELECT a", " IF(a = 1, 2, 3)"),
        (
            "CREATE VIEW v AS SELECT a FROM t ",
            "WITH c AS (SELECT 1 a), ",
        ),
        ("CREATE VIEW v AS SELECT a FROM t ", "SELECT a,, "),
    ] {
        let of = |n: usize| {
            let sql = format!("{head}{}", unit.repeat(n));
            let tokens = sql.split_ascii_whitespace().count();
            (work(&sql), tokens)
        };
        let ((small, tokens), (large, _)) = (of(200), of(800));
        assert!(small <= 12 * tokens, "{unit}: {small} for {tokens} words");
        assert!(large <= 4 * small + 100, "{unit}: {small}, then {large}");
    }
}

#[test]
fn what_follows_the_last_end_of_a_function_belongs_to_the_file() {
    let inner = ["USES a.sql dbo.O", "USES dbo.f dbo.L"];
    for body in [
        "RETURNS int AS BEGIN RETURN (SELECT MAX(id) FROM dbo.L) END",
        "RETURNS int AS BEGIN IF 1=1 BEGIN RETURN 1 END RETURN (SELECT CASE WHEN 1=1 THEN 2 END FROM dbo.L) END;",
        "RETURNS TABLE AS RETURN (SELECT id FROM dbo.L)",
        "RETURNS TABLE AS RETURN SELECT id FROM dbo.L;",
        "RETURNS @r TABLE (id int) AS BEGIN INSERT @r SELECT id FROM dbo.L RETURN END",
        // A BEGIN is missing. The last END still closes the function.
        "RETURNS int AS BEGIN IF 1=1 RETURN 1 END DECLARE @x int = (SELECT 1 FROM dbo.L) RETURN @x END",
        "RETURNS int AS DECLARE @x int = (SELECT 1 FROM dbo.L) RETURN @x END",
        "RETURNS int AS RETURN (1 + 2) END IF EXISTS (SELECT 1 FROM dbo.L) RETURN 2 END",
    ] {
        for (next, edges) in [
            ("UPDATE dbo.O SET id = 1", &inner[..]),
            ("PRINT 'x' UPDATE dbo.O SET id = 1", &inner),
            ("IF 1=1 BEGIN DELETE FROM dbo.O END", &inner),
            // An END without a RETURN before it closes no function.
            ("DELETE FROM dbo.O END", &inner),
            ("EXEC dbo.q", &["CALLS a.sql dbo.q", "USES dbo.f dbo.L"]),
        ] {
            let sql = format!("CREATE FUNCTION dbo.f() {body}\n{next}");
            let (symbols, found, errors) = outline(&sql);
            assert_eq!(symbols, ["dbo.f 1-1"], "{sql}");
            assert_eq!(found, edges, "{sql}");
            assert!(errors.contains(&2), "{sql}");
        }
    }
    // With GO, all of this is valid.
    let sql = "CREATE FUNCTION f() RETURNS int AS BEGIN RETURN 1 END\nGO\nUPDATE dbo.O SET id = 1";
    assert!(known(sql).1);
}

#[test]
fn a_certain_statement_ends_a_view_that_breaks_off() {
    for view in [
        "SELECT id FROM dbo.O WHERE id =",
        "SELECT id FROM dbo.O WHERE id = 1 AND",
        "SELECT id FROM dbo.O o JOIN",
        "SELECT id FROM dbo.O,",
    ] {
        let sql = format!(
            "CREATE VIEW dbo.v AS {view}\nCREATE TABLE dbo.T (id int)\n\
             CREATE INDEX ix ON dbo.T(id)\nGO\nCREATE VIEW dbo.w AS SELECT id FROM dbo.T"
        );
        let (symbols, found, errors) = outline(&sql);
        let expected = ["dbo.v 1-1", "dbo.T 2-2", "ix 3-3", "dbo.w 5-5"];
        assert_eq!(symbols, expected, "{sql}");
        assert_eq!(found, ["USES dbo.v dbo.O", "USES dbo.w dbo.T"], "{sql}");
        assert!(!errors.is_empty(), "{sql}");
    }
    for view in ["SELECT id,", "SELECT id FROM", "SELECT"] {
        let sql = format!("CREATE VIEW dbo.v AS {view}\nCREATE TABLE dbo.T (id int)");
        assert_eq!(outline(&sql).0, ["dbo.v 1-1", "dbo.T 2-2"], "{sql}");
    }
}

#[test]
fn a_damaged_statement_after_a_view_belongs_to_the_file() {
    for (next, edge) in [
        ("EXEC dbo.q 1,, 2", "CALLS a.sql dbo.q"),
        ("EXEC dbo.q, 1", "CALLS a.sql dbo.q"),
        ("UPDATE dbo.L SET id = , 1", "USES a.sql dbo.L"),
        ("UPDATE l SET id = 1, FROM dbo.L l", "USES a.sql dbo.L"),
        ("INSERT dbo.L SELECT FROM dbo.L", "USES a.sql dbo.L"),
        ("DELETE FROM dbo.L WHERE id = , 1", "USES a.sql dbo.L"),
        ("SELECT id INTO dbo.L FROM dbo.L", "USES a.sql dbo.L"),
        (
            "WITH c AS (SELECT 1 a) DELETE FROM dbo.L",
            "USES a.sql dbo.L",
        ),
    ] {
        for query in ["SELECT id FROM dbo.O", "SELECT id,, FROM dbo.O"] {
            let sql = format!("CREATE VIEW dbo.v AS {query}\n{next}");
            let (symbols, found, errors) = outline(&sql);
            assert_eq!(symbols, ["dbo.v 1-1"], "{sql}");
            assert_eq!(found, [edge, "USES dbo.v dbo.O"], "{sql}");
            assert!(!errors.is_empty(), "{sql}");
        }
    }
    let sql = "CREATE VIEW dbo.v AS SELECT id FROM dbo.O\n\
         CREATE UNIQUE INDEX ix ON dbo.O(id) WITH (X = , )";
    assert_eq!(outline(sql).0, ["dbo.v 1-1", "ix 2-2"]);
    // A column with the name of a keyword is no call and no write.
    for column in ["exec q", "update l", "insert"] {
        let sql = format!("CREATE VIEW dbo.v AS SELECT id, {column} FROM dbo.O");
        assert_eq!(outline(&sql).1, ["USES dbo.v dbo.O"], "{sql}");
    }
}

#[test]
fn a_keyword_in_the_select_list_writes_nothing() {
    for list in [
        "id delete",
        "id, delete",
        "id,\ndelete",
        "id delete d",
        "id, delete d,",
    ] {
        let sql = format!("CREATE VIEW dbo.v AS SELECT {list} FROM dbo.O");
        assert_eq!(sites(&sql), ["read dbo.o"], "{sql}");
        assert_eq!(outline(&sql).1, ["USES dbo.v dbo.O"], "{sql}");
    }
    let sql = "CREATE VIEW dbo.v AS SELECT 1 a\nDELETE FROM dbo.O";
    assert_eq!(sites(sql), ["write dbo.o"]);
    assert_eq!(outline(sql).1, ["USES a.sql dbo.O"]);
}

#[test]
fn a_later_block_does_not_keep_an_open_function_going() {
    for end in ["", " EDN"] {
        for block in [
            "IF 1=1 BEGIN INSERT INTO dbo.O VALUES (1) END",
            "BEGIN TRY INSERT INTO dbo.O VALUES (1) END TRY BEGIN CATCH PRINT 'x' END CATCH",
            "BEGIN INSERT INTO dbo.O VALUES (1) END",
        ] {
            let sql = format!(
                "CREATE FUNCTION dbo.f() RETURNS int AS BEGIN RETURN 1{end}\n\
                 CREATE TABLE dbo.T (id int)\nCREATE TABLE dbo.U (id int)\n{block}\nGO\n\
                 CREATE VIEW dbo.w AS SELECT id FROM dbo.T"
            );
            let (symbols, found, _) = outline(&sql);
            let expected = ["dbo.f 1-1", "dbo.T 2-2", "dbo.U 3-3", "dbo.w 6-6"];
            assert_eq!(symbols, expected, "{sql}");
            assert_eq!(found, ["USES a.sql dbo.O", "USES dbo.w dbo.T"], "{sql}");
        }
    }
    // The END of an inner block is missing. The one of the function follows.
    let sql = "CREATE FUNCTION dbo.f() RETURNS int AS BEGIN IF 1=1 BEGIN\n\
         CREATE TABLE #t (id int)\nINSERT #t SELECT id FROM dbo.O\nRETURN 1 END";
    let (symbols, found, _) = outline(sql);
    assert_eq!(symbols, ["dbo.f 1-4"]);
    assert_eq!(found, ["USES dbo.f dbo.O"]);
}

#[test]
fn a_stray_end_does_not_open_a_closed_function_again() {
    for script in [
        "UPDATE dbo.O SET id=1\nIF 1=1 RETURN\nCREATE TABLE dbo.T(id int)\nEND",
        "UPDATE dbo.O SET id=1\nRETURN\nCREATE TABLE dbo.T(id int)\nRETURN END",
        "CREATE TABLE dbo.X(id int)\nDELETE dbo.O\nCREATE TABLE dbo.T(id int) RETURN END",
    ] {
        let sql = format!("CREATE FUNCTION dbo.f() RETURNS int AS BEGIN RETURN 1 END\n{script}");
        let (symbols, found, _) = outline(&sql);
        assert_eq!(symbols[0], "dbo.f 1-1", "{sql}");
        assert_eq!(
            symbols.last().map(String::as_str),
            Some("dbo.T 4-4"),
            "{sql}"
        );
        assert_eq!(found, ["USES a.sql dbo.O"], "{sql}");
    }
    for script in [
        "UPDATE dbo.O SET id=1 RETURN END",
        "PRINT 1 SELECT id FROM dbo.O RETURN END",
        "SELECT id FROM dbo.O RETURN END",
    ] {
        let sql = format!("CREATE FUNCTION dbo.f() RETURNS int AS BEGIN RETURN 1 END\n{script}");
        assert_eq!(outline(&sql).1, ["USES a.sql dbo.O"], "{sql}");
    }
}

/// Both uses of `awaits_value`: a comma keeps the list going on the next line,
/// and JOIN needs a table, even one with the name of a keyword.
#[test]
fn a_keyword_that_the_query_waits_for_stays_in_the_view() {
    for query in [
        "SELECT o.id,\ndelete\nFROM dbo.O o JOIN dbo.L l ON 1=1",
        "SELECT o.id FROM dbo.O o JOIN open x ON 1=1 JOIN dbo.L l ON 1=1",
        "SELECT o.id FROM dbo.O o WHERE NOT close x AND o.id IN (SELECT id FROM dbo.L)",
    ] {
        let sql = format!("CREATE VIEW dbo.v AS {query}");
        let (_, found, errors) = outline(&sql);
        assert_eq!(found, ["USES dbo.v dbo.L", "USES dbo.v dbo.O"], "{sql}");
        assert!(!errors.is_empty(), "{sql}");
    }
}

#[test]
fn a_keyword_in_the_line_of_a_query_does_not_end_it() {
    for query in [
        "SELECT o.id FROM dbo.O o JOIN dbo.L update l ON l.id = o.id",
        "SELECT o.id FROM dbo.L JOIN delete dbo.L JOIN dbo.O o ON 1=1",
        "SELECT id FROM delete dbo.O\nWHERE id IN (SELECT id FROM dbo.L)",
    ] {
        let sql = format!("CREATE VIEW dbo.v AS {query}");
        let (_, found, errors) = outline(&sql);
        assert!(
            found.iter().all(|edge| edge.starts_with("USES dbo.v ")),
            "{sql}: {found:?}"
        );
        assert!(
            found.contains(&"USES dbo.v dbo.L".to_string()),
            "{sql}: {found:?}"
        );
        assert!(!errors.is_empty(), "{sql}");
    }
    let sql = "CREATE FUNCTION dbo.f() RETURNS TABLE AS RETURN kill SELECT id FROM dbo.O";
    assert_eq!(outline(sql).1, ["USES dbo.f dbo.O"]);
    // A change that names its table is a statement even so.
    for next in ["DELETE dbo.L WHERE id = , 1", "UPDATE dbo.L SET id = , 1"] {
        let sql = format!("CREATE VIEW dbo.v AS SELECT id FROM dbo.O {next}");
        assert_eq!(
            outline(&sql).1,
            ["USES a.sql dbo.L", "USES dbo.v dbo.O"],
            "{sql}"
        );
    }
    let sql = "CREATE VIEW dbo.v AS SELECT id FROM dbo.O\nINSERT ) INTO dbo.L (id) VALUES (1)";
    assert_eq!(outline(sql).1, ["USES a.sql dbo.L", "USES dbo.v dbo.O"]);
}

#[test]
fn a_function_that_closes_without_return_goes_on_to_its_last_end() {
    for body in [
        // An END too many.
        "BEGIN INSERT @r SELECT id FROM dbo.O END\nWHILE 1=1 BEGIN BREAK END",
        // The only BEGIN is the one of an inner block.
        "INSERT @r SELECT id FROM dbo.O\nWHILE 1=1 BEGIN BREAK END",
    ] {
        let sql = format!(
            "CREATE FUNCTION dbo.f() RETURNS @r TABLE (id int) AS {body}\n\
             CREATE TABLE #t (id int)\nINSERT #t SELECT id FROM dbo.L\nRETURN\nEND\n\
             DELETE dbo.L"
        );
        let (symbols, found, _) = outline(&sql);
        assert_eq!(symbols, ["dbo.f 1-6"], "{sql}");
        let expected = ["USES a.sql dbo.L", "USES dbo.f dbo.L", "USES dbo.f dbo.O"];
        assert_eq!(found, expected, "{sql}");
    }
}
