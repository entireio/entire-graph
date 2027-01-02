//! Lists of columns and of argument types. The binder takes every `name (` for
//! a call, but behind a table, an alias, an index or the name of a routine in
//! DDL the same text calls nothing. This is the one place that knows, for all
//! dialects. It drops the parenthesis and leaves everything else where it is.
use super::*;

struct Tokens<'a> {
    src: &'a [u8],
    spans: Vec<std::ops::Range<usize>>,
    /// The partner of each parenthesis.
    pair: Vec<Option<usize>>,
}

/// Words and quoted names are one token each, and so is the mark of a dollar
/// quote. Everything else is a byte of its own.
fn tokens(src: &[u8]) -> Tokens<'_> {
    let word = |c: u8| keyword_char(c) && c != b'$' || matches!(c, b'#' | b'@');
    let mut spans: Vec<std::ops::Range<usize>> = Vec::new();
    let mut at = 0;
    // Up to here no `]` closes a bracket.
    let mut unclosed = 0;
    while at < src.len() {
        let rest = &src[at..];
        let run = |ok: &dyn Fn(u8) -> bool| {
            let bytes = rest.iter().inspect(|_| visited(1));
            bytes.take_while(|&&c| ok(c)).count()
        };
        let len = match rest[0] {
            c if c.is_ascii_whitespace() => {
                at += 1;
                continue;
            }
            b'-' if rest.starts_with(b"--") => {
                at += run(&|c| c != b'\n');
                continue;
            }
            b'/' if rest.starts_with(b"/*") => {
                let end = rest.windows(2).skip(2).position(|w| w == b"*/");
                let len = end.map_or(rest.len(), |i| i + 4);
                visited(len);
                at += len;
                continue;
            }
            b'$' => {
                let tag = 1 + rest[1..].iter().take_while(|&&c| word(c)).count();
                if rest.get(tag) == Some(&b'$') {
                    tag + 1
                } else {
                    1
                }
            }
            quote @ (b'"' | b'`') => {
                let rest = &rest[1..];
                let end = rest.iter().position(|&c| c == quote || c == b'\n');
                visited(end.unwrap_or(rest.len()) + 1);
                end.filter(|i| rest[*i] == quote).map_or(1, |i| i + 2)
            }
            // `a[1]` is an element, and `[a]` a name.
            b'[' if spans
                .last()
                .is_none_or(|s| s.end < at || src[s.end - 1] == b'.') =>
            {
                let inner = if at < unclosed {
                    0
                } else {
                    run(&|c| !matches!(c, b']' | b'\n'))
                };
                if rest.get(inner) == Some(&b']') {
                    inner + 1
                } else {
                    unclosed = unclosed.max(at + inner);
                    1
                }
            }
            c if word(c) => run(&word),
            _ => 1,
        };
        spans.push(at..at + len);
        at += len;
    }
    let mut pair = vec![None; spans.len()];
    let mut open = Vec::new();
    for (i, span) in spans.iter().enumerate() {
        match &src[span.clone()] {
            b"(" => open.push(i),
            b")" => {
                if let Some(o) = open.pop() {
                    (pair[o], pair[i]) = (Some(i), Some(o));
                }
            }
            // A statement does not end inside of parentheses.
            b";" => open.clear(),
            _ => {}
        }
    }
    Tokens { src, spans, pair }
}

impl Tokens<'_> {
    fn text(&self, i: Option<usize>) -> &[u8] {
        let span = i.and_then(|i| self.spans.get(i));
        span.map_or(b"", |s| &self.src[s.clone()])
    }

    fn is(&self, i: Option<usize>, any: &[&str]) -> bool {
        let text = self.text(i);
        any.iter().any(|w| text.eq_ignore_ascii_case(w.as_bytes()))
    }

    fn named(&self, i: Option<usize>) -> bool {
        let text = self.text(i);
        text.len() > 1 && matches!(text[0], b'"' | b'`' | b'[')
            || text.first().is_some_and(|&c| {
                keyword_char(c) && c != b'$' && !c.is_ascii_digit() || matches!(c, b'#' | b'@')
            })
    }

    /// The token before the name that ends at `i`, qualifiers included.
    fn before(&self, mut i: usize) -> Option<usize> {
        while i > 1 && self.is(Some(i - 1), &["."]) && self.named(Some(i - 2)) {
            i -= 2;
        }
        i.checked_sub(1)
    }
}

/// What the statement says about the names in it.
#[derive(Clone, Copy, PartialEq)]
enum Statement {
    Other,
    /// It names routines by their argument types: DROP, GRANT, COMMENT, ALTER.
    Signature,
    /// It names tables and their columns, and has no expression outside of
    /// parentheses: VACUUM, ANALYZE, PUBLICATION.
    Tables,
    /// CREATE INDEX before its first ON, and after it.
    Index,
    Indexed,
}

/// What can stand between FROM or JOIN and a call. Some readers blank the
/// names of tables, so the word behind one follows FROM here.
const FROM: [&str; 21] = [
    "and", "apply", "cross", "full", "function", "group", "having", "inner", "join", "lateral",
    "left", "natural", "on", "only", "or", "outer", "right", "select", "table", "using", "where",
];

/// `src` is the text that `code` was made from, as long as it.
pub(super) fn drop_lists(code: &mut [u8], src: &[u8], dialect: SqlDialect) {
    use SqlDialect::*;
    // What DDL names is the same in all. Other lists of these dialects stay
    // until they have readers.
    let own = matches!(dialect, ClickHouse | DuckDb | Db2 | Teradata | CockroachDb);
    let t = tokens(code);
    let mut dropped = Vec::new();
    let mut statement = Statement::Other;
    let (mut start, mut depth) = (true, 0usize);
    for i in 0..t.spans.len() {
        let here = Some(i);
        let back = |n: usize| i.checked_sub(n);
        let text = t.text(here);
        if text == b";" || text.len() > 1 && text[0] == b'$' || text == b"'" {
            (statement, start, depth) = (Statement::Other, true, 0);
            continue;
        }
        // IF a THEN DROP FUNCTION f (int);
        let inner = t.is(here, &["drop", "alter"]) && t.is(back(1), &["then", "else", "loop"]);
        if start || inner {
            // A label or an opening word can stand before the statement.
            start = t.is(here, &["begin", "then", "else", "loop", "do"]);
            statement = if t.is(here, &["drop", "grant", "revoke", "comment", "alter"]) {
                Statement::Signature
            } else if t.is(here, &["vacuum", "analyze", "analyse"]) {
                Statement::Tables
            } else {
                Statement::Other
            };
            let verb = t.is(here, &["create", "alter"]);
            if verb && t.is(Some(i + 1), &["publication"]) {
                statement = Statement::Tables;
            }
            if verb
                && (i + 1..i + 6)
                    .take_while(|&j| !t.is(Some(j), &["on", "("]))
                    .any(|j| t.is(Some(j), &["index"]))
            {
                statement = Statement::Index;
            }
        }
        match text {
            b")" => depth = depth.saturating_sub(1),
            b"(" => depth += 1,
            // ANALYZE runs a query in MariaDB.
            _ if statement == Statement::Tables
                && t.is(
                    here,
                    &["select", "with", "insert", "update", "delete", "where"],
                ) =>
            {
                statement = Statement::Other;
            }
            // SQL Server needs no semicolon before the next statement.
            _ if statement != Statement::Other
                && t.is(
                    here,
                    &["select", "exec", "execute", "if", "declare", "begin"],
                )
                && t.is(back(1), &[")"]) | t.named(back(1))
                && !t.is(
                    back(1),
                    &["grant", "revoke", ",", "drop", "function", "procedure"],
                ) =>
            {
                statement = Statement::Other;
            }
            _ => {}
        }
        let Some(name) = back(1).filter(|_| text == b"(" && t.named(back(1))) else {
            continue;
        };
        let prev = t.before(name);
        let earlier = prev.and_then(|p| p.checked_sub(1));
        let outer = depth == 1;
        let routine = ["function", "procedure", "routine", "aggregate"];
        let listed = || {
            // DROP FUNCTION f (int), g (int)
            let close = earlier.and_then(|e| t.pair[e]);
            t.is(prev, &[","]) && close.is_some_and(|o| dropped.binary_search(&o).is_ok())
        };
        let ddl = match statement {
            Statement::Signature => {
                let exists = t.is(prev, &["exists"]) && t.is(earlier, &["if"]);
                outer && (exists || t.is(prev, &routine) || listed())
            }
            Statement::Tables => outer,
            Statement::Index | Statement::Indexed if t.is(prev, &["on"]) => outer && !own,
            Statement::Index => outer && !own && t.is(prev, &["only"]),
            _ => t.is(prev, &["aggregate"]),
        };
        if statement == Statement::Index && t.is(prev, &["on", "only"]) {
            statement = Statement::Indexed;
        }
        let close = t.pair[i].map(|c| c + 1);
        // AS 'f(1)' and AS $$ f(1) $$ open the body of a routine, whose quotes
        // are blank in `code`.
        let body = || {
            let (from, to) = prev.map_or((0, 0), |p| (t.spans[p].end, t.spans[p + 1].start));
            let gap = src.get(from..to).unwrap_or_default().trim_ascii();
            let quote = |c: Option<&u8>| matches!(c, Some(b'\'' | b'$'));
            quote(gap.first()) || quote(gap.last())
        };
        let list = || {
            // What a list of arguments or an option stands behind. DISTINCT ON
            // (a) f (b) and a macro's body call the name after it.
            let group = prev.and_then(|p| t.pair[p]).and_then(|o| o.checked_sub(1));
            let called = t.is(group, &["on", "top"])
                || group
                    .and_then(|g| t.before(g))
                    .is_some_and(|m| t.is(Some(m), &["macro"]));
            let cte = t.is(close, &["as"])
                && t.is(close.map(|c| c + 1), &["(", "not", "materialized"])
                || t.is(close, &["using"]) && t.is(close.map(|c| c + 1), &["key"]);
            let table = prev.and_then(|p| t.before(p));
            t.is(
                prev,
                &[
                    "references",
                    "into",
                    "insert",
                    "overwrite",
                    "copy",
                    "index",
                    "table",
                    "type",
                ],
            ) || t.is(prev, &["as"]) && !body()
                || t.is(prev, &["view"]) && !t.is(earlier, &["lateral"])
                || t.is(prev, &["exists"]) && t.is(earlier, &["not", "if"])
                || t.is(prev, &[":"]) && t.is(earlier, &[":"])
                || t.is(prev, &["with", "recursive", ","]) && cte
                || t.is(prev, &[")"]) && !called
                || t.named(prev) && !t.is(prev, &FROM) && t.is(table, &["from", "join"])
        };
        if ddl || !own && list() {
            dropped.push(i);
        }
    }
    let at: Vec<_> = dropped.iter().map(|&i| t.spans[i].start).collect();
    for at in at {
        code[at] = b' ';
    }
}

#[cfg(test)]
#[path = "lists_tests.rs"]
mod tests;
