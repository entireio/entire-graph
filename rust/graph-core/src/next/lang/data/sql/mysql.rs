//! MySQL and MariaDB. The client splits a file into statements before the
//! server sees any of them, so the lexer does the same: it follows
//! `DELIMITER`, versioned comments, backslash escapes and `sql_mode`. Each
//! statement is then read by the rules of both servers in `mysql.rules`. The
//! shared grammar sees just the tables, the indexes and a mark for every
//! error. `notes/sql-mysql.md` lists what is covered.
use super::dialects::Pipeline;
use super::*;
use std::collections::HashSet;
use std::ops::Range;
use syntax::{nesting, Event, Mark};

#[path = "mysql_syntax.rs"]
mod syntax;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Flavor {
    MySql,
    /// Adds `OR REPLACE`, sequences, `RETURNING`, `/*M! */` comments and the
    /// packages.
    MariaDb,
}

pub(super) const MYSQL: Pipeline = Pipeline {
    base: &BaseRules {
        // Everything that the reader needs is in the source.
        inline_data: |_, masked| blank(masked),
        routines: |view| project(view, Flavor::MySql),
        calls: shared::calls,
    },
    guesses: &[],
    clauses: &[],
};

pub(super) const MARIADB: Pipeline = Pipeline {
    base: &BaseRules {
        inline_data: |_, masked| blank(masked),
        routines: |view| project(view, Flavor::MariaDb),
        calls: shared::calls,
    },
    guesses: &[],
    clauses: &[],
};

pub(super) const MYSQL_RULES: SqlRules = SqlRules {
    scan: Some(|src, mask| scan(src, mask, Flavor::MySql)),
    tables: Some(|src| sites(src, Flavor::MySql)),
    declared_name: Some(|text, name| declared_name(text, name, Flavor::MySql)),
    ..SqlRules::DEFAULT
};

pub(super) const MARIADB_RULES: SqlRules = SqlRules {
    scan: Some(|src, mask| scan(src, mask, Flavor::MariaDb)),
    tables: Some(|src| sites(src, Flavor::MariaDb)),
    declared_name: Some(|text, name| declared_name(text, name, Flavor::MariaDb)),
    ..SqlRules::DEFAULT
};

/// Leave the tables and indexes to the grammar and declare the rest.
fn project(view: &mut BaseView, flavor: Flavor) {
    let mut graph = graph(view.src, flavor);
    if std::str::from_utf8(&graph.text).is_err() {
        // A name in another encoding. The symbol takes it from the source.
        let bytes = graph.text.iter_mut();
        bytes.filter(|b| !b.is_ascii()).for_each(|b| *b = b'_');
    }
    view.masked.copy_from_slice(&graph.text);
    graph.declarations.sort_by_key(|d| d.start);
    let (mut cursor, mut line) = (0, 1);
    for d in graph.declarations {
        line += newlines(&view.src[cursor..d.start]);
        cursor = d.start;
        let mut e = entity_at(view.src, d.start, d.end, line, d.kind, d.name);
        if let Some(header) = d.header {
            shared::sign_header(&mut e, view.src, header);
        }
        view.declarations.push(e);
    }
}

/// Every table that a file names, with what it does to it.
fn sites(src: &[u8], flavor: Flavor) -> TableSites {
    TableSites {
        sites: graph(src, flavor).sites,
        ..TableSites::default()
    }
}

fn newlines(text: &[u8]) -> usize {
    text.iter().filter(|b| **b == b'\n').count()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Word,
    /// A name in backticks, or in double quotes under `ANSI_QUOTES`.
    Quoted,
    Text,
    Number,
    /// `@name` or `@@scope.name`.
    Variable,
    Symbol,
}

#[derive(Clone, Copy, Debug)]
struct Token {
    start: usize,
    end: usize,
    kind: Kind,
    /// Its number in the rules, or zero. A word after a dot is just a name.
    id: u16,
    reserved: bool,
}

const OPERATORS: [&[u8]; 13] = [
    b"<=>", b"->>", b":=", b"<=", b">=", b"<>", b"!=", b"&&", b"||", b"<<", b">>", b"->", b"..",
];

// Commands of the mysql client that take the rest of their line. None of
// them starts a statement of the server.
const CLIENT: [&str; 26] = [
    "CHARSET",
    "CLEAR",
    "CONNECT",
    "COSTS",
    "EDIT",
    "EGO",
    "EXIT",
    "GO",
    "NOPAGER",
    "NOTEE",
    "NOWARNING",
    "PAGER",
    "PRINT",
    "PROMPT",
    "QUERY_ATTRIBUTES",
    "QUIT",
    "REHASH",
    "RESETCONNECTION",
    "SANDBOX",
    "SILENT",
    "SOURCE",
    "SSL_SESSION_DATA_PRINT",
    "STATUS",
    "SYSTEM",
    "TEE",
    "WARNINGS",
];

/// White space for the servers, with the vertical tab.
fn space(c: &u8) -> bool {
    c.is_ascii_whitespace() || *c == 0x0b
}

struct Lexer<'a> {
    src: &'a [u8],
    flavor: Flavor,
    at: usize,
    delimiter: Vec<u8>,
    ansi_quotes: bool,
    backslash: bool,
    oracle: bool,
    /// Reserve only what every version of MySQL reserves.
    older: bool,
    /// Read as MariaDB only because MySQL rejects the statement.
    guessed: bool,
    /// Whether the text is one routine of a package.
    part: bool,
    /// The start of the open versioned comment.
    versioned: Option<usize>,
    /// Literals, comments and commands that no statement can hold.
    broken: Vec<usize>,
    /// Where the client selects a database.
    uses: Vec<Range<usize>>,
    /// The tokens of the current statement that were needed so far.
    tokens: Vec<Token>,
    /// What ends the input of the current statement: a delimiter, or nothing
    /// at the end of the file.
    closed: Option<Range<usize>>,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a [u8], flavor: Flavor) -> Self {
        Self {
            src,
            flavor,
            at: 0,
            delimiter: b";".to_vec(),
            ansi_quotes: false,
            backslash: true,
            oracle: false,
            older: false,
            guessed: false,
            part: false,
            versioned: None,
            broken: Vec::new(),
            uses: Vec::new(),
            tokens: Vec::new(),
            closed: None,
        }
    }

    fn peek(&mut self, i: usize) -> Option<Token> {
        while self.tokens.len() <= i && self.closed.is_none() {
            self.step();
        }
        self.tokens.get(i).copied()
    }

    fn text(&self, i: usize) -> &'a [u8] {
        self.tokens
            .get(i)
            .map_or(b"", |t| &self.src[t.start..t.end])
    }

    fn is(&self, i: usize, word: &str) -> bool {
        self.tokens.get(i).is_some_and(|t| t.kind == Kind::Word)
            && self.text(i).eq_ignore_ascii_case(word.as_bytes())
    }

    fn any(&self, i: usize, words: &[&str]) -> bool {
        words.iter().any(|w| self.is(i, w))
    }

    fn opens_line(&self, at: usize) -> bool {
        let before = self.src[..at].iter().rev();
        before
            .take_while(|b| **b != b'\n')
            .all(u8::is_ascii_whitespace)
    }

    fn line_end(&self, from: usize) -> usize {
        let rest = &self.src[from..];
        from + rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len())
    }

    /// Start the next statement at the byte `at`.
    fn restart(&mut self, at: usize) {
        self.at = at;
        self.tokens.clear();
        self.closed = None;
    }

    /// Read on to the next token, or to what closes the statement.
    fn step(&mut self) {
        let src = self.src;
        let Some(&c) = src.get(self.at) else {
            self.broken.extend(self.versioned.take());
            self.closed = Some(self.at..self.at);
            return;
        };
        let rest = &src[self.at..];
        if space(&c) {
            self.at += 1;
        } else if c == b'#' && !rest.starts_with(&self.delimiter)
            || rest.starts_with(b"--")
                && (rest.get(2).is_none_or(|b| *b <= b' ')
                    // The client skips every such line between statements.
                    || self.tokens.is_empty() && self.opens_line(self.at))
        {
            self.at = self.line_end(self.at);
        } else if rest.starts_with(b"/*") {
            if let Some(length) = self.executable(rest) {
                self.versioned = Some(self.at);
                self.at += length;
            } else {
                let end = |from: usize| {
                    let close = rest[from..].windows(2).position(|w| w == b"*/");
                    close.map(|i| from + i + 2)
                };
                let mut close = end(2);
                // A skipped versioned comment can hold one more comment.
                if let Some(inner) = close.filter(|i| {
                    rest[2..].starts_with(b"!") && rest[2..*i].windows(2).any(|w| w == b"/*")
                }) {
                    close = end(inner);
                }
                if close.is_none() {
                    self.broken.push(self.at);
                }
                self.at += close.unwrap_or(rest.len());
            }
        } else if self.versioned.is_some() && rest.starts_with(b"*/") {
            self.versioned = None;
            self.at += 2;
        } else if self.delimiter != b";" && rest.starts_with(&self.delimiter) {
            let end = self.at + self.delimiter.len();
            self.closed = Some(self.at..end);
            self.at = end;
        } else if c == b'\\' {
            // \G and \g send the statement. Other commands, such as \. for a
            // script, take the line when no statement is open.
            if matches!(rest.get(1), Some(b'G' | b'g')) {
                self.closed = Some(self.at..self.at + 2);
                self.at += 2;
            } else if self.tokens.is_empty() {
                let line = self.line_end(self.at);
                if rest.get(1) == Some(&b'd') {
                    self.set_delimiter(self.at + 2, line);
                }
                self.at = line;
            } else if rest.get(1) == Some(&b'N') {
                // The client passes \N on. It is NULL.
                self.push(Kind::Word, self.at + 2);
            } else {
                self.push(Kind::Symbol, self.at + 1);
            }
        } else {
            self.token(c);
        }
    }

    /// The length of `/*!50003` if the server runs the comment's content.
    fn executable(&self, rest: &[u8]) -> Option<usize> {
        let maria = self.flavor == Flavor::MariaDb;
        let mark = if rest.get(2) == Some(&b'!') {
            3
        } else if maria && rest[2..].starts_with(b"M!") {
            4
        } else {
            return None;
        };
        // MariaDB runs /*!!100000 on the servers before that version.
        let reversed = maria && rest.get(mark) == Some(&b'!');
        let mark = mark + usize::from(reversed);
        let digits = rest[mark..]
            .iter()
            .take(6)
            .take_while(|b| b.is_ascii_digit())
            .count();
        let digits = match digits {
            0..=4 => 0,
            // MySQL takes a sixth digit only with a space after it.
            6 if !maria && !rest.get(mark + 6).is_some_and(space) => 5,
            _ => digits,
        };
        let version = rest[mark..mark + digits]
            .iter()
            .fold(0, |v, b| v * 10 + usize::from(b - b'0'));
        // Dumps use 999999 for lines that no server may run. MariaDB leaves
        // out what MySQL added after the two diverged.
        let skipped = if reversed {
            digits > 0 && version != 999_999
        } else {
            version == 999_999 || maria && rest[2] == b'!' && (50_700..100_000).contains(&version)
        };
        (!skipped).then_some(mark + digits)
    }

    fn token(&mut self, c: u8) {
        let src = self.src;
        let start = self.at;
        let rest = &src[start..];
        match c {
            b'\'' => self.literal(Kind::Text, self.backslash),
            b'"' if self.ansi_quotes => self.literal(Kind::Quoted, false),
            b'"' => self.literal(Kind::Text, self.backslash),
            b'`' => self.literal(Kind::Quoted, false),
            b'@' => {
                let mut end = start + 1;
                if src.get(end) == Some(&b'@') {
                    end += 1;
                }
                // Each part of @@global.`name` can have quotes of its own.
                loop {
                    if matches!(src.get(end), Some(b'\'' | b'"' | b'`')) {
                        end = self.quoted(end, self.backslash && src[end] != b'`');
                        if src.get(end) != Some(&b'.') {
                            break;
                        }
                    }
                    while src.get(end).is_some_and(|b| keyword_char(*b) || *b == b'.')
                        && !src[end..].starts_with(&self.delimiter)
                    {
                        end += 1;
                    }
                    if src[end - 1] != b'.' {
                        break;
                    }
                    if src.get(end) != Some(&b'`') {
                        self.broken.push(start);
                        break;
                    }
                }
                self.push(Kind::Variable, end);
            }
            // MySQL 9 quotes the body of a JavaScript routine with dollars.
            b'$' if self.is(self.tokens.len().wrapping_sub(1), "AS") => {
                let tag = 2 + rest[1..]
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                    .count();
                let close = rest.get(tag..).and_then(|body| {
                    let open = &rest[..tag];
                    open.ends_with(b"$")
                        .then(|| body.windows(tag).position(|w| w == open))?
                });
                match close {
                    Some(size) => self.push(Kind::Text, start + size + 2 * tag),
                    None => self.push(Kind::Symbol, start + 1),
                }
            }
            b'.' if rest.get(1).is_some_and(u8::is_ascii_digit)
                && !self
                    .tokens
                    .last()
                    .is_some_and(|t| t.end == start && t.kind != Kind::Symbol) =>
            {
                let digits = rest[1..].iter().take_while(|b| b.is_ascii_digit()).count();
                self.push(Kind::Number, self.exponent(start + 1 + digits));
            }
            // X'41', B'1' and N'x' are literals, unless there is a space.
            b'n' | b'N' | b'x' | b'X' | b'b' | b'B' if rest.get(1) == Some(&b'\'') => {
                let end = self.quoted(start + 1, self.backslash);
                self.push(Kind::Text, end);
            }
            _ if keyword_char(c) => self.word(start),
            _ => {
                let size = OPERATORS
                    .iter()
                    .find(|op| rest.starts_with(op))
                    .map_or(1, |op| op.len());
                self.push(Kind::Symbol, start + size);
            }
        }
    }

    /// Follow the command `DELIMITER`, which takes the rest of the line.
    fn set_delimiter(&mut self, from: usize, line: usize) {
        let argument = self.src[from..line].trim_ascii();
        let argument = argument
            .split(u8::is_ascii_whitespace)
            .next()
            .unwrap_or_default();
        let bare = match argument {
            [a @ (b'\'' | b'"' | b'`'), inner @ .., b] if a == b => inner,
            _ => argument,
        };
        // mysqltest ends this command with the old delimiter.
        let bare = bare
            .strip_suffix(self.delimiter.as_slice())
            .filter(|b| !b.is_empty() && *b != self.delimiter)
            .unwrap_or(bare);
        if bare.is_empty() {
            self.broken.push(from - 1);
        } else {
            self.delimiter = bare.to_vec();
        }
        self.at = line;
    }

    fn word(&mut self, start: usize) {
        let src = self.src;
        let mut end = start + 1;
        // The client looks for the delimiter inside words too, as in END$$.
        while src.get(end).is_some_and(|b| keyword_char(*b))
            && (self.delimiter[0].is_ascii_alphanumeric()
                || !src[end..].starts_with(&self.delimiter))
        {
            end += 1;
        }
        let text = &src[start..end];
        let named = |words: &[&str]| {
            words
                .iter()
                .any(|w| text.eq_ignore_ascii_case(w.as_bytes()))
        };
        let between = self.tokens.is_empty();
        if named(&["DELIMITER"])
            && self.opens_line(start)
            && matches!(src.get(end), None | Some(b' ' | b'\t' | b'\n' | b'\r'))
        {
            if !between {
                // The client changes the delimiter and keeps the statement
                // open. The server gets it together with the next one.
                self.broken.push(start);
                self.closed = Some(start..start);
                return;
            }
            self.set_delimiter(end, self.line_end(end));
            return;
        }
        if between && named(&["USE"]) {
            // The client runs USE without a delimiter.
            let name = end + src[end..].len() - src[end..].trim_ascii_start().len();
            let from = match src.get(name) {
                Some(b'`') => self.quoted(name, false),
                _ => end,
            };
            let line = self.line_end(from);
            let size = src[from..line].iter().position(|b| *b == b';');
            self.at = size.map_or(line, |i| from + i + 1);
            self.uses.push(start..self.at);
            return;
        }
        if between && named(&CLIENT) {
            let line = self.line_end(end);
            if !src[end..line].trim_ascii().starts_with(b"(") {
                self.at = line;
                return;
            }
        }
        let digits = text.iter().take_while(|b| b.is_ascii_digit()).count();
        let named = self.text(self.tokens.len().wrapping_sub(1)) == b".";
        if digits == 0 || named {
            return self.push(Kind::Word, end);
        }
        let number = digits == text.len()
            || matches!(text, [b'0', b'x', rest @ ..] if rest.iter().all(u8::is_ascii_hexdigit))
            || matches!(text, [b'0', b'b', rest @ ..] if rest.iter().all(|b| matches!(b, b'0' | b'1')))
            || matches!(text[digits], b'e' | b'E')
                && match &text[digits + 1..] {
                    // 1e is a name, 1e+2 a number.
                    [] => {
                        matches!(src.get(end), Some(b'+' | b'-'))
                            && src.get(end + 1).is_some_and(u8::is_ascii_digit)
                    }
                    exponent => exponent.iter().all(u8::is_ascii_digit),
                };
        if !number {
            return self.push(Kind::Word, end);
        }
        if digits == text.len() && src.get(end) == Some(&b'.') && src.get(end + 1) != Some(&b'.') {
            end += 1;
            while src.get(end).is_some_and(u8::is_ascii_digit) {
                end += 1;
            }
        }
        // The sign of an exponent, as in 1.5e-3.
        if matches!(src[end - 1], b'e' | b'E') && !text.starts_with(b"0x") {
            end = self.exponent(end - 1);
        }
        self.push(Kind::Number, self.exponent(end));
    }

    /// The end of a number, after its exponent if it has one.
    fn exponent(&self, at: usize) -> usize {
        let rest = &self.src[at..];
        if !matches!(rest.first(), Some(b'e' | b'E')) {
            return at;
        }
        let sign = 1 + usize::from(matches!(rest.get(1), Some(b'+' | b'-')));
        let digits = rest.get(sign..).unwrap_or_default();
        let digits = digits.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            at
        } else {
            at + sign + digits
        }
    }

    fn quoted(&mut self, start: usize, backslash: bool) -> usize {
        let quote = self.src[start];
        let mut i = start + 1;
        while let Some(&c) = self.src.get(i) {
            i += 1;
            if c == b'\\' && backslash {
                i += 1;
            } else if c == quote {
                if self.src.get(i) != Some(&quote) {
                    return i;
                }
                i += 1;
            }
        }
        self.broken.push(start);
        self.src.len()
    }

    fn literal(&mut self, kind: Kind, backslash: bool) {
        let end = self.quoted(self.at, backslash);
        self.push(kind, end);
    }

    fn push(&mut self, kind: Kind, end: usize) {
        let text = &self.src[self.at..end];
        let last = self.tokens.len();
        let (id, reserved) = match kind {
            Kind::Word | Kind::Symbol => {
                let called = self.src.get(end) == Some(&b'(');
                let (id, reserved) = syntax::lookup(text, called, self);
                // Next to a dot every word is a name. MariaDB still knows its
                // schemas and their functions.
                let after = self.text(last.wrapping_sub(1)) == b".";
                let before = self.src.get(end) == Some(&b'.')
                    && self.src.get(end + 1).is_some_and(|b| keyword_char(*b));
                match kind {
                    Kind::Word if after && !called || before && reserved => (0, false),
                    Kind::Word if after => (id, false),
                    _ => (id, reserved),
                }
            }
            _ => (0, false),
        };
        self.tokens.push(Token {
            start: self.at,
            end,
            kind,
            id,
            reserved,
        });
        self.at = end;
    }

    /// Follow `SET sql_mode`, the statement that was just read.
    fn mode(&mut self) {
        if !self.is(0, "SET") {
            return;
        }
        let text = self
            .tokens
            .iter()
            .map(|t| String::from_utf8_lossy(&self.src[t.start..t.end]).to_ascii_uppercase())
            .collect::<Vec<_>>();
        let sets = text.windows(2).any(|w| {
            w[0].trim_matches('`').ends_with("SQL_MODE") && matches!(w[1].as_str(), "=" | ":=")
        });
        // REPLACE(@@sql_mode, ...) takes a mode away.
        if !sets || text.iter().any(|t| t == "REPLACE") {
            return;
        }
        let has = |mode: &str| {
            text.iter()
                .filter(|t| t.starts_with(['\'', '"']) || *t == mode)
                .any(|t| {
                    t.split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|m| m == mode)
                })
        };
        self.oracle = self.flavor == Flavor::MariaDb && has("ORACLE");
        self.ansi_quotes = self.oracle || has("ANSI_QUOTES") || has("ANSI");
        self.backslash = !has("NO_BACKSLASH_ESCAPES");
    }
}

/// One statement of the file.
struct Statement {
    tokens: Vec<Token>,
    events: Vec<Event>,
    /// The first byte that breaks the rules.
    error: Option<usize>,
    /// The delimiter, unless it is a semicolon and with that a token.
    closed: Range<usize>,
}

/// Read one statement. A file need not say which server it is for or how that
/// is set up. So what the newest default rejects is read again as MySQL before
/// 8.0, as MariaDB, in its Oracle mode, or with names in double quotes. Most
/// of what tells a file is not standard SQL is common to both servers, and
/// such a file counts as MySQL.
fn top(lexer: &mut Lexer) -> syntax::Read {
    let start = lexer.tokens.first().map_or(lexer.at, |t| t.start);
    let (versioned, broken) = (lexer.versioned, lexer.broken.len());
    let member = lexer.part && lexer.any(0, &["FUNCTION", "PROCEDURE"]);
    let rule = if member { "part" } else { "top" };
    let read = syntax::read(lexer, rule, 0);
    if read.end.is_ok() {
        return read;
    }
    let mysql = lexer.flavor == Flavor::MySql;
    let block = member || lexer.any(0, &["BEGIN", "CREATE", "DECLARE"]);
    let quotes = (0..lexer.tokens.len()).any(|i| lexer.text(i).starts_with(b"\""));
    let modes: [(bool, fn(&mut Lexer, bool)); 4] = [
        (mysql, |l, on| l.older = on),
        (mysql, |l, on| {
            l.guessed = on;
            l.flavor = if on { Flavor::MariaDb } else { Flavor::MySql };
        }),
        (!mysql && !lexer.oracle && block, |l, on| l.oracle = on),
        (!lexer.ansi_quotes && quotes, |l, on| l.ansi_quotes = on),
    ];
    let mut tried = false;
    for (_, mode) in modes.iter().filter(|(fits, _)| *fits) {
        mode(lexer, true);
        lexer.restart(start);
        lexer.versioned = versioned;
        lexer.broken.truncate(broken);
        let other = syntax::read(lexer, rule, 0);
        mode(lexer, false);
        if other.end.is_ok() {
            return other;
        }
        tried = true;
    }
    if !tried {
        return read;
    }
    lexer.restart(start);
    lexer.versioned = versioned;
    lexer.broken.truncate(broken);
    syntax::read(lexer, rule, 0)
}

/// The statements of a file, and the bytes that fit in none.
fn statements(mut lexer: Lexer) -> (Vec<Statement>, Vec<usize>) {
    let src = lexer.src;
    let mut found = Vec::new();
    loop {
        if lexer.peek(0).is_none() {
            let at = lexer.at;
            if at >= src.len() {
                break;
            }
            lexer.restart(at);
            continue;
        }
        if lexer.text(0) == b";" {
            lexer.restart(lexer.tokens[0].end);
            continue;
        }
        let mut read = top(&mut lexer);
        let (error, stop) = match read.end {
            Ok(end) => (None, end),
            Err(end) => {
                let stop = synchronize(&mut lexer, end, &read.events);
                salvage(&mut lexer, end, stop, &mut read.events);
                let end = end.min(stop);
                // Nothing can follow the last token.
                let token = lexer.tokens.get(end).or(lexer.tokens.last());
                (token.map(|t| t.start), stop)
            }
        };
        lexer.mode();
        let last = stop + usize::from(lexer.text(stop) == b";");
        let closed = match lexer.tokens.get(last) {
            Some(t) => t.start..t.start,
            None if last > stop => lexer.tokens[stop].end..lexer.tokens[stop].end,
            None => lexer.closed.clone().unwrap_or(lexer.at..lexer.at),
        };
        let mut tokens = std::mem::take(&mut lexer.tokens);
        tokens.truncate(last);
        found.push(Statement {
            tokens,
            events: read.events,
            error,
            closed: closed.clone(),
        });
        lexer.restart(closed.end);
    }
    (found, lexer.broken)
}

/// The token after a broken statement: its semicolon, or the CREATE of the
/// next one. A block that lost its END does not take the rest of the file.
fn synchronize(lexer: &mut Lexer, error: usize, events: &[Event]) -> usize {
    const OBJECTS: [&str; 5] = ["EVENT", "FUNCTION", "PACKAGE", "PROCEDURE", "TRIGGER"];
    const START: [&str; 9] = [
        "ALTER", "CREATE", "DELETE", "DROP", "INSERT", "REPLACE", "SELECT", "UPDATE", "WITH",
    ];
    let routine = |e: &Event| {
        matches!(
            e.mark,
            Mark::Function | Mark::Trigger | Mark::Event | Mark::Module
        )
    };
    let block = events.iter().any(routine) || lexer.any(0, &["BEGIN", "DECLARE"]);
    // The error can stand some words after the CREATE that ends the block.
    let mut i = error.saturating_sub(8).max(1);
    let (mut depth, mut counted) = (0, 0);
    while let Some(t) = lexer.peek(i) {
        if i >= error && lexer.text(i) == b";" {
            depth += nesting(lexer, counted..i);
            counted = i;
            if !block || lexer.delimiter == b";" && depth <= 0 {
                return i;
            }
        }
        let first = lexer.text(i - 1) == b";" || lexer.opens_line(t.start);
        if first && !block && i == error && lexer.any(i, &START) {
            return i;
        }
        if first && lexer.is(i, "CREATE") {
            lexer.peek(i + 8);
            if (i + 1..i + 8).any(|j| lexer.any(j, &OBJECTS) && lexer.text(j - 1) != b"=") {
                return i;
            }
        }
        i += 1;
    }
    i
}

/// Read what follows an error in the same statement: the other statements of
/// a block, and the tables of a query.
fn salvage(lexer: &mut Lexer, error: usize, stop: usize, events: &mut Vec<Event>) {
    const BEFORE: [&str; 6] = ["THEN", "ELSE", "DO", "BEGIN", "LOOP", "REPEAT"];
    const TABLES: [&str; 5] = ["SELECT", "WITH", "FROM", "JOIN", "STRAIGHT_JOIN"];
    if lexer.any(0, &["GRANT", "REVOKE", "SHOW"]) {
        return;
    }
    let names: HashSet<_> = (0..stop)
        .filter(|i| lexer.is(i + 1, "AS") && lexer.text(i + 2) == b"(")
        .map(|i| lexer.text(i))
        .collect();
    // TRIM and others have a FROM that no table follows.
    let mut arguments = HashSet::new();
    let mut open = Vec::new();
    for i in 0..stop {
        match lexer.text(i) {
            b"(" => open.push(!lexer.any(i + 1, &["SELECT", "WITH", "DELETE"])),
            b")" => {
                open.pop();
            }
            _ if open.last() == Some(&true) && lexer.is(i, "FROM") => {
                arguments.insert(i);
            }
            _ => {}
        }
    }
    let mut i = error;
    while i < stop {
        let first = i > 0 && (lexer.text(i - 1) == b";" || lexer.any(i - 1, &BEFORE));
        let table = lexer.any(i, &TABLES) && !arguments.contains(&i)
            || lexer.is(i, "DELETE") && lexer.is(i + 1, "FROM")
            || lexer.any(i, &["INSERT", "REPLACE"]) && lexer.is(i + 1, "INTO");
        if !(table || first && !lexer.is(i, "END")) {
            i += 1;
            continue;
        }
        let read = syntax::read(lexer, "resume", i);
        let (Ok(end) | Err(end)) = read.end;
        events.extend(read.events.into_iter().filter(|e| {
            e.start < stop
                && !(e.mark == Mark::Read
                    && e.end == e.start + 1
                    && names.contains(&lexer.text(e.start)))
        }));
        i = end.max(i + 1);
    }
}

/// A declaration without a node in the projected text.
struct Declaration {
    kind: &'static str,
    name: String,
    start: usize,
    end: usize,
    header: Option<shared::Header>,
}

/// What the graph takes from a file.
struct Graph {
    /// The tables and indexes of the file, at their offsets, and a closing
    /// parenthesis at every error. It is as long as the source.
    text: Vec<u8>,
    declarations: Vec<Declaration>,
    sites: Vec<tables::Site>,
}

fn graph(src: &[u8], flavor: Flavor) -> Graph {
    let mut text = src.to_vec();
    blank(&mut text);
    let mut out = Graph {
        text,
        declarations: Vec::new(),
        sites: Vec::new(),
    };
    let (statements, broken) = statements(Lexer::new(src, flavor));
    for statement in &statements {
        let reader = Reader { src, statement };
        reader.declare(&mut out);
        reader.sites(&mut out.sites);
    }
    for at in broken
        .into_iter()
        .chain(statements.iter().filter_map(|s| s.error))
    {
        out.text[at] = b')';
    }
    out.sites.sort_by_key(|s| s.offset);
    let (mut cursor, mut line) = (0, 1);
    for site in &mut out.sites {
        line += newlines(&src[cursor..site.offset]);
        cursor = site.offset;
        site.line = line;
    }
    out
}

/// The parts of a name that holds a quote, which the source writes twice and
/// the name of the symbol once.
fn declared_name(text: &str, name: &str, flavor: Flavor) -> Option<Vec<String>> {
    if !name.contains(['`', '"']) {
        return None;
    }
    let src = text.as_bytes();
    let (statements, _) = statements(Lexer::new(src, flavor));
    let statement = statements.first()?;
    let reader = Reader { src, statement };
    let mut events = statement.events.iter().filter(|e| e.end != usize::MAX);
    events
        .find(|e| reader.name(e) == name)
        .map(|e| reader.table(e))
}

/// A name as the servers compare it, without quotes.
fn plain(name: &[u8]) -> Vec<u8> {
    let quoted = name.len() > 1 && matches!(name[0], b'`' | b'"');
    let inner = if quoted {
        &name[1..name.len() - 1]
    } else {
        name
    };
    inner.to_ascii_lowercase()
}

/// The names of one WITH.
struct Scope {
    end: usize,
    /// Each name, and the token from which on it hides a table.
    names: Vec<(Vec<u8>, usize)>,
    targets: Vec<Vec<u8>>,
}

struct Reader<'a> {
    src: &'a [u8],
    statement: &'a Statement,
}

impl Reader<'_> {
    fn text(&self, i: usize) -> &[u8] {
        let token = self.statement.tokens.get(i);
        token.map_or(b"", |t| &self.src[t.start..t.end])
    }

    /// The parts of a name such as `db`.`proc`, without their quotes.
    fn parts(&self, event: &Event) -> Vec<(String, bool)> {
        let tokens = self.statement.tokens.get(event.start..event.end);
        tokens
            .unwrap_or_default()
            .iter()
            .filter(|t| matches!(t.kind, Kind::Word | Kind::Quoted))
            .map(|t| {
                let quoted = t.kind == Kind::Quoted && t.end > t.start + 1;
                let inner = if quoted {
                    t.start + 1..t.end - 1
                } else {
                    t.start..t.end
                };
                let text = String::from_utf8_lossy(&self.src[inner]).into_owned();
                (text, quoted)
            })
            .collect()
    }

    fn name(&self, event: &Event) -> String {
        let parts = self.parts(event).into_iter().map(|(text, quoted)| {
            if quoted {
                let quote = self.src[self.statement.tokens[event.start].start];
                let quote = if quote == b'"' { "\"" } else { "`" };
                text.replace(&quote.repeat(2), quote)
            } else {
                text
            }
        });
        parts.collect::<Vec<_>>().join(".")
    }

    /// The parts of the name of a table as they are written.
    fn table(&self, event: &Event) -> Vec<String> {
        let tokens = (event.start..event.end).map(|i| self.text(i));
        let parts = tokens.filter(|text| *text != b".");
        parts
            .map(|text| String::from_utf8_lossy(text).into_owned())
            .collect()
    }

    fn declare(&self, out: &mut Graph) {
        let Statement { tokens, events, .. } = self.statement;
        let (Some(first), Some(last)) = (tokens.first(), tokens.last()) else {
            return;
        };
        if !self.text(0).eq_ignore_ascii_case(b"CREATE") {
            return;
        }
        let (start, end) = (first.start, last.end);
        let object = events.iter().find_map(|e| {
            let kind = match e.mark {
                Mark::Table => "table",
                Mark::Index => "index",
                Mark::View => "view",
                Mark::Function => "function",
                Mark::Trigger => "trigger",
                Mark::Event => "event",
                Mark::Module => "module",
                _ => return None,
            };
            (e.end != usize::MAX).then_some((kind, e))
        });
        let Some((kind, event)) = object else {
            return;
        };
        let drawn = self.statement.error.is_none()
            && match event.mark {
                Mark::Table => self.draw_table(event, &mut out.text),
                Mark::Index => self.draw_index(event, &mut out.text),
                _ => false,
            };
        if drawn {
            return;
        }
        let name = self.name(event);
        for (i, member) in events.iter().enumerate() {
            let named = events.get(i + 1).filter(|e| e.mark == Mark::Name);
            if let (Mark::Member, Some(named)) = (member.mark, named) {
                let close = member.end.min(tokens.len());
                let close = if self.text(close) == b";" {
                    close + 1
                } else {
                    close
                };
                out.declarations.push(Declaration {
                    kind: "function",
                    name: format!("{name}.{}", self.name(named)),
                    start: tokens[member.start].start,
                    end: tokens[close - 1].end,
                    header: self.header(member.start..close),
                });
            }
        }
        let header = (kind == "function").then(|| self.header(0..tokens.len()));
        out.declarations.push(Declaration {
            kind,
            name,
            start,
            end,
            header: header.flatten(),
        });
    }

    /// The header of the routine in these tokens.
    fn header(&self, range: Range<usize>) -> Option<shared::Header> {
        let Statement { tokens, events, .. } = self.statement;
        let mut bodies = events.iter().filter(|e| e.mark == Mark::Body);
        let body = bodies.find(|e| range.contains(&e.start))?.start;
        if shared::plain_literal(self.text(body)) {
            return None;
        }
        let before = body.checked_sub(1)?;
        let word = self.text(before);
        let connected = word.eq_ignore_ascii_case(b"AS") || word.eq_ignore_ascii_case(b"IS");
        Some(shared::Header {
            end: tokens[body - usize::from(connected)].start,
            body: tokens[body].start,
        })
    }

    /// The first place from `from` on for that many bytes on one line.
    fn room(&self, from: usize, to: usize, size: usize) -> Option<usize> {
        (from..(to + 1).saturating_sub(size)).find(|at| {
            let bytes = &self.src[*at..at + size];
            !bytes.iter().any(|b| matches!(b, b'\n' | b'\r'))
        })
    }

    /// The first or the last token of a range with that word.
    fn find(&self, mut range: Range<usize>, word: &str, last: bool) -> Option<usize> {
        let found = |i: &usize| self.text(*i).eq_ignore_ascii_case(word.as_bytes());
        if last {
            range.rfind(found)
        } else {
            range.find(found)
        }
    }

    /// The parenthesis that closes the one at `open`.
    fn close(&self, open: usize) -> Option<usize> {
        let mut depth = 0;
        (open..self.statement.tokens.len()).find(|i| {
            depth += match self.text(*i) {
                b"(" => 1,
                b")" => -1,
                _ => 0,
            };
            depth == 0
        })
    }

    /// Whether the shared lexer reads the name as it is.
    fn plain(&self, event: &Event) -> bool {
        let fits = |b: &u8| *b != b'$' && keyword_char(*b) || matches!(b, b'.' | b'`' | b' ');
        (event.start..event.end).all(|i| {
            let text = self.text(i);
            text.iter().all(fits)
                && text.iter().filter(|b| **b == b'`').count() <= 2
                && !text.first().is_some_and(u8::is_ascii_digit)
        })
    }

    /// Copy the tokens that the grammar needs and add words of ours.
    fn draw(&self, text: &mut [u8], keep: &[Range<usize>], words: &[(usize, &str)]) {
        for t in keep.iter().flat_map(|r| &self.statement.tokens[r.clone()]) {
            text[t.start..t.end].copy_from_slice(&self.src[t.start..t.end]);
        }
        for (at, word) in words {
            text[*at..at + word.len()].copy_from_slice(word.as_bytes());
        }
        // The statement ends where the next one can start.
        let t = &self.statement.tokens;
        let semicolon = match t.last() {
            Some(t) if &self.src[t.start..t.end] == b";" => t.start,
            _ => self.statement.closed.start,
        };
        if semicolon < self.statement.closed.end.max(t[t.len() - 1].end) {
            text[semicolon] = b';';
        }
    }

    /// Write `CREATE TABLE name (c int) x= y` over the statement, so that the
    /// node of the table covers all of it.
    fn draw_table(&self, name: &Event, text: &mut [u8]) -> bool {
        let t = &self.statement.tokens;
        let n = t.len() - usize::from(self.text(t.len() - 1) == b";");
        let open = name.end;
        let query = (open + 1..n).any(|i| {
            self.text(i).eq_ignore_ascii_case(b"LIKE") && i == open + 1
                || t[i].reserved
                    && [b"SELECT".as_slice(), b"TABLE"]
                        .iter()
                        .any(|w| self.text(i).eq_ignore_ascii_case(w))
                || t[i].reserved
                    && self.text(i).eq_ignore_ascii_case(b"VALUES")
                    && !self.text(i + 1).eq_ignore_ascii_case(b"LESS")
                    && !self.text(i + 1).eq_ignore_ascii_case(b"IN")
        });
        let table = self.find(1..name.start, "TABLE", true);
        let close = self.close(open);
        let (Some(table), Some(close), false) = (table, close, query) else {
            return false;
        };
        let first = t[open + 1].start;
        let Some(int) = self.room(first + 2, t[close].start, 3) else {
            return false;
        };
        let mut words = vec![(first, "c"), (int, "int")];
        if close + 1 < n {
            let last = t[n - 1].end - 1;
            let option = self.room(t[close].end, last - 1, 2);
            // A literal without its end can hold a line break.
            let (Some(option), Some(last)) = (option, self.room(last, last + 1, 1)) else {
                return false;
            };
            words.extend([(option, "x="), (last, "y")]);
        }
        if !self.plain(name) {
            return false;
        }
        let keep = [
            0..1,
            table..table + 1,
            name.start..open + 1,
            close..close + 1,
        ];
        self.draw(text, &keep, &words);
        true
    }

    fn draw_index(&self, name: &Event, text: &mut [u8]) -> bool {
        let n = self.statement.tokens.len();
        let index = self.find(1..name.start, "INDEX", true);
        let on = self.find(name.end..n, "ON", false);
        let open = on.and_then(|on| self.find(on..n, "(", false));
        let close = open.and_then(|open| self.close(open));
        let (Some(index), Some(on), Some(open), Some(close)) = (index, on, open, close) else {
            return false;
        };
        let table = Event {
            start: on + 1,
            end: open,
            ..*name
        };
        if !self.plain(name) || !self.plain(&table) {
            return false;
        }
        let keep = [
            0..1,
            index..index + 1,
            name.start..name.end,
            on..open + 1,
            close..close + 1,
        ];
        let column = self.statement.tokens[open + 1].start;
        self.draw(text, &keep, &[(column, "c")]);
        true
    }

    fn sites(&self, out: &mut Vec<tables::Site>) {
        let Statement { tokens, events, .. } = self.statement;
        let mut scopes: Vec<Scope> = Vec::new();
        let (mut alter, mut altered) = (0, None);
        for (i, event) in events.iter().enumerate() {
            while scopes.last().is_some_and(|s| s.end <= event.start) {
                scopes.pop();
            }
            let next = events.get(i + 1);
            let kind = match event.mark {
                Mark::Scope => {
                    scopes.push(Scope {
                        end: event.end,
                        names: Vec::new(),
                        targets: Vec::new(),
                    });
                    continue;
                }
                Mark::Recursive => {
                    // Each name is visible in the whole WITH.
                    if let Some(scope) = scopes.last_mut() {
                        let inner = events[i..].iter().take_while(|e| e.start < scope.end);
                        for cte in inner.filter(|e| e.mark == Mark::Cte && e.end != usize::MAX) {
                            scope.names.push((plain(self.text(cte.start)), 0));
                        }
                    }
                    continue;
                }
                Mark::Cte => {
                    // The query after the name can still read such a table.
                    let body = events[i..].iter().find(|e| e.mark == Mark::Scope);
                    if let (Some(scope), Some(body)) = (scopes.last_mut(), body) {
                        let name = plain(self.text(event.start));
                        scope.names.push((name, body.end));
                    }
                    continue;
                }
                Mark::Target => {
                    let name = (event.start..event.end.min(tokens.len()))
                        .map(|i| self.text(i))
                        .rfind(|t| !matches!(*t, b"*" | b"."));
                    if let (Some(scope), Some(name)) = (scopes.last_mut(), name) {
                        scope.targets.push(plain(name));
                    }
                    continue;
                }
                Mark::Alter => {
                    alter = event.end;
                    altered = next
                        .filter(|e| e.mark == Mark::Name && e.end != usize::MAX)
                        .map(|e| self.table(e));
                    continue;
                }
                Mark::Read => "sql_read",
                Mark::Write => "sql_write",
                Mark::Foreign => "sql_foreign_key",
                Mark::Subject => "sql_trigger_table",
                _ => continue,
            };
            if event.end == usize::MAX || event.end == event.start {
                continue;
            }
            let table = self.table(event);
            let last = plain(self.text(event.end - 1));
            let hidden = |scope: &Scope| {
                scope
                    .names
                    .iter()
                    .any(|(name, from)| *from <= event.start && *name == last)
            };
            if kind == "sql_read" && table.len() == 1 && scopes.iter().any(hidden) {
                continue;
            }
            // DELETE names its tables as the query after them does.
            let alias = next
                .filter(|e| e.mark == Mark::As && e.end != usize::MAX)
                .map_or(last, |e| plain(self.text(e.start)));
            let deleted = scopes.last().is_some_and(|s| s.targets.contains(&alias));
            out.push(tables::Site {
                offset: tokens[event.start].start,
                line: 0,
                table,
                kind: if deleted { "sql_write" } else { kind },
                alter: altered.clone().filter(|_| event.start < alter),
            });
        }
    }
}

/// The text without what the mask hides. What the client does with a
/// `DELIMITER` shows as semicolons. Every name stays where it is.
fn scan(src: &[u8], mask: Mask, flavor: Flavor) -> Vec<u8> {
    let mut out = src.to_vec();
    blank(&mut out);
    let mut lexer = Lexer::new(src, flavor);
    if mask == Mask::Calls {
        lexer.part = true;
        calls(lexer, &mut out);
        return out;
    }
    let mut i = 0;
    while lexer.at < src.len() || i < lexer.tokens.len() {
        let Some(token) = lexer.peek(i) else {
            let closed = lexer.closed.take().unwrap_or(lexer.at..lexer.at);
            if !closed.is_empty() {
                out[closed.start] = b';';
            }
            lexer.mode();
            lexer.restart(closed.end);
            i = 0;
            continue;
        };
        out[token.start..token.end].copy_from_slice(&src[token.start..token.end]);
        if token.kind == Kind::Text {
            // The index of names takes two dollars for a PostgreSQL quote.
            let text = out[token.start..token.end].iter_mut();
            text.filter(|b| **b == b'$').for_each(|b| *b = b' ');
        }
        let open = match token.kind {
            Kind::Text => mask != Mask::Comments,
            Kind::Quoted => mask == Mask::Literals,
            _ => false,
        };
        let quote = |b: &u8| matches!(b, b'\'' | b'"' | b'`');
        let text = &mut out[token.start..token.end];
        if let (true, Some(from), Some(to)) = (
            open,
            text.iter().position(quote),
            text.iter().rposition(quote),
        ) {
            let end = if to > from { to } else { text.len() };
            blank(&mut text[from + 1..end]);
        } else if open {
            blank(text);
        }
        i += 1;
        if lexer.text(i - 1) == b";" && lexer.delimiter == b";" {
            lexer.mode();
            lexer.restart(token.end);
            i = 0;
        }
    }
    for selected in &lexer.uses {
        out[selected.clone()].copy_from_slice(&src[selected.clone()]);
    }
    out
}

/// Copy the text in which the binder looks for calls. It takes `name(`,
/// `CALL name` and a name that is a whole statement for one. So the parenthesis
/// behind a name that calls nothing is left out, as are all literals. The name
/// itself stays: without `AS`, `f AS (` would call `f`.
fn calls(lexer: Lexer, out: &mut [u8]) {
    const PLAIN: [&str; 8] = [
        "BEGIN", "COMMIT", "CONTINUE", "END", "EXIT", "NULL", "RETURN", "ROLLBACK",
    ];
    let src = lexer.src;
    for statement in statements(lexer).0 {
        let reader = Reader {
            src,
            statement: &statement,
        };
        let t = &statement.tokens;
        let word = |i: usize, words: &[&str]| {
            words
                .iter()
                .any(|w| reader.text(i).eq_ignore_ascii_case(w.as_bytes()))
        };
        // Definitions call nothing that a file can define, queries do.
        let object = |e: &&Event| e.mark as u8 >= Mark::Table as u8;
        let schema = word(0, &["ALTER", "DROP", "GRANT", "REVOKE", "LOCK"])
            || word(0, &["CREATE"])
                && statement
                    .events
                    .iter()
                    .find(object)
                    .is_some_and(|e| matches!(e.mark, Mark::Table | Mark::Index));
        let first = if schema {
            let scope = statement.events.iter().find(|e| e.mark == Mark::Scope);
            scope.map_or(t.len(), |e| e.start)
        } else {
            0
        };
        let calls = statement.events.iter().filter(|e| e.mark == Mark::Call);
        let called: HashSet<_> = calls.flat_map(|e| e.start..e.end.min(t.len())).collect();
        for (i, token) in t.iter().enumerate().skip(first) {
            let text = &src[token.start..token.end];
            let copied = match token.kind {
                Kind::Text => false,
                Kind::Variable => text.iter().all(|b| *b == b'@' || keyword_char(*b)),
                Kind::Word | Kind::Quoted if !called.contains(&i) => {
                    let before = i.wrapping_sub(1);
                    let alone = matches!(reader.text(i + 1), b"" | b";")
                        && (reader.text(before) == b";"
                            || word(before, &["BEGIN", "ELSE", "LOOP", "THEN"]));
                    !alone || word(i, &PLAIN)
                }
                _ if text == b"(" => {
                    let name = i.checked_sub(1).filter(|i| *i >= first);
                    !name.is_some_and(|i| {
                        matches!(t[i].kind, Kind::Word | Kind::Quoted) && !called.contains(&i)
                    })
                }
                _ => true,
            };
            if copied {
                out[token.start..token.end].copy_from_slice(text);
            }
        }
        if !statement.closed.is_empty() {
            out[statement.closed.start] = b';';
        }
    }
}

#[cfg(test)]
#[path = "mysql_tests.rs"]
mod tests;
