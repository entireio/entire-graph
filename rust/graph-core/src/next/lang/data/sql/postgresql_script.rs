//! The statements of a PostgreSQL script, after gram.y. Every function here
//! takes plain text and keeps its offsets.
use super::blank;
use super::grammar::{class, Grammar, Terminal};
use super::statements::{
    collect, declare, dollar, mismatch, own, read, tables, terminals, unless_exists, Declared,
    Flavor, Lexeme, Reference, Script, TableUse, Use,
};
use std::ops::Range;
use std::sync::LazyLock;

const FLAVOR: Flavor = Flavor::Postgres;

static GRAMMAR: LazyLock<Grammar> =
    LazyLock::new(|| Grammar::new(include_str!("postgresql.grammar")));

const QUERIES: &[&str] = &[
    "select", "with", "values", "table", "insert", "update", "delete", "merge",
];

/// Where a statement is not PostgreSQL, if it is not.
pub(super) fn fault(s: &Script, mut range: Range<usize>) -> Option<usize> {
    // A variable in front can be empty, EXPLAIN or a whole statement.
    while s.kind(range.start) == Some(Lexeme::Variable) && !range.is_empty() {
        range.start += 1;
    }
    if range.is_empty() {
        return None;
    }
    // `a:: :b` casts to the type that a variable holds, which psql accepts. But
    // nobody leaves a blank there, unless a colon is there twice.
    let doubled = range.clone().skip(1).find(|&i| {
        let cast = s.tokens[i - 1];
        s.kind(i) == Some(Lexeme::Variable)
            && s.text(i - 1) == b"::"
            && cast.end < s.tokens[i].start
    });
    if let Some(i) = doubled {
        return Some(s.tokens[i].start);
    }
    let tokens = terminals(s, &GRAMMAR, range.clone());
    mismatch(s, &GRAMMAR, "statement", tokens).or_else(|| {
        let routine = s.leads(range.clone(), &["create", "function"])
            || s.leads(range.clone(), &["create", "procedure"]);
        // Only the catalog code of PostgreSQL asks for a body.
        let bodiless = routine
            && !range.clone().any(|i| {
                s.is(i, "as") && matches!(s.kind(i + 1), Some(Lexeme::Text | Lexeme::Variable))
                    || s.is(i, "return")
                    || s.is(i, "atomic")
            });
        if bodiless {
            return Some(s.tokens[range.end - 1].start);
        }
        let (at, procedural) = body(s, range)?;
        if s.continues(at + 1) {
            return None;
        }
        let (text, offset) = literal(s, at)?;
        let inner = read(&text, FLAVOR, None);
        let rule = if procedural {
            "pl_function"
        } else {
            "sql_body"
        };
        let mut tokens = terminals(&inner, &GRAMMAR, 0..inner.tokens.len());
        if procedural {
            hide_targets(&inner, &mut tokens);
        }
        mismatch(&inner, &GRAMMAR, rule, tokens).map(|at| at + offset)
    })
}

// PL/pgSQL takes INTO and its targets out before it parses a statement.
fn hide_targets(s: &Script, tokens: &mut Vec<(Terminal, usize)>) {
    let names = class::IDENT | class::UNRESERVED | class::COLUMN | class::PARAM;
    let mut hidden = Vec::new();
    for (n, (_, i)) in tokens.iter().enumerate() {
        if !s.is(*i, "into") || *i == 0 || s.any(i - 1, &["insert", "merge"]) {
            continue;
        }
        let start = tokens[..n].iter().rposition(|(_, i)| {
            s.kind(*i) == Some(Lexeme::Semicolon) || s.any(*i, &["then", "loop", "else", "begin"])
        });
        let verb = start.map_or(0, |p| p + 1);
        if s.any(tokens[verb].1, &["fetch", "import"]) {
            continue;
        }
        let mut at = n + 1 + usize::from(s.is(i + 1, "strict"));
        let mut end = None;
        while tokens.get(at).is_some_and(|(t, _)| t.class & names != 0) {
            at += 1;
            while let Some((_, i)) = tokens.get(at) {
                at = match s.kind(*i) {
                    Some(Lexeme::Dot) => at + 2,
                    Some(Lexeme::OpenBracket) => s.past(*i, s.tokens.len()),
                    _ => break,
                };
            }
            end = Some(at);
            if tokens
                .get(at)
                .is_none_or(|(_, i)| s.kind(*i) != Some(Lexeme::Comma))
            {
                break;
            }
            at += 1;
        }
        hidden.extend(end.map(|end| n..end));
    }
    for range in hidden.into_iter().rev() {
        tokens.drain(range.start..range.end.min(tokens.len()));
    }
}

/// What one statement declares, itself and in the SQL that it holds.
pub(super) fn declared(s: &Script, range: Range<usize>, out: &mut Vec<Declared>) {
    direct(s, range.clone(), out);
    nested(s, range, false, out);
}

fn direct(s: &Script, mut range: Range<usize>, out: &mut Vec<Declared>) {
    while s.kind(range.start) == Some(Lexeme::Variable) && !range.is_empty() {
        range.start += 1;
    }
    let first = range.start;
    if range.is_empty() {
    } else if s.any(first, QUERIES) || s.kind(first) == Some(Lexeme::Open) {
        into(s, range, out);
    } else if s.is(first, "create") {
        create(s, range, out);
    } else if s.any(first, &["explain", "prepare"]) {
        // The query or nested statement starts at depth zero.
        let mut i = first + 1;
        while i < range.end {
            if s.any(i, QUERIES) || s.is(i, "create") {
                return direct(s, i..range.end, out);
            }
            i = s.past(i, range.end).max(i + 1);
        }
    }
}

// SELECT ... INTO creates a table.
fn into(s: &Script, range: Range<usize>, out: &mut Vec<Declared>) {
    if !s.any(range.start, &["select", "with"]) {
        return;
    }
    let mut depth = 0usize;
    for i in range.clone() {
        match s.kind(i) {
            Some(Lexeme::Open | Lexeme::OpenBracket) => depth += 1,
            Some(Lexeme::Close | Lexeme::CloseBracket) => depth = depth.saturating_sub(1),
            // A later INTO follows INSERT or MERGE.
            _ if depth == 0
                && s.any(i, &["insert", "merge", "update", "delete", "from"])
                && s.kind(i - 1) != Some(Lexeme::Dot) =>
            {
                return
            }
            _ if depth == 0 && s.is(i, "into") => {
                let mut at = i + 1;
                while s.any(
                    at,
                    &["temporary", "temp", "local", "global", "unlogged", "table"],
                ) {
                    at += 1;
                }
                declare(s, "table", at, range.clone(), out);
                return;
            }
            _ => {}
        }
    }
}

fn create(s: &Script, range: Range<usize>, out: &mut Vec<Declared>) {
    let end = range.end;
    let mut at = range.start + 1;
    while s.any(
        at,
        &[
            "or",
            "replace",
            "global",
            "local",
            "temp",
            "temporary",
            "unlogged",
            "recursive",
            "constraint",
            "unique",
            "materialized",
        ],
    ) || s.kind(at) == Some(Lexeme::Variable)
    {
        at += 1;
    }
    let named = |at| unless_exists(s, at);
    if s.any(at, &["foreign", "event"]) && s.any(at + 1, &["table", "trigger"]) {
        at += 1;
    }
    if s.is(at, "table") {
        declare(s, "table", named(at + 1), range, out);
    } else if s.is(at, "view") {
        declare(s, "view", named(at + 1), range, out);
    } else if s.is(at, "index") {
        let name = named(at + 1 + usize::from(s.is(at + 1, "concurrently")));
        if s.is(name, "on") {
            // An index without a name is listed under its table.
            declare(
                s,
                "index",
                name + 1 + usize::from(s.is(name + 1, "only")),
                range,
                out,
            );
        } else {
            declare(s, "index", name, range, out);
        }
    } else if s.is(at, "trigger") {
        declare(s, "trigger", at + 1, range, out);
    } else if s.any(at, &["function", "procedure", "aggregate"]) {
        let header = long_header(s, range.clone());
        let known = out.len();
        declare(s, "function", at + 1, range, out);
        out.iter_mut().skip(known).for_each(|d| d.header = header);
    } else if s.is(at, "policy") {
        declare(s, "policy", at + 1, range, out);
    } else if s.is(at, "schema") {
        // Its elements are statements without a separator.
        let starts: Vec<_> = (at + 1..end)
            .filter(|i| s.any(*i, &["create", "grant"]) && s.kind(i - 1) != Some(Lexeme::Dot))
            .collect();
        let head = starts.first().copied().unwrap_or(end);
        let schema = s.name(named(at + 1), head).map(|(name, _)| s.part(name[0]));
        let inside = out.len();
        for (n, start) in starts.iter().enumerate() {
            let stop = starts.get(n + 1).copied().unwrap_or(end);
            direct(s, *start..stop, out);
        }
        // Without a name the schema is called like its owner.
        for d in out.iter_mut().skip(inside) {
            let bare = matches!(d.kind, "table" | "view") && !d.name.contains('.');
            if let Some(schema) = schema
                .as_ref()
                .filter(|s| bare && !s.eq_ignore_ascii_case("authorization"))
            {
                d.name = format!("{schema}.{}", d.name);
            }
        }
    }
}

// The signature of a routine is its whole header if it is in C or has a body
// that is no string, and also if the string is empty or has a quoted quote.
// For the others it is the first line. The rules that the undetermined dialect
// uses make the same difference. A body on the first line that is no string
// stays in the signature, as in every other dialect.
fn long_header(s: &Script, range: Range<usize>) -> Option<usize> {
    let mut depth = 0usize;
    let at = range.clone().find(|i| {
        match s.kind(*i) {
            Some(Lexeme::Open) => depth += 1,
            Some(Lexeme::Close) => depth = depth.saturating_sub(1),
            _ => {}
        }
        let body = || matches!(s.kind(i + 1), Some(Lexeme::Text | Lexeme::Variable));
        depth == 0
            && (s.is(*i, "return")
                || s.is(*i, "begin") && s.is(i + 1, "atomic")
                || s.is(*i, "as") && body())
    })?;
    if !s.is(at, "as") {
        let header = &s.src[s.tokens[range.start].start..s.tokens[at].start];
        return header.contains(&b'\n').then(|| s.tokens[at - 1].end);
    }
    let plain = |i: usize| {
        let text = s.text(i);
        text.len() > 2 && text[0] == b'\'' && !text[1..text.len() - 1].contains(&b'\'')
    };
    let long = if s.kind(at + 1) == Some(Lexeme::Variable) {
        true
    } else if s.kind(at + 2) == Some(Lexeme::Comma) {
        !plain(at + 1) || !plain(at + 3)
    } else {
        s.text(at + 1)[0] != b'$' && !plain(at + 1)
    };
    long.then(|| s.tokens[at - 1].end)
}

/// The literal at token `at` as text of the same length, and its offset.
/// Delimiters are left out, and a doubled quote becomes a space and a quote.
fn literal(s: &Script, at: usize) -> Option<(Vec<u8>, usize)> {
    let token = s.tokens.get(at).filter(|t| t.kind == Lexeme::Text)?;
    let text = &s.src[token.start..token.end];
    if let Some((tag, _)) = dollar(text, 0) {
        return Some((text.get(tag..text.len() - tag)?.to_vec(), token.start + tag));
    }
    let open = text.iter().position(|c| *c == b'\'')? + 1;
    let mut inner = text.get(open..text.len() - 1)?.to_vec();
    let escapes = matches!(text[0], b'e' | b'E');
    let mut i = 0;
    while i + 1 < inner.len() {
        match (inner[i], inner[i + 1]) {
            (b'\'', b'\'') => inner[i] = b' ',
            (b'\\', b'n' | b'r' | b't') if escapes => inner[i..i + 2].fill(b' '),
            (b'\\', _) if escapes => inner[i] = b' ',
            _ => {
                i += 1;
                continue;
            }
        }
        i += 2;
    }
    Some((inner, token.start + open))
}

/// The token of a body in SQL or PL/pgSQL: a DO block's or a routine's. Also
/// whether it is PL/pgSQL.
fn body(s: &Script, range: Range<usize>) -> Option<(usize, bool)> {
    let block = s.is(range.start, "do");
    if !block
        && !s.leads(range.clone(), &["create", "function"])
        && !s.leads(range.clone(), &["create", "procedure"])
    {
        return None;
    }
    let mut found = None;
    let mut language = block.then(|| "plpgsql".to_owned());
    for i in range.start + 1..range.end {
        if s.is(i, "language") {
            language = Some(s.part(i + 1).to_ascii_lowercase());
        } else if s.kind(i) == Some(Lexeme::Text)
            && found.is_none()
            && (s.is(i - 1, "as") || block && !s.is(i - 1, "language"))
        {
            found = Some(i);
        }
    }
    let procedural = match language.as_deref() {
        Some("sql") => false,
        Some("plpgsql") => true,
        _ => return None,
    };
    found.map(|at| (at, procedural))
}

/// SQL inside one statement, and its offset.
struct Inner {
    text: Vec<u8>,
    offset: usize,
    /// It runs when the script does, so its static DDL is a declaration. In
    /// other places only routines and policies are.
    runs: bool,
}

/// The bodies and strings of a statement that hold SQL. `block` is set inside
/// of a DO block, where EXECUTE runs a dollar quoted string. Any other string
/// counts when all of it is valid and it has a routine or policy: extensions
/// send such text to their workers.
fn inner(s: &Script, range: Range<usize>, block: bool) -> Vec<Inner> {
    let body = body(s, range.clone()).map(|b| b.0);
    let run = s.is(range.start, "do");
    let create = |text: &[u8]| {
        text.windows(7)
            .any(|w| w[..6].eq_ignore_ascii_case(b"create") && w[6].is_ascii_whitespace())
    };
    let mut out = Vec::new();
    for i in range {
        if s.kind(i) != Some(Lexeme::Text) || Some(i) != body && !create(s.text(i)) {
            continue;
        }
        let Some((text, offset)) = literal(s, i) else {
            continue;
        };
        let mut runs = run;
        if Some(i) != body {
            runs = block && s.text(i)[0] == b'$' && i > 0 && s.is(i - 1, "execute");
            let code = read(&text, FLAVOR, None);
            let ranges = || code.statements.iter().map(|s| s.range.clone());
            let declares = |r: Range<usize>| {
                runs || code.routine(r.clone()) || code.leads(r, &["create", "policy"])
            };
            if s.continues(i + 1)
                || !ranges().any(declares)
                || !ranges().all(|r| fault(&code, r).is_none())
            {
                continue;
            }
        }
        out.push(Inner { text, offset, runs });
    }
    out
}

fn nested(s: &Script, range: Range<usize>, block: bool, out: &mut Vec<Declared>) {
    for part in inner(s, range, block) {
        let code = read(&part.text, FLAVOR, None);
        let mut found = Vec::new();
        for range in code.statements.iter().map(|s| s.range.clone()) {
            // A statement can follow any number of block openers.
            let start = range.clone().find(|i| {
                code.is(*i, "create")
                    && (*i == range.start || code.any(i - 1, &["begin", "then", "else", "loop"]))
            });
            if let Some(start) = start {
                direct(&code, start..range.end, &mut found);
            }
            nested(
                &code,
                start.unwrap_or(range.start)..range.end,
                part.runs,
                &mut found,
            );
        }
        found.retain(|d| part.runs || matches!(d.kind, "function" | "policy"));
        out.extend(found.into_iter().map(|mut d| {
            d.range = d.range.start + part.offset..d.range.end + part.offset;
            d.header = d.header.map(|h| h + part.offset);
            d
        }));
    }
}

/// Every table or view that the script names as a dependency, by offset.
/// `src` is the file as written.
pub(super) fn references(src: &[u8]) -> Vec<Reference> {
    let s = read(src, FLAVOR, Some(fault));
    let mut out = Vec::new();
    for range in s.statements.iter().map(|s| &s.range) {
        uses(&s, range.clone(), 0, false, &mut out);
    }
    out.sort_by_key(|r| r.offset);
    own(&s, declared, &mut out);
    out
}

fn uses(s: &Script, range: Range<usize>, offset: usize, block: bool, out: &mut Vec<Reference>) {
    let mut found = Vec::new();
    if s.is(range.start, "create") {
        header(s, range.clone(), &mut found);
    }
    row_types(s, range.clone(), &mut found);
    if s.leads(range.clone(), &["alter", "table"]) {
        partitions(s, range.clone(), &mut found);
    }
    if !s.any(range.start, &["grant", "revoke", "comment", "drop"]) {
        tables(s, range.clone(), &mut found);
    }
    collect(s, found, offset, out);
    for part in inner(s, range, block) {
        let code = read(&part.text, FLAVOR, None);
        for statement in &code.statements {
            let range = statement.range.clone();
            uses(&code, range, offset + part.offset, part.runs, out);
        }
    }
}

fn add(uses: &mut Vec<TableUse>, how: Use, name: Option<(Vec<usize>, usize)>) {
    if let Some((name, _)) = name {
        uses.push(TableUse {
            how,
            name,
            alter: None,
        });
    }
}

// The types of `pg_catalog`, which PostgreSQL searches before any other schema.
// So none of these names, without a schema, is the row type of a table.
const TYPES: &[&str] = &[
    "aclitem",
    "any",
    "anyarray",
    "anycompatible",
    "anycompatiblearray",
    "anycompatiblemultirange",
    "anycompatiblenonarray",
    "anycompatiblerange",
    "anyelement",
    "anyenum",
    "anymultirange",
    "anynonarray",
    "anyrange",
    "bigint",
    "bigserial",
    "bit",
    "bool",
    "boolean",
    "box",
    "bpchar",
    "bytea",
    "char",
    "character",
    "cid",
    "cidr",
    "circle",
    "cstring",
    "date",
    "datemultirange",
    "daterange",
    "dec",
    "decimal",
    "double",
    "event_trigger",
    "fdw_handler",
    "float",
    "float4",
    "float8",
    "index_am_handler",
    "inet",
    "int",
    "int2",
    "int2vector",
    "int4",
    "int4multirange",
    "int4range",
    "int8",
    "int8multirange",
    "int8range",
    "integer",
    "internal",
    "interval",
    "json",
    "jsonb",
    "jsonpath",
    "language_handler",
    "line",
    "lseg",
    "macaddr",
    "macaddr8",
    "money",
    "name",
    "national",
    "nchar",
    "numeric",
    "nummultirange",
    "numrange",
    "oid",
    "oidvector",
    "path",
    "pg_lsn",
    "pg_snapshot",
    "point",
    "polygon",
    "real",
    "record",
    "refcursor",
    "regclass",
    "regcollation",
    "regconfig",
    "regdictionary",
    "regnamespace",
    "regoper",
    "regoperator",
    "regproc",
    "regprocedure",
    "regrole",
    "regtype",
    "smallint",
    "table_am_handler",
    "text",
    "tid",
    "time",
    "timestamp",
    "timestamptz",
    "timetz",
    "trigger",
    "tsm_handler",
    "tsmultirange",
    "tsquery",
    "tsrange",
    "tstzmultirange",
    "tstzrange",
    "tsvector",
    "txid_snapshot",
    "unknown",
    "uuid",
    "varbit",
    "varchar",
    "void",
    "xid",
    "xid8",
    "xml",
];

// Whether a name, given by its tokens, is that of a built-in type.
fn built_in(s: &Script, name: &[usize]) -> bool {
    let &[at] = name else {
        return false;
    };
    // The last words of `double precision` and `time with time zone`.
    let rest = at > 0
        && (s.is(at, "precision") && s.is(at - 1, "double")
            || s.is(at, "varying") && s.any(at - 1, &["bit", "char", "character", "nchar"])
            || at > 1
                && s.is(at, "zone")
                && s.is(at - 1, "time")
                && s.any(at - 2, &["with", "without"]));
    rest || s.any(at, TYPES)
}

// What a declaration's header depends on, apart from its queries.
fn header(s: &Script, range: Range<usize>, uses: &mut Vec<TableUse>) {
    let end = range.end;
    let trigger = s.leads(range.clone(), &["create", "trigger"])
        || s.leads(range.clone(), &["create", "constraint", "trigger"]);
    if trigger {
        if let Some(on) = range.clone().find(|i| s.is(*i, "on")) {
            add(uses, Use::Trigger, s.name(on + 1, end));
        }
        // A constraint trigger can name the referenced table.
        if let Some(from) = range
            .clone()
            .find(|i| s.is(*i, "from") && !s.is(i - 1, "distinct"))
        {
            if s.is(range.start + 1, "constraint") {
                add(uses, Use::Read, s.name(from + 1, end));
            }
        }
        return;
    }
    let routine = s.leads(range.clone(), &["create", "function"])
        || s.leads(range.clone(), &["create", "procedure"]);
    if routine {
        let Some(open) = range.clone().find(|i| s.kind(*i) == Some(Lexeme::Open)) else {
            return;
        };
        let close = s.past(open, end);
        // The type is the last name of an argument before its default.
        let mut at = open + 1;
        let mut last = None;
        let mut default = false;
        while at < close {
            match s.kind(at) {
                Some(Lexeme::Comma) | Some(Lexeme::Close) => {
                    add(uses, Use::Read, last.take());
                    default = false;
                }
                Some(Lexeme::Open) => at = s.past(at, close) - 1,
                Some(Lexeme::Operator) => default = true,
                Some(Lexeme::Word) if s.is(at, "default") => default = true,
                _ if !default => {
                    if let Some(name) = s.name(at, close) {
                        at = name.1 - 1;
                        // `row_types` has the table of `table.column%TYPE`.
                        last = Some(name).filter(|n| s.text(n.1) != b"%" && !built_in(s, &n.0));
                    }
                }
                _ => {}
            }
            at += 1;
        }
        if s.is(close, "returns") {
            let name = s.name(close + 1 + usize::from(s.is(close + 1, "setof")), end);
            let row = name.filter(|n| s.text(n.1) != b"%" && !built_in(s, &n.0));
            add(uses, Use::Read, row);
        }
        return;
    }
    let owned = s.leads(range.clone(), &["create", "index"])
        || s.leads(range.clone(), &["create", "policy"]);
    if owned {
        if let Some(on) = range.clone().find(|i| s.is(*i, "on")) {
            let at = on + 1 + usize::from(s.is(on + 1, "only"));
            add(uses, Use::Read, s.name(at, end));
        }
        return;
    }
    for i in range.clone() {
        if s.is(i, "partition") && s.is(i + 1, "of") {
            add(uses, Use::Read, s.name(i + 2, end));
        } else if s.is(i, "inherits") && s.kind(i + 1) == Some(Lexeme::Open) {
            let mut at = i + 2;
            while let Some((name, after)) = s.name(at, end) {
                add(uses, Use::Read, Some((name, after)));
                if s.kind(after) != Some(Lexeme::Comma) {
                    break;
                }
                at = after + 1;
            }
        }
    }
}

// ATTACH PARTITION and INHERIT make the child depend on its parent.
fn partitions(s: &Script, range: Range<usize>, uses: &mut Vec<TableUse>) {
    let mut at = range.start + 2;
    at += if s.is(at, "if") { 2 } else { 0 };
    at += usize::from(s.is(at, "only"));
    let Some((table, _)) = s.name(at, range.end) else {
        return;
    };
    for i in range.clone() {
        let (attach, inherit) = (
            s.is(i, "attach") && s.is(i + 1, "partition"),
            s.is(i, "inherit"),
        );
        let Some((other, _)) = s
            .name(i + 1 + usize::from(attach), range.end)
            .filter(|_| attach || inherit)
        else {
            continue;
        };
        let (child, parent) = if attach {
            (other, table.clone())
        } else {
            (table.clone(), other)
        };
        uses.push(TableUse {
            how: Use::Read,
            name: parent,
            alter: Some(child),
        });
    }
}

// The table of `name%ROWTYPE` and of `name.column%TYPE`.
fn row_types(s: &Script, range: Range<usize>, uses: &mut Vec<TableUse>) {
    for i in range.clone() {
        if s.any(i, &["rowtype", "type"]) && i > range.start + 1 && s.text(i - 1) == b"%" {
            let mut at = i - 2;
            while at > range.start + 1 && s.kind(at - 1) == Some(Lexeme::Dot) {
                at -= 2;
            }
            let Some((mut name, after)) = s.name(at, range.end) else {
                continue;
            };
            if s.is(i, "type") {
                // Without a table before it this is a variable.
                name.pop();
            }
            if !name.is_empty() {
                add(uses, Use::Read, Some((name, after)));
            }
        }
    }
}

/// The text in which calls are looked for, with the same length as `src`.
/// Comments, client lines and literals are blank, except for the bodies of
/// routines. So are the parentheses that follow a name without calling it.
pub(super) fn calls(src: &str) -> String {
    let mut out = src.as_bytes().to_vec();
    visible(&mut out, true, false);
    String::from_utf8(out).unwrap_or_else(|_| src.to_owned())
}

fn visible(text: &mut [u8], script: bool, block: bool) {
    let src = text.to_vec();
    let s = read(&src, FLAVOR, script.then_some(fault));
    blank(text);
    for t in &s.tokens {
        if !matches!(t.kind, Lexeme::Text | Lexeme::Bad | Lexeme::Variable) {
            text[t.start..t.end].copy_from_slice(&src[t.start..t.end]);
        }
    }
    for range in s.statements.iter().map(|s| &s.range) {
        for mut part in inner(&s, range.clone(), block) {
            visible(&mut part.text, false, part.runs);
            text[part.offset..part.offset + part.text.len()].copy_from_slice(&part.text);
        }
        // These name a routine with its argument types.
        if s.any(
            range.start,
            &["alter", "comment", "drop", "grant", "revoke", "security"],
        ) {
            hide_signatures(&s, range.clone(), text);
        }
        let keys: &[&str] = if s.leads(range.clone(), &["create", "aggregate"]) {
            TRANSITIONS
        } else if s.leads(range.clone(), &["create", "operator"]) {
            &["function", "procedure"]
        } else {
            &[]
        };
        for i in range.clone() {
            if s.text(i) == b"=" && i > range.start && s.any(i - 1, keys) {
                // The value is a name alone. Give it the shape of a call.
                if let Some((_, after)) = s.name(i + 1, range.end) {
                    if matches!(s.kind(after), Some(Lexeme::Comma | Lexeme::Close)) {
                        text[s.tokens[after].start] = b'(';
                    }
                }
            }
        }
        let mut uses = Vec::new();
        tables(&s, range.clone(), &mut uses);
        for name in uses.iter().filter_map(|u| u.name.last()) {
            if s.kind(name + 1) == Some(Lexeme::Open) {
                text[s.tokens[name + 1].start] = b' ';
            }
        }
    }
}

// The options of an aggregate that name a function.
const TRANSITIONS: &[&str] = &[
    "sfunc",
    "finalfunc",
    "combinefunc",
    "serialfunc",
    "deserialfunc",
    "msfunc",
    "minvfunc",
    "mfinalfunc",
    "sfunc1",
];

fn hide_signatures(s: &Script, range: Range<usize>, text: &mut [u8]) {
    for i in range.clone() {
        if !s.any(
            i,
            &[
                "function",
                "functions",
                "procedure",
                "procedures",
                "routine",
                "routines",
                "aggregate",
            ],
        ) {
            continue;
        }
        let mut at = i + 1 + if s.is(i + 1, "if") { 2 } else { 0 };
        while let Some((_, after)) = s.name(at, range.end) {
            let mut next = after;
            if s.kind(after) == Some(Lexeme::Open) {
                text[s.tokens[after].start] = b' ';
                next = s.past(after, range.end);
            }
            if s.kind(next) != Some(Lexeme::Comma) {
                break;
            }
            at = next + 1;
        }
    }
}
