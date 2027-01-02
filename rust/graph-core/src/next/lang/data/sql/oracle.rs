//! Oracle: SQL*Plus files, PL/SQL units and the table uses inside them.
//!
//! `RULES` is what an undetermined file gets: whole packages of simple routines
//! and `VARCHAR2`. `PIPELINE` reads a file known to be Oracle. It finds the
//! statements itself, because the shared grammar has no PL/SQL, and leaves the
//! grammar only the plain SQL that it can parse.
use super::dialects::Pipeline;
use super::*;
use crate::next::pattern::bytes::Regex;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

#[path = "oracle/syntax.rs"]
mod syntax;
#[path = "oracle/ties.rs"]
mod ties;
pub(super) use ties::{stamp as tie_stamp, start as start_ties};

pub(super) const RULES: SqlRules = SqlRules {
    routines: packages,
    clauses,
    tables: Some(|src| TableSites {
        sites: table_sites(src),
        ..TableSites::default()
    }),
    scan: Some(scan),
    ..SqlRules::DEFAULT
};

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
fn packages(view: &mut SqlView) {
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
    for cap in START.captures_iter(&view.code) {
        let Some(header) = cap.get(0) else {
            continue;
        };
        let package = String::from_utf8_lossy(&cap[2]);
        let mut pos = header.end();
        let mut routines = Vec::new();
        while let Some(r) = ROUTINE.captures(&view.code[pos..]) {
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
        let Some(end) = END.captures(&view.code[pos..]) else {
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
        view.declarations.push(entity(
            view.src,
            header.start(),
            pos,
            "module",
            package.into_owned(),
        ));
        for (start, end, name) in routines {
            view.declarations
                .push(entity(view.src, start, end, "function", name));
        }
        if let Some(slash) = SLASH.find(&view.code[pos..]) {
            pos += slash.end();
        }
        blank(&mut view.masked[header.start()..pos]);
    }
}

fn clauses(masked: &mut [u8], search: &[u8]) -> Option<usize> {
    // Match sized Oracle types in column declarations, never the table
    // or column identifier itself.
    static ORACLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(?:\(|,)\s*(?:\w+|"\s+")\s+(varchar2)\s*\(\s*\d+\s*\)"#)
    });
    for cap in ORACLE.captures_iter(search) {
        let Some(cap_group1) = cap.get(1) else {
            continue;
        };
        replacement(&mut masked[cap_group1.range()], b"varchar");
    }
    None
}

// ---- pipeline for a detected file ----

pub(super) const PIPELINE: Pipeline = Pipeline {
    base: &BaseRules {
        inline_data: normalize_text,
        routines: declarations,
        calls,
    },
    guesses: &[],
    clauses: &[SqlDialect::Oracle],
};

// Nesting beyond this is not hand-written code. The reader recurses once per
// block, so a hostile file must not choose its depth.
const MAX_DEPTH: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Word,
    /// A name in double quotes.
    Quoted,
    Literal,
    Punct,
    /// A `/` or `.` alone on its line, which ends the SQL*Plus buffer.
    Terminator,
}

#[derive(Clone, Copy, Debug)]
struct Token {
    start: usize,
    end: usize,
    kind: Kind,
}

struct Declaration {
    range: Range<usize>,
    kind: &'static str,
    name: String,
    /// Whether this is a function that can be called without arguments.
    value: bool,
}

/// A statement of plain SQL, for the grammar if it can read it.
struct Statement {
    range: Range<usize>,
    /// The offset of a `/` that ends the statement in place of a semicolon.
    slash: Option<usize>,
    declarations: Vec<Declaration>,
    /// Hide the statement even if the grammar accepts it: it has no node for
    /// the declaration, nothing separates the statement from the next one, or
    /// the statement is not valid.
    always: bool,
}

#[derive(Default)]
struct Reading {
    comments: Vec<Range<usize>>,
    /// Literals and the length of their opening and closing delimiters.
    literals: Vec<(Range<usize>, usize, usize)>,
    /// Client lines. An `EXEC` line keeps its statement in `executed`.
    client: Vec<Range<usize>>,
    executed: Vec<Range<usize>>,
    declarations: Vec<Declaration>,
    /// PL/SQL units.
    units: Vec<Range<usize>>,
    statements: Vec<Statement>,
    /// Names that precede a parenthesis without being called.
    uncalled: Vec<Range<usize>>,
    /// Names called without parentheses.
    bare: Vec<Range<usize>>,
    /// Names that PL/SQL uses as values, and where each one ends.
    values: Vec<(Vec<String>, Range<usize>)>,
    /// Declared names that keep their quotes when folded, without the quotes.
    exact: HashSet<String>,
    /// The names of parameters, variables and cursors.
    locals: HashSet<String>,
    /// White space of more than one byte.
    spaces: Vec<Range<usize>>,
    /// Each `/` that divides.
    divisions: Vec<usize>,
    sites: Vec<tables::Site>,
    /// Where text is not valid Oracle SQL. Only a checking reader looks for all.
    faults: Vec<usize>,
    /// Faults in text that a second reader does not see.
    hidden: Vec<usize>,
    /// For `BaseView::skipped`.
    skipped: Vec<Range<usize>>,
}

struct Reader<'a> {
    src: &'a [u8],
    pos: usize,
    limit: usize,
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
    /// Read only the first branch of `$IF`. Reading every branch finds more,
    /// but the branches can hold alternative halves of one block.
    first_branch: bool,
    directives: bool,
    /// `$IF` without `$END` so far.
    conditions: i32,
    /// Whether to look for faults.
    check: bool,
    /// Whether a unit or statement before this one has its terminator.
    terminated: bool,
    /// The start of a comment, literal or quoted name without an end.
    unclosed: Option<usize>,
    out: Reading,
}

fn word_byte(b: u8) -> bool {
    keyword_char(b) || b == b'#' || b == b'&'
}

/// The spelling under which two names are the same. Oracle folds a name without
/// quotes to upper case, so `"ORDERS"` is the table `orders`, but `"Orders"` and
/// `"orders"` are others. Those keep their quotes, which no folded name has.
fn folded(name: &str) -> String {
    match name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
        Some(inner) if inner.chars().any(char::is_lowercase) => name.to_owned(),
        Some(inner) => inner.to_lowercase(),
        None => name.trim_end_matches('.').to_lowercase(),
    }
}

/// The size of the white space that the text starts with. The lexer of Oracle
/// also skips the wide space U+3000, and its own scripts hold U+2003. Take every
/// Unicode space, since none of them can be part of a name.
fn space(text: &[u8]) -> usize {
    match text {
        [b, ..] if b.is_ascii_whitespace() => 1,
        [0xe3, 0x80, 0x80, ..] | [0xe2, 0x80, 0x80..=0x8a | 0xaf, ..] | [0xe2, 0x81, 0x9f, ..] => 3,
        [0xc2, 0xa0, ..] => 2,
        _ => 0,
    }
}

/// The size of the word that the text starts with.
fn word(text: &[u8]) -> usize {
    let digits = text.iter().take_while(|b| b.is_ascii_digit()).count();
    let mut size = digits;
    while size < text.len() && word_byte(text[size]) && space(&text[size..]) == 0 {
        size += 1;
    }
    // `5and` is a number and a word, but `5e3`, `5d` and `5M` are numbers.
    let rest = &text[digits..size];
    let word = rest.len() > 1 && rest.iter().all(u8::is_ascii_alphabetic);
    if digits > 0 && (word || rest.starts_with(b"$")) {
        return digits;
    }
    size
}

fn space_before(text: &[u8]) -> usize {
    text.iter().take_while(|b| b.is_ascii_whitespace()).count()
}

fn is(text: &[u8], words: &[&str]) -> bool {
    words
        .iter()
        .any(|w| text.eq_ignore_ascii_case(w.as_bytes()))
}

// The commands of the SQL*Plus Command Reference and their shortest spelling.
// `LOAD` is from SQLcl. `SET` is missing since SQL has statements of that name,
// and one-letter abbreviations are missing since they edit a typed buffer.
#[rustfmt::skip]
const CLIENT: &[&str] = &[
    "acc|ept", "ap|pend", "archive|", "argument|", "attr|ibute", "bre|ak", "bti|tle",
    "ch|ange", "cl|ear", "col|umn", "comp|ute", "config|", "conn|ect", "copy|",
    "def|ine", "del|", "desc|ribe", "disc|onnect", "ed|it", "exec|ute", "exit|", "get|",
    "help|", "hist|ory", "ho|st", "in|put", "li|st", "load|", "oerr|", "oradebug|",
    "passw|ord", "pau|se", "ping|", "pri|nt", "pro|mpt", "quit|", "recover|", "rem|ark",
    "repf|ooter", "reph|eader", "ru|n", "sav|e", "sho|w", "shutdown|", "spo|ol",
    "sta|rt", "startup|", "store|", "timi|ng", "tti|tle", "undef|ine", "var|iable",
    "whenever|", "xquery|",
];

// The system variables of SQL*Plus, and `SET` commands of SQLcl. Another word
// after `SET` is a damaged statement.
#[rustfmt::skip]
const SETTINGS: &[&str] = &[
    "appi|nfo", "array|size", "auto|commit", "autop|rint", "autorecovery|", "autot|race",
    "blo|ckterminator", "cmds|ep", "colinvi|sible", "colsep|", "con|cat", "copyc|ommit",
    "copytypecheck|", "ddl|", "def|ine", "describe|", "echo|", "editf|ile", "emb|edded",
    "encoding|", "errordetails|", "errorl|ogging", "esc|ape", "escchar|", "exitc|ommit",
    "feed|back", "flagger|", "flu|sh", "garbage|", "hea|ding", "heads|ep", "hist|ory",
    "instance|", "jsonprint|", "lin|esize", "lobof|fset", "lobprefetch|", "load|",
    "loadformat|", "logsource|", "long|", "longc|hunksize", "mark|up", "newp|age", "null|",
    "numf|ormat", "num|width", "pages|ize", "pau|se", "recsep|", "recsepchar|",
    "rowlimit|", "rowprefetch|", "scan|", "securedcol|", "serverout|put", "shift|inout",
    "show|mode", "space|", "sqlbl|anklines", "sqlc|ase", "sqlco|ntinue", "sqlformat|",
    "sqln|umber", "sqlplus|compatibility", "sqlpre|fix", "sqlp|rompt", "sqlt|erminator",
    "statementc|ache", "suf|fix", "tab|", "term|out", "ti|me", "timi|ng", "trim|out",
    "trims|pool", "und|erline", "ver|ify", "wra|p", "xmlopt|imizationcheck", "xquery|",
];

/// Whether the word is a client command or an abbreviation of one.
fn command(word: &[u8], known: &[&str]) -> bool {
    known.iter().any(|spelling| {
        let shortest = spelling.find('|').unwrap_or_default();
        let full = spelling.bytes().filter(|&b| b != b'|');
        (shortest..spelling.len()).contains(&word.len())
            && word
                .iter()
                .zip(full)
                .all(|(a, b)| a.eq_ignore_ascii_case(&b))
    })
}

#[rustfmt::skip]
const METHOD_MODIFIERS: &[&str] = &[
    "member", "static", "constructor", "map", "order", "final", "overriding", "not",
    "instantiable",
];

impl<'a> Reader<'a> {
    fn new(src: &'a [u8]) -> Self {
        Self {
            src,
            pos: 0,
            limit: src.len(),
            tokens: Vec::new(),
            at: 0,
            depth: 0,
            first_branch: false,
            directives: false,
            conditions: 0,
            check: false,
            terminated: false,
            unclosed: None,
            out: Reading::default(),
        }
    }

    /// A reader that also looks for faults.
    fn checked(src: &'a [u8]) -> Self {
        Self {
            check: true,
            ..Self::new(src)
        }
    }

    /// Match the first `size` tokens with a rule of the grammar. Returns where
    /// the match ends and how far the longest attempt came.
    /// With `exact`, a token that the grammar only passes over matches nothing.
    fn sentence(&mut self, rule: &str, size: usize, exact: bool) -> (Option<usize>, usize) {
        let _ = size.checked_sub(1).and_then(|last| self.fill(last));
        let tokens = self.tokens.iter().take(size).map(|t| {
            let class = match t.kind {
                _ if self.unclosed == Some(t.start) => syntax::Class::Open,
                Kind::Word => syntax::Class::Word,
                Kind::Quoted => syntax::Class::Quoted,
                Kind::Literal => syntax::Class::Literal,
                Kind::Punct
                    if self.src[t.start] == b'-'
                        && self.src[t.end..self.line_end(t.end)]
                            .trim_ascii()
                            .is_empty() =>
                {
                    syntax::Class::Joint
                }
                Kind::Punct | Kind::Terminator => syntax::Class::Mark,
            };
            (class, &self.src[t.start..t.end])
        });
        syntax::matches(rule, tokens, exact)
    }

    /// Record a fault unless the first `size` tokens are one sentence of the
    /// grammar. Returns where such a sentence ends.
    fn validate(&mut self, rule: &str, size: usize) -> Option<usize> {
        let (mut end, mut far) = self.sentence(rule, size, false);
        if end != Some(size) && self.directives {
            // Together the branches of `$IF` need not be one sentence.
            let mut first = Self {
                pos: self.fill(0)?.start,
                limit: self.end_of(size),
                first_branch: true,
                ..Self::new(self.src)
            };
            while first.fill(first.tokens.len()).is_some() {}
            let count = first.tokens.len();
            if first.sentence(rule, count, false).0 == Some(count) {
                end = Some(size);
            }
        }
        if self.conditions != 0 {
            end = None;
            far = 0;
        }
        if end != Some(size) {
            self.fault(far.min(size.saturating_sub(1)));
        } else if self.check {
            self.misspelled(size);
            if !self.directives && self.sentence(rule, size, true).0 != Some(size) {
                let span = self.tokens[0].start..self.end_of(size);
                self.out.skipped.push(span);
            }
        }
        end
    }

    // `prcoedure run;` declares a variable, and where the grammar takes any word
    // it also takes `talbe`. A real name is rarely a keyword with two letters
    // swapped, and then the file uses it more than once.
    fn misspelled(&mut self, size: usize) {
        for i in 0..size {
            let Some(t) = self.fill(i).filter(|t| t.kind == Kind::Word) else {
                continue;
            };
            let word = &self.src[t.start..t.end];
            if !syntax::swapped(word) || self.on(i + 1, &["."]) || i > 0 && self.on(i - 1, &["."]) {
                continue;
            }
            let uses = self
                .src
                .windows(word.len())
                .filter(|w| w.eq_ignore_ascii_case(word));
            if uses.count() == 1 {
                self.fault(i);
                return;
            }
        }
    }

    fn fault(&mut self, i: usize) {
        if let Some(t) = self.fill(i) {
            self.out.faults.push(t.start);
        }
    }

    fn line_end(&self, from: usize) -> usize {
        self.src[from..self.limit]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(self.limit, |n| from + n)
    }

    fn alone(&self, at: usize) -> bool {
        self.src[..at]
            .iter()
            .rev()
            .take_while(|&&b| b != b'\n')
            .all(u8::is_ascii_whitespace)
            && self.src[at + 1..self.line_end(at)]
                .iter()
                .all(u8::is_ascii_whitespace)
    }

    fn skip_trivia(&mut self) {
        while self.pos < self.limit {
            let rest = &self.src[self.pos..self.limit];
            let space = space(rest);
            if space > 0 {
                if space > 1 {
                    self.out.spaces.push(self.pos..self.pos + space);
                }
                self.pos += space;
                continue;
            }
            let end = if rest.starts_with(b"--") {
                self.line_end(self.pos)
            } else if rest.starts_with(b"/*") {
                // Unlike PostgreSQL, Oracle ends a comment at the first `*/`.
                rest[2..].windows(2).position(|w| w == b"*/").map_or_else(
                    || {
                        self.out.hidden.push(self.pos);
                        self.limit
                    },
                    |n| self.pos + n + 4,
                )
            } else {
                return;
            };
            self.out.comments.push(self.pos..end);
            self.pos = end;
        }
    }

    // `q'[...]'` ends at the matching bracket, or the same character, directly
    // before a quote. Other literals double the quotes that they contain.
    fn literal(&mut self, start: usize, prefix: usize) -> Token {
        let open = start + prefix;
        let alternative = prefix > 0 && matches!(self.src[open - 1], b'q' | b'Q');
        let mut end = self.limit;
        let (mut before, mut after) = (1, 0);
        if let Some(&delimiter) = self.src[..self.limit].get(open + 1).filter(|_| alternative) {
            let close = match delimiter {
                b'[' => b']',
                b'{' => b'}',
                b'(' => b')',
                b'<' => b'>',
                other => other,
            };
            before = 2;
            if let Some(n) = self.src[open + 2..self.limit]
                .windows(2)
                .position(|w| w == [close, b'\''])
                // A delimiter can be longer than a byte. Its last one repeats.
                .filter(|_| delimiter.is_ascii())
            {
                end = open + 2 + n + 2;
                after = 2;
            } else if let Some((size, n)) = std::str::from_utf8(&self.src[open + 1..self.limit])
                .ok()
                .filter(|_| !delimiter.is_ascii())
                .and_then(|text| {
                    let size = text.chars().next()?.len_utf8();
                    let close = format!("{}'", &text[..size]);
                    text[size..].find(&close).map(|n| (size, n))
                })
            {
                before = 1 + size;
                after = 1 + size;
                end = open + 1 + size + n + size + 1;
            }
        } else {
            let mut i = open + 1;
            while i < self.limit {
                if self.src[i] == b'\'' {
                    if self.src[..self.limit].get(i + 1) != Some(&b'\'') {
                        end = i + 1;
                        after = 1;
                        break;
                    }
                    i += 1;
                }
                i += 1;
            }
        }
        if after == 0 {
            self.unclosed = Some(start);
        }
        self.out.literals.push((open..end, before, after));
        Token {
            start,
            end,
            kind: Kind::Literal,
        }
    }

    fn lex(&mut self) -> Option<Token> {
        self.skip_trivia();
        let start = self.pos;
        let rest = &self.src[start..self.limit];
        let &first = rest.first()?;
        let quote = match rest {
            [b'\'', ..] => Some(0),
            [b'q' | b'Q' | b'n' | b'N', b'\'', ..] => Some(1),
            [b'n' | b'N', b'q' | b'Q', b'\'', ..] => Some(2),
            _ => None,
        };
        let token = |end, kind| Token { start, end, kind };
        let found = if let Some(prefix) = quote {
            self.literal(start, prefix)
        } else if first == b'"' {
            let end = rest[1..].iter().position(|&b| b == b'"');
            if end.is_none() {
                self.unclosed = Some(start);
            }
            token(end.map_or(self.limit, |n| start + n + 2), Kind::Quoted)
        } else if word_byte(first) {
            let mut end = start + word(rest);
            // A period ends a substitution variable, as in `&owner..orders`.
            if self.src[start..end].contains(&b'&')
                && self.src[end..self.limit].starts_with(b".")
                && !self.alone(end)
            {
                end += 1;
                end += word(&self.src[end..self.limit]);
            }
            token(end, Kind::Word)
        } else if matches!(first, b'/' | b'.') && self.alone(start) {
            token(start + 1, Kind::Terminator)
        } else {
            if first == b'/' {
                self.out.divisions.push(start);
            }
            let two = matches!(
                rest.get(..2),
                Some(b"<<" | b">>" | b":=" | b".." | b"=>" | b"||")
            );
            token(start + 1 + usize::from(two), Kind::Punct)
        };
        self.pos = found.end;
        Some(found)
    }

    // Conditional compilation: the condition itself is never part of a block.
    fn skip_directive(&mut self, closing: &[&str]) {
        let mut nested = 0;
        while let Some(t) = self.lex() {
            if t.kind == Kind::Terminator {
                self.pos = t.start;
                return;
            }
            let text = &self.src[t.start..t.end];
            if nested == 0 && is(text, closing) {
                return;
            }
            if is(text, &["$if"]) {
                nested += 1;
            } else if is(text, &["$end"]) && nested > 0 {
                nested -= 1;
            }
        }
    }

    fn fill(&mut self, i: usize) -> Option<Token> {
        while self.tokens.len() <= i {
            let t = self.lex()?;
            let text = &self.src[t.start..t.end];
            if text[0] == b'$' && t.kind == Kind::Word {
                if !self.first_branch {
                    self.conditions += i32::from(is(text, &["$if"]));
                    self.conditions -= i32::from(is(text, &["$end"]));
                }
                if is(text, &["$if"]) || is(text, &["$elsif"]) && !self.first_branch {
                    self.directives = true;
                    self.skip_directive(&["$then"]);
                    continue;
                }
                if is(text, &["$elsif", "$else"]) {
                    if self.first_branch {
                        self.skip_directive(&["$end"]);
                    }
                    continue;
                }
                if is(text, &["$error"]) {
                    self.skip_directive(&["$end"]);
                    continue;
                }
                if is(text, &["$then"]) {
                    // `$IF` skips its own.
                    self.conditions = i32::MAX / 2;
                }
                if is(text, &["$end"]) {
                    continue;
                }
            }
            self.tokens.push(t);
        }
        Some(self.tokens[i])
    }

    fn text(&mut self, i: usize) -> &'a [u8] {
        let src = self.src;
        self.fill(i).map_or(&[], |t| &src[t.start..t.end])
    }

    fn kind(&mut self, i: usize) -> Option<Kind> {
        self.fill(i).map(|t| t.kind)
    }

    /// Whether token `i` is one of these keywords or marks.
    fn on(&mut self, i: usize, words: &[&str]) -> bool {
        is(self.text(i), words)
    }

    // A word after a period is a name, even one such as `t.delete`.
    fn keyword(&mut self, i: usize, words: &[&str]) -> bool {
        self.on(i, words) && (i == 0 || !self.on(i - 1, &["."]))
    }

    fn named(&mut self, i: usize) -> bool {
        matches!(self.kind(i), Some(Kind::Word | Kind::Quoted)) && !self.text(i)[0].is_ascii_digit()
    }

    fn take(&mut self, words: &[&str]) -> Option<()> {
        self.on(self.at, words).then(|| self.at += 1)
    }

    /// The parts of the name at token `i` and the index after it.
    fn path(&mut self, mut i: usize) -> Option<(Vec<Token>, usize)> {
        let mut parts = Vec::new();
        loop {
            if !self.named(i) {
                return None;
            }
            parts.push(self.fill(i)?);
            if !self.on(i + 1, &["."]) {
                return Some((parts, i + 1));
            }
            i += 2;
        }
    }

    fn spelling(&self, parts: &[Token]) -> String {
        parts
            .iter()
            .map(|t| String::from_utf8_lossy(&self.src[t.start..t.end]).into_owned())
            .map(|s| s.trim_matches('"').trim_end_matches('.').to_owned())
            .collect::<Vec<_>>()
            .join(".")
    }

    fn name(&mut self) -> Option<String> {
        let (parts, next) = self.path(self.at)?;
        self.at = next;
        for &t in &parts {
            self.out.uncalled.push(t.start..t.end);
            if let Some(name) = self.folded(t).strip_prefix('"') {
                self.out.exact.insert(name.trim_end_matches('"').to_owned());
            }
        }
        Some(self.spelling(&parts))
    }

    /// The index after the group that opens at token `i`.
    fn group(&mut self, mut i: usize) -> Option<usize> {
        let mut depth = 0;
        loop {
            match self.text(i) {
                b"(" => depth += 1,
                b")" => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i + 1);
                    }
                }
                b";" | b"" => return None,
                _ if self.kind(i) == Some(Kind::Terminator) => return None,
                _ => {}
            }
            i += 1;
        }
    }

    fn end_of(&mut self, i: usize) -> usize {
        i.checked_sub(1)
            .and_then(|i| self.fill(i))
            // The text breaks off in here.
            .map_or(self.src.len(), |t| t.end)
    }

    fn declare(&mut self, start: usize, kind: &'static str, name: String) {
        let end = self.end_of(self.at);
        self.out.declarations.push(Declaration {
            range: start..end,
            kind,
            name,
            value: false,
        });
    }

    fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        if self.depth == MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let result = read(self);
        self.depth -= 1;
        result
    }

    // `END` and the name that Oracle compares with the header.
    fn close(&mut self, name: &str) -> Option<()> {
        if self.named(self.at) {
            let (parts, next) = self.path(self.at)?;
            let found = self.spelling(&parts[parts.len() - 1..]);
            let own = name.rsplit('.').next().unwrap_or_default();
            if !found.eq_ignore_ascii_case(own) && !found.contains('&') && !own.contains('&') {
                return None;
            }
            self.at = next;
        }
        self.take(&[";"])
    }

    /// A procedure or function from its first modifier on. `prefix` names the
    /// unit around it. Only a specification declares routines without a body:
    /// elsewhere such a header announces a definition that follows.
    fn routine(&mut self, start: usize, prefix: &str, specification: bool) -> Option<()> {
        let function = self.on(self.at, &["function"]);
        self.at += 1;
        let own = self.name()?;
        let name = if prefix.is_empty() {
            own
        } else {
            format!("{prefix}.{own}")
        };
        let mut returns = false;
        let mut optional = true;
        // `AGGREGATE USING type` and `PIPELINED USING type` replace the body.
        let mut implemented = false;
        loop {
            if self.on(self.at, &["("]) {
                let next = self.group(self.at)?;
                if !returns {
                    optional = self.parameters(self.at, next);
                }
                self.at = next;
                continue;
            }
            if self.on(self.at, &[";"]) {
                self.at += 1;
                if function != returns {
                    return None;
                }
                if specification || implemented {
                    self.declare(start, "function", name);
                    self.value(function && optional);
                }
                return Some(());
            }
            // A constructor returns `SELF AS RESULT`.
            if self.on(self.at, &["self"]) && self.on(self.at + 1, &["as"]) {
                self.at += 3;
                continue;
            }
            if self.keyword(self.at, &["is", "as"]) {
                self.at += 1;
                break;
            }
            if matches!(self.kind(self.at)?, Kind::Terminator) {
                return None;
            }
            returns |= self.keyword(self.at, &["return"]);
            implemented |= self.keyword(self.at, &["using"]);
            self.at += 1;
        }
        if function != returns {
            return None;
        }
        // The body of a call specification is in another language.
        if self.on(self.at, &["language", "external", "mle"]) {
            self.inline_source()?;
            self.skip_declaration()?;
        } else {
            self.nested(|r| {
                // Redundant here, but the compiler accepts it.
                let _ = r.take(&["declare"]);
                r.section(&name, false)?;
                r.take(&["begin"])?;
                r.block()
            })?;
            self.close(&name)?;
        }
        self.declare(start, "function", name);
        self.value(function && optional);
        Some(())
    }

    fn value(&mut self, value: bool) {
        if let Some(d) = self.out.declarations.last_mut() {
            d.value = value;
        }
    }

    /// Read the names in a parameter list. Returns whether all have a default.
    fn parameters(&mut self, from: usize, to: usize) -> bool {
        let mut depth = 0;
        let mut optional = true;
        let mut default = true;
        for i in from..to {
            if depth == 1 && self.on(i, &[",", ")"]) {
                optional &= default;
            }
            if self.on(i, &["("]) {
                depth += 1;
            } else if self.on(i, &[")"]) {
                depth -= 1;
            }
            if depth == 1 && self.on(i, &["(", ","]) {
                default = false;
                self.local(i + 1);
            }
            default |= self.keyword(i, &[":=", "default"]);
        }
        optional
    }

    /// Remember the name at token `i`, which hides a routine or table.
    fn local(&mut self, i: usize) {
        if let Some(t) = self.fill(i).filter(|_| self.named(i)) {
            let name = self.folded(t);
            self.out.locals.insert(name);
        }
    }

    // `MLE LANGUAGE JAVASCRIPT {{ ... }}`. The author chooses the delimiters. The
    // source between them is not SQL, so read no token of it.
    fn inline_source(&mut self) -> Option<()> {
        if !self.on(self.at, &["mle"]) || !self.on(self.at + 1, &["language"]) {
            return Some(());
        }
        self.at += 2;
        let language = self.fill(self.at)?;
        self.at += 1;
        let mut open = language.end;
        loop {
            open += self.src[open..self.limit]
                .iter()
                .take_while(|b| b.is_ascii_whitespace())
                .count();
            let rest = &self.src[open..self.limit];
            if !(rest.len() > 4 && is(&rest[..4], &["pure"]) && !word_byte(rest[4])) {
                break;
            }
            open += 4;
        }
        let rest = &self.src[open..self.limit];
        let &first = rest.first()?;
        let close = match first {
            // The lexer knows literals.
            b'\'' | b'q' | b'Q' if first == b'\'' || rest.get(1) == Some(&b'\'') => return Some(()),
            b'{' => b'}',
            b'<' => b'>',
            b'(' => b')',
            b'[' => b']',
            other => other,
        };
        let size = if close == first {
            rest.iter().take_while(|b| !b.is_ascii_whitespace()).count()
        } else {
            rest.iter().take_while(|&&b| b == first).count()
        };
        let closing = if close == first {
            rest[..size].to_vec()
        } else {
            vec![close; size]
        };
        let from = open + size;
        let to = from
            + self.src[from..self.limit]
                .windows(size)
                .position(|w| w == closing)?;
        self.out.comments.push(from..to);
        self.pos = to + size;
        Some(())
    }

    // One variable, type, exception, pragma or cursor, through its semicolon.
    fn skip_declaration(&mut self) -> Option<()> {
        if self.on(self.at, &["cursor"]) && self.named(self.at + 1) {
            let t = self.fill(self.at + 1)?;
            self.out.uncalled.push(t.start..t.end);
            self.local(self.at + 1);
        } else if !self.on(self.at, &["type", "subtype", "pragma"]) {
            self.local(self.at);
        }
        let mut default = false;
        loop {
            if self.on(self.at, &[";"]) {
                self.at += 1;
                return Some(());
            }
            if default {
                self.used(1);
            }
            default |= self.keyword(self.at, &[":=", "default"]);
            if self.kind(self.at)? == Kind::Terminator {
                return None;
            }
            if self.keyword(self.at, &["select", "with"]) {
                self.query()?;
            } else {
                self.at += 1;
            }
        }
    }

    /// Declarations up to the `BEGIN` or `END` that follows them.
    fn section(&mut self, prefix: &str, specification: bool) -> Option<()> {
        loop {
            if self.on(self.at, &["begin", "end"]) {
                return Some(());
            }
            let start = self.fill(self.at)?.start;
            let first = self.at;
            while self.on(self.at, METHOD_MODIFIERS) {
                self.at += 1;
            }
            if self.on(self.at, &["procedure", "function"]) {
                let header = self.at;
                if self
                    .nested(|r| r.routine(start, prefix, specification))
                    .is_none()
                {
                    self.fault(self.at);
                    let reached = self.at;
                    let resumed = self.resume(first, header);
                    self.lost(start, header, prefix);
                    self.salvage(header, self.at.max(reached));
                    resumed?;
                }
                continue;
            }
            self.at = first;
            if self.on(self.at, &["before", "after", "instead"]) {
                self.timing_point(prefix)?;
            } else {
                self.skip_declaration()?;
            }
        }
    }

    /// Continue after a damaged routine, at the next routine of the same
    /// section or at the end of the unit.
    fn resume(&mut self, first: usize, header: usize) -> Option<()> {
        let column = |r: &mut Self, i: usize| {
            let start = r.fill(i).map_or(0, |t| t.start);
            let line = r.src[..start].iter().rev().take_while(|&&b| b != b'\n');
            line.count()
        };
        let own = column(self, first);
        let mut i = self.at.max(header + 2);
        loop {
            if matches!(self.kind(i), None | Some(Kind::Terminator)) {
                self.at = i;
                return None;
            }
            if self.on(i, &["end"]) {
                let after = i + 1 + usize::from(self.named(i + 1));
                if self.on(after, &[";"])
                    && (matches!(self.kind(after + 1), None | Some(Kind::Terminator))
                        || self.on(after + 1, &["create"]))
                {
                    self.at = i;
                    return Some(());
                }
            }
            if self.on(i, &["procedure", "function"]) && self.named(i + 1) {
                let mut start = i;
                while start > header + 1 && self.on(start - 1, METHOD_MODIFIERS) {
                    start -= 1;
                }
                let found = column(self, start);
                if found <= own {
                    self.at = start;
                    return (found == own).then_some(());
                }
            }
            i += 1;
        }
    }

    /// Declare the routine whose body is damaged, up to the current token.
    fn lost(&mut self, start: usize, header: usize, prefix: &str) {
        let reached = std::mem::replace(&mut self.at, header + 1);
        let name = self.name();
        self.at = reached;
        if let Some(name) = name {
            let name = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}.{name}")
            };
            self.declare(start, "function", name);
        }
    }

    /// Record the tables of the SQL in damaged text.
    fn salvage(&mut self, from: usize, to: usize) {
        let mut i = from;
        while i < to {
            let begins = i == from
                || self.on(
                    i - 1,
                    &[";", "then", "else", "begin", "loop", "(", "is", "for"],
                );
            if begins
                && self.on(
                    i,
                    &["select", "with", "insert", "update", "delete", "merge"],
                )
            {
                let mut depth = 0;
                let mut end = i;
                while end < to && !self.on(end, &[";"]) && depth >= 0 {
                    depth += i32::from(self.on(end, &["("]));
                    depth -= i32::from(self.on(end, &[")"]));
                    end += 1;
                }
                self.tables(i, end, None);
                i = end;
            }
            i += 1;
        }
    }

    // `BEFORE EACH ROW IS ... END BEFORE EACH ROW;` in a compound trigger.
    fn timing_point(&mut self, prefix: &str) -> Option<()> {
        while !self.on(self.at, &["is"]) {
            if self.kind(self.at)? != Kind::Word {
                return None;
            }
            self.at += 1;
        }
        self.at += 1;
        self.nested(|r| {
            r.section(prefix, false)?;
            r.take(&["begin"])?;
            r.block()
        })?;
        while self.kind(self.at) == Some(Kind::Word) {
            self.at += 1;
        }
        self.take(&[";"])
    }

    /// Statements after `BEGIN`, through the `END` that matches it.
    fn block(&mut self) -> Option<()> {
        let mut cases = 0;
        let mut starts = true;
        let mut forall = false;
        loop {
            let token = self.fill(self.at)?;
            if token.kind == Kind::Terminator {
                return None;
            }
            let begins = std::mem::take(&mut starts);
            // A routine cannot start here. The block before it lacks an END.
            if begins && self.on(self.at, &["procedure", "function", "create"]) {
                return None;
            }
            if self.on(self.at, &["for"]) {
                self.local(self.at + 1);
            }
            self.used(usize::from(begins) * 2);
            if begins {
                forall = self.on(self.at, &["forall"]);
                if let Some((parts, next)) = self.path(self.at) {
                    if self.on(next, &[";"]) {
                        self.bare_call(&parts);
                    }
                }
            }
            if self.on(self.at, &[";", ">>"]) || self.keyword(self.at, &["then", "else", "loop"]) {
                starts = true;
            } else if self.keyword(self.at, &["begin"]) {
                self.at += 1;
                self.nested(Self::block)?;
                continue;
            } else if begins && self.on(self.at, &["declare"]) {
                self.at += 1;
                self.nested(|r| {
                    r.section("", false)?;
                    r.take(&["begin"])?;
                    r.block()
                })?;
                continue;
            } else if self.keyword(self.at, &["case"]) {
                cases += 1;
            } else if self.keyword(self.at, &["end"]) {
                if self.on(self.at + 1, &["if", "loop"]) {
                    self.at += 1;
                } else if cases > 0 {
                    cases -= 1;
                    if self.on(self.at + 1, &["case"]) {
                        self.at += 1;
                    }
                } else {
                    self.at += 1;
                    return Some(());
                }
            } else if self.keyword(self.at, &["select"])
                || self.keyword(self.at, &["with"])
                    && (begins || self.at > 0 && self.on(self.at - 1, &["(", "for"]))
                || (begins || forall)
                    && self.keyword(self.at, &["insert", "update", "delete", "merge"])
            {
                self.query()?;
                continue;
            }
            self.at += 1;
        }
    }

    /// Record the name at the current token if it can be a function without
    /// arguments. `least` is the number of parts from which a name is no target
    /// or call.
    fn used(&mut self, least: usize) {
        let i = self.at;
        if i > 0 && self.on(i - 1, &[".", ":", "%", "end", "goto", "<<", "@", "raise"]) {
            return;
        }
        let Some((parts, next)) = self.path(i) else {
            return;
        };
        let statement = least == 2;
        if statement || self.on(next, &["(", ":=", "=>", "%", "@", ":", ">>"]) {
            return;
        }
        if let Some(last) = parts.last() {
            let name = parts.iter().map(|&t| self.folded(t)).collect();
            self.out.values.push((name, last.start..last.end));
        }
    }

    fn bare_call(&mut self, parts: &[Token]) {
        #[rustfmt::skip]
const STATEMENTS: &[&str] = &[
    "null", "return", "exit", "continue", "commit", "rollback", "raise", "end",
];
        const COLLECTIONS: &[&str] = &["delete", "extend", "trim"];
        let Some(last) = parts.last() else { return };
        let text = &self.src[last.start..last.end];
        if if parts.len() == 1 {
            is(text, STATEMENTS)
        } else {
            is(text, COLLECTIONS)
        } {
            return;
        }
        self.out.bare.push(last.start..last.end);
    }

    /// SQL inside PL/SQL, up to its semicolon or the parenthesis around it.
    fn query(&mut self) -> Option<()> {
        let start = self.at;
        let mut depth = 0;
        loop {
            match self.text(self.at) {
                b"" => return None,
                b";" => break,
                b"(" => depth += 1,
                b")" if depth == 0 => break,
                b")" => depth -= 1,
                _ if self.kind(self.at) == Some(Kind::Terminator) => return None,
                _ => {}
            }
            self.at += 1;
        }
        self.tables(start, self.at, None);
        self.qualified(start, self.at);
        Some(())
    }

    /// The names of SQL that can be functions of a package. A name of one part
    /// can be a column, and the first part can be the alias of a table.
    fn qualified(&mut self, from: usize, to: usize) {
        let known = self.out.values.len();
        let after = std::mem::replace(&mut self.at, from);
        let mut aliases = HashSet::new();
        while self.at < to {
            if self.on(self.at + 1, &["."]) {
                self.used(1);
            } else if self.named(self.at) && (self.at == 0 || !self.on(self.at - 1, &["."])) {
                if let Some(t) = self.fill(self.at) {
                    aliases.insert(self.folded(t));
                }
            }
            self.at += 1;
        }
        self.at = after;
        let mut i = known;
        while i < self.out.values.len() {
            let parts = &self.out.values[i].0;
            if parts.len() < 2 || aliases.contains(&parts[0]) {
                self.out.values.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }

    /// `orders%ROWTYPE` and `orders.id%TYPE` depend on a table.
    fn attributes(&mut self, to: usize) {
        for i in 1..to {
            if !self.on(i, &["%"]) || !self.on(i + 1, &["type", "rowtype"]) {
                continue;
            }
            let mut first = i - 1;
            while first > 1 && self.on(first - 1, &["."]) {
                first -= 2;
            }
            let Some((mut parts, _)) = self.path(first) else {
                continue;
            };
            // The name of a variable has one part.
            if self.on(i + 1, &["type"]) {
                parts.pop();
            }
            let Some(&t) = parts.first() else { continue };
            let table: Vec<_> = parts.iter().map(|&t| self.folded(t)).collect();
            if !self.out.locals.contains(&table[0]) {
                self.out.sites.push(tables::Site {
                    offset: t.start,
                    line: 0,
                    table,
                    kind: "sql_read",
                    alter: None,
                });
            }
        }
    }

    /// Finish a unit: its variables hide functions and tables only inside it.
    fn settle(&mut self, to: usize, values: usize) {
        self.attributes(to);
        let locals = std::mem::take(&mut self.out.locals);
        let found = self.out.values.split_off(values);
        self.out
            .values
            .extend(found.into_iter().filter(|(n, _)| !locals.contains(&n[0])));
    }

    fn unit(&mut self, start: usize, what: &[u8]) -> Option<()> {
        self.at += 1;
        let body = self.take(&["body"]).is_some();
        if is(what, &["procedure", "function"]) {
            self.at -= 1;
            return self.routine(start, "", false);
        }
        while self.on(self.at, &["if", "not", "exists"]) {
            self.at += 1;
        }
        let name = self.name()?;
        if is(what, &["trigger"]) {
            return self.trigger(start, name);
        }
        let package = is(what, &["package"]);
        let kind = if package { "module" } else { "type" };
        if !package && !body {
            return self.object_type(start, name);
        }
        while !self.keyword(self.at, &["is", "as"]) {
            if self.on(self.at, &[";"]) || self.kind(self.at)? == Kind::Terminator {
                return None;
            }
            self.at += 1;
        }
        self.at += 1;
        // A package starts before its routines, so reserve its place.
        let slot = self.out.declarations.len();
        self.declare(start, kind, name.clone());
        loop {
            self.section(&name, !body)?;
            if self.take(&["begin"]).is_some() {
                if !body {
                    return None;
                }
                self.nested(Self::block)?;
            } else {
                self.take(&["end"])?;
            }
            let closed = self.close(&name);
            // An END too many closes the package before its last routine.
            if self.on(self.at, &["procedure", "function"]) && self.named(self.at + 1) {
                self.fault(self.at);
                continue;
            }
            closed?;
            break;
        }
        self.out.declarations[slot].range.end = self.end_of(self.at);
        Some(())
    }

    fn trigger(&mut self, start: usize, name: String) -> Option<()> {
        let mut subject = None;
        loop {
            if self.on(self.at, &["("]) {
                self.at = self.group(self.at)?;
                continue;
            }
            if matches!(self.kind(self.at)?, Kind::Terminator) || self.on(self.at, &[";"]) {
                return None;
            }
            if self.keyword(self.at, &["declare", "begin", "compound", "call"]) {
                break;
            }
            if subject.is_none() && self.keyword(self.at, &["on"]) {
                let mut i = self.at + 1;
                if self.on(i, &["nested"]) {
                    while !self.on(i, &["of"]) {
                        self.fill(i)?;
                        i += 1;
                    }
                    i += 1;
                }
                subject = Some(self.path(i)?.0);
            }
            self.at += 1;
        }
        // The event of a system trigger is on the schema or the database.
        if let Some(table) = subject.as_deref().and_then(<[Token]>::last) {
            if !is(
                &self.src[table.start..table.end],
                &["schema", "database", "pluggable"],
            ) {
                self.out.sites.push(tables::Site {
                    offset: table.start,
                    line: 0,
                    table: vec![self.folded(*table)],
                    kind: "sql_trigger_table",
                    alter: None,
                });
            }
        }
        if self.take(&["compound"]).is_some() {
            self.take(&["trigger"])?;
            self.section(&name, false)?;
            self.take(&["end"])?;
            self.close(&name)?;
        } else if self.take(&["call"]).is_some() {
            let (parts, next) = self.path(self.at)?;
            self.at = next;
            if self.on(self.at, &["("]) {
                self.at = self.group(self.at)?;
            } else if let Some(last) = parts.last() {
                self.out.bare.push(last.start..last.end);
            }
            let _ = self.take(&[";"]);
        } else {
            if self.take(&["declare"]).is_some() {
                self.section(&name, false)?;
            }
            self.take(&["begin"])?;
            self.nested(Self::block)?;
            self.close(&name)?;
        }
        self.declare(start, "trigger", name);
        Some(())
    }

    // The specification of a type is one list. Its methods are elements of it,
    // without a semicolon of their own.
    fn object_type(&mut self, start: usize, name: String) -> Option<()> {
        let slot = self.out.declarations.len();
        self.declare(start, "type", name.clone());
        let mut depth = 0;
        let mut element = false;
        loop {
            if depth == 1 && std::mem::take(&mut element) {
                let first = self.at;
                while self.on(self.at, METHOD_MODIFIERS) {
                    self.at += 1;
                }
                if self.at > first && self.on(self.at, &["procedure", "function"]) {
                    let begin = self.fill(first)?.start;
                    self.at += 1;
                    let own = self.name()?;
                    while !self.on(self.at, &[",", ")"]) {
                        if self.on(self.at, &["("]) {
                            self.at = self.group(self.at)?;
                        } else if self.on(self.at, &[";"])
                            || self.kind(self.at)? == Kind::Terminator
                        {
                            return None;
                        } else {
                            self.at += 1;
                        }
                    }
                    self.declare(begin, "function", format!("{name}.{own}"));
                    continue;
                }
                self.at = first;
            }
            match self.text(self.at) {
                b"(" => {
                    depth += 1;
                    element = depth == 1;
                }
                b")" => depth -= 1,
                b"," => element = depth == 1,
                b";" if depth == 0 => {
                    self.at += 1;
                    break;
                }
                b";" => return None,
                _ if matches!(self.kind(self.at), None | Some(Kind::Terminator)) => {
                    if depth != 0 {
                        return None;
                    }
                    break;
                }
                _ => {}
            }
            self.at += 1;
        }
        self.out.declarations[slot].range.end = self.end_of(self.at);
        Some(())
    }

    fn folded(&self, t: Token) -> String {
        folded(&String::from_utf8_lossy(&self.src[t.start..t.end]))
    }

    /// The table named at token `i`, unless it is a function or a remote table.
    fn table(&mut self, i: usize) -> Option<(Token, Vec<String>)> {
        // `ONLY (view)` and a parenthesized join hold a name.
        if self.on(i, &["("]) && !self.on(i + 1, &["select", "with"])
            || self.on(i, &["only", "containers", "shards"]) && self.on(i + 1, &["("])
        {
            return self.table(i + 1);
        }
        // `TABLE (collection)` is no table, even as the target of an INSERT.
        if self.on(i, &["table", "the"]) && self.on(i + 1, &["("]) {
            return None;
        }
        let (parts, next) = self.path(i)?;
        if self.on(next, &["(", "@"]) && !self.inserts(i) {
            return None;
        }
        if self.on(next, &["@"]) {
            return None;
        }
        Some((parts[0], parts.iter().map(|&t| self.folded(t)).collect()))
    }

    // `INSERT INTO t (a)` lists columns where a query would call a function.
    fn inserts(&mut self, i: usize) -> bool {
        i > 0 && self.on(i - 1, &["into", "references", "referencing"])
    }

    fn site(&mut self, i: usize, kind: &'static str, alter: Option<&Vec<String>>) {
        let Some((t, table)) = self.table(i) else {
            return;
        };
        self.out.sites.push(tables::Site {
            offset: t.start,
            line: 0,
            table,
            kind,
            alter: alter.cloned(),
        });
    }

    /// Record the tables that the SQL in `from..to` reads and writes.
    fn tables(&mut self, from: usize, to: usize, alter: Option<Vec<String>>) {
        let known = self.out.sites.len();
        let mut common = Vec::new();
        // For each open parenthesis, whether FROM inside it is an argument.
        let mut open = Vec::new();
        let multiple = self.on(from, &["insert"]) && self.on(from + 1, &["all", "first"]);
        let mut target = multiple;
        for i in from..to {
            if self.on(i, &["("]) {
                open.push(i > from && self.on(i - 1, &["extract", "trim"]));
            } else if self.on(i, &[")"]) {
                open.pop();
            }
            if self.kind(i) != Some(Kind::Word) || !self.keyword(i, KEYWORDS) {
                continue;
            }
            match self.text(i).to_ascii_lowercase().as_slice() {
                b"with" => self.common_tables(i, to, &mut common),
                b"select" => target = false,
                b"from" if open.last() != Some(&true) => {
                    let kind = if i > from && self.on(i - 1, &["delete"]) {
                        "sql_write"
                    } else {
                        "sql_read"
                    };
                    self.from_list(i + 1, to, kind);
                }
                b"join" | b"apply" => self.site(i + 1, "sql_read", None),
                b"using" if self.on(from, &["merge"]) && open.is_empty() => {
                    self.site(i + 1, "sql_read", None)
                }
                b"into" if target || i > from && self.on(i - 1, &["insert", "merge"]) => {
                    if let Some(t) = self.fill(i + 1) {
                        self.out.uncalled.push(t.start..t.end);
                    }
                    self.site(i + 1, "sql_write", None)
                }
                b"update" if i == from => self.site(i + 1, "sql_write", None),
                b"delete" if i == from && !self.on(i + 1, &["from"]) => {
                    self.site(i + 1, "sql_write", None)
                }
                b"truncate" if i == from && self.on(i + 1, &["table"]) => {
                    self.site(i + 2, "sql_write", None)
                }
                b"references" | b"referencing" => {
                    self.site(i + 1, "sql_foreign_key", alter.as_ref())
                }
                _ => {}
            }
        }
        let mut i = known;
        while i < self.out.sites.len() {
            let s = &self.out.sites[i];
            if s.kind == "sql_read"
                && s.table.len() == 1
                && common
                    .iter()
                    .any(|(name, after)| *name == s.table[0] && s.offset >= *after)
            {
                self.out.sites.remove(i);
            } else {
                i += 1;
            }
        }
        self.out.sites[known..].sort_by_key(|s| s.offset);
    }

    // A common table expression hides a table from the end of its own query on.
    fn common_tables(&mut self, mut i: usize, to: usize, out: &mut Vec<(String, usize)>) {
        loop {
            i += 1;
            if i >= to || !self.named(i) {
                return;
            }
            let Some(name) = self.fill(i) else { return };
            i += 1;
            if self.on(i, &["("]) {
                let Some(next) = self.group(i) else { return };
                i = next;
            }
            if !self.on(i, &["as"]) || !self.on(i + 1, &["("]) {
                return;
            }
            let Some(next) = self.group(i + 1) else {
                return;
            };
            out.push((self.folded(name), self.end_of(next)));
            i = next;
            if !self.on(i, &[","]) {
                return;
            }
        }
    }

    // `FROM a, b x, (SELECT ...) y`. Joined tables have a keyword of their own.
    fn from_list(&mut self, mut i: usize, to: usize, kind: &'static str) {
        let mut item = true;
        while i < to {
            if std::mem::take(&mut item) {
                self.site(i, kind, None);
            }
            if self.on(i, &["("]) {
                let Some(next) = self.group(i) else { return };
                i = next;
                continue;
            }
            if self.on(i, &[")"]) || self.keyword(i, AFTER_FROM) {
                return;
            }
            item = self.on(i, &[","]);
            i += 1;
        }
    }

    /// Read one SQL*Plus line at the start of a statement.
    fn client_line(&mut self) -> bool {
        let start = self.pos;
        if self.src[..start]
            .iter()
            .rev()
            .take_while(|&&b| b != b'\n')
            .any(|b| !b.is_ascii_whitespace())
        {
            return false;
        }
        let rest = &self.src[start..self.limit];
        let size = rest.iter().take_while(|&&b| word_byte(b)).count();
        let word = &rest[..size];
        // @@ reads a script, and @ @ lacks the name of one.
        if let [b'@', tail @ ..] = rest {
            let next = tail.trim_ascii_start();
            if next.len() < tail.len() && next.starts_with(b"@") {
                return false;
            }
        }
        let set = || {
            let tail = rest[size..].trim_ascii_start();
            let next = &tail[..tail.iter().take_while(|&&b| word_byte(b)).count()];
            command(next, SETTINGS)
        };
        if !(matches!(rest, [b'@' | b'!' | b'?', ..] | [b'$', b' ' | b'\t', ..])
            || command(word, CLIENT)
            || is(word, &["set"]) && set())
        {
            return false;
        }
        // A hyphen continues the command on the next line.
        let mut end = self.line_end(start);
        while end < self.limit && self.src[start..end].trim_ascii_end().ends_with(b"-") {
            end = self.line_end(end + 1);
        }
        if is(word, &["exec", "execute"]) {
            self.out.client.push(start..start + size);
            self.executed(start + size, end);
        } else {
            self.out.client.push(start..end);
        }
        self.pos = end;
        true
    }

    // `EXEC statement` runs the statement in a block of its own.
    fn executed(&mut self, from: usize, to: usize) {
        let limit = std::mem::replace(&mut self.limit, to);
        self.pos = from;
        self.reset();
        if let Some((parts, next)) = self.path(0) {
            if self.on(next, &[";", ""]) {
                self.bare_call(&parts);
            }
        }
        while !self.on(self.at, &[";", ""]) {
            self.at += 1;
        }
        let mut count = 0;
        while self.fill(count).is_some() {
            count += 1;
        }
        if count > 0 && self.sentence("executed", count, false).0 != Some(count) {
            self.out.hidden.push(from);
        }
        if self.on(0, &["insert", "update", "delete", "merge"]) {
            self.tables(0, self.at, None);
        }
        self.out.executed.push(from..to);
        self.limit = limit;
    }

    fn reset(&mut self) {
        self.tokens.clear();
        self.at = 0;
        self.conditions = 0;
    }

    fn read(mut self) -> Reading {
        loop {
            self.reset();
            self.skip_trivia();
            if self.client_line() {
                continue;
            }
            let start = self.pos;
            let Some(first) = self.fill(0) else { break };
            if first.kind == Kind::Terminator || self.on(0, &[";"]) {
                let mut before = self.src[..first.start].iter().rev();
                let before = before.find(|&&b| b == b'\n' || !b.is_ascii_whitespace());
                if self.on(0, &[";"]) && before == Some(&b';') {
                    self.fault(0);
                }
                self.out.units.push(first.start..first.end);
                self.pos = first.end;
                continue;
            }
            let Some((kind, what)) = self.plsql() else {
                self.statement();
                continue;
            };
            if self.foreign(kind, what) {
                continue;
            }
            self.program(start, kind, what);
        }
        let starts: Vec<usize> = self
            .src
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .map(|(i, _)| i)
            .collect();
        // Damaged text is read twice.
        self.out.sites.sort_by_key(|s| s.offset);
        self.out
            .sites
            .dedup_by(|a, b| (a.offset, a.kind) == (b.offset, b.kind));
        for site in &mut self.out.sites {
            site.line = 1 + starts.partition_point(|&at| at < site.offset);
        }
        self.out
    }

    /// The index and word of the kind of PL/SQL unit, or `BEGIN` or `DECLARE`.
    fn plsql(&mut self) -> Option<(usize, &'a [u8])> {
        let mut i = 0;
        if self.on(0, &["create"]) {
            i = 1;
            while self.on(i, &["or", "replace", "editionable", "noneditionable"]) {
                i += 1;
            }
            // CREATE AND COMPILE JAVA SOURCE
            while self.on(i, &["and", "resolve", "compile", "noforce"]) {
                i += 1;
            }
            if self.on(i, &["java"]) || self.on(i, &["mle"]) && self.on(i + 1, &["module"]) {
                // Without AS, the source is in a file or a table.
                while !self.on(i, &["as", "using", "", ";"]) {
                    i += 1;
                }
                return self.on(i, &["as"]).then(|| (i, self.text(i)));
            }
            return self
                .on(i, &["package", "procedure", "function", "trigger", "type"])
                .then(|| (i, self.text(i)));
        }
        if self.on(0, &["<<"]) {
            while self.on(i, &["<<"]) && self.on(i + 2, &[">>"]) {
                i += 3;
            }
        }
        self.on(i, &["begin", "declare"]).then(|| (i, self.text(i)))
    }

    // Java and JavaScript after `AS` and wrapped units run to the terminator.
    // None of them is PL/SQL.
    fn foreign(&mut self, kind: usize, what: &[u8]) -> bool {
        let mut name = None;
        let mut header = self.end_of(kind + 1);
        if !is(what, &["as"]) {
            let at = kind + 1 + usize::from(self.on(kind + 1, &["body"]));
            let Some((parts, next)) = self.path(at) else {
                return false;
            };
            if !self.on(next, &["wrapped"]) {
                return false;
            }
            header = self.end_of(next + 1);
            let kind = match what.to_ascii_lowercase().as_slice() {
                b"package" => "module",
                b"trigger" => "trigger",
                b"type" => "type",
                _ => "function",
            };
            name = Some((kind, self.spelling(&parts)));
        }
        let start = self.tokens[0].start;
        let mut line = self.line_end(start);
        let mut end = line;
        while line < self.limit {
            let next = self.line_end(line + 1);
            let text = self.src[line + 1..next].trim_ascii();
            line = next;
            if text == b"/" {
                break;
            }
            if !text.is_empty() {
                end = next;
            }
        }
        if let Some((kind, name)) = name {
            self.out.declarations.push(Declaration {
                range: start..end,
                kind,
                name,
                value: false,
            });
        }
        // Nothing in the encoded text is a comment or a literal.
        self.out.units.push(start..line);
        self.out.comments.push(header..end.max(header));
        self.pos = line;
        true
    }

    fn program(&mut self, start: usize, kind: usize, what: &[u8]) {
        let begin = self.tokens[0].start;
        let faults = self.out.faults.len();
        let declarations = self.out.declarations.len();
        let sites = self.out.sites.len();
        let values = self.out.values.len();
        for first_branch in [false, true] {
            if first_branch {
                self.pos = start;
                self.reset();
                self.out.faults.truncate(faults);
                self.out.declarations.truncate(declarations);
                self.out.sites.truncate(sites);
                self.out.values.truncate(values);
                self.out.locals.clear();
                self.depth = 0;
            }
            self.first_branch = first_branch;
            self.directives = false;
            self.fill(kind);
            self.at = kind;
            let found = if is(what, &["begin", "declare"]) {
                self.anonymous()
            } else {
                self.unit(begin, what)
            };
            // An extra END in a second branch closes the unit too soon.
            let early = self.on(self.at, &["end", "procedure", "function", ";", "begin"]);
            let whole = found.is_some() && self.out.faults.len() == faults;
            if self.directives && !first_branch && (early || !whole) {
                continue;
            }
            if found.is_some() {
                if self.check && whole {
                    self.validate("program", self.at);
                }
                self.pos = self.end_of(self.at);
            } else {
                self.broken(begin, kind, what);
            }
            self.settle(self.at, values);
            self.out.units.push(begin..self.pos);
            self.terminated = true;
            break;
        }
        self.depth = 0;
        self.first_branch = false;
        self.directives = false;
    }

    // An anonymous block has no symbol, and neither have the routines that it
    // declares: nothing outside the block can call them.
    fn anonymous(&mut self) -> Option<()> {
        let declarations = self.out.declarations.len();
        if self.take(&["declare"]).is_some() {
            self.section("", false)?;
        }
        self.take(&["begin"])?;
        self.block()?;
        if self.named(self.at) {
            self.at += 1;
        }
        self.out.declarations.truncate(declarations);
        self.take(&[";"])
    }

    // A unit without its end runs to the terminator or to the next CREATE that
    // starts a line. Keep what the unit declares and uses up to there.
    fn broken(&mut self, begin: usize, kind: usize, what: &[u8]) {
        self.fault(self.at);
        if self.fill(self.at).is_none() {
            self.fault(self.tokens.len() - 1);
        }
        let mut i = self.at.max(1);
        let end = loop {
            let Some(t) = self.fill(i) else {
                break self.limit;
            };
            if t.kind == Kind::Terminator || self.on(i, &["create"]) && self.leads(i) {
                break t.start;
            }
            // A header in a lost body is still no call.
            if self.on(i - 1, &["procedure", "function"]) {
                self.out.uncalled.push(t.start..t.end);
            }
            i += 1;
        };
        self.salvage(0, i);
        self.at = i;
        self.pos = end;
        let end = self.end_of(i);
        if let Some(d) = self
            .out
            .declarations
            .iter_mut()
            .rev()
            .find(|d| d.range.start == begin)
        {
            d.range.end = end;
            return;
        }
        let kind = kind + 1 + usize::from(self.on(kind + 1, &["body"]));
        self.at = kind;
        while self.on(self.at, &["if", "not", "exists"]) {
            self.at += 1;
        }
        let what = match what.to_ascii_lowercase().as_slice() {
            b"procedure" | b"function" => "function",
            b"trigger" => "trigger",
            b"package" => "module",
            b"type" => "type",
            _ => "",
        };
        let name = (!what.is_empty()).then(|| self.name()).flatten();
        self.at = i;
        if let Some(name) = name.filter(|n| !is(n.as_bytes(), &["is", "as", "return"])) {
            self.declare(begin, what, name);
        }
    }

    /// Whether token `i` is the first one on its line.
    fn leads(&mut self, i: usize) -> bool {
        let Some(t) = self.fill(i) else { return false };
        i > 0 && self.src[self.end_of(i)..t.start].contains(&b'\n')
    }

    // Where a statement ends that lacks its semicolon, if the next one starts a
    // line. `end` is the end of the text that is valid.
    fn divide(&mut self, end: Option<usize>, size: usize) -> Option<usize> {
        if let Some(end) = end.filter(|&end| 0 < end && end < size) {
            if self.leads(end) && self.on(end, STATEMENTS) {
                return Some(end);
            }
        }
        (1..size).find(|&i| self.leads(i) && self.on(i, &["create"]))
    }

    fn statement(&mut self) {
        let mut i = 0;
        // A query with its own functions ends at the slash, like PL/SQL.
        let mut inline = false;
        let mut unseparated = false;
        let (mut starts, mut strong) = (0, 0);
        let slash = loop {
            let Some(t) = self.fill(i) else { break None };
            // Do not read a whole file again for each statement that lacks its
            // terminator.
            let inside = |r: &mut Self| {
                r.on(
                    i - 1,
                    &["then", ",", "(", "all", "union", "minus", "intersect", "as"],
                ) || r.on(i - 1, &[")", "except"]) && r.on(i, &["select", "with"])
            };
            if i > 0 && self.on(i, STATEMENTS) && self.leads(i) && !inside(self) {
                starts += 1;
                strong += usize::from(self.on(
                    i,
                    &["insert", "create", "update", "delete", "alter", "drop"],
                ));
            }
            if strong > 4 || starts > 20 {
                break None;
            }
            if t.kind == Kind::Terminator {
                break Some(t.start);
            }
            inline |= self.keyword(i, &["with"])
                && self.on(i + 1, &["function", "procedure"])
                && self.named(i + 2)
                && !self.on(i + 2, &["as"]);
            if !inline {
                if self.on(i, &[";"]) {
                    break None;
                }
                // A blank line ends the statement in SQL*Plus. Scripts rely on
                // it before a block or a definition, which no statement can
                // contain. Other blank lines depend on SET SQLBLANKLINES.
                unseparated = i > 0
                    && (self.on(i, &["declare"])
                        || self.on(i, &["create"])
                            && !self.on(0, PRIVILEGES)
                            && !self.on(1, &["schema"])
                            && self.src[self.end_of(i)..t.start]
                                .iter()
                                .filter(|&&b| b == b'\n')
                                .count()
                                > 1);
                if unseparated {
                    break None;
                }
            }
            i += 1;
        };
        let start = self.tokens[0].start;
        // SQL*Plus never runs a last statement without a terminator. A file that
        // holds a single statement often omits it.
        let open = !unseparated && slash.is_none() && !self.on(i, &[";"]);
        // Only a text with another statement in it can need to be divided.
        let mut slash = slash;
        let mut always = unseparated;
        if self.check || (1..i).any(|n| self.leads(n) && self.on(n, STATEMENTS)) {
            let end = self.validate("sql", i);
            if end != Some(i) {
                always = true;
                if let Some(end) = self.divide(end, i) {
                    // The fault must not be in the next statement.
                    self.out.faults.pop();
                    self.fault(end - 1);
                    i = end;
                    slash = None;
                }
            }
        }
        let mut declarations = Vec::new();
        let mut alter = None;
        if self.on(0, &["alter"]) && self.on(1, &["table"]) {
            alter = self.table(2).map(|(_, name)| name);
        }
        if self.on(0, &["create"]) && self.on(1, &["schema"]) {
            // `CREATE SCHEMA` holds whole statements without a terminator.
            always = true;
            let mut first = 2;
            for end in 3..=i {
                if end == i || self.on(end, &["create", "grant"]) {
                    if self.on(first, &["create"]) {
                        declarations.extend(self.object(first, end));
                        self.tables(first, end, None);
                    }
                    first = end;
                }
            }
        } else if self.on(0, &["create"]) {
            if let Some(d) = self.object(0, i) {
                always |= matches!(d.kind, "sequence" | "synonym");
                if matches!(d.kind, "table" | "view") {
                    self.tables(0, i, None);
                }
                declarations.push(d);
            }
        } else if inline
            || always && !self.on(0, STATEMENTS)
            || self.on(
                0,
                &["with", "select", "insert", "update", "delete", "merge", "("],
            )
        {
            self.tables(0, i, None);
        } else if alter.is_some() || self.on(0, &["truncate"]) {
            self.tables(0, i, alter);
        } else if self.on(0, &["call"]) {
            if let Some((parts, next)) = self.path(1) {
                if next == i {
                    self.bare_call(&parts);
                }
            }
        }
        let query = self.on(
            0,
            &["with", "select", "insert", "update", "delete", "merge", "("],
        );
        let terminated = slash.is_some() || self.on(i, &[";"]);
        if open && self.check && !always && self.terminated {
            always = true;
            self.fault(i - 1);
        }
        self.terminated |= terminated;
        let end = match slash {
            Some(at) => at + 1,
            None => {
                let semicolon = self.on(i, &[";"]);
                self.end_of(i + usize::from(semicolon))
            }
        };
        self.out.statements.push(Statement {
            range: start..end,
            slash,
            declarations,
            // The grammar would declare nothing for a query and can take long.
            always: always || query,
        });
        self.qualified(0, i);
        self.pos = end;
    }

    /// The schema object that the `CREATE` at token `first` defines, if objects
    /// of its kind have a symbol.
    fn object(&mut self, first: usize, end: usize) -> Option<Declaration> {
        let mut i = first + 1;
        while i < end && self.on(i, OBJECT_MODIFIERS) {
            i += 1;
        }
        let kind = match self.text(i).to_ascii_lowercase().as_slice() {
            b"table" => "table",
            b"view" if self.on(i + 1, &["log"]) => return None,
            b"view" => "view",
            b"index" => "index",
            b"sequence" => "sequence",
            b"synonym" => "synonym",
            _ => return None,
        };
        self.at = i + 1;
        while self.on(self.at, &["if", "not", "exists"]) {
            self.at += 1;
        }
        let name = self.name()?;
        Some(Declaration {
            range: self.fill(first)?.start..self.end_of(end),
            kind,
            name,
            value: false,
        })
    }
}

#[rustfmt::skip]
const KEYWORDS: &[&str] = &[
    "with", "select", "from", "join", "apply", "using", "into", "update", "delete",
    "truncate", "references", "referencing",
];

#[rustfmt::skip]
const AFTER_FROM: &[&str] = &[
    "where", "group", "order", "connect", "start", "having", "union", "minus",
    "intersect", "except", "model", "fetch", "offset", "for", "set", "returning",
    "return", "log", "window", "qualify",
];

#[rustfmt::skip]
const OBJECT_MODIFIERS: &[&str] = &[
    "or", "replace", "editionable", "noneditionable", "editioning", "force", "no",
    "noforce", "global", "private", "temporary", "sharded", "duplicated", "immutable",
    "blockchain", "json", "collection", "relational", "duality", "materialized",
    "unique", "bitmap", "multivalue", "search", "vector", "hybrid", "public", "shared",
];

const PRIVILEGES: &[&str] = &["grant", "revoke", "audit", "noaudit"];

#[rustfmt::skip]
const STATEMENTS: &[&str] = &[
    "administer", "alter", "analyze", "associate", "audit", "call", "comment", "commit",
    "create", "delete", "disassociate", "drop", "explain", "flashback", "grant",
    "insert", "lock", "merge", "noaudit", "purge", "rename", "revoke", "rollback",
    "savepoint", "select", "set", "truncate", "update", "with",
];

/// Blank comments and client lines, and spell every literal with plain quotes.
/// The shared scan has nested comments, dollar quotes and no `q'[...]'`.
fn normalize_text(src: &[u8], masked: &mut [u8]) {
    let read = Reader::new(src).read();
    for range in read
        .comments
        .iter()
        .chain(&read.client)
        .chain(&read.executed)
        .chain(&read.spaces)
    {
        blank(&mut masked[range.clone()]);
    }
    for &at in &read.hidden {
        masked[at] = b')';
    }
    // Without the comment beside it, a division would be alone on its line.
    for &at in &read.divisions {
        if Reader::new(masked).alone(at) {
            masked[at] = b'*';
        }
    }
    for (range, before, after) in read.literals {
        if before == 2 && after == 2 {
            // The letters before the quote are part of the literal as well.
            let letters =
                1 + usize::from(range.start > 1 && matches!(src[range.start - 2], b'n' | b'N'));
            blank(&mut masked[range.start - letters..range.start + 1]);
            for b in &mut masked[range.start + 2..range.end - 2] {
                if *b == b'\'' {
                    *b = b' ';
                }
            }
            masked[range.start + 1] = b'\'';
            masked[range.end - 2] = b' ';
        }
    }
}

// Replace what the grammar cannot read by declarations. `view.masked` has been
// normalized. Signatures and digests come from the authored text.
fn declarations(view: &mut BaseView) {
    let src = view.masked.to_vec();
    let read = Reader::checked(&src).read();
    let lines: Vec<usize> = src
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .map(|(i, _)| i)
        .collect();
    let mut emit = |d: &Declaration| {
        let line = 1 + lines.partition_point(|&at| at < d.range.start);
        let mut e = entity_at(
            view.src,
            d.range.start,
            d.range.end,
            line,
            d.kind,
            d.name.clone(),
        );
        e.signature.truncate(e.signature.trim_end().len());
        view.declarations.push(e);
    };
    read.declarations.iter().for_each(&mut emit);
    view.skipped.extend(read.skipped);
    for range in &read.units {
        blank(&mut view.masked[range.clone()]);
    }
    for s in &read.statements {
        if let Some(at) = s.slash {
            view.masked[at] = b';';
        }
        names(&mut view.masked[s.range.clone()]);
        if s.always {
            blank(&mut view.masked[s.range.clone()]);
            s.declarations.iter().for_each(&mut emit);
        }
    }
    // No statement of the grammar has this mark, so it reports the position.
    for &at in &read.faults {
        view.masked[at] = b')';
    }
    // Most files of plain SQL need nothing else.
    let clean = |text: &[u8]| {
        let mut text = text.to_vec();
        super::clauses(SqlDialect::Oracle, &mut text);
        clean_tree(&text).is_some()
    };
    if clean(view.masked) {
        return;
    }
    for s in read.statements.iter().filter(|s| !s.always) {
        if !clean(&view.masked[s.range.clone()]) {
            blank(&mut view.masked[s.range.clone()]);
            s.declarations.iter().for_each(&mut emit);
        }
    }
}

// Spell `v$session`, `tab#` and `&table` with letters the grammar knows. Names
// are read from the authored text.
fn names(masked: &mut [u8]) {
    let mut quote = None;
    for b in masked {
        match (*b, quote) {
            (b'\'' | b'"', None) => quote = Some(*b),
            (c, Some(q)) if c == q => quote = None,
            (b'$' | b'#' | b'&', None) => *b = b'_',
            _ => {}
        }
    }
}

/// The text in which the binder looks for `name(`. Calls without parentheses
/// get one in place of the following byte, at the same offset.
fn calls(src: &str) -> String {
    let bytes = src.as_bytes();
    let read = Reader::new(bytes).read();
    let mut text = bytes.to_vec();
    for range in read
        .comments
        .iter()
        .chain(&read.client)
        .chain(&read.uncalled)
        .chain(&read.spaces)
    {
        blank(&mut text[range.clone()]);
    }
    for (range, before, after) in &read.literals {
        let end = range.end - after.min(&(range.end - range.start));
        let start = (range.start + before).min(end);
        blank(&mut text[start..end]);
    }
    // The binder finds `p;` and `EXEC p` itself, but not after a label or after a
    // semicolon that gives way here.
    for range in &read.bare {
        let end = range.end + space_before(&bytes[range.end..]);
        if bytes.get(end) == Some(&b';') {
            text[end] = b'(';
        }
    }
    for range in read.function_values() {
        let breaks = |b: &&u8| matches!(b, b'\n' | b'\r');
        let end = range.end + bytes[range.end..].iter().take_while(breaks).count();
        if bytes.get(end).is_some_and(u8::is_ascii) {
            text[end] = b'(';
        }
    }
    // The binder knows `EXEC`, while `EXECUTE p` runs a prepared statement elsewhere.
    for range in &read.client {
        if bytes[range.clone()]
            .to_ascii_lowercase()
            .starts_with(b"exec")
        {
            text[range.start..range.start + 4].copy_from_slice(b"EXEC");
        }
    }
    String::from_utf8(text).unwrap_or_else(|_| src.to_owned())
}

/// Comments and literals by the rules of Oracle, which has `q'[...]'` but no
/// `$$...$$`. There `$$name` is the value of a compilation flag.
fn scan(src: &[u8], mode: Mask) -> Vec<u8> {
    let mut text = src.to_vec();
    if mode == Mask::Calls {
        if let Ok(src) = std::str::from_utf8(src) {
            return calls(src).into_bytes();
        }
    }
    let lexed = |text: &[u8]| {
        let mut r = Reader::new(text);
        let mut names = Vec::new();
        while let Some(t) = r.lex() {
            if t.kind == Kind::Quoted {
                names.push(t.start + 1..t.end.max(t.start + 2) - 1);
            }
        }
        (r.out, names)
    };
    if mode == Mask::Comments {
        for range in lexed(src).0.comments {
            blank(&mut text[range]);
        }
    } else {
        // Client commands hold free text, such as `PROMPT Don't stop`.
        let read = Reader::new(src).read();
        for range in read.comments.iter().chain(&read.client) {
            blank(&mut text[range.clone()]);
        }
        for range in &read.executed {
            text[range.clone()].copy_from_slice(&src[range.clone()]);
        }
        let (rest, names) = lexed(&text);
        for (range, before, after) in &rest.literals {
            let end = range.end - after.min(&(range.end - range.start));
            blank(&mut text[(range.start + before).min(end)..end]);
        }
        for range in names.into_iter().filter(|_| mode == Mask::Literals) {
            blank(&mut text[range]);
        }
    }
    // An ordinary name instead, so that nothing takes the mark for a quote.
    for at in 1..text.len() {
        if text[at - 1..].starts_with(b"$$") && text.get(at + 1).is_some_and(|&b| keyword_char(b)) {
            text[at - 1] = b'_';
        }
    }
    text
}

impl Reading {
    /// The folded parts of a declared name.
    fn key(&self, name: &str) -> Vec<String> {
        name.split('.')
            .map(|part| {
                if self.exact.contains(part) {
                    format!("\"{part}\"")
                } else {
                    part.to_lowercase()
                }
            })
            .collect()
    }

    /// Where a name is surely a call of a function without arguments that this
    /// file declares. Any other name can be a column, constant or variable.
    fn function_values(&self) -> Vec<Range<usize>> {
        let mut functions: HashMap<String, Vec<Vec<String>>> = HashMap::new();
        for d in self.declarations.iter().filter(|d| d.value) {
            let name = self.key(&d.name);
            let last = name.last().cloned().unwrap_or_default();
            functions.entry(last).or_default().push(name);
        }
        let units: Vec<_> = self
            .declarations
            .iter()
            .filter(|d| d.kind != "function" && !functions.is_empty())
            .map(|d| (d.range.clone(), self.key(&d.name)))
            .collect();
        let calls = |name: &[String], at: usize| {
            let named = name.last().and_then(|last| functions.get(last));
            named.into_iter().flatten().any(|f| {
                if name.len() > 1 {
                    return f.ends_with(name);
                }
                // A name of one part is in scope inside the same package only.
                let Some((last, package)) = f.split_last() else {
                    return false;
                };
                *last == name[0]
                    && (package.is_empty()
                        || units
                            .iter()
                            .any(|(range, unit)| range.contains(&at) && unit == package))
            })
        };
        self.values
            .iter()
            .filter(|(name, range)| calls(name, range.start))
            .map(|(_, range)| range.clone())
            .collect()
    }
}

/// The tables that a file reads, writes and references, in order. This covers
/// PL/SQL bodies and the clauses that the grammar lacks.
fn table_sites(src: &[u8]) -> Vec<tables::Site> {
    let mut sites = Reader::new(src).read().sites;
    sites.sort_by_key(|s| s.offset);
    sites
}

#[test]
fn packages_own_their_routines() {
    for (sql, expected) in [
        (
            "CREATE PACKAGE p AS PROCEDURE f(x IN NUMBER, y IN OUT VARCHAR2); END p;",
            &["module p", "function p.f"][..],
        ),
        (
            "CREATE PACKAGE BODY p AS FUNCTION f RETURN NUMBER IS BEGIN RETURN 1 + 2; END f; END p;",
            &["module p", "function p.f"],
        ),
        (
            "CREATE OR REPLACE PACKAGE BODY hr.util AS FUNCTION id(x VARCHAR2) RETURN VARCHAR2 IS BEGIN RETURN x; END id; PROCEDURE run IS BEGIN id('a;b'); NULL; END; END util;\n/\nCREATE TABLE tail (id INT);",
            &["module hr.util", "function hr.util.id", "function hr.util.run", "table tail"],
        ),
    ] {
        assert_symbols(sql, expected);
    }
}

#[test]
fn incomplete_packages_keep_the_parser_diagnostic() {
    for sql in [
        "CREATE PACKAGE p AS PROCEDURE f(x NUMBER y NUMBER); END p;",
        "CREATE PACKAGE BODY p AS FUNCTION f RETURN NUMBER IS BEGIN RETURN 1 +; END f; END p;",
        "CREATE OR REPLACE PACKAGE pkg AS PROCEDURE f(); END other;\n/",
        // A procedure cannot return, and END must name its own routine.
        "CREATE PACKAGE p AS PROCEDURE f RETURN NUMBER; END p;",
        "CREATE PACKAGE BODY p AS PROCEDURE f IS BEGIN NULL; END g; END p;",
    ] {
        assert_invalid(sql);
    }
}

#[test]
fn package_range_includes_end_but_not_the_slash() {
    let sql = "-- spec\nCREATE PACKAGE pkg AS\n  PROCEDURE get_it(x IN VARCHAR2);\nEND pkg;\n/\n";
    let inv = inventory(sql);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols = &inv.files[0].symbols;
    let text = |i: usize| &sql[symbols[i].source_start_byte..symbols[i].source_end_byte];
    assert!(text(0).starts_with("CREATE PACKAGE") && text(0).ends_with("END pkg;"));
    assert_eq!((symbols[0].start_line, symbols[0].end_line), (2, 4));
    assert_eq!(text(1), "PROCEDURE get_it(x IN VARCHAR2);");
    assert_eq!(symbols[1].container_id, symbols[0].id);
}

#[test]
fn sized_varchar2_is_a_column_type_only() {
    let sql = b"CREATE TABLE varchar2 (varchar2 VARCHAR2(50), \"b\" varchar2 (9));";
    let p = super::prepare(sql, SqlDialect::Generic);
    assert_eq!(
        String::from_utf8_lossy(&p.masked),
        "CREATE TABLE varchar2 (varchar2 varchar (50), \"b\" varchar  (9));"
    );
    assert!(clean_tree(&p.masked).is_some());
}

/// What the pipeline of a detected file finds, as `kind name`.
#[cfg(test)]
fn read_oracle(sql: &str) -> (Vec<String>, bool) {
    let p = prepare(sql.as_bytes(), SqlDialect::Oracle);
    assert_eq!(p.masked.len(), sql.len());
    let lines = |text: &[u8]| text.iter().filter(|b| **b == b'\n').count();
    assert_eq!(lines(&p.masked), lines(sql.as_bytes()));
    let mut found: Vec<_> = p.ddl.iter().collect();
    found.sort_by_key(|e| e.source_start_byte);
    (
        found
            .iter()
            .map(|e| format!("{} {}", e.kind, e.name))
            .collect(),
        p.tree.is_some() || clean_tree(&p.masked).is_some(),
    )
}

#[cfg(test)]
fn assert_oracle(sql: &str, expected: &[&str]) {
    let (found, clean) = read_oracle(sql);
    let p = prepare(sql.as_bytes(), SqlDialect::Oracle);
    assert!(clean, "{sql}\n{}", String::from_utf8_lossy(&p.masked));
    assert_eq!(found, expected, "{sql}");
}

#[cfg(test)]
fn table_uses(sql: &str) -> Vec<String> {
    table_sites(sql.as_bytes())
        .iter()
        .map(|s| {
            assert_eq!(s.line, 1 + sql[..s.offset].matches('\n').count());
            format!("{} {}", s.kind, s.table.join("."))
        })
        .collect()
}

/// The names that the binder takes for calls.
#[cfg(test)]
fn called(sql: &str) -> Vec<String> {
    let text = calls(sql);
    assert_eq!(text.len(), sql.len());
    names::sites(&text, &names::Rules::of(SqlDialect::Oracle))
        .iter()
        // Every name stays where the file writes it.
        .inspect(|p| assert_eq!(text[p.start..p.end], sql[p.start..p.end]))
        .map(|p| {
            p.parts
                .iter()
                .map(|s| &s.text[..])
                .collect::<Vec<_>>()
                .join(".")
        })
        // Keywords that the binder ignores.
        .filter(|name| !is(name.as_bytes(), &["begin", "function", "procedure"]))
        .collect()
}

/// The calls, table uses and ties between files, as `from > to`. A name that
/// several files have comes with its file.
#[cfg(test)]
fn edges(files: &[(&str, &str)], full: bool) -> Vec<String> {
    let file = |(path, sql): &(&str, &str)| File {
        id: format!("file:{path}"),
        path: (*path).into(),
        language: "SQL".into(),
        content: sql.as_bytes().to_vec(),
        ..Default::default()
    };
    let mut inv = Inventory {
        full,
        files: files.iter().map(file).collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let names: std::collections::HashMap<_, _> = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| {
            (
                s.id.clone(),
                format!("{}#{}", s.file_path, s.qualified_name),
            )
        })
        .collect();
    let mut found = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            let end = |id: &String| names.get(id).unwrap_or(id).clone();
            if matches!(r.kind.as_str(), "CALLS" | "USES_TYPE" | "IMPLEMENTS") {
                found.push(format!(
                    "{} {} > {}",
                    r.kind,
                    end(&r.from_id),
                    end(&r.to_id)
                ));
            }
        },
        None,
    );
    found.sort();
    found
}

// Each fixture lists its symbols and edges. Integration checks the edges.
#[test]
fn oracle_fixtures_have_no_parse_error() {
    for sql in [
        include_str!("../../../../../../../tools/phase2/families/data/sql-dialects/oracle-package-locals/shop.sql"),
        include_str!("../../../../../../../tools/phase2/families/data/sql-dialects/oracle-sqlplus/install.sql"),
        include_str!("../../../../../../../tools/phase2/families/data/sql-dialects/oracle-routines/routines.sql"),
        include_str!("../../../../../../../tools/phase2/families/data/sql-dialects/oracle-triggers/triggers.sql"),
        include_str!("../../../../../../../tools/phase2/families/data/sql-dialects/oracle-types/types.sql"),
        include_str!("../../../../../../../tools/phase2/families/data/sql-dialects/oracle-schema/schema.sql"),
        include_str!("../../../../../../../tools/phase2/families/data/sql-dialects/oracle-forms/forms.sql"),
    ] {
        let p = prepare(sql.as_bytes(), SqlDialect::Oracle);
        assert!(
            read_oracle(sql).1,
            "{}",
            String::from_utf8_lossy(&p.masked)
        );
    }
}

#[test]
fn a_simple_package_reads_the_same_in_both_pipelines() {
    let sql = "CREATE OR REPLACE PACKAGE shop AS\n  PROCEDURE helper(a NUMBER);\nEND shop;\n/\nCREATE OR REPLACE PACKAGE BODY shop AS\n  PROCEDURE helper(a NUMBER) IS\n  BEGIN\n    x.run(a);\n  END helper;\nEND shop;\n/\n";
    let read = |dialect| {
        let mut found: Vec<_> = prepare(sql.as_bytes(), dialect)
            .ddl
            .into_iter()
            .map(|e| {
                (
                    e.source_start_byte,
                    e.source_end_byte,
                    e.kind,
                    e.name,
                    e.signature,
                    e.body_hash,
                )
            })
            .collect();
        found.sort();
        found
    };
    assert_eq!(read(SqlDialect::Oracle).len(), 4);
    assert_eq!(read(SqlDialect::Oracle), read(SqlDialect::Generic));
}

#[test]
fn bodies_may_declare_branch_and_nest() {
    assert_oracle(
        "CREATE PACKAGE BODY p IS
  v NUMBER;
  PROCEDURE later;
  FUNCTION f(a NUMBER) RETURN NUMBER IS
    CURSOR c IS SELECT 1 FROM t;
    PROCEDURE inner IS BEGIN NULL; END inner;
  BEGIN
    IF a = 1 THEN RETURN CASE WHEN a = 1 THEN 1 END; END IF;
    CASE a WHEN 2 THEN NULL; ELSE NULL; END CASE;
    DECLARE x NUMBER; BEGIN WHILE TRUE LOOP EXIT; END LOOP; END;
  END f;
  PROCEDURE later IS BEGIN inner; END;
BEGIN
  v := 1;
END p;
/
CREATE TABLE tail (id INT);",
        &[
            "module p",
            "function p.f",
            "function p.f.inner",
            "function p.later",
        ],
    );
}

#[test]
fn a_damaged_unit_keeps_its_diagnostic_and_what_was_read() {
    for (sql, expected, calls) in [
        (
            "CREATE PACKAGE BODY p IS PROCEDURE f IS BEGIN IF a THEN; END; PROCEDURE h IS BEGIN g; END; END p;\n/\n",
            &["module p", "function p.f", "function p.h"][..],
            &["g", "f"][..],
        ),
        // The END of `f` is missing.
        (
            "CREATE PACKAGE BODY p IS\n  PROCEDURE f IS BEGIN g;\n  PROCEDURE h IS BEGIN k; END;\nEND p;\n/\n",
            &["module p", "function p.f", "function p.h"],
            &["g", "k", "f"],
        ),
        // There is one END too many.
        (
            "CREATE PACKAGE BODY p IS\n  PROCEDURE f IS BEGIN g; END; END;\n  PROCEDURE h IS BEGIN k; END;\nEND p;\n/\n",
            &["module p", "function p.f", "function p.h"],
            &["g", "k", "f"],
        ),
        ("CREATE PROCEDURE z IS BEGIN NULL; END g;\n/\n", &["function z"], &["f"]),
        ("CREATE PACKAGE p AS PROCEDURE z RETURN NUMBER; END p;\n/\n", &["module p", "function p.z"], &["f"]),
        ("CREATE FUNCTION z IS BEGIN NULL;\n/\n", &["function z"], &["f"]),
        ("CREATE TRIGGER z BEFORE INSERT ON t BEGIN g;\n/\n", &["trigger z"], &["g", "f"]),
    ] {
        let sql = format!("{sql}CREATE PROCEDURE good IS BEGIN f; END;\n/\n");
        let mut expected: Vec<_> = expected.iter().map(ToString::to_string).collect();
        expected.push("function good".to_owned());
        assert_eq!(read_oracle(&sql), (expected, false), "{sql}");
        assert_eq!(called(&sql), calls, "{sql}");
    }
    assert_eq!(
        table_uses("CREATE PROCEDURE p IS BEGIN IF a THEN; UPDATE t SET x = 1; SELECT 1 INTO b FROM u; END;\n/\n"),
        ["sql_write t", "sql_read u"]
    );
    assert!(!read_oracle("SELECT * FROM ;").1);
    assert!(!read_oracle("CREATE TABLE t (a NUMBER,, b NUMBER) PCTFREE 1;").1);
    let deep = format!("{}{}", "BEGIN ".repeat(5000), "END; ".repeat(5000));
    assert!(!read_oracle(&deep).1);
    let deep = format!("SELECT {}1{};", "(".repeat(5000), ")".repeat(5000));
    assert!(!read_oracle(&deep).1);
}

#[test]
fn client_lines_are_not_sql() {
    assert_oracle(
        "PROMPT it's fine\nSET ROLE ALL;\nset echo off\nBREAK ON a -\n  SKIP 1\n@@x.sql 'y\nCREATE TABLE a (b INT)\n/\nREM don't\nUPDATE a\nSET b = 1;\n",
        &[],
    );
}

#[test]
fn alternative_literals_hide_their_contents() {
    for literal in [
        "q'[a'b; f()]'",
        "Q'{'}'",
        "nq'!'; f() !'",
        "q'(x)'",
        "N'a''f()'",
    ] {
        let sql = format!("BEGIN g({literal}); END;\n/\nSELECT {literal} FROM t;");
        assert_oracle(&sql, &[]);
        assert_eq!(called(&sql), ["g"], "{sql}");
    }
}

#[test]
fn calls_need_no_parentheses() {
    for (sql, expected) in [
        (
            "BEGIN a; p.b; NULL; COMMIT; l.DELETE; c(1); END;\n/",
            &["a", "p.b", "l.DELETE", "c"][..],
        ),
        (
            "CREATE PROCEDURE x(y NUMBER) IS z NUMBER; BEGIN a; END x;",
            &["a"],
        ),
        (
            "EXEC p.a\nEXECUTE b;\nexec c(1);\nCALL d(2);",
            &["p.a", "b", "c", "d"],
        ),
        (
            "BEGIN dbms_output.put_line(f(1)); EXECUTE IMMEDIATE 'g(1)'; END;",
            &["dbms_output.put_line", "f"],
        ),
        ("CREATE TRIGGER t AFTER INSERT ON a CALL p.b\n/", &["p.b"]),
        // `referencing_clause` of the grammar allows REFERENCES alone.
        (
            "CREATE TRIGGER t BEFORE INSERT ON a REFERENCES\nFOR EACH ROW BEGIN p; END;\n/",
            &["p"],
        ),
    ] {
        let mut found = called(sql);
        // The binder skips the keyword that a blanked name leaves behind.
        found.retain(|n| n != "dbms_output." && n != "PROCEDURE");
        assert_eq!(found, expected, "{sql}");
    }
}

#[test]
fn a_compilation_flag_is_no_dollar_quote() {
    let flags = "CREATE PACKAGE BODY p AS\n PROCEDURE a IS BEGIN NULL; END;\n PROCEDURE b IS x INT := $$schema; BEGIN a(); END;\nEND;\n/";
    assert_eq!(
        edges(&[("p.pkb", flags)], true),
        ["CALLS p.pkb#p.b > p.pkb#p.a"]
    );
    let text = "-- a\nx := $$f; PROMPT\ny := q'[it's]' || \"B\"; -- $$f\n";
    for (mode, expected) in [
        (
            Mask::Comments,
            "    \nx := _$f; PROMPT\ny := q'[it's]' || \"B\";       \n",
        ),
        (
            Mask::RoutineBody,
            "    \nx := _$f; PROMPT\ny := q'[    ]' || \"B\";       \n",
        ),
        (
            Mask::Literals,
            "    \nx := _$f; PROMPT\ny := q'[    ]' || \" \";       \n",
        ),
    ] {
        assert_eq!(
            String::from_utf8(scan(text.as_bytes(), mode)).unwrap(),
            expected
        );
    }
}

#[test]
fn a_method_calls_others_through_self() {
    let body = "CREATE TYPE BODY t AS\n MEMBER PROCEDURE a IS BEGIN NULL; END;\n MEMBER PROCEDURE b IS BEGIN SELF.a(); self.x.a(); y.self.a(); END;\nEND;\n/";
    assert_eq!(
        edges(&[("t.tpb", body)], true),
        ["CALLS t.tpb#t.b > t.tpb#t.a"]
    );
    // A method of the type that this one is derived from, but nothing else of
    // that name.
    let run = "CREATE PROCEDURE run IS BEGIN NULL; END;\n/\n";
    let base = "CREATE TYPE hr.base AS OBJECT (a INT, MEMBER PROCEDURE run) NOT FINAL;\n/\n";
    let middle = "CREATE TYPE hr.middle UNDER base (c INT) NOT FINAL;\n/\n";
    let sub = "CREATE TYPE BODY hr.sub AS MEMBER PROCEDURE go IS BEGIN SELF.run(); self.run; END; END;\n/\n";
    let spec =
        "CREATE OR REPLACE TYPE hr.sub FORCE UNDER hr.middle (b INT, MEMBER PROCEDURE go);\n/\n";
    let calls = |files: &[(&str, &str)]| {
        let mut found = edges(files, true);
        found.retain(|e| e.starts_with("CALLS"));
        found
    };
    assert_eq!(
        calls(&[
            ("a.sql", run),
            ("b.tps", base),
            ("m.tps", middle),
            ("s.tps", spec),
            ("s.tpb", sub)
        ]),
        ["CALLS s.tpb#hr.sub.go > b.tps#hr.base.run"]
    );
    assert_eq!(
        calls(&[
            ("a.sql", run),
            ("m.tps", middle),
            ("s.tps", spec),
            ("s.tpb", sub)
        ]),
        [""; 0]
    );
    // In a package it is an ordinary name.
    let package = "CREATE PACKAGE BODY p AS\n PROCEDURE a IS BEGIN NULL; END;\n PROCEDURE b(self t) IS BEGIN self.a(); END;\nEND;\n/";
    assert_eq!(edges(&[("p.pkb", package)], true), [""; 0]);
}

#[test]
fn table_uses_follow_the_statement() {
    for (sql, expected) in [
        ("SELECT a INTO x FROM hr.t, u v, (SELECT 1 FROM w) LEFT JOIN z ON 1 = 1, last WHERE b IN (1, 2);",
         &["sql_read hr.t", "sql_read u", "sql_read w", "sql_read z", "sql_read last"][..]),
        ("WITH c AS (SELECT * FROM c) SELECT * FROM c, TABLE(f(1)), far@link;", &["sql_read c"]),
        ("SELECT EXTRACT(YEAR FROM d), TRIM(LEADING '0' FROM e) FROM t FOR UPDATE OF a;", &["sql_read t"]),
        ("MERGE INTO a USING b ON (a.x = b.x) WHEN MATCHED THEN UPDATE SET y = 1;", &["sql_write a", "sql_read b"]),
        ("DELETE t WHERE a = 1;\nDELETE FROM u;\nTRUNCATE TABLE v;", &["sql_write t", "sql_write u", "sql_write v"]),
        ("BEGIN FORALL i IN 1..2 SAVE EXCEPTIONS INSERT INTO t (a) VALUES (l(i)); l.DELETE(1); OPEN c FOR SELECT 1 FROM u; END;",
         &["sql_write t", "sql_read u"]),
        ("CREATE TRIGGER g INSTEAD OF UPDATE ON hr.\"V\" BEGIN NULL; END;", &["sql_trigger_table v"]),
        ("ALTER TABLE a ADD FOREIGN KEY (x) REFERENCES b (y);", &["sql_foreign_key b"]),
    ] {
        assert_eq!(table_uses(sql), expected, "{sql}");
    }
}

#[test]
fn scripts_may_omit_terminators_and_substitute_names() {
    assert_oracle(
        "$ del x\nGRANT SELECT, INSERT ON &&own..t TO &&own._role;\nSELECT * FROM t\n\nDECLARE x INT; BEGIN p; END;\n\nSELECT 1 FROM t\n\nDECLARE x INT; BEGIN p; END;\nSELECT 2 FROM t;\nBEGIN NULL; END;\n/",
        &[],
    );
}

#[test]
fn conditional_compilation_may_split_a_block() {
    assert_oracle(
        "CREATE PROCEDURE p IS BEGIN\n$IF a.b $THEN IF x THEN $ELSE IF y THEN BEGIN $END\n NULL; END IF; END p;\n/",
        &["function p"],
    );
}

#[test]
fn a_wrapped_unit_keeps_only_its_name() {
    assert_oracle(
        "CREATE OR REPLACE PACKAGE BODY p wrapped\na000000\n'x\nabcd/ef\n/\nCREATE TABLE t (a INT);",
        &["module p"],
    );
}

// The manuals and the public grammar that the tests below follow are cited in
// notes/sql-oracle.md.
#[test]
fn a_routine_may_have_another_form_of_body() {
    assert_oracle(
        "create function f return number is declare begin return 1; end;\n/\n\
         create function total(n number) return number parallel_enable aggregate using impl;\n/\n\
         create function inline_js(n number) return number as mle language javascript pure\n\
         {{ let x = \"it's\"; return n; }};\n/\n\
         create procedure other_js as mle language javascript $$ it's; end; $$;\n/\n\
         create sequence s;\n",
        &[
            "function f",
            "function total",
            "function inline_js",
            "function other_js",
            "sequence s",
        ],
    );
}

#[test]
fn source_in_another_language_ends_at_the_slash() {
    assert_oracle(
        "create or replace mle module js language javascript as\n\
         export function f(n) { let s = 'x'; return s; }\n/\n\
         create sequence a;\n\
         create java class using bfile (dir, 'Agent.class');\n\
         create sequence b;\n",
        &["sequence a", "sequence b"],
    );
}

#[test]
fn a_schema_statement_holds_definitions() {
    let sql = "create schema authorization shop\n\
               create table items (id number references kinds)\n\
               create view red as select id from items\n\
               grant select on red to clerk;\n\
               create sequence later;\n";
    assert_oracle(sql, &["table items", "view red", "sequence later"]);
    assert_eq!(table_uses(sql), ["sql_foreign_key kinds", "sql_read items"]);
}

#[test]
fn a_blank_line_ends_a_statement_before_a_definition() {
    assert_oracle(
        "select 1 from dual\n\n-- hidden\ncreate sequence v;\n\
         grant\n\ncreate table to clerk;\n",
        &["sequence v"],
    );
    // Without the blank line it is a mistake.
    assert!(!read_oracle("select 1 from dual\ncreate table t (id number);\n").1);
}

#[test]
fn a_statement_may_hold_functions_or_start_with_a_parenthesis() {
    assert_oracle(
        "create view v as with function f return number is begin return 1; end;\n\
         select f as n from t\n/\n\
         ((select id from a) minus select id from b) union all (select id from c);\n\
         create sequence after_it;\n",
        &["view v", "sequence after_it"],
    );
}

#[test]
fn complete_statements_may_end_like_incomplete_ones() {
    assert_oracle(
        "alter tablespace t add tempfile 'a.dbf' size 5 autoextend on;\n\
         alter table t add constraint c check ((n >= 0. ) and (n <= 9. )) enable;\n",
        &[],
    );
    assert!(!read_oracle("create index i on;\n").1);
}

#[test]
fn client_commands_have_documented_abbreviations() {
    assert_oracle(
        "cle scre\nload costs costs.csv\n? set\nhist 5\ncreate sequence s;\n",
        &["sequence s"],
    );
    assert!([&b"c"[..], b"clearx", b"", b"set"]
        .iter()
        .all(|word| !command(word, CLIENT)));
}

#[test]
fn special_targets_are_not_mistaken_for_tables() {
    assert_eq!(
        table_uses(
            "truncate cluster personnel;\ntruncate table a;\n\
             insert into table(select kids from b) values (1);\n\
             select * from containers(c), shards(d);\n"
        ),
        ["sql_write a", "sql_read b", "sql_read c", "sql_read d"]
    );
}

/// Whether the text is valid, without the bytes of any fault.
#[cfg(test)]
fn valid(sql: &str) -> bool {
    read_oracle(sql).1
}

#[test]
fn damage_is_reported() {
    for sql in [
        // Plain SQL that the shared grammar cannot read.
        "ALTER TABLE t MOVE PARTITION p TABLESPACE x UPDATE INDEXES;",
        "SELECT a, LISTAGG(b, ',') WITHIN GROUP (ORDER BY c) FROM t CONNECT BY PRIOR a = b;",
        "MERGE INTO t USING u ON (t.a = u.a) WHEN MATCHED THEN UPDATE SET b = 1 WHERE c = 2;",
        "CREATE TABLE t (a NUMBER(3) NOT NULL, b VARCHAR2(9 CHAR)) PCTFREE 1 TABLESPACE x;",
        "BEGIN IF a > 1 THEN b(2); ELSE c := 'x'; END IF; END;\n/",
        "CREATE FUNCTION f(a IN NUMBER) RETURN NUMBER IS BEGIN RETURN a * 2; END;\n/",
    ] {
        assert!(valid(sql), "{sql}");
        let tokens = {
            let mut r = Reader::new(sql.as_bytes());
            while r.fill(r.tokens.len()).is_some() {}
            r.tokens
        };
        for t in &tokens {
            let text = &sql[t.start..t.end];
            if matches!(
                text,
                "(" | ")" | "," | "=" | "THEN" | "END" | "FROM" | "BY" | "ON"
            ) {
                let without = format!("{} {}", &sql[..t.start], &sql[t.end..]);
                let doubled = format!("{} {text} {}", &sql[..t.start], &sql[t.start..]);
                // `a = (b)`, `FROM t` and a list of parameters are optional.
                let inherent = ["FROM", "("].contains(&text);
                assert!(inherent || !valid(&without), "{without}");
                assert!(matches!(text, "(" | ")") || !valid(&doubled), "{doubled}");
            }
        }
    }
    assert!(valid(
        "CREATE TRIGGER t BEFORE INSERT ON a REFERENCES FOR EACH ROW BEGIN p; END;\n/"
    ));
    for sql in [
        "SELECT 'a FROM t;",
        "SELECT a FROM t /* b;",
        "SELECT \"a FROM t;",
        "SLECT a FROM t;",
        "BEGIN a;\n",
        "CREATE PACKAGE p IS prcoedure f; END;\n/",
        "ALTER CLUSTER c PARALLEL PARALLEL;",
        "SELECT 1 FROM t;\nSELECT 2 FROM",
        // SQL*Plus never runs the last statement.
        "SELECT 1 FROM t;\nSELECT 2 FROM u\n",
        "EXEC a(1;\n",
        "SET a = 1 WHERE b = 2;",
        "BEGIN $IF a $THEN b; END;\n/",
    ] {
        assert!(!valid(sql), "{sql}");
    }
    assert!(valid("EXEC IF a THEN b; END IF;\nEXEC a\nSET ECHO OFF\n"));
    // SQL*Plus joins lines at a hyphen.
    assert!(valid("SELECT UNISTR(-\n'a'-\n) FROM t;"));
}

#[test]
fn damage_loses_no_neighbour() {
    let sql = "CREATE TABLE a (x NUMBER)\nCREATE TABLE b (x NUMBER);\nCREATE TABLE c (x NUMBER,);\nCREATE TABLE d (x NUMBER);\n";
    let (found, valid) = read_oracle(sql);
    assert!(!valid);
    let inv = inventory(sql);
    assert_eq!(found, ["table a", "table c"]);
    assert_eq!(symbols(&inv).len(), 4);
}

#[test]
fn a_division_beside_a_comment_is_no_terminator() {
    let sql = "CREATE FUNCTION f RETURN NUMBER IS BEGIN\n  RETURN a\n  / -- by\n  b;\nEND;\n/\n";
    assert_oracle(sql, &["function f"]);
    assert_oracle(&sql.replace("/ -- by", "/* by */ /"), &["function f"]);
}

#[test]
fn wide_spaces_are_white_space() {
    for space in ["\u{3000}", "\u{2003}", "\u{a0}"] {
        let sql = format!("CREATE{space}PROCEDURE p IS BEGIN{space}f{space}(1); END;\n/\nSELECT{space}a FROM{space}t;\n");
        assert_oracle(&sql, &["function p"]);
        assert_eq!(called(&sql), ["f"]);
        assert_eq!(table_uses(&sql), ["sql_read t"]);
    }
}

#[test]
fn names_fold_to_upper_case() {
    assert_eq!(
        table_uses("SELECT 1 FROM \"ORDERS\", Orders, \"Orders\", \"orders\", HR.\"V$X\";"),
        [
            "sql_read orders",
            "sql_read orders",
            "sql_read \"Orders\"",
            "sql_read \"orders\"",
            "sql_read hr.v$x"
        ]
    );
    let run = "CREATE PROCEDURE \"Run\" IS BEGIN NULL; END;\n/\nCREATE PROCEDURE go IS BEGIN NULL; END;\n/\nCREATE TABLE \"ORDERS\" (a NUMBER);\n";
    for (body, expected) in [
        ("\"GO\"(1);", Some("go")),
        ("Go;", Some("go")),
        ("\"Run\"(1);", Some("Run")),
        ("run(1);", None),
        ("\"go\"(1);", None),
        ("DELETE Orders;", Some("ORDERS")),
        ("DELETE \"orders\";", None),
    ] {
        let sql = format!("{run}CREATE PROCEDURE c IS BEGIN {body} END;\n/\n");
        let verb = if body.starts_with("DELETE") {
            "USES_TYPE"
        } else {
            "CALLS"
        };
        let expected = expected.map(|to| format!("{verb} oracle/a.sql#c > oracle/a.sql#{to}"));
        let found = edges(&[("oracle/a.sql", &sql)], true);
        assert_eq!(found, Vec::from_iter(expected), "{body}");
    }
}

#[test]
fn a_function_can_be_called_like_a_variable() {
    let called = |body: &str| {
        called(&format!(
            "CREATE PACKAGE BODY p IS\nFUNCTION f RETURN NUMBER IS BEGIN RETURN 1; END;\nFUNCTION g(a NUMBER := 1) RETURN NUMBER IS BEGIN RETURN a; END;\nFUNCTION h(a NUMBER) RETURN NUMBER IS BEGIN RETURN a; END;\n{body}\nEND;\n/\nBEGIN x := f; y := p.f; END;\n/\n"
        ))
    };
    for (body, expected) in [
        (
            "PROCEDURE r IS x NUMBER := f; BEGIN x := g; y := h; END;",
            &["f", "g"][..],
        ),
        (
            "PROCEDURE r IS BEGIN IF p.f > 1 AND g = 2 THEN RETURN f; END IF; END;",
            &["p.f", "g", "f"],
        ),
        // A variable or parameter hides the function.
        (
            "PROCEDURE r(g NUMBER) IS f NUMBER; BEGIN x := f; y := g; END;",
            &[],
        ),
        // In SQL, the name can be a column, and the qualifier a table.
        (
            "PROCEDURE r IS BEGIN SELECT f, p.g INTO x FROM t; END;",
            &["p.g"],
        ),
        ("PROCEDURE r IS BEGIN SELECT p.f INTO x FROM t p; END;", &[]),
    ] {
        // The block after the package only reaches `f` through its name.
        let mut expected = expected.to_vec();
        expected.push("p.f");
        assert_eq!(called(body), expected, "{body}");
    }
}

#[test]
fn row_types_depend_on_their_table() {
    assert_eq!(
        table_uses("CREATE PROCEDURE p(a hr.t%ROWTYPE, b u.id%TYPE) IS\n  CURSOR c IS SELECT 1 FROM v;\n  d c%ROWTYPE;\n  e a%TYPE;\n  g d.x%TYPE;\n  h w%ROWTYPE;\nBEGIN NULL; END;\n/"),
        ["sql_read hr.t", "sql_read u", "sql_read v", "sql_read w"]
    );
}

#[test]
fn a_package_of_the_repository_may_look_supplied() {
    let run = "CREATE PROCEDURE run IS BEGIN utl_mail.send(1); END;\n/\n";
    let own = "CREATE PACKAGE BODY utl_mail IS PROCEDURE send IS BEGIN NULL; END; END;\n/\n";
    let other = own.replace("utl_mail", "mailer");
    let found = ["CALLS oracle/a.sql#run > oracle/b.sql#utl_mail.send"];
    assert_eq!(
        edges(&[("oracle/a.sql", run), ("oracle/b.sql", own)], false),
        found
    );
    // The call is to `send` of another package.
    assert!(edges(&[("oracle/a.sql", &format!("{other}{run}"))], true).is_empty());
    let loose = "CREATE PROCEDURE send IS BEGIN NULL; END;\n/\n";
    assert!(edges(&[("oracle/a.sql", &format!("{loose}{run}"))], true).is_empty());
}

#[test]
fn a_specification_and_its_body_are_tied_across_files() {
    let spec = "CREATE OR REPLACE PACKAGE shop AS\n  PROCEDURE run(\n    a NUMBER := 1);\n  PROCEDURE only_here;\nEND;\n/\n";
    let body = "CREATE OR REPLACE PACKAGE BODY shop AS\n  PROCEDURE run(\n    a NUMBER) IS BEGIN NULL; END;\nEND;\n/\n";
    let client =
        "CREATE PROCEDURE client IS BEGIN shop.run(1); SHOP.Run; shop.only_here; END;\n/\n";
    let files = [
        ("shop.pkb", body),
        ("shop.pks", spec),
        ("client.prc", client),
    ];
    let expected = [
        "CALLS client.prc#client > shop.pkb#shop.run",
        "CALLS client.prc#client > shop.pks#shop.only_here",
        "IMPLEMENTS shop.pkb#shop > shop.pks#shop",
        "IMPLEMENTS shop.pkb#shop.run > shop.pks#shop.run",
    ];
    for full in [false, true] {
        assert_eq!(edges(&files, full), expected);
    }
    // One file, as scripts often have it.
    let all = format!("{spec}{body}{client}");
    let found = edges(&[("oracle/shop.sql", &all)], true);
    assert_eq!(found.len(), 4);
    assert!(found[0].starts_with("CALLS"));
    // A cached answer depends on parameters that no signature shows.
    let stamp = |sql: &str| {
        let mut inv = Inventory {
            files: vec![File {
                path: "shop.pks".into(),
                language: "SQL".into(),
                content: sql.into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        ties::stamp(&inv.files[0])
    };
    assert_ne!(stamp(spec), stamp(&spec.replace("a NUMBER", "a DATE")));
}

#[test]
fn a_signature_keeps_its_comment() {
    let sql = "CREATE PACKAGE p AS\n  PROCEDURE f /* one */ (a NUMBER);\n  PROCEDURE f /* two */ (a DATE);\nEND;\n/\n";
    let inv = Inventory {
        files: vec![File {
            path: "oracle/a.sql".into(),
            language: "SQL".into(),
            content: sql.into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut inv = inv;
    crate::populate(&mut inv);
    let found: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .map(|s| s.signature.as_str())
        .collect();
    assert_eq!(
        found,
        [
            "CREATE PACKAGE p AS",
            "PROCEDURE f /* one */ (a NUMBER)",
            "PROCEDURE f /* two */ (a DATE)"
        ]
    );
}

#[test]
fn a_body_is_tied_to_its_specification() {
    let spec = "CREATE PACKAGE shop AS PROCEDURE run(a NUMBER := 1); PROCEDURE run(a VARCHAR2); FUNCTION gone RETURN DATE; END;\n/\n";
    let body = "CREATE PACKAGE BODY \"SHOP\" AS PROCEDURE own IS BEGIN NULL; END; PROCEDURE run(A in number) IS BEGIN NULL; END; PROCEDURE run(a VARCHAR2) IS BEGIN NULL; END; END;\n/\n";
    let read = |path: &str, sql: &str| {
        let mut p = prepare(sql.as_bytes(), SqlDialect::Oracle);
        p.ddl.sort_by_key(|e| e.source_start_byte);
        let unit = format!("{path}:0");
        File {
            path: path.into(),
            content: sql.as_bytes().to_vec().into(),
            symbols: p
                .ddl
                .iter()
                .enumerate()
                .map(|(i, e)| Symbol {
                    id: format!("{path}:{i}"),
                    kind: e.kind.as_str().into(),
                    container_id: if i > 0 {
                        unit.as_str().into()
                    } else {
                        "".into()
                    },
                    source_start_byte: e.source_start_byte,
                    source_end_byte: e.source_end_byte,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    };
    let (pks, pkb) = (read("s", spec), read("b", body));
    let found = ties::ties(&[&pks, &pkb]);
    let pairs: Vec<_> = found
        .iter()
        .map(|t| (t.definition, t.declaration))
        .collect();
    assert_eq!(pairs, [("b:0", "s:0"), ("b:2", "s:1"), ("b:3", "s:2")]);
    // A call goes to the definition, or to a declaration without one.
    assert_eq!(ties::target(&found, &["s:1", "b:2"]), Some("b:2"));
    assert_eq!(ties::target(&found, &["s:3"]), Some("s:3"));
    assert_eq!(ties::target(&found, &["b:2", "b:3"]), None);
    // A second copy makes it unclear which one belongs to the body.
    assert!(ties::ties(&[&pks, &read("t", spec), &pkb]).is_empty());
}
