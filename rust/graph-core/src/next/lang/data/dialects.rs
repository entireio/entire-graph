//! SQL dialects use the same parser as the other SQL inputs. Rewrite
//! delimiters and unsupported headers only in the comment/literal-free view.
use super::*;
use regex::bytes::Regex;

pub(super) fn prepare(src: &[u8], masked: &mut [u8], result: &mut Vec<Entity>) {
    static BRACKET: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\[[a-zA-Z_#][\w$#@ -]*\]").unwrap());
    static GO: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?im)^[ \t]*(go)[ \t]*\r?$").unwrap());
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
        .unwrap()
    });
    static PARAM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@\w+").unwrap());
    static QUOTED_ALIAS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\bas\s+('\s*')").unwrap());
    static NOCOUNT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\bset\s+nocount\s+on\s*;").unwrap());
    let code = scan(masked, Mask::Literals);
    if crate::next::use_family("SQL") {
        sqlite_columns(&code, masked);
    }
    if code.contains(&b'[') {
        for m in BRACKET.find_iter(&code) {
            // Only reached during error recovery. Keep unambiguous
            // PostgreSQL array constructors and adjacent subscripts.
            let prefix = &code[..m.start()];
            let previous = prefix.trim_ascii_end();
            let word = previous.rsplit(|&b| !keyword_char(b)).next().unwrap();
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
        let go = cap.get(1).unwrap();
        batches.push(go.start());
        let terminated = matches!(
            masked[..go.start()].trim_ascii_end().last(),
            None | Some(b';')
        );
        replacement(&mut masked[go.range()], if terminated { b"" } else { b";" });
    }
    let code = scan(masked, Mask::Literals);
    for cap in PROCEDURE.captures_iter(&code) {
        let head = cap.get(0).unwrap();
        // Keep the body in the grammar so invalid SQL still fails. The
        // original declaration range includes END, never the next batch.
        let keyword = cap.get(2).unwrap();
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
        let name = String::from_utf8_lossy(&src[cap.get(1).unwrap().range()])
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
            replacement(&mut body[alias.get(1).unwrap().range()], b"x");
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
    static BLOCK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:begin|case|end)\b").unwrap());
    static CLOSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bend\s*(?:;|$)").unwrap());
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
        .unwrap()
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
        .unwrap()
    });
    static END: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\s*end(?:\s+(\w+))?\s*;").unwrap());
    static SLASH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*/[ \t]*\r?(?:\n|$)").unwrap());
    for cap in START.captures_iter(code) {
        let header = cap.get(0).unwrap();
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
            let span = r.get(1).unwrap();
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
                    .eq_ignore_ascii_case(package.rsplit('.').next().unwrap().as_bytes())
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
    let block = String::from_utf8_lossy(&src[start..end]);
    let line = 1 + src[..start].iter().filter(|b| **b == b'\n').count();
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
fn sqlite_columns(code: &[u8], masked: &mut [u8]) {
    static BARE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)
        \bcreate\s+(?:temp(?:orary)?\s+)?table\s+(?:if\s+not\s+exists\s+)?
        (?:[a-z_]\w*\s*\.\s*)?[a-z_]\w*\s*\(\s*
        [a-z_]\w*\s*(,)\s*[a-z_]\w*((?:\s*,\s*[a-z_]\w*)*)\s*\)
    ",
        )
        .expect("SQLite table pattern")
    });
    for m in BARE.captures_iter(code) {
        if let (Some(comma), Some(rest)) = (m.get(1), m.get(2)) {
            blank(&mut masked[comma.range()]);
            blank(&mut masked[rest.range()]);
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
