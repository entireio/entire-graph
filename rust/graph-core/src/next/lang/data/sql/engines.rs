//! A token reader for dialects whose DDL is too far from the shared grammar to
//! rewrite clause by clause: ClickHouse, DuckDB, Db2 and Teradata. It splits a
//! file into statements, declares what each CREATE defines, and leaves the
//! grammar the queries inside them, at their original byte offsets. Hiding text
//! would also hide its errors, so every statement is checked against a grammar
//! of its own dialect (see `engines_grammar.rs`). One that fails keeps its symbols and
//! tables and leaves a mark that the shared grammar reports.
use super::*;
use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::ops::Range;
#[path = "engines_grammar.rs"]
mod engines_grammar;
pub(super) use engines_grammar::Grammar;

pub(super) struct Lexical {
    /// A backslash escapes the next character of a literal.
    pub backslash: bool,
    /// `#`, `#!` and `//` start a comment.
    pub extra_comments: bool,
    pub nested_comments: bool,
    /// A name can start with a digit, and `{name:Identifier}` stands for one.
    pub loose_names: bool,
    pub backticks: bool,
    pub dollar_quotes: bool,
    /// Bytes a bare name may hold besides letters, digits and `_`.
    pub names: &'static [u8],
    /// A line that starts with one of these, between statements, is a command
    /// of the client and not SQL.
    pub commands: &'static [u8],
}

pub(super) struct Engine {
    pub lexical: Lexical,
    /// Turns a file into plain SQL: no comments, and a semicolon at each end.
    pub inline: fn(src: &[u8], masked: &mut [u8]),
    /// Routines have bodies of several statements between BEGIN and END.
    pub blocks: bool,
    /// Statements without a declaration or a table reference, by first word.
    pub utility: &'static [&'static str],
    /// Words that start a query or DML but that the grammar does not know.
    pub abbreviations: &'static [&'static str],
    /// Clauses to project: a pattern for `Doc::eat` and what replaces it.
    pub clauses: &'static [(&'static str, &'static str)],
    /// An argument list with one of these tokens becomes a single literal.
    pub exotic: &'static [&'static str],
    /// Whether the grammar can read a statement once its clauses are projected.
    pub readable: fn(&Doc, usize, usize) -> bool,
    /// Reads one statement of the dialect. False leaves it to `Doc::common`.
    /// It need not be valid: `grammar` decides that.
    pub statement: fn(&mut Doc, usize, usize) -> bool,
    /// The tree publishes the declarations that it can read.
    pub tree: bool,
    pub grammar: LazyLock<Grammar>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Word,
    Quoted,
    Literal,
    Number,
    Mark,
}

#[derive(Clone, Debug)]
struct Token {
    kind: Kind,
    start: usize,
    end: usize,
}

const MARKS: &[&[u8]] = &[
    b"<=>", b":::", b"->>", b"::", b":=", b"->", b"=>", b"==", b"||", b"<=", b">=", b"<>", b"!=",
    b"^=", b"**", b"//", b"..",
];

// Comments and client commands have no token. Their ranges go to `hidden`.
fn tokens(src: &[u8], lex: &Lexical, hidden: impl FnMut(Range<usize>)) -> Vec<Token> {
    let mut dollars = DollarTags { src, places: None };
    tokens_with(&mut dollars, lex, hidden)
}

fn tokens_with(
    dollars: &mut DollarTags,
    lex: &Lexical,
    mut hidden: impl FnMut(Range<usize>),
) -> Vec<Token> {
    let src = dollars.src;
    let line_end = |at: usize| {
        at + src[at..]
            .iter()
            .position(|b| *b == b'\n')
            .unwrap_or(src.len() - at)
    };
    let word =
        |b: u8| b == b'_' || !b.is_ascii() || b.is_ascii_alphanumeric() || lex.names.contains(&b);
    let mut out: Vec<Token> = Vec::new();
    let mut fresh = true;
    let mut i = 0;
    while i < src.len() {
        visited(1);
        let rest = &src[i..];
        let c = rest[0];
        if c == b'\n' {
            fresh = true;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if let Some(size) = wide_space(rest) {
            // Engines skip these, and the grammar does not.
            hidden(i..i + size);
            i += size;
            continue;
        }
        let command = fresh
            && lex.commands.contains(&c)
            && out.last().is_none_or(|t| src[t.start] == b';')
            && rest
                .get(1)
                .is_some_and(|b| c != b'.' || b.is_ascii_alphabetic());
        fresh = false;
        if command {
            let start = i;
            // A hyphen at the very end of the line continues a BTEQ command.
            loop {
                i = line_end(i);
                if i == src.len()
                    || !(src[start..i].ends_with(b"-") || src[start..i].ends_with(b"-\r"))
                {
                    break;
                }
                i += 1;
            }
            hidden(start..i);
            continue;
        }
        if rest.starts_with(b"--")
            || lex.extra_comments
                && (rest.starts_with(b"//") || rest.starts_with(b"#!") || rest.starts_with(b"# "))
        {
            let end = line_end(i);
            hidden(i..end);
            i = end;
            continue;
        }
        if rest.starts_with(b"/*") {
            let (start, mut depth) = (i, 1);
            i += 2;
            while i < src.len() && depth > 0 {
                if src[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else if lex.nested_comments && src[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth > 0 {
                // No grammar reads this sign, so the file has an error.
                out.push(Token {
                    kind: Kind::Mark,
                    start,
                    end: start + 1,
                });
            }
            hidden(start..i);
            continue;
        }
        let start = i;
        let kind = if c == b'\'' || c == b'"' || c == b'`' && lex.backticks {
            let prefixed = out
                .last()
                .is_some_and(|t| t.end == i && matches!(&src[t.start..i], b"e" | b"E"));
            i += 1;
            let mut closed = false;
            while i < src.len() {
                if src[i] == b'\\' && (lex.backslash || prefixed && c == b'\'') {
                    i = (i + 2).min(src.len());
                } else if src[i] != c {
                    i += 1;
                } else if src.get(i + 1) == Some(&c) {
                    i += 2;
                } else {
                    i += 1;
                    closed = true;
                    break;
                }
            }
            if !closed {
                Kind::Mark
            } else if c == b'\'' {
                Kind::Literal
            } else {
                Kind::Quoted
            }
        } else if let Some(end) = lex.dollar_quotes.then(|| dollars.end(i)).flatten() {
            i = end;
            Kind::Literal
        } else if c.is_ascii_digit()
            || c == b'.'
                && rest.get(1).is_some_and(u8::is_ascii_digit)
                && out.last().is_none_or(|t| {
                    t.end != i || t.kind == Kind::Mark && !matches!(src[t.start], b')' | b']')
                })
        {
            while i < src.len()
                && (word(src[i])
                    || src[i] == b'.' && src.get(i + 1) != Some(&b'.')
                    || matches!(src[i], b'+' | b'-')
                        && if src[start..i].starts_with(b"0x") {
                            // 0x1.8p-3
                            matches!(src[i - 1], b'p' | b'P')
                        } else {
                            matches!(src[i - 1], b'e' | b'E')
                        })
            {
                i += 1;
            }
            let digits = &src[start..i];
            let float = digits.starts_with(b"0x") && digits.contains(&b'.');
            if lex.loose_names && c != b'.' && !float && digit_name(digits) {
                // 1a.b is a name in a name.
                i = start
                    + digits
                        .iter()
                        .position(|b| *b == b'.')
                        .unwrap_or(digits.len());
                Kind::Word
            } else {
                Kind::Number
            }
        } else if word(c) {
            while i < src.len()
                && word(src[i])
                && (src[i].is_ascii() || wide_space(&src[i..]).is_none())
            {
                i += 1;
            }
            Kind::Word
        } else if let Some(size) = lex.loose_names.then(|| name_parameter(rest)).flatten() {
            i += size;
            Kind::Quoted
        } else {
            i += MARKS
                .iter()
                .find(|m| rest.starts_with(m))
                .map_or(1, |m| m.len());
            Kind::Mark
        };
        out.push(Token {
            kind,
            start,
            end: i,
        });
    }
    out
}

// A space or an invisible character beyond ASCII.
fn wide_space(rest: &[u8]) -> Option<usize> {
    let size = match rest.first()? {
        0xC2 => 2,
        0xE1..=0xE3 | 0xEF => 3,
        _ => return None,
    };
    let c = std::str::from_utf8(rest.get(..size)?)
        .ok()?
        .chars()
        .next()?;
    (c.is_whitespace()
        || matches!(
            c,
            '\u{180E}' | '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}'
        ))
    .then_some(size)
}

fn digit_name(text: &[u8]) -> bool {
    let text = text.split(|b| *b == b'.').next().unwrap_or_default();
    let digits = text
        .iter()
        .take_while(|b| b.is_ascii_digit() || **b == b'_')
        .count();
    let exponent = |rest: &[u8]| matches!(rest, [b'e' | b'E', tail @ ..] if tail.iter().all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'_')));
    digits < text.len()
        && !exponent(&text[digits..])
        && !(digits == 1 && matches!(text[1], b'x' | b'X' | b'b' | b'B' | b'p'))
}

// `{name:Identifier}`, which the client replaces with a name.
fn name_parameter(rest: &[u8]) -> Option<usize> {
    let end = rest
        .strip_prefix(b"{")?
        .iter()
        .take(200)
        .position(|b| *b == b'}')?
        + 1;
    let (name, kind) = rest[1..end].split_at(rest[1..end].iter().position(|b| *b == b':')?);
    let plain = name
        .trim_ascii()
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_');
    (plain && kind[1..].trim_ascii().eq_ignore_ascii_case(b"identifier")).then_some(end + 1)
}

/// Where each mark such as `$tag$` stands. A file can open any number of
/// quotes that never end, so the search for the end does not read the text.
struct DollarTags<'a> {
    src: &'a [u8],
    places: Option<HashMap<&'a [u8], Vec<usize>>>,
}

impl<'a> DollarTags<'a> {
    /// The mark at `at`. Its last dollar can start another one.
    fn mark(src: &'a [u8], at: usize) -> Option<&'a [u8]> {
        let tag = src[at..].strip_prefix(b"$")?;
        let size = tag
            .iter()
            .take_while(|b| !b.is_ascii() || b.is_ascii_alphanumeric() || **b == b'_')
            .count();
        visited(size + 1);
        (tag.get(size) == Some(&b'$')).then(|| &src[at..at + size + 2])
    }

    /// The end of the quote that opens at `at`.
    fn end(&mut self, at: usize) -> Option<usize> {
        let src = self.src;
        let mark = Self::mark(src, at)?;
        let places = self.places.get_or_insert_with(|| {
            let mut places = HashMap::<_, Vec<_>>::new();
            visited(src.len());
            for at in (0..src.len()).filter(|i| src[*i] == b'$') {
                if let Some(mark) = Self::mark(src, at) {
                    places.entry(mark).or_default().push(at);
                }
            }
            places
        });
        let places = places.get(mark)?;
        let next = places.partition_point(|place| *place < at + mark.len());
        places.get(next).map(|close| close + mark.len())
    }
}

/// Blank comments and client commands, and spell escapes the way the scan for
/// literals reads them. For `Engine::inline`.
pub(super) fn lexical(src: &[u8], masked: &mut [u8], lex: &Lexical) {
    let found = tokens(src, lex, |r| blank(&mut masked[r]));
    open_comment(src, masked, &found);
    for t in found
        .iter()
        .filter(|t| t.kind == Kind::Literal && lex.backslash)
    {
        let mut i = t.start + 1;
        while src[t.start] == b'\'' && i + 1 < t.end {
            if src[i] == b'\\' {
                if src[i + 1] == b'\'' && i + 2 < t.end {
                    masked[i] = b'\'';
                }
                i += 1;
            }
            i += 1;
        }
    }
}

// A comment that never ends stays visible as one sign, which is an error.
fn open_comment(src: &[u8], masked: &mut [u8], found: &[Token]) {
    if let Some(t) = found.last().filter(|t| src[t.start..].starts_with(b"/*")) {
        if t.end == t.start + 1 {
            masked[t.start] = b')';
        }
    }
}

#[cfg(test)]
fn of(dialect: SqlDialect) -> Option<&'static Engine> {
    match dialect {
        SqlDialect::ClickHouse => Some(&clickhouse::ENGINE),
        SqlDialect::DuckDb => Some(&duckdb::ENGINE),
        SqlDialect::Db2 => Some(&db2::ENGINE),
        SqlDialect::Teradata => Some(&teradata::ENGINE),
        SqlDialect::CockroachDb => Some(&cockroachdb::ENGINE),
        _ => None,
    }
}

/// The grammar's DELETE has neither an alias nor a second table. Everything
/// else passes, so this is the usual `Engine::readable`.
pub(super) fn plain_delete(doc: &Doc, a: usize, b: usize) -> bool {
    !doc.is(a, &["delete"])
        || doc
            .eat(a, "DELETE FROM @")
            .is_some_and(|end| end >= b || doc.is(end, &["where", ";"]))
}

/// For `SqlRules::scan`. A name keeps its delimiters and its place.
pub(super) fn scan(src: &[u8], mode: Mask, engine: &Engine) -> Vec<u8> {
    let mut out = src.to_vec();
    (engine.inline)(src, &mut out);
    if mode != Mask::Comments {
        for t in tokens(&out.clone(), &engine.lexical, |_| {}) {
            let text = &out[t.start..t.end];
            let size = match t.kind {
                Kind::Literal if text[0] == b'$' => {
                    2 + text[1..].iter().take_while(|b| **b != b'$').count()
                }
                Kind::Literal => 1,
                Kind::Quoted if mode == Mask::Literals && text[0] != b'{' => 1,
                _ => continue,
            };
            blank(&mut out[t.start + size..t.end - size]);
        }
    }
    out
}

/// For `SqlRules::call_forms`. The binder takes every `name(` for a call, and
/// here are those that are not: a list of columns behind a table, an alias or
/// an index, and what configures a table. Each loses its parenthesis.
pub(super) fn only_calls(code: &mut [u8], engine: &Engine) {
    // A quote can stand around a whole routine body here.
    let text: Vec<u8> = code
        .iter()
        .map(|b| if *b == b'\'' { b' ' } else { *b })
        .collect();
    let lexical = Lexical {
        dollar_quotes: false,
        commands: b"",
        ..engine.lexical
    };
    let toks = tokens(&text, &lexical, |_| {});
    let is = |i: usize, any: &[&str]| {
        toks.get(i).is_some_and(|t| {
            any.iter()
                .any(|w| text[t.start..t.end].eq_ignore_ascii_case(w.as_bytes()))
        })
    };
    let named = |i: usize| {
        toks.get(i)
            .is_some_and(|t| matches!(t.kind, Kind::Word | Kind::Quoted))
    };
    // The token before a name that ends at a token, qualifiers included.
    let before = |mut i: usize| {
        while i > 1 && is(i - 1, &["."]) && named(i - 2) {
            i -= 2;
        }
        i.wrapping_sub(1)
    };
    let mut pair = vec![usize::MAX; toks.len()];
    let mut open = Vec::new();
    for i in 0..toks.len() {
        if is(i, &["("]) {
            open.push(i);
        } else if is(i, &[")"]) {
            if let Some(o) = open.pop() {
                (pair[o], pair[i]) = (i, o);
            }
        }
    }
    let (mut start, mut on) = (0, false);
    for i in 0..toks.len() {
        if is(i, &[";"]) {
            start = i + 1;
            on = false;
        }
        if i == 0 || !is(i, &["("]) || !named(i - 1) {
            continue;
        }
        let mut prev = before(i - 1);
        if is(prev, &["exists"]) {
            prev = prev.wrapping_sub(if is(prev.wrapping_sub(1), &["not"]) {
                3
            } else {
                2
            });
        }
        let next = pair[i].wrapping_add(1);
        let earlier = prev.wrapping_sub(1);
        let group = pair.get(prev).copied().unwrap_or(usize::MAX);
        let macro_body = || {
            // A macro can have several forms: (a) AS .., (a, b) AS ..
            let o = pair.get(earlier).copied().unwrap_or(usize::MAX);
            (start..start + 5).any(|i| is(i, &["macro", "function"]))
                && is(earlier, &[")"])
                && !(start..o.min(toks.len())).any(|i| is(i, &["from"]))
        };
        let indexed = || {
            (start + 1..start + 5).any(|i| is(i, &["index"]))
                && is(start, &["create"])
                && !(start..prev).any(|i| is(i, &["on"]))
        };
        let columns = is(
            prev,
            &[
                "references",
                "into",
                "ins",
                "insert",
                "upsert",
                "copy",
                "index",
                "projection",
                "family",
                "table",
                "view",
                "type",
                "engine",
            ],
        ) || is(prev, &["="]) && is(earlier, &["engine"])
            || is(prev, &["("]) && is(earlier, &["layout", "source", "codec"])
            || is(prev, &["as"]) && !macro_body()
            || is(prev, &["with", "recursive", ","])
                && (is(next, &["using"])
                    || is(next, &["as"])
                        && is(next.wrapping_add(1), &["(", "not", "materialized"]))
            || is(prev, &[")"]) && !is(group.wrapping_sub(1), &["on", "top"])
            || named(prev)
                && !is(prev, &["lateral", "table", "only", "function"])
                && is(before(prev), &["from", "join"])
            || !on && is(prev, &["on"]) && indexed();
        on |= is(prev, &["on"]);
        // Teradata casts and formats a column with a list behind it.
        let cast = !engine.abbreviations.is_empty()
            && is(
                i + 1,
                &[
                    "format",
                    "named",
                    "title",
                    "casespecific",
                    "byteint",
                    "smallint",
                    "integer",
                    "int",
                    "bigint",
                    "decimal",
                    "dec",
                    "numeric",
                    "number",
                    "float",
                    "real",
                    "char",
                    "varchar",
                    "date",
                    "time",
                    "timestamp",
                ],
            )
            && (is(i + 1, &["format", "named", "title"]) || is(i + 2, &[")", ",", "("]));
        if columns || cast {
            code[toks[i].start] = b' ';
        }
    }
}

/// For `SqlRules::tables`: what the projection hides, and the text it leaves.
pub(super) fn sites(src: &[u8], engine: &'static Engine) -> TableSites {
    let found = project(src, engine);
    TableSites {
        sites: found.sites,
        rest: Some(found.text),
        // The tree of such a dialect leaves routines whose body is a literal.
        routines: engine.tree,
    }
}

/// One file while its statements are read. Positions are token indices.
pub(super) struct Doc<'a> {
    engine: &'static Engine,
    src: &'a [u8],
    toks: Vec<Token>,
    /// The closing token of each bracket, or its own index.
    pair: Vec<usize>,
    /// How many queries and exotic tokens precede each token.
    queries: Vec<usize>,
    exotic: Vec<usize>,
    /// The clauses that can start with a byte.
    starts: Vec<Vec<usize>>,
    out: Vec<u8>,
    declarations: Vec<Entity>,
    sites: Vec<(usize, &'static str, Vec<String>, Option<Vec<String>>)>,
    /// The queries left for the grammar.
    visible: Vec<(usize, usize)>,
    statements: Vec<Statement>,
    /// The tables of changed rows that a trigger names, and where it is.
    changed: Vec<(Range<usize>, String)>,
    /// A byte offset already counted, and its line.
    line: (usize, usize),
    /// For each token, where its name or clause ends, and the next semicolon.
    name_ends: OnceCell<Vec<usize>>,
    clause_ends: OnceCell<Vec<usize>>,
    semicolons: OnceCell<Vec<usize>>,
    /// What `Doc::atomic_body` returns.
    atomic_bodies: OnceCell<Vec<usize>>,
    /// The numbers of the tokens in the grammar.
    words: OnceCell<Vec<u32>>,
    /// What `Doc::block_ends` returns, once it is needed.
    block_ends: OnceCell<Vec<Option<usize>>>,
    /// The END of the first SQL-standard body behind a token.
    atomic_end: Cell<(usize, Option<usize>)>,
}

/// One statement once it has been read.
struct Statement {
    a: usize,
    b: usize,
    /// The token where it stops following its dialect.
    error: Option<usize>,
    /// Whether anything recognized it. Otherwise it stands as written.
    known: bool,
    /// Whether the grammar passed over a part of it.
    skipped: bool,
}

/// What the grammar reads in place of the file, and what it cannot express.
pub(super) struct Projection {
    pub text: Vec<u8>,
    pub declarations: Vec<Entity>,
    /// Table references that have no place in `text`, in source order.
    pub sites: Vec<tables::Site>,
    /// For `BaseView::skipped`.
    pub skipped: Vec<Range<usize>>,
}

/// Words that start a statement and hardly ever a line inside one.
const STATEMENTS: &[&str] = &[
    "create", "replace", "alter", "drop", "insert", "update", "delete", "merge", "select", "with",
    "grant", "revoke", "call", "truncate", "comment", "commit",
];

/// Words that end an open clause.
const CLAUSE: &[&str] = &[
    "from",
    "where",
    "prewhere",
    "group",
    "having",
    "order",
    "limit",
    "settings",
    "format",
    "union",
    "except",
    "intersect",
    "minus",
    "window",
    "qualify",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "cross",
    "on",
    "sample",
    "select",
    "set",
    "with",
    "offset",
    "fetch",
    "when",
];

/// For `BaseRules::routines`: the projection of a whole file.
pub(super) fn routines(view: &mut BaseView, engine: &'static Engine) {
    let mut found = project(view.masked, engine);
    view.masked.copy_from_slice(&found.text);
    view.declarations.append(&mut found.declarations);
    view.skipped.append(&mut found.skipped);
}

/// Project a file whose comments may still be there.
pub(super) fn project(src: &[u8], engine: &'static Engine) -> Projection {
    let mut clean = src.to_vec();
    (engine.inline)(src, &mut clean);
    let mut doc = document(&clean, engine);
    let mut at = 0;
    while at < doc.toks.len() {
        at = doc.read(at);
    }
    let skipped = doc.statements.iter().filter(|s| s.skipped);
    let skipped = skipped.map(|s| doc.span(s.a, s.b)).collect();
    doc.settle();
    let Doc {
        out,
        declarations,
        mut sites,
        ..
    } = doc;
    sites.sort_by_key(|s| s.0);
    sites.dedup();
    let (mut cursor, mut line) = (0, 1);
    let sites = sites
        .into_iter()
        .map(|(offset, kind, table, alter)| {
            line += clean[cursor..offset]
                .iter()
                .filter(|b| **b == b'\n')
                .count();
            cursor = offset;
            tables::Site {
                offset,
                line,
                table,
                kind,
                alter,
            }
        })
        .collect();
    Projection {
        text: out,
        declarations,
        sites,
        skipped,
    }
}

/// Every error of a text as the statement and where it fails. For a dialect
/// some of whose statements are hidden by rules that check nothing. They also
/// take a routine that is only explained for one that exists, so it goes here.
pub(super) fn errors(text: &mut [u8], engine: &'static Engine) -> Vec<(Range<usize>, usize)> {
    let clean = text.to_vec();
    let mut doc = document(&clean, engine);
    let mut errors = Vec::new();
    let mut at = 0;
    while at < doc.toks.len() {
        let end = doc.statement_end(at).0;
        if let Err(error) = doc.check(at, end) {
            errors.push((doc.span(at, end), doc.toks[error].start));
        }
        let routine = doc.find(at, end, &["create"]);
        if doc.is(at, &["explain"])
            && routine.is_some_and(|i| {
                doc.eat(i, "CREATE ?OR ?REPLACE FUNCTION|PROCEDURE")
                    .is_some()
            })
        {
            doc.erase(at, end + 1);
        }
        at = end + 1;
    }
    text.copy_from_slice(&doc.out);
    errors
}

/// Mark the errors in statements that are hidden by now. The others are still
/// to be read, with their errors, unless the file has a `[` and the shared
/// grammar reads it: then nobody looks at it again.
pub(super) fn mark(text: &mut [u8], errors: Vec<(Range<usize>, usize)>) {
    let last = !errors.is_empty() && text.contains(&b'[') && clean_tree(text).is_some();
    for (span, at) in errors {
        if last || text[span].trim_ascii().is_empty() {
            text[at] = b')';
        }
    }
}

fn document<'a>(clean: &'a [u8], engine: &'static Engine) -> Doc<'a> {
    let toks = tokens(clean, &engine.lexical, |_| {});
    let mut pair: Vec<usize> = (0..toks.len()).collect();
    let (mut queries, mut exotic) = (vec![0], vec![0]);
    let mut open = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        let text = &clean[t.start..t.end];
        match text {
            b"(" | b"[" | b"{" => open.push(i),
            b")" | b"]" | b"}" => {
                let opener = match text {
                    b")" => b'(',
                    b"]" => b'[',
                    _ => b'{',
                };
                if open.last().is_some_and(|o| clean[toks[*o].start] == opener) {
                    if let Some(o) = open.pop() {
                        pair[o] = i;
                    }
                }
            }
            // An unclosed bracket must not pair with a later statement.
            b";" if !engine.blocks => open.clear(),
            _ => {}
        }
        let query = t.kind == Kind::Word
            && (text.eq_ignore_ascii_case(b"select")
                || engine
                    .abbreviations
                    .iter()
                    .any(|w| text.eq_ignore_ascii_case(w.as_bytes()))
                || [&b"from"[..], b"pivot", b"unpivot"]
                    .iter()
                    .any(|w| text.eq_ignore_ascii_case(w))
                    && i > 0
                    && clean[toks[i - 1].start] == b'(');
        queries.push(queries[i] + usize::from(query));
        let odd = matches!(t.kind, Kind::Word | Kind::Mark)
            && engine
                .exotic
                .iter()
                .any(|w| text.eq_ignore_ascii_case(w.as_bytes()));
        exotic.push(exotic[i] + usize::from(odd));
    }
    let mut starts = vec![Vec::new(); 256];
    for (i, (pattern, _)) in engine.clauses.iter().enumerate() {
        let first = pattern.split(' ').next().unwrap_or_default();
        for word in first.split('|') {
            for b in [word.as_bytes()[0], word.as_bytes()[0].to_ascii_lowercase()] {
                if starts[b as usize].last() != Some(&i) {
                    starts[b as usize].push(i);
                }
            }
        }
    }
    Doc {
        engine,
        src: clean,
        toks,
        pair,
        queries,
        exotic,
        starts,
        out: clean.to_vec(),
        declarations: Vec::new(),
        sites: Vec::new(),
        visible: Vec::new(),
        statements: Vec::new(),
        changed: Vec::new(),
        line: (0, 1),
        name_ends: OnceCell::new(),
        clause_ends: OnceCell::new(),
        semicolons: OnceCell::new(),
        atomic_bodies: OnceCell::new(),
        words: OnceCell::new(),
        block_ends: OnceCell::new(),
        atomic_end: Cell::new((0, None)),
    }
}

/// A part of a name without its delimiters.
fn unquoted(part: &[u8]) -> String {
    let text = String::from_utf8_lossy(part);
    match part {
        [q @ (b'"' | b'`' | b'\''), .., e] if q == e => {
            let q = char::from(*q);
            text[1..text.len() - 1].replace(&format!("{q}{q}"), &q.to_string())
        }
        _ => text.into_owned(),
    }
}

/// A dotted name: where it ends, and its tokens.
pub(super) struct Name {
    pub at: usize,
    pub end: usize,
}

impl Doc<'_> {
    pub fn text(&self, i: usize) -> &[u8] {
        visited(1);
        self.toks.get(i).map_or(b"", |t| &self.src[t.start..t.end])
    }

    pub fn is(&self, i: usize, words: &[&str]) -> bool {
        self.toks
            .get(i)
            .is_some_and(|t| matches!(t.kind, Kind::Word | Kind::Mark))
            && words
                .iter()
                .any(|w| self.text(i).eq_ignore_ascii_case(w.as_bytes()))
    }

    pub fn src_starts(&self, i: usize, byte: u8) -> bool {
        self.text(i).first() == Some(&byte)
    }

    /// Match a pattern at a token and return where it ends. Items are separated
    /// by one space: `A|B` is either token, `?A` may be absent, `@` is a dotted
    /// name, `#` a literal or number, `()` `[]` `{}` a whole group, `~` the rest
    /// of the clause, and `&A` must follow but is not part of the match.
    pub fn eat(&self, mut i: usize, pattern: &str) -> Option<usize> {
        for item in pattern.split(' ') {
            let (optional, item) = match item.strip_prefix('?') {
                Some(rest) if !rest.is_empty() => (true, rest),
                _ => (false, item),
            };
            let (ahead, item) = match item.strip_prefix('&') {
                Some(rest) => (true, rest),
                None => (false, item),
            };
            let next = item.split('|').find_map(|one| match one {
                "@" => self.name(i).map(|n| n.end),
                "#" => self
                    .toks
                    .get(i)
                    .filter(|t| matches!(t.kind, Kind::Literal | Kind::Number))
                    .map(|_| i + 1),
                "()" | "[]" | "{}" => (self.text(i) == &one.as_bytes()[..1] && self.pair[i] > i)
                    .then(|| self.pair[i] + 1),
                "~" => Some(self.clause_end(i)),
                _ => self.is(i, &[one]).then_some(i + 1),
            });
            match next {
                Some(_) if ahead => {}
                Some(next) => i = next,
                None if optional => {}
                None => return None,
            }
        }
        Some(i)
    }

    /// Where the clause around a token ends. Clauses that match nothing in the
    /// end would each read on, so one pass from the back answers for all.
    fn clause_end(&self, i: usize) -> usize {
        let ends = self.clause_ends.get_or_init(|| {
            let all = self.toks.len();
            visited(all);
            let mut ends: Vec<usize> = (0..=all).collect();
            for i in (0..all).rev() {
                if !self.is(i, CLAUSE) && !self.is(i, &[")", ";", "]", "}"]) {
                    ends[i] = ends[self.pair[i] + 1];
                }
            }
            ends
        });
        ends.get(i).copied().unwrap_or(i)
    }

    /// A name, or a literal where the engine takes one for the name of a new
    /// object.
    pub fn new_name(&self, at: usize) -> Option<Name> {
        let literal = self.toks.get(at).is_some_and(|t| t.kind == Kind::Literal);
        self.name(at)
            .or_else(|| literal.then_some(Name { at, end: at + 1 }))
    }

    pub fn name(&self, at: usize) -> Option<Name> {
        let part = |i: usize| {
            self.toks
                .get(i)
                .is_some_and(|t| matches!(t.kind, Kind::Word | Kind::Quoted))
        };
        if !part(at) {
            return None;
        }
        // A pattern can ask for the name at each of its parts.
        let ends = self.name_ends.get_or_init(|| {
            let all = self.toks.len();
            visited(all);
            let mut ends: Vec<usize> = (1..=all).collect();
            for i in (0..all.saturating_sub(2)).rev() {
                if self.text(i + 1) == b"." && part(i + 2) {
                    ends[i] = ends[i + 2];
                }
            }
            ends
        });
        Some(Name { at, end: ends[at] })
    }

    // A parameter that stands for a schema says nothing about the name.
    fn parts(&self, name: &Name) -> impl Iterator<Item = usize> + '_ {
        let known = |i: &usize| !self.text(*i).starts_with(b"{");
        (name.at..name.end).step_by(2).filter(known)
    }

    /// The name as published, parts joined with a dot.
    pub fn published(&self, name: &Name) -> String {
        let parts: Vec<_> = self.parts(name).map(|i| unquoted(self.text(i))).collect();
        parts.join(".")
    }

    fn has_query(&self, a: usize, b: usize) -> bool {
        self.queries[b] > self.queries[a]
    }

    /// Byte range of the tokens from `a` up to, not including, `b`.
    fn span(&self, a: usize, b: usize) -> Range<usize> {
        // A caller can count the semicolon that the last statement lacks.
        let b = b.min(self.toks.len());
        if a >= b {
            let at = self.toks.get(a).map_or(self.src.len(), |t| t.start);
            return at..at;
        }
        self.toks[a].start..self.toks[b - 1].end
    }

    pub fn erase(&mut self, a: usize, b: usize) {
        let span = self.span(a, b);
        blank(&mut self.out[span]);
    }

    /// Replace tokens with a shorter text. One that does not fit on a line of
    /// the original changes nothing.
    pub fn put(&mut self, a: usize, b: usize, text: &str) {
        let span = self.span(a, b);
        let mut at = span.start;
        let fits = self.src[span.clone()]
            .split(|b| *b == b'\n')
            .find_map(|line| {
                let start = at;
                at += line.len() + 1;
                (line.trim_ascii_end().len() >= text.len()).then_some(start)
            });
        if let Some(start) = fits {
            blank(&mut self.out[span]);
            self.out[start..start + text.len()].copy_from_slice(text.as_bytes());
        }
    }

    fn restore(&mut self, a: usize, b: usize) {
        let span = self.span(a, b);
        self.out[span.clone()].copy_from_slice(&self.src[span]);
    }

    pub fn declare(&mut self, kind: &str, a: usize, b: usize, name: &Name) {
        let name = self.published(name);
        // A parameter can also be the whole name.
        if !name.is_empty() {
            self.declare_as(kind, a, b, name);
        }
    }

    pub fn declare_as(&mut self, kind: &str, a: usize, b: usize, name: String) {
        let span = self.span(a, b);
        if span.start < self.line.0 {
            self.line = (0, 1);
        }
        let between = &self.src[self.line.0..span.start];
        let line = self.line.1 + between.iter().filter(|b| **b == b'\n').count();
        self.line = (span.start, line);
        let e = entity_at(self.src, span.start, span.end, line, kind, name);
        self.declarations.push(e);
    }

    /// Sign the routine that was just declared, whose clauses are in `a..b`
    /// and whose body starts at `body`, or nowhere if that is `b`.
    pub fn sign(&mut self, a: usize, body: usize, b: usize) {
        let literal = |i: &usize| {
            let next = self.toks.get(i + 1);
            self.is(*i, &["as"]) && next.is_some_and(|t| t.kind == Kind::Literal)
        };
        let body = (a..body).find(literal).map_or(body, |i| i + 1);
        // P1: BEGIN
        let label = self.find(a, body, &[":"]).filter(|i| *i > a);
        let body = label.map_or(body, |i| i - 1);
        if body < b && shared::plain_literal(self.text(body)) {
            return;
        }
        let end = match body.checked_sub(1).filter(|i| self.is(*i, &["as"])) {
            Some(connected) if body < b => self.toks[connected].start,
            _ => self.span(a, body).end,
        };
        let start = self.toks.get(body).filter(|_| body < b);
        let header = shared::Header {
            end,
            body: start.map_or(end, |t| t.start),
        };
        if let Some(e) = self.declarations.last_mut() {
            shared::sign_header(e, self.src, header);
        }
    }

    // The parts of a name as they are written.
    fn spelled(&self, name: &Name) -> Vec<String> {
        let text = |i| String::from_utf8_lossy(self.text(i)).into_owned();
        self.parts(name).map(text).collect()
    }

    pub fn site(&mut self, kind: &'static str, name: &Name) {
        let parts = self.spelled(name);
        // `hr.` names nothing for sure.
        if !parts.is_empty() && self.text(name.end) != b"." {
            self.sites
                .push((self.toks[name.at].start, kind, parts, None));
        }
    }

    /// A reference whose name starts at a byte of its own, inside a literal or
    /// as one of several arguments.
    pub fn argument_site(&mut self, kind: &'static str, offset: usize, parts: Vec<String>) {
        self.sites.push((offset, kind, parts, None));
    }

    /// Where the text of a literal or of any other token starts.
    pub fn content(&self, at: usize) -> usize {
        self.toks[at].start + usize::from(self.src_starts(at, b'\''))
    }

    pub fn literal(&self, at: usize) -> String {
        let text = String::from_utf8_lossy(self.text(at));
        text.trim_matches('\'').to_owned()
    }

    /// The next BEGIN ATOMIC, or the number of tokens. Without semicolons every
    /// routine would look for it up to the end of the file.
    fn atomic_body(&self, a: usize) -> usize {
        self.atomic_bodies.get_or_init(|| {
            let all = self.toks.len();
            visited(all);
            let mut next = vec![all; all + 1];
            for i in (0..all).rev() {
                let body = self.eat(i, "BEGIN ATOMIC").is_some();
                next[i] = if body { i } else { next[i + 1] };
            }
            next
        })[a]
    }

    /// Where the statement at `a` ends, and whether its body is closed.
    fn statement_end(&self, a: usize) -> (usize, bool) {
        let plain = |i: usize| {
            let ends = self.semicolons.get_or_init(|| {
                let all = self.toks.len();
                visited(all);
                let mut ends = vec![all; all + 1];
                for i in (0..all).rev() {
                    ends[i] = if self.text(i) == b";" { i } else { ends[i + 1] };
                }
                ends
            });
            ends.get(i).copied().unwrap_or(i)
        };
        let header = a..(a + 8).min(self.toks.len());
        if !self.engine.blocks {
            // PostgreSQL's SQL-standard body is the only one without quotes.
            let end = plain(a);
            let routine = self.is(a, &["create"])
                && header
                    .clone()
                    .any(|i| self.is(i, &["function", "procedure"]));
            if routine && self.atomic_body(a) < end {
                let closes = |i: &usize| {
                    self.is(*i, &["end"])
                        && self.is(*i - 1, &[";"])
                        && (self.text(*i + 1) == b";" || *i + 1 == self.toks.len())
                };
                // The statements come in order, so the last answer often holds.
                let (from, found) = self.atomic_end.get();
                let known = from <= end && found.is_none_or(|found| found >= end);
                let close = if known && from > 0 {
                    found
                } else {
                    let close = (end..self.toks.len()).find(closes);
                    visited(close.unwrap_or(self.toks.len()) - end);
                    self.atomic_end.set((end, close));
                    close
                };
                return (close.map_or(end, |i| i + 1), true);
            }
            return (end, true);
        }
        let creates = self.is(a, &["create", "replace", "alter"]);
        if creates && header.clone().any(|i| self.is(i, &["macro"])) || self.is(a, &["cm"]) {
            let mut i = a;
            while i < self.toks.len() && self.text(i) != b";" {
                i = self.pair[i] + 1;
            }
            return (i, true);
        }
        let routine = creates
            && header
                .clone()
                .take_while(|i| self.text(*i) != b"(" && !self.is(*i, &["as", "on"]))
                .any(|i| self.is(i, &["procedure", "function", "trigger"]));
        let block = self.eat(a, "BEGIN ATOMIC|NOT|DECLARE").is_some()
            || self.eat(a, "@ : BEGIN").is_some()
            || self.is(a, &["begin"])
                && !self.is(
                    a + 1,
                    &[
                        ";",
                        "transaction",
                        "work",
                        "tran",
                        "logging",
                        "query",
                        "isolated",
                    ],
                );
        if !routine && !block {
            return (plain(a), true);
        }
        match self.block_ends.get_or_init(|| self.block_ends())[a] {
            Some(end) => (end, true),
            None => (plain(a), false),
        }
    }

    /// For each token, where a statement with blocks ends that starts there: at
    /// the first semicolon outside of them, or never. One pass from the back
    /// answers for all, because many blocks without an END would each read the
    /// rest of the file.
    fn block_ends(&self) -> Vec<Option<usize>> {
        let all = self.toks.len();
        visited(all);
        let mut ends = vec![Some(all); all + 1];
        // Where the text goes on after the END of a block around the token.
        let mut left: Vec<Option<usize>> = vec![None; all + 1];
        for i in (0..all).rev() {
            let named = i > 0 && self.text(i - 1) == b"." || self.text(i + 1) == b".";
            let mut next = i + 1;
            (ends[i], left[i]) = if self.text(i) == b";" {
                (Some(i), left[next])
            } else if self.text(i) == b"(" {
                next = self.pair[i] + 1;
                (ends[next], left[next])
            } else if !named && self.is(i, &["begin", "case"]) {
                let after = left[next];
                (
                    after.and_then(|at| ends[at]),
                    after.and_then(|at| left[at]),
                )
            } else if !named && self.is(i, &["end"]) {
                if self.is(next, &["if", "while", "loop", "repeat", "for"]) {
                    (ends[next + 1], left[next + 1])
                } else {
                    next += usize::from(self.is(next, &["case"]));
                    (ends[next], Some(next))
                }
            } else {
                (ends[next], left[next])
            };
        }
        ends
    }

    /// Statements that read alike in every dialect.
    fn common(&mut self, a: usize, b: usize) -> bool {
        let alters = self.engine.utility.contains(&"alter");
        if let Some(at) = self.eat(a, "ALTER TABLE ?IF ?EXISTS &@").filter(|_| alters) {
            if let Some(name) = self.name(at) {
                let alter = self.spelled(&name);
                let first = self.sites.len();
                self.foreign_keys(name.end, b);
                for site in &mut self.sites[first..] {
                    site.3 = Some(alter.clone());
                }
            }
        }
        let standard = [
            "select", "with", "insert", "update", "delete", "merge", "truncate", "(",
        ];
        if alters && self.is(a, &["alter"]) {
            self.erase(a, b + 1);
        } else if self.is(a, self.engine.utility)
            || self.is(a, &["call", "exec", "execute", "values", "set"])
            || self.is(a, &["with"]) && self.find(a, b, &["call"]).is_some()
        {
            self.subqueries(a, b);
        } else if self.is(a, &standard)
            || self.is(a, &["from"])
            || self.is(a, self.engine.abbreviations)
        {
            self.query(a, b);
        } else {
            return false;
        }
        true
    }

    pub fn foreign_keys(&mut self, a: usize, b: usize) {
        for i in a..b {
            if !self.is(i, &["references"]) {
                continue;
            }
            let at = self.eat(i + 1, "WITH ?NO CHECK OPTION").unwrap_or(i + 1);
            if let Some(name) = self.name(at) {
                self.site("sql_foreign_key", &name);
            }
        }
    }

    /// Hide a declaration except for the query it holds.
    pub fn keep_query(&mut self, a: usize, query: usize, query_end: usize, b: usize) {
        self.erase(a, query);
        if query >= query_end {
            self.erase(a, b + 1);
            return;
        }
        // The semicolon ends the query, if the grammar gets one.
        self.erase(query_end, b + usize::from(self.bare(query, query_end)));
        self.query(query, query_end);
    }

    /// Show a query inside something hidden, as a statement of its own.
    pub fn statement_at(&mut self, a: usize, b: usize) {
        if a >= b {
            return;
        }
        self.restore(a, b);
        self.query(a, b);
        if b < self.toks.len() && !self.bare(a, b) {
            self.put(b, b + 1, ";");
        }
    }

    /// Hide everything except queries in parentheses, which become statements.
    pub fn subqueries(&mut self, a: usize, b: usize) {
        self.erase(a, b + usize::from(b < self.toks.len()));
        let mut i = a;
        while i < b {
            let close = self.pair[i];
            if self.text(i) == b"(" && close > i && self.starts_query(i + 1) {
                self.restore(i + 1, close);
                self.query(i + 1, close);
                if !self.bare(i + 1, close) {
                    self.put(close, close + 1, ";");
                }
                i = close;
            }
            i += 1;
        }
    }

    pub fn starts_query(&self, i: usize) -> bool {
        self.is(i, &["select", "with", "from"]) || self.is(i, self.engine.abbreviations)
    }

    // Without SELECT there is nothing the grammar could read, and often no
    // room to add one.
    fn bare(&self, a: usize, b: usize) -> bool {
        self.is(a, &["from", "values"])
            || self.is(a, self.engine.abbreviations)
            || self.is(a, &["with"])
                && self
                    .find(a + 1, b, &["select", "insert", "update", "delete", "merge"])
                    .is_none()
                && self.find(a + 1, b, self.engine.abbreviations).is_none()
            || !(self.engine.readable)(self, a, b)
    }

    /// Whether the grammar reads a statement as it now stands.
    pub fn accepted(&self, a: usize, b: usize) -> bool {
        clean_tree(&self.out[self.span(a, b)]).is_some()
    }

    /// Hide a complete statement that the grammar cannot read, with the object
    /// it creates and the tables it names reported from here.
    pub fn declared(&mut self, object: Option<(&str, &Name)>, a: usize, b: usize) {
        if let Some((kind, name)) = object {
            self.declare(kind, a, b, name);
        }
        self.foreign_keys(a, b);
        self.hide_tables(a, b);
        for i in a..b {
            // TABLE t is a query of its own.
            if self.is(i, &["table"])
                && (i == a
                    || self.is(
                        i - 1,
                        &[
                            "as",
                            "from",
                            "all",
                            "distinct",
                            "union",
                            "except",
                            "intersect",
                        ],
                    ))
            {
                if let Some(name) = self.name(i + 1) {
                    self.site("sql_read", &name);
                }
            }
            if self.is(i, &["pivot", "unpivot", "table"]) && i > a && self.is(i - 1, &["as"]) {
                self.tables(i, b, &[]);
            }
        }
        if let Some(query) = self.as_query(a, b) {
            let ctes = self.ctes(query, b);
            self.tables(query, b, &ctes);
        } else if self.is(a, &["with"]) {
            let ctes = self.ctes(a, b);
            let main = self.find(
                a,
                b,
                &["select", "insert", "upsert", "update", "delete", "merge"],
            );
            self.tables(main.unwrap_or(b), b, &ctes);
        }
        self.visible.retain(|q| q.0 < a || q.0 >= b);
        self.erase(a, b + 1);
    }

    /// Report the tables of a part that is about to be hidden, with those in
    /// its nested queries.
    pub fn hide_tables(&mut self, a: usize, b: usize) {
        let ctes = self.ctes(a, b);
        self.nested_tables(a, b, &ctes);
    }

    fn nested_tables(&mut self, a: usize, b: usize, ctes: &[Vec<u8>]) {
        for i in a..b {
            let data = self.is(i + 1, &["insert", "update", "upsert", "delete", "merge"])
                && self.is(i.wrapping_sub(1), &["as", "table", "materialized"]);
            if self.text(i) == b"("
                && self.pair[i] > i
                && (data || self.starts_query(i + 1) || self.is(i + 1, &["pivot", "unpivot"]))
            {
                self.tables(i + 1, self.pair[i], ctes);
            }
        }
    }

    // Where a statement stops following the grammar of its dialect.
    // Otherwise whether the grammar read all of it.
    fn check(&self, a: usize, b: usize) -> Result<bool, usize> {
        let grammar = &*self.engine.grammar;
        // Without semicolons every statement seems to go on to the end.
        let words = self
            .words
            .get_or_init(|| grammar.words(self.src, &self.toks));
        let found = grammar.check(self.src, &self.toks[a..b], &words[a..b]);
        found.map_err(|at| (a + at).min(b - 1))
    }

    /// Read the statement at `a` and return where the next one starts.
    fn read(&mut self, a: usize) -> usize {
        let (mut b, closed) = self.statement_end(a);
        if a == b {
            // The grammar has no empty statement.
            self.erase(a, a + 1);
            return a + 1;
        }
        let found = self.check(a, b);
        let skipped = found == Ok(false);
        let mut error = found.err();
        if !closed {
            error = error.or(Some(b - 1));
        }
        // Without its semicolon a statement ends where the next one starts.
        let split = error.filter(|e| {
            *e > a
                && self.is(*e, STATEMENTS)
                && self.src[self.toks[*e - 1].end..self.toks[*e].start].contains(&b'\n')
                && (a..*e).all(|i| self.pair[i] < *e)
        });
        b = split.unwrap_or(b);
        // The mark must not damage the next statement.
        error = error.map(|e| e.min(b - 1));
        let (declared, sites) = (self.declarations.len(), self.sites.len());
        let mut known = (self.engine.statement)(self, a, b) || self.common(a, b);
        if !known && !self.engine.tree || error.is_some() && self.engine.tree {
            // The tree may not read what is left of a declaration.
            self.declarations.truncate(declared);
            self.sites.truncate(sites);
            known |= self.recover(a, b);
        }
        self.statements.push(Statement {
            a,
            b,
            error,
            known,
            skipped,
        });
        if split.is_some() {
            self.restore(b, b + 1);
            return b;
        }
        b + 1
    }

    // What a statement declares and reads that has an error in it, or that the
    // dialect's rules do not know.
    fn recover(&mut self, a: usize, b: usize) -> bool {
        const KINDS: &[(&str, &str)] = &[
            ("TABLE|DICTIONARY|NICKNAME", "table"),
            ("VIEW", "view"),
            ("FUNCTION|MACRO|PROCEDURE", "function"),
            ("TRIGGER", "trigger"),
            ("INDEX", "index"),
            ("MODULE", "module"),
        ];
        let object = self.eat(a, "CREATE|REPLACE|ATTACH").and_then(|start| {
            (start..b.min(start + 6)).find_map(|i| {
                KINDS.iter().find_map(|(words, kind)| {
                    let at = self.eat(i, words)?;
                    let at = self.eat(at, "?CONCURRENTLY ?IF ?NOT ?EXISTS").unwrap_or(at);
                    let name = self.new_name(at).filter(|n| n.end <= b)?;
                    if self.is(name.at, &["mapping", "extension", "for"]) {
                        return None;
                    }
                    let indexed = *kind != "index" || self.is(name.end, &["on"]);
                    indexed.then_some((*kind, name))
                })
            })
        });
        let Some((kind, name)) = object else {
            if !self.engine.tree {
                return false;
            }
            // Here `known` is about text that the tree was to read.
            self.declared(None, a, b);
            return true;
        };
        if kind == "trigger" {
            let table = self.find(name.end, b, &["on"]);
            if let Some(table) = table.and_then(|on| self.name(on + 1)) {
                self.site("sql_trigger_table", &table);
            }
        }
        self.declared(Some((kind, &name)), a, b);
        true
    }

    // The shared grammar knows one dialect's expressions at most. A query it
    // cannot read is hidden and reports its tables itself. Only then does a
    // statement with an error get its mark, so that no other one suffers.
    fn settle(&mut self) {
        let statements = std::mem::take(&mut self.statements);
        let mut visible = std::mem::take(&mut self.visible).into_iter().peekable();
        let mut left = Vec::new();
        for s in &statements {
            let mut done = s.a;
            while let Some((a, b)) = visible.next_if(|q| q.0 < s.b) {
                // A query inside one that is hidden goes with it.
                if s.error.is_none() && s.known {
                    left.push((a, b));
                } else if s.known && a >= done {
                    done = b;
                    self.report(a, b);
                }
            }
            match s.error {
                Some(_) if s.known => self.erase(s.a, s.b + usize::from(self.text(s.b) == b";")),
                None if !s.known => left.push((s.a, s.b)),
                _ => {}
            }
        }
        if clean_tree(&self.out).is_none() {
            let mut done = 0;
            for (a, b) in left {
                if a < done || clean_tree(&self.out[self.span(a, b)]).is_some() {
                    continue;
                }
                done = b;
                self.report(a, b);
                self.erase(a, b);
                self.put(a, b, "SELECT 1");
                if self.out[self.span(a, b)].trim_ascii().is_empty() {
                    // No line has room, and the grammar has no empty statement.
                    self.erase(a, b + 1);
                }
            }
        }
        for s in statements {
            if let Some(error) = s.error {
                if s.known || clean_tree(&self.out[self.span(s.a, s.b)]).is_some() {
                    // One more `)` at the start is an error in any case.
                    let same = !s.known && self.text(error) == b")";
                    let at = if same { s.a } else { error };
                    self.out[self.toks[at].start] = b')';
                }
            }
        }
        let changed = std::mem::take(&mut self.changed);
        self.sites.retain(|(at, _, name, _)| {
            !changed.iter().any(|(span, rows)| {
                span.contains(at) && name.len() == 1 && name[0].eq_ignore_ascii_case(rows)
            })
        });
    }

    // The tables of a query that is about to be hidden.
    fn report(&mut self, a: usize, b: usize) {
        let ctes = self.ctes(a, b);
        self.tables(a, b, &ctes);
        self.nested_tables(a, b, &ctes);
    }

    fn ctes(&self, a: usize, b: usize) -> Vec<Vec<u8>> {
        (a..b)
            .filter(|i| {
                self.eat(*i, "@ ?() ?USING ?KEY ?() AS ?NOT ?MATERIALIZED (")
                    .is_some()
            })
            .map(|i| self.text(i).to_ascii_lowercase())
            .collect()
    }

    /// Hide a query or DML statement. Its tables become sites.
    pub fn hide(&mut self, a: usize, b: usize) {
        let ctes = self.ctes(a, b);
        self.tables(a, b, &ctes);
        self.subqueries(a, b);
    }

    /// Project the clauses of a query or DML statement onto the grammar.
    pub fn query(&mut self, a: usize, b: usize) {
        if self.bare(a, b) {
            self.hide(a, b);
            return;
        }
        self.visible.push((a, b));
        let mut i = a;
        while i < b {
            let close = self.pair[i];
            let after = i > a && self.toks[i - 1].end == self.toks[i].start;
            match self.text(i) {
                b"(" if close > i && self.is(i + 1, &["from", "pivot", "unpivot"]) => {
                    let ctes = self.ctes(i + 1, close);
                    self.tables(i + 1, close, &ctes);
                    self.erase(i + 1, close);
                    if i + 2 < close {
                        // A CTE needs a query. In FROM a name does as well.
                        self.put(i + 1, close, "_");
                        self.put(i + 1, close, "SELECT 1");
                    }
                    i = close + 1;
                    continue;
                }
                b"(" if close > i && !self.has_query(i, close) => {
                    // f(x)(y) has parameters and then arguments.
                    if after && self.text(i - 1) == b")" {
                        self.erase(i, close + 1);
                        i = close + 1;
                        continue;
                    }
                    if self.exotic[close] > self.exotic[i]
                        && !self.is(i.saturating_sub(1), &["over", "as"])
                        && i > a
                        && self.name(i - 1).is_some()
                    {
                        self.put(i + 1, close, "1");
                        i = close;
                        continue;
                    }
                }
                b"[" | b"{" if close > i && !self.has_query(i, close) => {
                    let subscript = self.text(i) == b"["
                        && i > a
                        && (self.text(i - 1) == b")"
                            || self.text(i - 1) == b"]"
                            || after && self.name(i - 1).is_some());
                    // A name, because a parameter can stand for a table.
                    self.put(i, close + 1, if subscript { "" } else { "_" });
                    i = close + 1;
                    continue;
                }
                text if text.starts_with(b"{") && self.toks[i].kind == Kind::Quoted => {
                    if self.text(i + 1) == b"." {
                        self.erase(i, i + 2);
                    } else {
                        self.put(i, i + 1, "_");
                    }
                }
                text if text.starts_with(b"$") && self.toks[i].kind == Kind::Word => {
                    // A parameter such as $limit.
                    self.put(i, i + 1, "_");
                }
                text if self.toks[i].kind == Kind::Number
                    && !text.iter().all(|b| b.is_ascii_digit() || *b == b'.') =>
                {
                    // The grammar knows neither 1.5e-3 nor every suffix.
                    self.put(i, i + 1, "1");
                }
                text if text.starts_with(b"$") && self.toks[i].kind == Kind::Literal => {
                    self.put(i, i + 1, "''");
                }
                _ => {}
            }
            let first = self.text(i).first().copied().unwrap_or_default();
            let named = i > a && self.is(i - 1, &[".", "as"]) || self.text(i + 1) == b".";
            let clauses = self.engine.clauses;
            let found = (!named && self.toks[i].kind != Kind::Quoted).then(|| {
                self.starts[first as usize].iter().find_map(|r| {
                    let (pattern, text) = clauses[*r];
                    self.eat(i, pattern)
                        .filter(|end| *end <= b && !self.has_query(i, *end))
                        .map(|end| (end, text))
                })
            });
            if let Some((end, text)) = found.flatten() {
                self.put(i, end, text);
                i = end.max(i + 1);
                continue;
            }
            i += 1;
        }
    }

    /// Report the tables of a statement that the grammar will not see. Nested
    /// queries in parentheses stay visible to it and are left out.
    fn tables(&mut self, a: usize, b: usize, ctes: &[Vec<u8>]) {
        // INSERT, DELETE and UPDATE may omit the word before the table.
        let verb = self.is(
            a,
            &[
                "ins", "insert", "upsert", "del", "delete", "upd", "update", "merge",
            ],
        );
        let mut target = verb;
        if verb {
            let at = self
                .eat(a + 1, "?OR ?REPLACE|IGNORE ?INTO ?FROM ?TABLE")
                .unwrap_or(a + 1);
            if let Some(name) = self.name(at) {
                self.site("sql_write", &name);
            }
        }
        if self.is(a, &["pivot", "unpivot"]) {
            if let Some(name) = self.name(a + 1) {
                self.site("sql_read", &name);
            }
        }
        let mut i = a;
        let mut list = false;
        while i < b {
            let starts = self.is(i, &["from"]) && !self.is(i.wrapping_sub(1), &["distinct"])
                || self.is(i, &["join"]) && !self.is(i.wrapping_sub(1), &["array"])
                || verb && self.is(i, &["using"]) && self.text(i + 1) != b"(";
            if starts || list && self.text(i) == b"," {
                list = true;
                let mut at = self.eat(i + 1, "@ :|ONLY|LATERAL").unwrap_or(i + 1);
                at = self.eat(at, "BY ()|TABLE|ONLY").unwrap_or(at);
                // A join can stand in parentheses.
                while self.text(at) == b"("
                    && !self.starts_query(at + 1)
                    && !self.is(at + 1, &["values"])
                    && self.pair[at] > at
                {
                    at += 1;
                }
                // The first FROM of a DELETE names its target again.
                let again = std::mem::take(&mut target) && self.is(a, &["del", "delete"]);
                if let Some(name) = self.name(at).filter(|n| !again && n.end <= b) {
                    let cte =
                        name.end == at + 1 && ctes.contains(&self.text(at).to_ascii_lowercase());
                    if !cte
                        && self.text(name.end) != b"("
                        && !self.is(at, &["select", "lateral"])
                        && !self.is(name.end, &["select"])
                    {
                        self.site("sql_read", &name);
                    }
                    i = name.end;
                    continue;
                }
            } else if self.is(i, CLAUSE) {
                list = false;
            }
            i = self.pair[i] + 1;
        }
    }

    /// The body of a routine or trigger: keep its queries and DML, and hide the
    /// statements around them.
    pub fn body(&mut self, a: usize, b: usize) {
        const BEFORE: &[&str] = &[
            ";",
            "then",
            "else",
            "do",
            "loop",
            "repeat",
            "begin",
            "atomic",
            ":",
            "for",
            "as",
            "return",
            "sqlexception",
            "sqlwarning",
            "found",
            ")",
            "(",
            "access",
            "read",
            "write",
            "share",
            "exclusive",
            "mode",
            "nowait",
        ];
        const DML: &[&str] = &[
            "select", "insert", "update", "delete", "merge", "truncate", "with",
        ];
        self.erase(a, b + usize::from(b < self.toks.len()));
        let mut i = a;
        while i < b {
            let dml = self.is(i, DML) || self.is(i, self.engine.abbreviations);
            let begins = i == a || self.is(i - 1, BEFORE) || self.toks[i - 1].kind == Kind::Literal;
            if dml && begins && self.text(i + 1) != b"." {
                let mut end = i;
                while end < b && !self.is(end, &[";", "do", ")"]) {
                    end = self.pair[end] + 1;
                }
                let end = end.min(b);
                self.restore(i, end);
                self.query(i, end);
                // SELECT ... INTO fills variables here.
                let into = (i + 1..end).find(|k| self.is(*k, &["into", "from"]));
                if let Some(into) =
                    into.filter(|k| self.is(i, &["select"]) && self.is(*k, &["into"]))
                {
                    self.erase(into, self.clause_end(into + 1).min(end));
                }
                if end < self.toks.len() && !self.bare(i, end) {
                    self.put(end, end + 1, ";");
                }
                i = end + 1;
                continue;
            }
            let close = self.pair[i];
            if self.text(i) == b"(" && close > i && self.starts_query(i + 1) {
                self.subqueries(i, close + 1);
                i = close;
            }
            i += 1;
        }
    }

    /// A trigger from its name on: the table, and the body after the header.
    pub fn trigger(&mut self, a: usize, at: usize, b: usize) -> bool {
        let Some(name) = self.name(at) else {
            return false;
        };
        let Some(table) = self
            .find(name.end, b, &["on"])
            .and_then(|on| self.name(on + 1))
        else {
            return false;
        };
        let each = (table.end..b).find_map(|i| self.eat(i, "FOR EACH ROW|STATEMENT"));
        let each = each.or_else(|| {
            // FOR EACH is optional, and then the body follows the other clauses.
            (table.end..b).find(|i| {
                self.is(*i, &["when", "begin", "("])
                    || self.is(
                        *i,
                        &["insert", "update", "delete", "merge", "call", "select"],
                    )
                    || self.is(*i, self.engine.abbreviations)
            })
        });
        let Some(mut body) = each else {
            return false;
        };
        body = self.eat(body, "MODE DB2SQL").unwrap_or(body);
        body = self
            .eat(body, "NOT ?SECURED")
            .or_else(|| self.eat(body, "SECURED"))
            .unwrap_or(body);
        self.declare("trigger", a, b, &name);
        self.site("sql_trigger_table", &table);
        self.body(body, b);
        for i in table.end..body {
            let rows = self.eat(i, "OLD|NEW TABLE ?AS @");
            if let Some(end) = rows.or_else(|| self.eat(i, "OLD_TABLE|NEW_TABLE ?AS @")) {
                let rows = self.text(end - 1).to_ascii_lowercase();
                self.changed
                    .push((self.span(a, b), String::from_utf8_lossy(&rows).into_owned()));
                // Nor may the grammar take it for a table.
                for k in body..b {
                    let same = self.text(k).to_ascii_lowercase() == rows;
                    if same
                        && self.is(k - 1, &["from", "join", "using", ","])
                        && self.text(k + 1) != b"."
                        && self.out[self.toks[k].start] != b' '
                    {
                        self.put(k, k + 1, "_");
                    }
                }
            }
        }
        self.erase(a, body);
        true
    }

    /// The query after AS, or after AS in parentheses.
    pub fn as_query(&self, a: usize, b: usize) -> Option<usize> {
        let mut i = a;
        while let Some(at) = self.find(i, b, &["as"]) {
            let mut q = at + 1;
            while self.text(q) == b"(" {
                q += 1;
            }
            if self.starts_query(q) || self.is(q, &["values", "locking", "lock"]) {
                return Some(at + 1);
            }
            i = at + 1;
        }
        None
    }

    pub fn open(&self, i: usize, b: usize) -> bool {
        self.text(i) == b"(" && self.pair[i] > i && self.pair[i] < b
    }

    pub fn close(&self, i: usize) -> usize {
        self.pair[i]
    }

    /// What `find` returns for each token from `a` on.
    pub fn finds(&self, a: usize, b: usize, words: &[&str]) -> Vec<Option<usize>> {
        let mut found = vec![None; b.saturating_sub(a)];
        visited(found.len());
        for i in (a..b).rev() {
            found[i - a] = if self.is(i, words) {
                Some(i)
            } else {
                found.get(self.pair[i] + 1 - a).copied().flatten()
            };
        }
        found
    }

    /// The first word outside brackets that is one of these.
    pub fn find(&self, a: usize, b: usize, words: &[&str]) -> Option<usize> {
        let mut i = a;
        while i < b {
            if self.is(i, words) {
                return Some(i);
            }
            i = self.pair[i] + 1;
        }
        None
    }
}

/// A file whose path names its dialect.
#[cfg(test)]
pub(super) fn file(sql: &str, dialect: SqlDialect) -> File {
    let folder = format!("{dialect:?}").to_ascii_lowercase();
    File {
        path: format!("{folder}/a.sql"),
        language: "SQL".into(),
        content: sql.into(),
        ..Default::default()
    }
}

/// What a test sees of one file: symbols, table references as the linker looks
/// them up, and whether the grammar accepts the projection.
#[cfg(test)]
pub(super) fn read(sql: &str, dialect: SqlDialect) -> (Vec<String>, Vec<String>, bool) {
    let f = file(sql, dialect);
    assert_eq!(f.sql().dialect, dialect);
    let p = super::prepare(sql.as_bytes(), dialect);
    assert_eq!(p.masked.len(), sql.len());
    let symbols = p
        .ddl
        .iter()
        .map(|e| format!("{} {}", e.kind, e.name))
        .collect();
    let owner = |offset: usize| {
        p.ddl
            .iter()
            .find(|e| (e.source_start_byte..e.source_end_byte).contains(&offset))
            .map_or("-", |e| e.name.as_str())
    };
    let mut sites = Vec::new();
    assert!(tables::references(&f, |s| sites.push(s)).is_ok());
    sites.sort_by_key(|s| s.offset);
    let rules = names::rules(&f).tables();
    let sites = sites
        .iter()
        .map(|s| {
            let path = names::path_at(&f.content, s.offset, &rules).expect("a name");
            let path = path.meant(&s.table);
            let name: Vec<_> = path.parts.iter().map(|p| p.text.as_str()).collect();
            format!("{} {} {}", owner(s.offset), &s.kind[4..], name.join("."))
        })
        .collect();
    let clean = clean_tree(&p.masked).is_some();
    if !clean {
        eprintln!("{}", String::from_utf8_lossy(&p.masked));
    }
    (symbols, sites, clean)
}

/// Check statements one by one: the symbols and references of each.
#[cfg(test)]
pub(super) fn check(dialect: SqlDialect, cases: &[(&str, &[&str], &[&str])]) {
    for (sql, symbols, sites) in cases {
        let found = read(sql, dialect);
        assert!(found.2, "{sql}");
        assert_eq!(found.0, *symbols, "{sql}");
        assert_eq!(found.1, *sites, "{sql}");
    }
}

#[test]
fn every_rule_of_a_grammar_exists() {
    const COMMON: &str = include_str!("grammars/common.grammar");
    for own in [
        include_str!("grammars/clickhouse.grammar"),
        include_str!("grammars/cockroachdb.grammar"),
        include_str!("grammars/db2.grammar"),
        include_str!("grammars/duckdb.grammar"),
        include_str!("grammars/teradata.grammar"),
    ] {
        assert_eq!(engines_grammar::undefined(&[COMMON, own]), [""; 0]);
    }
}

// What an edit leaves behind must be reported, without losing anything else.
#[test]
fn damage_is_reported_and_loses_nothing() {
    use SqlDialect::*;
    for dialect in [ClickHouse, DuckDb, Db2, Teradata, CockroachDb] {
        let engine = of(dialect).unwrap();
        // CockroachDB's tree publishes the tables that it can read.
        let has = |symbols: &[String], sql: &str, name: &str| {
            let text = super::prepare(sql.as_bytes(), dialect).masked;
            let text = String::from_utf8_lossy(&text).into_owned();
            symbols.contains(&format!("table {name}"))
                || engine.tree && text.contains(&format!("CREATE TABLE {name} (x INT)"))
        };
        for damaged in [
            "CREATE TABLE b (x INT, y INT;",
            "CREATE TABLE b (x INT, y INT) CREATE;",
            "CREATE TABLE b (x INT,, y INT);",
            "CREATE TABLE b (x INT y INT INT);",
            "CREATE VIEW b AS SELEC x FROM a;",
            "CREATE VIEW b AS SELECT x FROM a WHERE;",
            "CREATE VIEW b AS SELECT x FROM FROM a;",
        ] {
            let sql = format!("CREATE TABLE a (x INT);\n{damaged}\nSELECT x FROM c;\n");
            let (symbols, sites, clean) = read(&sql, dialect);
            assert!(!clean, "{dialect:?} {damaged}");
            assert!(
                has(&symbols, &sql, "a") && symbols.iter().any(|s| s.ends_with(" b")),
                "{dialect:?} {damaged}"
            );
            assert!(
                sites.contains(&"- read c".to_owned()),
                "{dialect:?} {damaged}"
            );
        }
        for end in [
            "/* open",
            "SELECT 'open",
            "SELECT x FROM a WHERE x =",
            "SELECT x, FROM a WHERE",
        ] {
            let sql = format!("CREATE TABLE a (x INT);\n{end}\n");
            let (symbols, _, clean) = read(&sql, dialect);
            assert!(!clean, "{dialect:?} {end}");
            assert!(has(&symbols, &sql, "a"), "{dialect:?} {end}");
        }
        // Without its semicolon a statement must not take the next one along.
        let sql = "CREATE TABLE a (x INT)\nCREATE TABLE b (x INT);\n";
        let (symbols, _, clean) = read(sql, dialect);
        assert!(!clean, "{dialect:?}");
        assert!(
            has(&symbols, sql, "a") && has(&symbols, sql, "b"),
            "{dialect:?}"
        );
    }
}

#[test]
fn a_file_can_end_anywhere() {
    let sql = r#".x
CREATE TABLE a.b (c INT, FOREIGN KEY (c) REFERENCES d (e)) ENGINE = Distributed(x, y, z);
REPLACE VIEW v AS LOCKING ROW FOR ACCESS SEL * FROM (FROM t) WHERE x(y -> 1)(2) = [{1}] WITH CHECK OPTION;
CREATE DICTIONARY d (x INT) SOURCE(CLICKHOUSE(TABLE 't' DB 'u')); CREATE MACRO m(x) AS TABLE FROM t, (y) AS (SELECT 1);
ALTER MODULE m ADD PROCEDURE p (x INT) l: BEGIN SELECT 1 INTO x FROM t; IF (SELECT 1) THEN DELETE t; END IF; END@
CREATE TRIGGER g AFTER INSERT ON t FOR EACH ROW MODE DB2SQL WHEN (x) (INS t (1);); EXEC m; WITH a AS (b) PIVOT t;"#;
    for dialect in [
        SqlDialect::ClickHouse,
        SqlDialect::DuckDb,
        SqlDialect::Db2,
        SqlDialect::Teradata,
        SqlDialect::CockroachDb,
    ] {
        let engine = of(dialect).expect("an engine");
        for end in 0..=sql.len() {
            assert_eq!(project(&sql.as_bytes()[..end], engine).text.len(), end);
            for mode in [Mask::Comments, Mask::Literals, Mask::Calls] {
                assert_eq!(scan(&sql.as_bytes()[..end], mode, engine).len(), end);
            }
        }
    }
}

// The binder reads the names, with their delimiters, and finds the calls.
#[test]
fn calls_keep_every_name_in_its_place() {
    use SqlDialect::*;
    for (dialect, sql, expected) in [
        (Db2, "BEGIN CALL a.b; CALL \"c\" ; CALL p@x (1); END", &["a.b", "c", "p@x"][..]),
        (Teradata, "EXEC shop.refresh;\nEXECUTE shop.one (1);", &["shop.refresh", "shop.one"]),
        (ClickHouse, r"SELECT 'it\'s f(1)', `g h`(2); # k(3)", &["g h"]),
        (DuckDb, "SELECT $a$ f(1) $a$, \"g\"(2); EXECUTE p;", &["g"]),
        (CockroachDb, "CREATE PROCEDURE p() LANGUAGE SQL AS $$ CALL \"q\"() $$;", &["p", "q"]),
        // Columns behind a name are no call, and a macro's body or what
        // follows DISTINCT ON and JOIN .. ON is one.
        (ClickHouse, "CREATE TABLE t (i Int8, INDEX f (i) TYPE minmax, PROJECTION f (SELECT i)) ENGINE = f(i) ORDER BY g(i);", &["g"]),
        (ClickHouse, "WITH f(1) AS x SELECT x FROM numbers(3) AS f (a) ORDER BY g(a);", &["f", "numbers", "g"]),
        (DuckDb, "CREATE MACRO m(a) AS f(a), (a, b) AS g(a, b);", &["m", "f", "g"]),
        (DuckDb, "WITH f (a) AS (SELECT DISTINCT ON (1) g(1)) SELECT h(a) FROM (SELECT 1) f (a) JOIN t ON k(a);", &["ON", "g", "h", "k"]),
        (DuckDb, "CREATE INDEX IF NOT EXISTS f ON f (g(x)); CREATE TABLE t (x INT REFERENCES f (x));", &["g"]),
        (Db2, "CREATE VIEW v AS SELECT g(a) FROM t f (a); INSERT INTO s.f (a) VALUES (h(1));", &["g", "h"]),
        (Teradata, "CREATE TABLE t (i INT) PRIMARY INDEX f (i); SELECT f (FORMAT 'x'), f (INTEGER), g(i), h(1) FROM t;", &["g", "h"]),
        (CockroachDb, "CREATE TABLE t (i INT, FAMILY f (i)); CREATE FUNCTION p() RETURNS INT AS $$ INSERT INTO f (a) VALUES (g(1)) $$;", &["p", "g"]),
    ] {
        let f = file(sql, dialect);
        let text = super::calls(&f, sql);
        let found: Vec<_> = names::sites(&text, &names::rules(&f))
            .iter()
            .map(|path| {
                assert!(sql[path.at()..].starts_with(path.last()), "{text}");
                path.parts.iter().map(|p| p.text.clone()).collect::<Vec<_>>().join(".")
            })
            .collect();
        assert_eq!(found, expected, "{text}");
    }
}

/// A file can open any number of dollar quotes that never end.
#[test]
fn open_dollar_quotes_take_work_that_grows_with_the_text() {
    for dialect in [
        SqlDialect::ClickHouse,
        SqlDialect::DuckDb,
        SqlDialect::CockroachDb,
    ] {
        let lexical = &of(dialect).expect("an engine").lexical;
        // Each mark is another one.
        for (open, close) in [("$", "$ x;\n"), ("$", "$"), ("$$", "$ "), ("$a", " ")] {
            assert_linear("12345678", 8, |text| {
                let marks = 0..text.len() / 8;
                let text: String = marks.map(|i| format!("{open}t{i}{close}")).collect();
                let src = text.as_bytes();
                let mut dollars = DollarTags { src, places: None };
                tokens_with(&mut dollars, lexical, |_| {});
                // A search that does not count its work must not pass either.
                let whole = DollarTags::mark(src, text.find('$').unwrap_or(0));
                assert_eq!(dollars.places.is_some(), whole.is_some(), "{open}t{close}");
            });
        }
    }
}

/// A file can open any number of blocks that never end.
#[test]
fn open_blocks_take_work_that_grows_with_the_text() {
    let statements = |sql: &str, engine: &'static Engine| {
        let doc = document(sql.as_bytes(), engine);
        let mut at = 0;
        while at < doc.toks.len() {
            at = doc.statement_end(at).0 + 1;
        }
    };
    for (dialect, piece) in [
        (SqlDialect::Db2, "BEGIN a; "),
        (SqlDialect::Teradata, "CREATE PROCEDURE p () BEGIN a; "),
        (SqlDialect::DuckDb, "CREATE FUNCTION f () BEGIN ATOMIC a; "),
        (SqlDialect::CockroachDb, "CREATE FUNCTION f () BEGIN ATOMIC a; END; "),
    ] {
        let engine = of(dialect).expect("an engine");
        assert_linear(piece, 8, |text| statements(text, engine));
    }
}

/// Every look at a token counts here. A file of 80 KB takes no more of them for
/// each byte than one of 20 KB.
#[test]
fn a_file_takes_looks_at_its_tokens_that_grow_with_it() {
    for dialect in [
        SqlDialect::ClickHouse,
        SqlDialect::DuckDb,
        SqlDialect::Db2,
        SqlDialect::Teradata,
        SqlDialect::CockroachDb,
    ] {
        let engine = of(dialect).expect("an engine");
        for piece in [
            "a.",
            ".a\n",
            "a @ ",
            "a;",
            "BEGIN a; ",
            "WITH a AS ( ",
            "FOR UPDATE a ",
            "SAMPLE a ",
            "( VALUES ( ",
            "SELECT a FROM b\n",
            "CREATE TABLE t (a INT REFERENCES b\n",
            "CREATE FUNCTION f () BEGIN ATOMIC a; ",
            // Routines without a semicolon.
            "CREATE FUNCTION f(a) AS a\n",
            "CREATE FUNCTION f() RETURNS INT\n",
            "CREATE FUNCTION f AS (a) -> a\n",
            "CREATE PROCEDURE p () LANGUAGE SQL\n",
            "CREATE OR REPLACE MACRO m(a) AS a\n",
            "CREATE TRIGGER g AFTER INSERT ON t\n",
            "CREATE VIEW v AS SELECT a FROM b\n",
            "CREATE INDEX i ON t (a)\n",
            "ALTER TABLE t ADD a INT\n",
            "INSERT INTO t SELECT a FROM b\n",
            "MERGE INTO t USING b ON a = c\n",
        ] {
            assert_linear(piece, 100, |text| {
                project(text.as_bytes(), engine);
            });
        }
    }
}

/// The index of marks finds what a search of the text would.
#[test]
fn a_dollar_quote_ends_at_the_next_mark_of_its_own() {
    for text in texts(&["$", "a", "b", " "], 8) {
        let src = text.as_bytes();
        let mut dollars = DollarTags { src, places: None };
        for at in 0..src.len() {
            let end = DollarTags::mark(src, at).and_then(|mark| {
                let body = at + mark.len();
                let close = src[body..].windows(mark.len()).position(|w| w == mark)?;
                Some(body + close + mark.len())
            });
            assert_eq!(dollars.end(at), end, "{text:?} at {at}");
        }
    }
}

/// The pass from the back finds the end that reading on from a token finds.
#[test]
fn a_block_ends_where_reading_on_from_its_start_ends() {
    let pieces = [
        "BEGIN ", "END ", "IF ", "CASE ", "; ", "( ", ") ", ". ",
    ];
    for text in texts(&pieces, 5) {
        let doc = document(text.as_bytes(), &db2::ENGINE);
        let ends = doc.block_ends();
        for a in 0..doc.toks.len() {
            if a > 0 && doc.text(a - 1) == b"." {
                // No statement starts inside a name.
                continue;
            }
            let (mut depth, mut i) = (0usize, a);
            while i < doc.toks.len() && !(doc.text(i) == b";" && depth == 0) {
                let named = i > a && doc.text(i - 1) == b"." || doc.text(i + 1) == b".";
                if doc.text(i) == b"(" {
                    i = doc.pair[i];
                } else if !named && doc.is(i, &["begin", "case"]) {
                    depth += 1;
                } else if !named && doc.is(i, &["end"]) {
                    if doc.is(i + 1, &["if"]) {
                        i += 1;
                    } else {
                        i += usize::from(doc.is(i + 1, &["case"]));
                        depth = depth.saturating_sub(1);
                    }
                }
                i += 1;
            }
            assert_eq!(ends[a], (depth == 0).then_some(i), "{text:?} at {a}");
        }
    }
}
