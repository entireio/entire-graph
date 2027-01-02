//! SQL dialects use the same parser as the other SQL inputs. Rewrite
//! delimiters and unsupported headers only in the comment/literal-free view.
use super::*;
use crate::next::pattern::bytes::Regex;

pub(super) fn prepare(src: &[u8], masked: &mut [u8], result: &mut Vec<Entity>) {
    static BRACKET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[a-zA-Z_#][\w$#@ -]*\]"));
    static GO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?im)^[ \t]*(go)[ \t]*\r?$"));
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
    let code = scan(masked, Mask::Literals);

    sqlite_columns(src, &code, masked, result);
    let (mut cursor, mut line) = (0, 1);
    sqlite_schema(&code, masked, |start, end, name, _| {
        line += src[cursor..start].iter().filter(|b| **b == b'\n').count();
        cursor = start;
        result.push(entity_at(
            src,
            start,
            end,
            line,
            "trigger",
            String::from_utf8_lossy(name).into_owned(),
        ));
    });

    if code.contains(&b'[') {
        for m in BRACKET.find_iter(&code) {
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
    let mut batches = Vec::new();
    for cap in GO.captures_iter(&code) {
        let Some(go) = cap.get(1) else {
            continue;
        };
        batches.push(go.start());
        let terminated = matches!(
            masked[..go.start()].trim_ascii_end().last(),
            None | Some(b';')
        );
        replacement(&mut masked[go.range()], if terminated { b"" } else { b";" });
    }
    let code = scan(masked, Mask::Literals);
    for cap in PROCEDURE.captures_iter(&code) {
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
        result.push(entity(src, head.start(), decl_end, "function", name));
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
    packages(src, masked, &code, result);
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

// Validate each supported statement as an expression, without projecting
// the package first. Literal contents and comments are already blanked so
// embedded semicolons are not statement boundaries.
fn valid_statements(body: &[u8]) -> bool {
    let mut query = Vec::new();
    for statement in body.split(|&b| b == b';').map(<[u8]>::trim_ascii) {
        if statement.is_empty() || statement.eq_ignore_ascii_case(b"null") {
            continue;
        }
        let expr = if statement
            .get(..6)
            .is_some_and(|keyword| keyword.eq_ignore_ascii_case(b"return"))
            && statement.get(6).is_some_and(u8::is_ascii_whitespace)
        {
            statement[6..].trim_ascii()
        } else {
            statement
        };
        if expr.is_empty() {
            return false;
        }
        query.extend_from_slice(b"SELECT (");
        query.extend_from_slice(expr);
        query.extend_from_slice(b");\n");
    }
    query.is_empty() || clean_tree(&query).is_some()
}

// The Oracle package grammar has no corresponding tree-sitter node. Only
// project a complete package of named routine declarations or definitions.
// Unrecognized statements keep the original parser diagnostic.
fn packages(src: &[u8], masked: &mut [u8], code: &[u8], result: &mut Vec<Entity>) {
    static START: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\bcreate\s+(?:or\s+replace\s+)?package\s+(body\s+)?(\w+(?:\.\w+)?)\s+(?:is|as)\b",
        )
    });
    static ROUTINE: LazyLock<Regex> = LazyLock::new(|| {
        let parameter = r"[a-z_][\w$]*\s+(?:(?:in(?:\s+out)?|out)\s+)?(?:nocopy\s+)?[a-z_][\w$]*(?:\.[\w$]+)*(?:%(?:rowtype|type))?";
        Regex::new(&format!(
            r"(?ix)
            ^\s*((procedure|function)\s+(\w+)\s*
                (?:\(\s*{parameter}(?:\s*,\s*{parameter})*\s*\))?\s*(return\s+[\w.%]+)?\s*
                (?:(?:is|as)\s+begin\s+
                    ((?:(?:return\s+[^;]+|null|[\w.]+\s*\([^;]*\))\s*;\s*)+)
                    end(?:\s+(\w+))?\s*)?;)
        ",
        ))
    });
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*end(?:\s+(\w+))?\s*;"));
    static SLASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*/[ \t]*\r?(?:\n|$)"));
    for cap in START.captures_iter(code) {
        let Some(header) = cap.get(0) else {
            continue;
        };
        let package = String::from_utf8_lossy(&cap[2]);
        let mut pos = header.end();
        let mut routines = Vec::new();
        while let Some(r) = ROUTINE.captures(&code[pos..]) {
            if r[2].eq_ignore_ascii_case(b"function") != r.get(4).is_some()
                || r.get(6)
                    .is_some_and(|m| !m.as_bytes().eq_ignore_ascii_case(&r[3]))
                || r.get(5)
                    .is_some_and(|body| !valid_statements(body.as_bytes()))
            {
                break;
            }
            let Some(span) = r.get(1) else {
                break;
            };
            routines.push((
                pos + span.start(),
                pos + span.end(),
                format!("{package}.{}", String::from_utf8_lossy(&r[3])),
            ));
            pos += span.end();
        }
        let Some(end) = END.captures(&code[pos..]) else {
            continue;
        };
        if routines.is_empty()
            || end.get(1).is_some_and(|n| {
                !n.as_bytes()
                    .eq_ignore_ascii_case(package.rsplit('.').next().unwrap_or_default().as_bytes())
            })
        {
            continue;
        }
        pos += end[0].len();
        result.push(entity(
            src,
            header.start(),
            pos,
            "module",
            package.into_owned(),
        ));
        for (start, end, name) in routines {
            result.push(entity(src, start, end, "function", name));
        }
        if let Some(slash) = SLASH.find(&code[pos..]) {
            pos += slash.end();
        }
        blank(&mut masked[header.start()..pos]);
    }
}

fn entity(src: &[u8], start: usize, end: usize, kind: &str, name: String) -> Entity {
    let line = 1 + src[..start].iter().filter(|b| **b == b'\n').count();
    entity_at(src, start, end, line, kind, name)
}

fn entity_at(
    src: &[u8],
    start: usize,
    end: usize,
    line: usize,
    kind: &str,
    name: String,
) -> Entity {
    let block = String::from_utf8_lossy(&src[start..end]);
    let mut e = Entity {
        kind: kind.into(),
        name,
        signature: block
            .lines()
            .next()
            .unwrap_or_default()
            .trim_end_matches(';')
            .into(),
        start_line: line,
        end_line: line + block.bytes().filter(|b| *b == b'\n').count(),
        source_start_byte: start,
        source_end_byte: end,
        body_hash: hash(&normalize(&block)),
        ..Default::default()
    };
    e.fingerprint = fingerprint(&e, &block);
    e
}

// SQLite allows columns without a type. In the grammar view only, give
// a list of bare names the shape of a single name and type. SQL extraction
// consumes the table, never individual columns. Keep its authored body,
// closing delimiter and all following reference offsets intact.
fn sqlite_columns(src: &[u8], code: &[u8], masked: &mut [u8], result: &mut Vec<Entity>) {
    // A single untyped column has no spare token for a type. Handle this
    // complete declaration directly, with the same source range as a
    // parsed CREATE TABLE. Do not consume a trailing clause or any DML.
    use regex::bytes::Regex;
    static SINGLE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)
          (?:^|;)\s*(create\s+(?:temp(?:orary)?\s+)?table\s+
          (?:if\s+not\s+exists\s+)?([a-z_]\w*)\s*\(\s*[a-z_]\w*\s*\))",
        )
    });
    let (mut cursor, mut line) = (0, 1);
    let Ok(pattern) = &*SINGLE else { return };
    for m in pattern.captures_iter(code) {
        let (Some(decl), Some(name)) = (m.get(1), m.get(2)) else {
            continue;
        };
        let tail = code[decl.end()..].trim_ascii_start();
        if !tail.is_empty() && !tail.starts_with(b";") {
            continue;
        }
        line += src[cursor..decl.start()]
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        cursor = decl.start();
        result.push(entity_at(
            src,
            decl.start(),
            decl.end(),
            line,
            "table",
            String::from_utf8_lossy(&src[name.range()]).into_owned(),
        ));
        let end =
            decl.end() + code[decl.end()..].len() - tail.len() + usize::from(!tail.is_empty());
        blank(&mut masked[decl.start()..end]);
    }

    // Integer primary keys followed by untyped fields are common in
    // SQLite. Require the entire list to have this simple shape. In
    // particular never discard a REFERENCES clause, CHECK or subquery.
    static BARE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)
        \bcreate\s+(?:temp(?:orary)?\s+)?table\s+(?:if\s+not\s+exists\s+)?
        (?:[a-z_]\w*\s*\.\s*)?[a-z_]\w*\s*\(\s*
        ([a-z_]\w*(?:\s+(?:integer|int))?(?:\s+(?:(primary\s+key)|unique))?
        (?:\s*,\s*[a-z_]\w*(?:\s+default\s+[-+]?\d+)?)+)\s*\)
        (\s*without\s+rowid\b)?
    ",
        )
    });
    let Ok(pattern) = &*BARE else { return };
    for m in pattern.captures_iter(code) {
        if let Some(suffix) = m.get(3) {
            if m.get(2).is_none() {
                continue;
            }
            blank(&mut masked[suffix.range()]);
        }
        if let Some(columns) = m.get(1) {
            replacement(&mut masked[columns.range()], b"x y");
        }
    }
}

#[test]
fn sqlite_bare_columns_preserve_following_views_and_reject_empty_slots() {
    let src = b"CREATE TABLE t1(a,b,\n c); CREATE VIEW v AS SELECT * FROM t1;";
    let p = super::prepare(src);
    assert!(clean_tree(&p.masked).is_some());
    assert_eq!(&p.masked[23..], &src[23..]);
    assert_eq!(p.masked[20], b'\n');
    let bad = b"CREATE TABLE bad(a,,b);";
    assert_eq!(super::prepare(bad).masked, bad);
}

// SQLite runs the DML between BEGIN and END for every affected row.
// Leave that DML visible to both syntax validation and the dependency
// walker. A terminator must follow a statement delimiter, so CASE ... END
// and words in comments or string literals cannot close the trigger.
pub(super) fn sqlite_schema(
    code: &[u8],
    masked: &mut [u8],
    mut trigger: impl FnMut(usize, usize, &[u8], std::ops::Range<usize>),
) {
    use regex::bytes::Regex;
    static TRIGGER: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(
            r#"(?ix)
        (?P<head>\bcreate\s+(?:temp(?:orary)?\s+)?trigger\s+(?:if\s+not\s+exists\s+)?
          (?:[a-z_]\w*\s*\.\s*)?(?P<name>[a-z_]\w*)\s+
          (?:(?:before|after|instead\s+of)\s+)?
          (?:insert|delete|update(?:\s+of\s+[a-z_]\w*(?:\s*,\s*[a-z_]\w*)*)?)
          \s+on\s+(?P<table>[a-z_]\w*|"\s+")\s+(?:for\s+each\s+row\s+)?begin\b)
        | ;\s*(?P<end>end\s*;)
    "#,
        )
    });
    static COLUMN_TYPE: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r"(?i)\bblob(\s+sub_type\s+text)\b"));
    // A default literal followed by NOT NULL is legal in SQLite.
    // The grammar otherwise reads NOT as part of the default expression
    // and inserts a missing LIKE token. Keep the literal and its offsets.
    static DEFAULT_NULL: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(r"(?i)\bdefault\s+(?:'\s*'|[-+]?\d+(?:\.\d+)?)\s+(not\s+null)\b")
    });
    static NAMED_FK: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r"(?i)\b(constraint\s+[a-z_]\w*\s+)foreign\s+key\s*\("));
    // The grammar accepts the foreign key itself without the optional
    // constraint name. Preserve its REFERENCES target and actions.
    for pattern in [&*NAMED_FK, &*COLUMN_TYPE, &*DEFAULT_NULL]
        .into_iter()
        .flatten()
    {
        for m in pattern.captures_iter(code) {
            if let Some(text) = m.get(1) {
                blank(&mut masked[text.range()]);
            }
        }
    }
    let mut pending = None;
    let Ok(boundaries) = &*TRIGGER else { return };
    for m in boundaries.captures_iter(code) {
        if let (Some(head), Some(name), Some(table)) =
            (m.name("head"), m.name("name"), m.name("table"))
        {
            pending = Some((head.range(), name.range(), table.range()));
        } else if let (Some((head, name, table)), Some(end)) = (pending.take(), m.name("end")) {
            if code[head.end..end.start()].trim_ascii() == b";" {
                continue;
            }
            trigger(head.start, end.end(), &code[name], table);
            // REPLACE INTO is SQLite shorthand for INSERT OR REPLACE INTO.
            // The insert grammar reads the same destination and values.
            static REPLACE: LazyLock<Result<Regex, regex::Error>> =
                LazyLock::new(|| Regex::new(r"(?i)\b(replace)\s+into\b"));
            if let Ok(pattern) = &*REPLACE {
                for cap in pattern.captures_iter(&code[head.end..end.start()]) {
                    if let Some(verb) = cap.get(1) {
                        let range = head.end + verb.start()..head.end + verb.end();
                        let prefix = code[head.end..range.start].trim_ascii_end();
                        if prefix.is_empty() || prefix.ends_with(b";") {
                            replacement(&mut masked[range], b"insert");
                        }
                    }
                }
            }
            blank(&mut masked[head]);
            blank(&mut masked[end.range()]);
        }
    }
}

#[test]
fn sqlite_trigger_keeps_dml_visible_and_closes_before_following_view() {
    let src = br#"CREATE TABLE audit(id INTEGER);
CREATE TRIGGER track AFTER INSERT ON items BEGIN
  UPDATE audit SET id=CASE WHEN new.id>0 THEN new.id ELSE 0 END;
  INSERT INTO audit VALUES ('; END;');
END;
CREATE VIEW saved AS SELECT id FROM audit;"#;
    let p = super::prepare(src);
    assert_eq!(p.ddl.len(), 1);
    assert_eq!(
        (
            p.ddl[0].name.as_str(),
            p.ddl[0].start_line,
            p.ddl[0].end_line
        ),
        ("track", 2, 5)
    );
    assert!(clean_tree(&p.masked).is_some());
    let s = std::str::from_utf8(&p.masked).expect("SQL");
    assert!(s.contains("UPDATE audit") && s.contains("CREATE VIEW saved"));
    assert!(
        super::prepare(b"CREATE TRIGGER broken AFTER INSERT ON items BEGIN UPDATE a SET b=1;")
            .ddl
            .is_empty()
    );
}

#[test]
fn sqlite_column_update_trigger_preserves_foreign_key_actions() {
    let src = br#"CREATE TABLE child (a INT DEFAULT 1 NOT NULL, b CHAR(1) DEFAULT 'N' NOT NULL,
        CONSTRAINT fk_child FOREIGN KEY (a) REFERENCES parent (id) ON DELETE NO ACTION ON UPDATE CASCADE);
CREATE TRIGGER main.save BEFORE UPDATE OF a, b ON "child" FOR EACH ROW BEGIN
    INSERT INTO history VALUES (new.a, new.b);
END;"#;
    let p = super::prepare(src);
    assert_eq!(p.ddl[0].name, "save");
    assert!(clean_tree(&p.masked).is_some());
    assert!(String::from_utf8_lossy(&p.masked).contains("ON UPDATE CASCADE"));
}

#[test]
fn sqlite_single_bare_column_keeps_declaration_and_following_dml() {
    let src =
        b"CREATE TABLE first(x);\nCREATE TABLE second(y);\nINSERT INTO second SELECT x FROM first;";
    let p = super::prepare(src);
    assert_eq!(p.ddl.len(), 2);
    assert_eq!(p.ddl[0].signature, "CREATE TABLE first(x)");
    assert_eq!((p.ddl[1].name.as_str(), p.ddl[1].start_line), ("second", 2));
    assert!(clean_tree(&p.masked).is_some());
    assert!(String::from_utf8_lossy(&p.masked).contains("SELECT x FROM first"));
    assert!(super::prepare(b"CREATE TABLE broken(x) bogus;")
        .ddl
        .is_empty());
}

#[test]
fn sqlite_mixed_column_types_preserve_other_constraints() {
    for source in [
        "CREATE TABLE a(id INTEGER PRIMARY KEY, x, y) WITHOUT ROWID;",
        "CREATE TABLE b(id UNIQUE, y DEFAULT 0);",
        "CREATE TABLE c(id PRIMARY KEY, x);",
    ] {
        assert!(
            clean_tree(&super::prepare(source.as_bytes()).masked).is_some(),
            "{source}"
        );
    }
    let src = b"CREATE TABLE t(id INT PRIMARY KEY, a INT REFERENCES other(x));";
    let mut masked = src.to_vec();
    sqlite_columns(src, src, &mut masked, &mut Vec::new());
    assert_eq!(masked, src);
}

#[test]
fn sqlite_trigger_owns_header_table_and_replace_body() {
    let src = br#"CREATE TRIGGER log AFTER INSERT ON "orders"
      BEGIN REPLACE INTO events VALUES (new.id); END;"#;
    let mut masked = src.to_vec();
    let code = scan(src, Mask::Literals);
    let mut tables = Vec::new();
    sqlite_schema(&code, &mut masked, |_, _, _, r| tables.push(&src[r]));
    assert_eq!(tables, [br#""orders""#.as_slice()]);
    assert!(String::from_utf8_lossy(&masked).contains("insert  INTO events"));
    assert!(clean_tree(&masked).is_some());
}

#[test]
fn bracket_projection_respects_expression_positions() {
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
        let mut masked = sql.as_bytes().to_vec();
        prepare(sql.as_bytes(), &mut masked, &mut Vec::new());
        assert!(!masked.contains(&b'['), "{sql}");
    }
    for sql in [
        "SELECT ARRAY [foo]",
        "SELECT items[idx]",
        "SELECT (items)[idx]",
        "SELECT items[foo][idx]",
    ] {
        let mut masked = sql.as_bytes().to_vec();
        prepare(sql.as_bytes(), &mut masked, &mut Vec::new());
        assert_eq!(masked, sql.as_bytes(), "{sql}");
    }
}
