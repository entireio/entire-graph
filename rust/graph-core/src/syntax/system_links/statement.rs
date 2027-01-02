//! Table names of a SQL statement written as a string in code.
//!
//! The SQL grammar is not used here. A string in code holds driver
//! placeholders, interpolated parts and statements that end where another
//! string continues them, and the grammar's error recovery reads those in
//! ways that cannot be told apart from a correct parse. This reader accepts
//! only the clause structure of a statement and gives up on anything else,
//! which is also what keeps prose out: "select a file from the list" has no
//! clause after its table, "update users about it" has no SET.
//!
//! One pass over the tokens with an explicit stack, so neither a huge string
//! nor deeply nested parentheses cost more than their length.

use std::collections::{HashMap, HashSet};

/// Marks a part of the string whose text the source does not give.
pub const HOLE: char = '\u{1}';

#[derive(Debug, PartialEq)]
pub struct Site {
    /// Byte offset of the name in the statement text.
    pub offset: usize,
    /// Name parts, unquoted ones folded to lower case.
    pub table: Vec<String>,
    pub write: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Statement {
    pub sites: Vec<Site>,
    /// The spelling alone shows SQL: upper-case keywords, or a comparison,
    /// placeholder, `*` or function call no sentence would have.
    pub strong: bool,
    /// Statement offsets and qualified names of tables and views created here.
    pub created: Vec<(usize, Vec<String>)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Word,
    Quoted,
    Text,
    Number,
    Param,
    Hole,
    Punct(u8),
}

struct Token {
    kind: Kind,
    start: usize,
    end: usize,
}

const KEYWORDS: &[&str] = &[
    "all",
    "analyze",
    "and",
    "any",
    "array",
    "as",
    "asc",
    "at",
    "between",
    "both",
    "by",
    "case",
    "cast",
    "collate",
    "conflict",
    "constraint",
    "cross",
    "current",
    "date",
    "default",
    "delete",
    "desc",
    "distinct",
    "do",
    "duplicate",
    "else",
    "end",
    "escape",
    "except",
    "exists",
    "false",
    "fetch",
    "filter",
    "first",
    "following",
    "for",
    "force",
    "from",
    "full",
    "group",
    "having",
    "ignore",
    "ilike",
    "in",
    "index",
    "inner",
    "insert",
    "intersect",
    "interval",
    "into",
    "is",
    "isnull",
    "join",
    "key",
    "last",
    "lateral",
    "leading",
    "left",
    "like",
    "limit",
    "local",
    "locked",
    "matched",
    "minus",
    "natural",
    "next",
    "no",
    "not",
    "nothing",
    "notnull",
    "nowait",
    "null",
    "nulls",
    "of",
    "offset",
    "on",
    "only",
    "or",
    "order",
    "ordinality",
    "outer",
    "output",
    "over",
    "partition",
    "percent",
    "preceding",
    "precision",
    "range",
    "recursive",
    "regexp",
    "returning",
    "right",
    "rlike",
    "row",
    "rows",
    "select",
    "separator",
    "set",
    "share",
    "similar",
    "skip",
    "some",
    "straight_join",
    "tablesample",
    "then",
    "ties",
    "time",
    "timestamp",
    "to",
    "top",
    "trailing",
    "true",
    "unbounded",
    "union",
    "unknown",
    "update",
    "use",
    "using",
    "value",
    "values",
    "varying",
    "when",
    "where",
    "window",
    "with",
    "within",
    "without",
    "zone",
];

fn keyword(word: &str) -> bool {
    KEYWORDS.binary_search(&word).is_ok()
}

/// Whether a word can name a table without AS: no keyword, or one that no
/// database reserves.
fn alias(word: &str) -> bool {
    !keyword(word)
        || matches!(
            word,
            "current"
                | "date"
                | "first"
                | "last"
                | "local"
                | "next"
                | "percent"
                | "range"
                | "row"
                | "rows"
                | "share"
                | "time"
                | "timestamp"
                | "unknown"
                | "value"
        )
}

fn tokens(text: &str) -> Option<Vec<Token>> {
    let src = text.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
    let mut out: Vec<Token> = Vec::new();
    let mut i = 0;
    let mut brackets = 0usize;
    while let Some(&b) = src.get(i) {
        let start = i;
        let next = src.get(i + 1).copied().unwrap_or(0);
        let kind = match b {
            _ if b.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            b'-' if next == b'-' => {
                let rest = &src[i..];
                i += rest.iter().position(|&c| c == b'\n').unwrap_or(rest.len());
                continue;
            }
            b'/' if next == b'*' => {
                i += 4 + src.get(i + 2..)?.windows(2).position(|w| w == b"*/")?;
                continue;
            }
            1 => {
                i += 1;
                Kind::Hole
            }
            // The one-character literal of ESCAPE '\', not an escaped quote.
            b'\'' if src[i..].starts_with(br"'\'") && src.get(i + 3) != Some(&b'\'') => {
                i += 3;
                Kind::Text
            }
            b'\'' | b'"' | b'`' => {
                i += 1;
                loop {
                    let rest = src.get(i..)?;
                    let at = rest.iter().position(|&c| c == b || c == b'\\')?;
                    i += at + 1;
                    if rest[at] == b'\\' || src.get(i) == Some(&b) {
                        i += 1;
                    } else {
                        break;
                    }
                }
                if b == b'\'' {
                    Kind::Text
                } else {
                    Kind::Quoted
                }
            }
            // A bracketed T-SQL name, unlike a subscript or an array, does
            // not follow a value directly.
            b'[' if (next.is_ascii_alphabetic() || matches!(next, b'_' | b'#'))
                && !out.last().is_some_and(|t| {
                    t.end == start
                        && matches!(
                            t.kind,
                            Kind::Word | Kind::Quoted | Kind::Punct(b')' | b']') | Kind::Hole
                        )
                }) =>
            {
                let size = src[i..].iter().position(|&c| c == b']')?;
                i += size + 1;
                Kind::Quoted
            }
            b'$' if next.is_ascii_digit() => {
                i += 1 + digits(&src[i + 1..]);
                Kind::Param
            }
            b'$' if next == b'$' || next.is_ascii_alphabetic() || next == b'_' => {
                let tag = src[i + 1..].iter().position(|&c| c == b'$')? + 2;
                let delimiter = src.get(i..i + tag)?;
                if !delimiter[1..tag - 1].iter().copied().all(word) {
                    return None;
                }
                i += tag;
                i += tag
                    + src
                        .get(i..)?
                        .windows(tag)
                        .position(|window| window == delimiter)?;
                Kind::Text
            }
            b'?' => {
                i += 1 + digits(&src[i + 1..]);
                Kind::Param
            }
            b':' if next == b':' => {
                i += 2;
                Kind::Punct(b':')
            }
            b':' | b'@' if word(next) || next == b'@' => {
                i += 2;
                i += src[i..].iter().take_while(|&&c| word(c)).count();
                Kind::Param
            }
            b':' if next == b'=' || brackets > 0 => {
                i += 1;
                Kind::Punct(b':')
            }
            // printf and Python verbs: the value could be a name or a clause.
            b'%' if next.is_ascii_alphabetic() || matches!(next, b'(' | b'[') => {
                i += 1;
                if let Some(close) = match next {
                    b'(' => Some(b')'),
                    b'[' => Some(b']'),
                    _ => None,
                } {
                    i += src[i..].iter().position(|&c| c == close)? + 1;
                }
                i += 1;
                Kind::Hole
            }
            b'%' if next.is_ascii_digit() => {
                i += 1 + digits(&src[i + 1..]);
                i += usize::from(src.get(i) == Some(&b'$'));
                i += 1;
                Kind::Hole
            }
            b'{' => {
                let size = src[i..].iter().take(80).position(|&c| c == b'}')?;
                // A doubled brace is a template's own placeholder: {{id}}.
                i += size + 1 + usize::from(next == b'{' && src.get(i + size + 1) == Some(&b'}'));
                Kind::Hole
            }
            _ if b.is_ascii_digit() => {
                i += src[i..]
                    .iter()
                    .take_while(|&&c| word(c) || c == b'.')
                    .count();
                Kind::Number
            }
            _ if word(b) || b == b'#' && word(next) => {
                i += 1 + src[i + 1..]
                    .iter()
                    .take_while(|&&c| word(c) || matches!(c, b'$' | b'#'))
                    .count();
                Kind::Word
            }
            b'(' | b')' | b',' | b';' | b'.' | b'*' | b'=' | b'<' | b'>' | b'+' | b'-' | b'/'
            | b'%' | b'|' | b'&' | b'^' | b'~' | b'!' | b'[' | b']' | b'@' | b'#' => {
                match b {
                    b'[' => brackets += 1,
                    b']' => brackets = brackets.saturating_sub(1),
                    _ => {}
                }
                i += 1;
                Kind::Punct(b)
            }
            _ => return None,
        };
        // A verb can end past the text, for example "100%" cut by a quote.
        if i > src.len() || !text.is_char_boundary(i) {
            return None;
        }
        out.push(Token {
            kind,
            start,
            end: i,
        });
    }
    Some(out)
}

fn digits(src: &[u8]) -> usize {
    src.iter().take_while(|c| c.is_ascii_digit()).count()
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Verb {
    None,
    Select,
    Insert,
    Update,
    Delete,
    Merge,
    Truncate,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Clause {
    /// A verb is due.
    Start,
    /// The select list, up to FROM.
    List,
    /// A table is due; it is written to when the flag is set.
    Table(bool),
    /// After a table: alias, hints, then the next clause.
    After,
    /// A join condition, which a further join may follow.
    Condition,
    /// The assignments of an UPDATE, which T-SQL and PostgreSQL follow by FROM.
    Assignments,
    /// The names before FROM in a multi-table DELETE.
    Targets,
    /// The name, columns and AS of a WITH query; its body comes next.
    Cte,
    /// Any clause that names no table.
    Other,
    /// A statement that is no query, up to its semicolon.
    Skip,
}

struct Frame {
    clause: Clause,
    verb: Verb,
    /// True also when this frame encloses parenthesized query arms.
    query: bool,
    /// WITH names visible outside this pair of parentheses.
    ctes: usize,
    recursive: bool,
    /// The tables found and the names in scope where WITH began.
    with: (usize, usize),
    /// The WITH query being read; visible once its body ends.
    pending: Option<String>,
    aliased: bool,
    /// Start of the table or derived source that owns the next alias.
    source: usize,
    /// Plain words in a row. Three are a sentence.
    run: usize,
    /// The first token inside parentheses where a table was due.
    tables: bool,
    items: usize,
    /// Token that opened this query block, distinct across subqueries and UNION arms.
    block: usize,
}

impl Frame {
    fn new(ctes: usize, tables: bool, block: usize) -> Self {
        Self {
            clause: Clause::Start,
            verb: Verb::None,
            query: false,
            ctes,
            recursive: false,
            with: (0, 0),
            pending: None,
            aliased: false,
            source: 0,
            run: 0,
            tables,
            items: 0,
            block,
        }
    }
}

/// The WITH names in scope, innermost last.
#[derive(Default)]
struct Scope {
    names: Vec<String>,
    count: HashMap<String, usize>,
}

impl Scope {
    fn push(&mut self, name: String) {
        *self.count.entry(name.clone()).or_default() += 1;
        self.names.push(name);
    }
    fn truncate(&mut self, size: usize) {
        while self.names.len() > size {
            if let Some(n) = self.names.pop().and_then(|n| self.count.get_mut(&n)) {
                *n -= 1;
            }
        }
    }
    fn holds(&self, name: &str) -> bool {
        self.count.get(name).is_some_and(|&n| n > 0)
    }
}

struct Found {
    site: Site,
    /// The target of an UPDATE or DELETE, which may name an alias.
    target: Option<usize>,
}

/// The tables a string names, or None when it is not a SQL statement.
pub fn read(text: &str) -> Option<Statement> {
    let tokens = tokens(text)?;
    let lower = |t: &Token| text[t.start..t.end].to_ascii_lowercase();
    let is = |i: usize, word: &str| {
        tokens.get(i).is_some_and(|t| {
            t.kind == Kind::Word && text[t.start..t.end].eq_ignore_ascii_case(word)
        })
    };
    let punct = |i: usize, b: u8| tokens.get(i).is_some_and(|t| t.kind == Kind::Punct(b));
    let mut out = Statement::default();
    let mut found: Vec<Found> = Vec::new();
    let mut aliases = HashMap::<usize, HashMap<String, usize>>::new();
    let mut sources = HashMap::<usize, HashSet<String>>::new();
    let mut ctes = Scope::default();
    let mut frames = vec![Frame::new(0, false, 0)];
    let (mut verbs, mut upper, mut evidence) = (0usize, true, false);
    let mut created = Vec::new();
    let mut i = 0;
    while let Some(token) = tokens.get(i) {
        let depth = frames.len();
        let frame = frames.last_mut()?;
        let word = if token.kind == Kind::Word {
            lower(token)
        } else {
            String::new()
        };
        let shouted = !text[token.start..token.end]
            .bytes()
            .any(|b| b.is_ascii_lowercase());
        if frame.clause == Clause::Skip && !matches!(token.kind, Kind::Punct(b';')) {
            i += 1;
            continue;
        }
        match token.kind {
            Kind::Param => evidence = true,
            Kind::Punct(b'=') if verbs > 0 => evidence = true,
            Kind::Punct(b'(') if verbs > 0 => {
                let previous = i.checked_sub(1).and_then(|p| tokens.get(p));
                evidence |= previous.is_some_and(|p| p.kind == Kind::Word && p.end == token.start);
            }
            Kind::Punct(b'*') if frame.clause == Clause::List => {
                evidence = true;
            }
            _ => {}
        }
        if token.kind != Kind::Word || keyword(&word) {
            frame.run = 0;
        } else {
            // Three plain words in a row are a sentence, not a query.
            frame.run += 1;
            if frame.run > 2 {
                return None;
            }
        }
        match token.kind {
            Kind::Punct(b';') => {
                if depth > 1 || matches!(frame.clause, Clause::Table(_) | Clause::Cte) {
                    return None;
                }
                if unfinished(frame.clause, frame.verb) {
                    return None;
                }
                ctes.truncate(0);
                frames = vec![Frame::new(0, false, 0)];
                i += 1;
                continue;
            }
            Kind::Punct(b'(') => {
                let start = frame.clause == Clause::Start;
                let tables = frame.clause == Clause::Table(false) || start && frame.tables;
                if frame.clause == Clause::Table(true) {
                    return None;
                }
                if tables {
                    frame.source = token.start;
                    frame.clause = Clause::After;
                    frame.aliased = false;
                } else if start {
                    // (SELECT ...) UNION (SELECT ...)
                    frame.clause = Clause::Other;
                }
                frame.items += 1;
                let base = ctes.names.len();
                frames.push(Frame::new(base, tables, i));
                i += 1;
                continue;
            }
            Kind::Punct(b')') => {
                let ended = frames.pop()?;
                if matches!(ended.clause, Clause::Table(_) | Clause::Cte) {
                    return None;
                }
                ctes.truncate(ended.ctes);
                let parent = frames.last_mut()?;
                parent.run = 0;
                // A column list has no query. Parenthesized UNION arms
                // and VALUES bodies do, even without a verb in this frame.
                if parent.clause != Clause::Cte {
                    parent.query |= ended.query;
                } else if ended.query {
                    if let Some(name) = parent.pending.take() {
                        // Recursive names were already visible inside their body.
                        if !parent.recursive {
                            ctes.push(name);
                        }
                    }
                    if punct(i + 1, b',') {
                        i += 1;
                    } else {
                        parent.clause = Clause::Start;
                        if parent.recursive {
                            // Each query of the list may read a later one.
                            let (from, scope) = parent.with;
                            let names: HashSet<&str> =
                                ctes.names.iter().skip(scope).map(String::as_str).collect();
                            let read = found.split_off(from.min(found.len()));
                            found.extend(read.into_iter().filter(|f| {
                                f.site.write
                                    || f.site.table.len() > 1
                                    || !names.contains(f.site.table[0].as_str())
                            }));
                        }
                    }
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        match frame.clause {
            Clause::Start => {
                let verb = match word.as_str() {
                    "select" => Verb::Select,
                    "insert" | "replace" => Verb::Insert,
                    "update" => Verb::Update,
                    "delete" => Verb::Delete,
                    "merge" => Verb::Merge,
                    "truncate" => Verb::Truncate,
                    _ => Verb::None,
                };
                if verb == Verb::None {
                    match word.as_str() {
                        "with" => {
                            frame.clause = Clause::Cte;
                            frame.recursive = false;
                            frame.with = (found.len(), ctes.names.len());
                            upper &= shouted;
                        }
                        "explain" | "analyze" | "verbose" | "all" | "distinct" => {}
                        "create" => {
                            created.extend(
                                creation(text, &tokens, i + 1).map(|name| (token.start, name)),
                            );
                            frame.clause = Clause::Skip;
                        }
                        "values" if depth > 1 || verbs > 0 => {
                            frame.query = true;
                            frame.clause = Clause::Other;
                        }
                        "table" if depth > 1 || verbs > 0 => {
                            // TABLE source is shorthand for SELECT * FROM source.
                            frame.clause = Clause::Table(false);
                            frame.verb = Verb::Select;
                            frame.query = true;
                            verbs += 1;
                        }
                        // Parentheses that hold a join, or an expression.
                        _ if depth > 1 && frame.tables => {
                            frame.clause = Clause::Table(false);
                            continue;
                        }
                        _ if depth > 1 => frame.clause = Clause::Other,
                        "begin" | "commit" | "rollback" | "start" | "end" | "savepoint"
                        | "release" | "set" | "declare" | "pragma" | "use" | "drop" | "alter"
                        | "lock" | "call" | "vacuum" | "if" | "do" => frame.clause = Clause::Skip,
                        _ => return None,
                    }
                    i += 1;
                    continue;
                }
                verbs += 1;
                upper &= shouted;
                frame.verb = verb;
                frame.query = true;
                frame.block = i;
                frame.items = 0;
                frame.aliased = false;
                i += 1;
                frame.clause = match verb {
                    Verb::Select => {
                        while is(i, "distinct") || is(i, "all") {
                            i += 1;
                        }
                        Clause::List
                    }
                    Verb::Insert | Verb::Merge => {
                        // Modifiers, then INTO. T-SQL lets MERGE omit it.
                        let from = i;
                        while tokens.get(i).is_some_and(|t| {
                            matches!(
                                lower(t).as_str(),
                                "or" | "ignore"
                                    | "replace"
                                    | "abort"
                                    | "fail"
                                    | "rollback"
                                    | "low_priority"
                                    | "high_priority"
                                    | "delayed"
                                    | "overwrite"
                            )
                        }) {
                            i += 1;
                        }
                        if let Some(into) = tokens.get(i).filter(|_| is(i, "into")) {
                            upper &= !text[into.start..into.end]
                                .bytes()
                                .any(|b| b.is_ascii_lowercase());
                            i += 1;
                        } else if verb == Verb::Insert || i > from {
                            return None;
                        }
                        i += usize::from(is(i, "table"));
                        Clause::Table(true)
                    }
                    Verb::Update => {
                        i += if is(i, "or") { 2 } else { 0 };
                        i += usize::from(is(i, "low_priority"));
                        i += usize::from(is(i, "ignore"));
                        Clause::Table(true)
                    }
                    Verb::Delete => Clause::Targets,
                    _ => {
                        i += usize::from(is(i, "table"));
                        Clause::Table(true)
                    }
                };
            }
            Clause::Targets => {
                // DELETE FROM t, DELETE t FROM t JOIN u, DELETE TOP (n) FROM t.
                if word == "from" {
                    upper &= shouted;
                    frame.clause = Clause::Table(true);
                } else if keyword(&word) && word != "top" || frame.run > 1 {
                    return None;
                }
                frame.items += 1;
                i += 1;
            }
            Clause::Cte => {
                if frame.pending.is_some() {
                    // AS, [NOT] MATERIALIZED, then the body in parentheses.
                    if !matches!(word.as_str(), "as" | "not" | "materialized") {
                        return None;
                    }
                } else if word == "recursive" {
                    frame.recursive = true;
                } else {
                    let name = match token.kind {
                        Kind::Word if !keyword(&word) => word,
                        Kind::Quoted => plain(text, token),
                        Kind::Hole => HOLE.to_string(),
                        _ => return None,
                    };
                    if frame.recursive {
                        ctes.push(name.clone());
                    }
                    frame.pending = Some(name);
                }
                i += 1;
            }
            Clause::Table(write) => {
                if matches!(word.as_str(), "only" | "lateral" | "outer") {
                    i += 1;
                    continue;
                }
                if write && word == "top" && punct(i + 1, b'(') {
                    // UPDATE TOP (10) users: skip the count.
                    while i < tokens.len() && !punct(i, b')') {
                        i += 1;
                    }
                    i += 1;
                    continue;
                }
                let (name, end) = object(text, &tokens, i)?;
                frame.source = token.start;
                let function = punct(end, b'(') && frame.verb != Verb::Insert;
                if let Some(table) = name.filter(|_| !function) {
                    // FROM t, t.items reads a column of t. Only earlier sources
                    // in this block can qualify a column. The alias in
                    // FROM app.audit AS app cannot hide its own schema.
                    let first = &table[0];
                    let column = table.len() > 1
                        && (sources.get(&frame.block).is_some_and(|s| s.contains(first))
                            || aliases
                                .get(&frame.block)
                                .is_some_and(|a| a.contains_key(first)));
                    if table.len() == 1 && !write {
                        sources
                            .entry(frame.block)
                            .or_default()
                            .insert(first.clone());
                    }
                    if !column && (table.len() > 1 || !ctes.holds(first)) {
                        found.push(Found {
                            target: (write
                                && table.len() == 1
                                && matches!(frame.verb, Verb::Update | Verb::Delete))
                            .then_some(frame.block),
                            site: Site {
                                offset: token.start,
                                table,
                                write,
                            },
                        });
                    }
                }
                frame.clause = Clause::After;
                frame.aliased = false;
                frame.run = 0;
                i = end;
            }
            Clause::List => {
                if word == "from"
                    && !(is(i.wrapping_sub(1), "distinct") && !comma_before(&tokens, i))
                {
                    if frame.items == 0 {
                        return None;
                    }
                    upper &= shouted;
                    frame.clause = Clause::Table(false);
                } else if word == "into" {
                    // SELECT ... INTO makes a table or fills a variable.
                    let (_, end) = object(text, &tokens, i + 1)?;
                    i = end;
                    continue;
                } else if matches!(
                    word.as_str(),
                    "where" | "order" | "limit" | "group" | "for" | "offset"
                ) {
                    frame.clause = Clause::Other;
                } else if matches!(word.as_str(), "union" | "intersect" | "except" | "minus") {
                    frame.clause = Clause::Start;
                } else {
                    frame.items += 1;
                }
                i += 1;
            }
            Clause::After | Clause::Condition | Clause::Assignments | Clause::Other => {
                let after = frame.clause == Clause::After;
                let joins = matches!(frame.clause, Clause::After | Clause::Condition);
                i += 1;
                match word.as_str() {
                    "join" | "straight_join" if joins => frame.clause = Clause::Table(false),
                    "from" if frame.clause == Clause::Assignments => {
                        frame.clause = Clause::Table(false)
                    }
                    "using" if after && matches!(frame.verb, Verb::Delete | Verb::Merge) => {
                        frame.clause = Clause::Table(false)
                    }
                    "from" if after && frame.verb == Verb::Delete => {
                        frame.clause = Clause::Table(false)
                    }
                    "on" | "using" if joins => frame.clause = Clause::Condition,
                    "set" if after && frame.verb == Verb::Update => {
                        upper &= shouted;
                        // The one clause an UPDATE needs is there.
                        frame.verb = Verb::Select;
                        frame.clause = Clause::Assignments
                    }
                    // MySQL: INSERT INTO t SET a = 1.
                    "set" if after && frame.verb == Verb::Insert => frame.clause = Clause::Other,
                    "union" | "intersect" | "except" | "minus" => frame.clause = Clause::Start,
                    "select" | "with" if frame.verb == Verb::Insert => {
                        frame.clause = Clause::Start;
                        i -= 1;
                    }
                    "where" | "group" | "order" | "having" | "limit" | "offset" | "fetch"
                    | "for" | "window" | "returning" | "output" | "values" | "default"
                    | "partition" | "overriding" | "when" | "cascade" | "restart" | "continue"
                    | "qualify" | "option" | "settings" | "prewhere"
                        if frame.clause != Clause::Other =>
                    {
                        // `CASE WHEN` belongs to the condition it is in.
                        if word != "when" || after {
                            frame.clause = Clause::Other
                        }
                    }
                    "inner" | "left" | "right" | "full" | "cross" | "natural" | "outer" | "as"
                    | "with" | "use" | "force" | "ignore" | "index" | "key" | "tablesample"
                    | "final" | "indexed" | "by" | "not" | "ordinality"
                        if after =>
                    {
                        if word == "as" {
                            // An alias may follow, whatever it is called.
                            let alias = tokens.get(i)?;
                            if matches!(alias.kind, Kind::Word | Kind::Quoted) {
                                aliases
                                    .entry(frame.block)
                                    .or_default()
                                    .insert(plain(text, alias), frame.source);
                                frame.aliased = true;
                                i += 1;
                            } else if alias.kind != Kind::Hole {
                                return None;
                            }
                        }
                    }
                    _ => match token.kind {
                        Kind::Punct(b',') if joins => frame.clause = Clause::Table(false),
                        Kind::Hole | Kind::Param if after => frame.clause = Clause::Condition,
                        Kind::Punct(b'*') if after => {}
                        Kind::Word | Kind::Quoted if after => {
                            // One bare alias. INSERT takes none.
                            if frame.aliased || !alias(&word) || frame.verb == Verb::Insert {
                                return None;
                            }
                            aliases
                                .entry(frame.block)
                                .or_default()
                                .insert(plain(text, token), frame.source);
                            frame.aliased = true;
                        }
                        _ if after => return None,
                        _ => {}
                    },
                }
            }
            Clause::Skip => {}
        }
    }
    // A string may stop where another continues it, but an UPDATE without
    // SET, or a table followed by nothing readable, is not a statement.
    let root = frames.first()?;
    if verbs == 0 && created.is_empty() || frames.len() == 1 && unfinished(root.clause, root.verb) {
        return None;
    }
    // An UPDATE or DELETE target may name an alias introduced later
    // by a different source in this block. A target can alias itself.
    for f in found {
        if !f
            .target
            .and_then(|block| aliases.get(&block))
            .and_then(|a| a.get(&f.site.table[0]))
            .is_some_and(|&source| source != f.site.offset)
        {
            out.sites.push(f.site);
        }
    }
    out.strong = upper || evidence;
    out.created = created;
    Some(out)
}

/// The table or view a CREATE statement names, `i` being past CREATE.
fn creation(text: &str, tokens: &[Token], mut i: usize) -> Option<Vec<String>> {
    let word = |i: usize| -> Option<String> {
        let t = tokens.get(i).filter(|t| t.kind == Kind::Word)?;
        Some(text[t.start..t.end].to_ascii_lowercase())
    };
    while !matches!(word(i)?.as_str(), "table" | "view") {
        if !matches!(
            word(i)?.as_str(),
            "or" | "replace"
                | "temp"
                | "temporary"
                | "global"
                | "local"
                | "unlogged"
                | "materialized"
                | "virtual"
                | "external"
        ) {
            return None;
        }
        i += 1;
    }
    i += 1;
    while matches!(word(i).as_deref(), Some("if" | "not" | "exists")) {
        i += 1;
    }
    object(text, tokens, i)?.0
}

/// A statement that ends here has no clause its verb needs.
fn unfinished(clause: Clause, verb: Verb) -> bool {
    clause == Clause::After && matches!(verb, Verb::Update | Verb::Merge)
        || clause == Clause::Targets
}

fn comma_before(tokens: &[Token], i: usize) -> bool {
    i >= 2 && tokens[i - 2].kind == Kind::Punct(b',')
}

/// Normalize identifiers once, before comparing aliases, CTEs and table names.
fn plain(text: &str, token: &Token) -> String {
    match token.kind {
        Kind::Quoted if text[token.start..].starts_with('[') => {
            text[token.start + 1..token.end - 1].to_ascii_lowercase()
        }
        Kind::Quoted => text[token.start + 1..token.end - 1].to_owned(),
        _ => text[token.start..token.end].to_ascii_lowercase(),
    }
}

/// The dotted name at token `i` and the token after it. The name is None
/// where part of it is interpolated or touches an interpolated part.
fn object(text: &str, tokens: &[Token], mut i: usize) -> Option<(Option<Vec<String>>, usize)> {
    let mut parts = Vec::new();
    let mut known = i == 0
        || !tokens
            .get(i - 1)
            .zip(tokens.get(i))
            .is_some_and(|(p, t)| p.kind == Kind::Hole && p.end == t.start);
    loop {
        let token = tokens.get(i)?;
        match token.kind {
            Kind::Word => {
                let word = text[token.start..token.end].to_ascii_lowercase();
                if parts.is_empty() && keyword(&word) && !matches!(word.as_str(), "key" | "value") {
                    return None;
                }
                parts.push(word);
            }
            Kind::Quoted => {
                let inner = text.get(token.start + 1..token.end - 1)?;
                known &= !inner.is_empty() && !inner.contains(HOLE) && !inner.contains(['{', '%']);
                parts.push(plain(text, token));
            }
            Kind::Hole | Kind::Param => {
                known = false;
                parts.push(String::new());
            }
            // The default schema of a T-SQL database: `db..users`.
            Kind::Punct(b'.') if !parts.is_empty() => {
                known = false;
                i += 1;
                continue;
            }
            _ => return None,
        }
        i += 1;
        // An interpolated part directly after or before a name extends it.
        while tokens
            .get(i)
            .is_some_and(|t| t.start == tokens[i - 1].end && extends(t.kind, tokens[i - 1].kind))
        {
            known = false;
            i += 1;
        }
        if tokens.get(i).is_some_and(|t| t.kind == Kind::Punct(b'.')) {
            i += 1;
        } else {
            break;
        }
    }
    Some((known.then_some(parts), i))
}

fn extends(next: Kind, previous: Kind) -> bool {
    next == Kind::Hole
        || previous == Kind::Hole && matches!(next, Kind::Word | Kind::Number | Kind::Quoted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tables(text: &str) -> Vec<String> {
        read(text)
            .map(|s| {
                s.sites
                    .iter()
                    .map(|s| format!("{}{}", s.table.join("."), if s.write { "!" } else { "" }))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn keywords_are_sorted() {
        assert!(KEYWORDS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn statements_name_their_tables() {
        for (sql, want) in [
            ("SELECT * FROM users", "users"),
            ("select id from app.Users u where u.id = $1", "app.users"),
            ("SELECT a.x, b.y FROM a JOIN b ON a.id = b.id LEFT OUTER JOIN c USING (id) WHERE 1=1", "a b c"),
            ("SELECT * FROM a, b AS bb, c cc WHERE a.x = bb.y", "a b c"),
            ("SELECT * FROM (SELECT id FROM inner_t) x JOIN y ON true", "inner_t y"),
            ("SELECT (array_agg(p))[1] FROM (SELECT p FROM points) rows GROUP BY 1", "points"),
            ("SELECT * FROM (a JOIN b ON a.i = b.i)", "a b"),
            ("SELECT (SELECT count(*) FROM n) AS c FROM m WHERE EXISTS (SELECT 1 FROM o)", "n m o"),
            ("INSERT INTO users (a, b) VALUES (?, ?) ON CONFLICT (a) DO UPDATE SET b = excluded.b", "users!"),
            ("INSERT INTO users (a) SELECT a FROM old_users", "users! old_users"),
            ("INSERT OR IGNORE INTO t VALUES (1)", "t!"),
            ("REPLACE INTO t VALUES (1)", "t!"),
            ("insert into t set a = 1, b = 'x'", "t!"),
            ("UPDATE users SET a = 1 WHERE id = :id", "users!"),
            ("UPDATE users u SET a = o.a FROM orders o WHERE o.u = u.id", "users! orders"),
            ("UPDATE u SET a = 1 FROM users u", "users"),
            ("DELETE FROM users WHERE id IN (SELECT id FROM gone)", "users! gone"),
            ("DELETE u FROM users u JOIN x ON x.id = u.id", "users! x"),
            ("DELETE FROM a USING b WHERE a.i = b.i", "a! b"),
            ("MERGE INTO t USING s ON (t.i = s.i) WHEN MATCHED THEN UPDATE SET a = 1", "t! s"),
            ("TRUNCATE TABLE users", "users!"),
            ("SELECT 1 FROM a UNION ALL SELECT 2 FROM b ORDER BY 1", "a b"),
            ("SELECT * FROM [dbo].[User] WHERE [Id] = @Id", "dbo.user"),
            ("SELECT * FROM `Work Queue`", "Work Queue"),
            ("SELECT * FROM \"Users\" WHERE \"Id\" = 1", "Users"),
            ("-- name: Get :one\nSELECT id FROM users;\n", "users"),
            ("SELECT * FROM users -- read users", "users"),
            ("SELECT * FROM users --", "users"),
            ("BEGIN; UPDATE a SET x = 1; DELETE FROM b; COMMIT", "a! b!"),
            ("SELECT EXTRACT(epoch FROM created) FROM users FOR UPDATE SKIP LOCKED", "users"),
            ("SELECT a IS DISTINCT FROM b FROM users", "users"),
            ("SELECT id FROM users WHERE a IS NOT DISTINCT FROM other", "users"),
            ("SELECT * FROM users WITH (NOLOCK) WHERE a = 1", "users"),
            ("SELECT CASE WHEN a THEN b ELSE c END AS d FROM users", "users"),
            ("SELECT x::double precision FROM users LIMIT 1 OFFSET 2", "users"),
            ("SELECT a FROM users ORDER BY a, b", "users"),
            ("SELECT id FROM users WHERE id = %s AND n = %(name)s", "users"),
            ("SELECT id FROM users u JOIN ", "users"),
        ] {
            assert_eq!(tables(sql).join(" "), want, "{sql}");
        }
    }

    #[test]
    fn cte_bodies_publish_names_after_the_query_and_not_after_the_column_list() {
        for (query, expected) in [
            ("WITH a(id) AS (VALUES (1)) SELECT * FROM a JOIN books ON true", vec!["books"]),
            ("WITH a AS (TABLE authors), b AS (TABLE a) SELECT * FROM b JOIN books ON true", vec!["authors","books"]),
            ("WITH a AS MATERIALIZED ((SELECT * FROM authors) UNION (SELECT * FROM books)) SELECT * FROM a", vec!["authors","books"]),
            ("WITH a AS (VALUES (1)) SELECT * FROM app.a", vec!["app.a"]),
        ] {
            assert_eq!(tables(query), expected, "{query}");
        }
    }

    #[test]
    fn cte_names_use_the_same_case_rules_as_their_references() {
        for (sql, want) in [
            (r#"WITH "Users" AS (SELECT 1) SELECT * FROM users"#, "users"),
            (r#"WITH users AS (SELECT 1) SELECT * FROM "Users""#, "Users"),
            (r#"WITH USERS AS (SELECT 1) SELECT * FROM "users""#, ""),
            (r#"WITH "Users" AS (SELECT 1) SELECT * FROM "Users""#, ""),
            ("WITH [USERS] AS (SELECT 1) SELECT * FROM users", ""),
            ("WITH `Users` AS (SELECT 1) SELECT * FROM USERS", "users"),
            (
                r#"WITH RECURSIVE "Users" AS (SELECT * FROM users) SELECT * FROM "Users""#,
                "users",
            ),
            (
                r#"WITH RECURSIVE t AS (SELECT * FROM "Users"), USERS AS (SELECT 1) SELECT * FROM t"#,
                "Users",
            ),
            (
                r#"WITH RECURSIVE t AS (SELECT * FROM "Users"), "Users" AS (SELECT 1) SELECT * FROM t"#,
                "",
            ),
            (
                r#"WITH users AS (SELECT 1) SELECT * FROM app.users"#,
                "app.users",
            ),
        ] {
            assert!(read(sql).is_some(), "{sql}");
            assert_eq!(tables(sql).join(" "), want, "{sql}");
        }
    }

    #[test]
    fn with_names_and_aliases_are_not_tables() {
        for (sql, want) in [
            (
                "WITH t AS (SELECT * FROM users) SELECT * FROM t JOIN u ON true",
                "users u",
            ),
            (
                "WITH t (a) AS (SELECT 1), v AS (SELECT * FROM t) SELECT * FROM v",
                "",
            ),
            (
                "WITH RECURSIVE t AS (SELECT 1 UNION ALL SELECT * FROM t) SELECT * FROM t",
                "",
            ),
            (
                "WITH RECURSIVE q AS (SELECT * FROM users JOIN u ON true), Users AS (SELECT 1 AS id) SELECT * FROM q",
                "u",
            ),
            (
                "SELECT * FROM users WHERE id IN (WITH RECURSIVE q AS (SELECT 1), users AS (SELECT 1) SELECT * FROM q)",
                "users",
            ),
            // A plain WITH query can read the table it hides.
            (
                "WITH users AS (SELECT * FROM users) SELECT * FROM users",
                "users",
            ),
            (
                "SELECT * FROM (WITH t AS (SELECT 1) SELECT * FROM t) x JOIN t ON true",
                "t",
            ),
            (
                "WITH t AS (DELETE FROM a RETURNING *) INSERT INTO b SELECT * FROM t",
                "a! b!",
            ),
            ("SELECT * FROM users orders", "users"),
            ("SELECT * FROM unnest($1) AS users", ""),
            ("SELECT * FROM generate_series(1, 2) users", ""),
            ("SELECT * FROM t, t.items", "t"),
            ("SELECT * FROM app.audit AS app", "app.audit"),
            ("SELECT * FROM app.audit app, app.items", "app.audit"),
            ("SELECT * FROM users AS app, app.items", "users"),
            ("SELECT * FROM users AS [APP], [app].[items]", "users"),
            ("SELECT * FROM app.audit JOIN users AS app ON true", "app.audit users"),
            ("SELECT * FROM users app UNION SELECT * FROM app.audit", "users app.audit"),
            ("SELECT * FROM (SELECT * FROM users app) q JOIN app.audit ON true", "users app.audit"),
            ("SELECT * FROM users app; SELECT * FROM app.audit", "users app.audit"),
            ("UPDATE app.audit AS app SET id = 3", "app.audit!"),
            ("UPDATE users AS users SET id = 1", "users!"),
            ("UPDATE users USERS SET id = 1", "users!"),
            ("DELETE FROM users AS users WHERE id = 1", "users!"),
            ("DELETE FROM users users WHERE id = 1", "users!"),
            ("UPDATE users SET id = 1 FROM accounts AS users", "accounts"),
            ("DELETE FROM users FROM accounts users", "accounts"),
            ("UPDATE users AS users SET id = (SELECT id FROM accounts users)", "users! accounts"),
            ("UPDATE u SET id = (SELECT id FROM users u)", "u! users"),
            ("DELETE FROM u FROM users AS u", "users"),
        ] {
            assert_eq!(tables(sql).join(" "), want, "{sql}");
        }
    }

    #[test]
    fn prose_and_malformed_text_name_nothing() {
        for text in [
            "Select products from orders to ship",
            "Select a file from users.",
            "Update users about the change",
            "update users",
            "Delete from users: failed",
            "insert users into groups",
            "Insert into orders the new rows",
            "with users from orders",
            "SELECT * FROM users 12",
            "SELECT * FROM users don't",
            "SELECT \\* FROM users",
            "SELECT FROM users",
            "FROM users",
            "selected from users",
            "",
            "SELECT * FROM users)",
        ] {
            assert_eq!(read(text).map(|s| s.sites), None, "{text}");
        }
    }

    #[test]
    fn interpolated_names_are_unknown() {
        for (text, want) in [
            ("SELECT * FROM \u{1}", ""),
            ("SELECT * FROM \u{1}users", ""),
            ("SELECT * FROM users\u{1}", ""),
            ("SELECT * FROM users_\u{1} JOIN a ON true", "a"),
            ("SELECT * FROM \u{1}.users", ""),
            ("SELECT * FROM users.\u{1}", ""),
            ("SELECT * FROM %s_users", ""),
            ("SELECT * FROM {schema}.users", ""),
            ("SELECT * FROM \"%s\"", ""),
            ("SELECT \u{1} FROM users WHERE a = \u{1}", "users"),
            ("SELECT * FROM users \u{1} ORDER BY 1", "users"),
            ("UPDATE users SET \u{1}", "users!"),
            (
                "insert into users (a) values ({{a::uuid}}, {{b}})",
                "users!",
            ),
            ("select a from {{t}} where a = 1", ""),
        ] {
            assert_eq!(tables(text).join(" "), want, "{text}");
        }
    }

    #[test]
    fn spelling_separates_statements_from_sentences() {
        let strong = |text: &str| read(text).is_some_and(|s| s.strong);
        assert!(strong("SELECT id FROM users"));
        assert!(strong("select * from users"));
        assert!(strong("select id from users where id = 1"));
        assert!(strong("select count(id) from users"));
        assert!(!strong("select file from users"));
        assert!(!strong("Select a file from users"));
        assert!(!strong("delete from users"));
        assert!(!strong("delete from users where the thing is not wanted"));
        assert!(!strong("delete the entry from users"));
        assert!(!strong("select a file from the list"));
        assert!(!strong("Delete from users"));
    }

    #[test]
    fn hostile_statements_stay_linear() {
        let started = std::time::Instant::now();
        let nested = format!(
            "SELECT * FROM {}SELECT 1 FROM users{}",
            "(".repeat(300_000),
            ")".repeat(300_000)
        );
        assert_eq!(tables(&nested), ["users"]);
        let wide = format!(
            "SELECT * FROM users WHERE id IN (1{})",
            ", 1".repeat(500_000)
        );
        assert_eq!(tables(&wide), ["users"]);
        let open = format!("SELECT {}", "$a".repeat(200_000));
        assert!(tables(&open).is_empty());
        assert!(started.elapsed().as_secs() < 5);
    }
}
