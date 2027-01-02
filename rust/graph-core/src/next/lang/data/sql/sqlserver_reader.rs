//! Reads a file known to be T-SQL from its own tokens: batches, modules,
//! statements, table references and calls. T-SQL needs no `;` between
//! statements, so the rules in `sqlserver.peg` decide where each one ends.
use super::grammar::{Item, Symbol, GRAMMAR};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Word,
    /// `[name]` or `"name"`.
    Quoted,
    /// `<name, type, value>`, which a template has in place of a name or value.
    Parameter,
    /// `@name` or `@@name`.
    Var,
    Str,
    Num,
    Punct,
}

#[derive(Clone, Copy, Debug)]
struct Tok {
    kind: Kind,
    start: usize,
    end: usize,
    /// For a parenthesis, the index of its partner. Otherwise 0.
    pair: usize,
}

/// A statement, or the condition of an IF or WHILE, as a range of tokens.
pub(super) struct Statement {
    range: Range<usize>,
    /// Inside a procedure, function, trigger or view.
    in_module: bool,
    /// The schema of names without one, inside CREATE SCHEMA.
    schema: Option<String>,
    /// A call by the name of the procedure alone.
    bare: bool,
    /// The rest of a damaged query, whatever its first word is.
    rest: bool,
}

/// An unfinished piece of control flow.
enum Flow {
    /// BEGIN at this token. TRY and CATCH are blocks as well.
    Block {
        open: usize,
        kind: Block,
        empty: bool,
    },
    /// IF, before or after its statement. Only then can ELSE follow.
    If { open: usize, done: bool },
    /// WHILE or ELSE, which need a statement.
    Body(usize),
}

#[derive(Clone, Copy, PartialEq)]
enum Block {
    Plain,
    Try,
    Catch,
}

/// How far the body of a view or function has been read.
#[derive(Clone, Default)]
struct Body {
    /// Its first token.
    start: usize,
    /// It is one query: a view, or a function that only returns one.
    single: bool,
    finished: bool,
    /// How far `look` has read.
    looked: usize,
    /// There, a SELECT still lacks its FROM, so its list can go on.
    list: bool,
    /// Its blocks that have an END, last one first: the first token and the one
    /// after the END.
    blocks: Vec<Range<usize>>,
    /// After the last END of the blocks that begin before the current token.
    held: usize,
    /// After the whole body, once that is known. No statement from there on
    /// belongs to the module.
    over: Option<usize>,
}

pub(super) struct Module {
    pub kind: &'static str,
    pub name: Vec<String>,
    pub alter: bool,
    /// Byte range from CREATE or ALTER to the end of the body.
    pub span: Range<usize>,
    /// Token index of the table or view after ON in a DML trigger.
    on: Option<usize>,
    /// A function, whose RETURN can hold a query.
    returns: bool,
    /// The schema that CREATE SCHEMA gives to a name without one.
    pub schema: Option<String>,
}

/// What opens a name that stands for a template parameter, such as
/// `<name, sysname, t>`. Such a name is neither declared nor referenced.
const PARAMETER: char = '\u{1}';

#[cfg(test)]
thread_local!(
    /// The tokens that `blocks` and the grammar have visited.
    pub(super) static WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }
);

pub(super) struct Script<'a> {
    src: &'a [u8],
    toks: Vec<Tok>,
    items: Vec<Item>,
    pub modules: Vec<Module>,
    pub statements: Vec<Statement>,
    /// Offsets of the GO after each batch, and the length of the file.
    separators: Vec<usize>,
    /// Offsets at which the file is not valid T-SQL.
    pub errors: Vec<usize>,
    /// For `BaseView::skipped`.
    pub skipped: Vec<Range<usize>>,
}

pub(super) struct TableSite {
    pub offset: usize,
    pub table: Vec<String>,
    pub kind: &'static str,
    /// The table of the ALTER TABLE that holds a foreign key.
    pub alter: Option<Vec<String>>,
}

// Reserved words that begin a statement wherever an expression cannot hold
// them. Contextual ones (THROW, ENABLE, ...) are in `starts`.
const START: &[&str] = &[
    "select",
    "insert",
    "update",
    "delete",
    "merge",
    "with",
    "exec",
    "execute",
    "declare",
    "set",
    "if",
    "else",
    "while",
    "begin",
    "end",
    "return",
    "print",
    "raiserror",
    "create",
    "alter",
    "drop",
    "truncate",
    "open",
    "close",
    "fetch",
    "deallocate",
    "commit",
    "rollback",
    "save",
    "use",
    "grant",
    "revoke",
    "deny",
    "goto",
    "waitfor",
    "break",
    "continue",
    "dbcc",
    "backup",
    "restore",
    "kill",
    "checkpoint",
    "bulk",
    "reconfigure",
    "shutdown",
    "readtext",
    "writetext",
    "updatetext",
    "setuser",
];

// Statements that define or administer objects. SQL Server parses them in the
// body of a function, but allows none there.
const NOT_IN_FUNCTION: &[&str] = &[
    "create",
    "alter",
    "drop",
    "truncate",
    "add",
    "enable",
    "disable",
    "rename",
    "grant",
    "revoke",
    "deny",
    "use",
    "backup",
    "restore",
    "dump",
    "load",
    "bulk",
    "copy",
    "dbcc",
    "kill",
    "checkpoint",
    "reconfigure",
    "shutdown",
    "setuser",
];

// Objects that CREATE, ALTER and DROP name.
const OBJECTS: &[&str] = &[
    "table",
    "view",
    "proc",
    "procedure",
    "function",
    "trigger",
    "index",
    "schema",
    "type",
    "sequence",
    "synonym",
    "database",
    "user",
    "role",
    "login",
    "statistics",
];

// What can follow common table expressions.
const MAIN: &[&str] = &["select", "insert", "update", "delete", "merge", "from"];

// WITH XMLNAMESPACES (...) can precede common table expressions.
const WITH_OPTIONS: &[&str] = &["xmlnamespaces", "change_tracking_context"];

const HINTS: &[&str] = &[
    "nolock",
    "readuncommitted",
    "updlock",
    "holdlock",
    "rowlock",
    "tablock",
    "tablockx",
    "paglock",
    "nowait",
    "readpast",
    "xlock",
    "index",
    "forceseek",
    "forcescan",
    "noexpand",
    "serializable",
    "repeatableread",
    "readcommitted",
    "readcommittedlock",
    "snapshot",
    "noexpand",
    "fastfirstrow",
];

impl Module {
    /// Whether the name is a template parameter.
    pub fn parameter(&self) -> bool {
        self.name.iter().any(|n| n.starts_with(PARAMETER))
    }
}

/// A statement ended. It was all that an open IF, ELSE or WHILE waited for.
fn complete(flow: &mut Vec<Flow>) {
    loop {
        match flow.last_mut() {
            Some(Flow::Body(_)) => {
                flow.pop();
            }
            Some(Flow::If { done, .. }) => {
                *done = true;
                return;
            }
            Some(Flow::Block { empty, .. }) => {
                *empty = false;
                return;
            }
            None => return,
        }
    }
}

/// Whether `text` is `word` with one letter missing, wrong or swapped.
fn typo(text: &[u8], word: &[u8]) -> bool {
    let same = text.iter().zip(word).take_while(|(a, b)| a == b).count();
    let (text, word) = (&text[same..], &word[same..]);
    match (text, word) {
        _ if same + word.len() < 3 || word.is_empty() => false,
        ([a, b, rest @ ..], [c, d, tail @ ..]) if a == d && b == c => rest == tail,
        ([_, rest @ ..], [_, tail @ ..]) if rest == tail => same + word.len() > 3,
        _ => text == &word[1..],
    }
}

/// No ELSE follows, so each finished IF is a complete statement.
fn settle(flow: &mut Vec<Flow>) {
    while let Some(Flow::If { done: true, .. }) = flow.last() {
        flow.pop();
        complete(flow);
    }
}

fn name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'@' | b'#' | b'$') || !b.is_ascii()
}

/// The length of a space at `i`, or 0. T-SQL accepts every Unicode space.
fn space(src: &[u8], i: usize) -> usize {
    match src.get(i) {
        Some(b) if b.is_ascii() => usize::from(b.is_ascii_whitespace() || *b < 32),
        Some(0xc2) if matches!(src.get(i + 1), Some(0x85 | 0xa0)) => 2,
        Some(0xe1..=0xef) => match (src[i], src.get(i + 1), src.get(i + 2)) {
            (0xe1, Some(0x9a), Some(0x80))
            | (0xe2, Some(0x80), Some(0x80..=0x8b | 0xa8 | 0xa9 | 0xaf))
            | (0xe2, Some(0x81), Some(0x9f))
            | (0xe3, Some(0x80), Some(0x80))
            | (0xef, Some(0xbb), Some(0xbf)) => 3,
            _ => 0,
        },
        _ => 0,
    }
}

/// The end of the name characters from `i`.
fn name_end(src: &[u8], mut i: usize) -> usize {
    while src.get(i).copied().is_some_and(name_byte) && space(src, i) == 0 {
        i += 1;
    }
    i
}

fn find(src: &[u8], from: usize, end: &[u8]) -> Option<usize> {
    src[from..]
        .windows(end.len())
        .position(|w| w == end)
        .map(|p| from + p)
}

/// `GO [count]` alone on its line ends a batch. A comment may follow. The
/// answer is whether it is valid: `GO;` is an error, but ends the batch too.
fn separator(line: &[u8]) -> Option<bool> {
    let line = line.trim_ascii();
    let rest = line
        .get(..2)
        .filter(|w| w.eq_ignore_ascii_case(b"go"))
        .map(|_| &line[2..])?;
    let digits = rest.trim_ascii_start();
    let count = digits.iter().take_while(|b| b.is_ascii_digit()).count();
    if count > 0 && digits.len() == rest.len() {
        return None;
    }
    let tail = digits[count..].trim_ascii_start();
    let semicolon = tail.starts_with(b";");
    let tail = tail[usize::from(semicolon)..].trim_ascii_start();
    (tail.is_empty() || tail.starts_with(b"--") || tail.starts_with(b"/*")).then_some(!semicolon)
}

/// The end of an amount such as `$ -5` or `\u{a3}10.00` at `i`.
fn money(src: &[u8], i: usize) -> Option<usize> {
    let sign = match src.get(i..)? {
        [b'$', ..] => 1,
        [0xc2, 0xa2..=0xa5, ..] => 2,
        [0xe0, 0xa7, 0xb2 | 0xb3, ..] | [0xe0, 0xb8, 0xbf, ..] => 3,
        [0xe2, 0x82, 0xa0..=0xbf, ..] => 3,
        _ => return None,
    };
    let mut at = i + sign;
    while matches!(src.get(at), Some(b' ' | b'-' | b'+')) {
        at += 1;
    }
    let digits = src.get(at..)?;
    let length = digits
        .iter()
        .take_while(|b| b.is_ascii_digit() || **b == b'.')
        .count();
    (length > 0).then_some(at + length)
}

/// The end of a template parameter at `i`. `a <b, c` continues a list of tables
/// after a comparison, so the first two parts can only hold words.
fn parameter(src: &[u8], i: usize) -> Option<usize> {
    let line = src.get(i..)?.strip_prefix(b"<")?;
    let end = line.iter().position(|b| matches!(b, b'>' | b'<' | b'\n'))?;
    if line[end] != b'>' || !line[0].is_ascii_alphabetic() {
        return None;
    }
    let mut parts = line[..end].splitn(3, |b| *b == b',');
    let word = |b: &u8| name_byte(*b) || matches!(b, b' ' | b'(' | b')' | b'-');
    let (name, kind, _) = (parts.next()?, parts.next()?, parts.next()?);
    let joins = |part: &[u8]| {
        part.split(|b| *b == b' ')
            .any(|w| w.eq_ignore_ascii_case(b"on") || w.eq_ignore_ascii_case(b"join"))
    };
    (name.iter().all(word) && kind.iter().all(word) && !joins(kind)).then_some(i + end + 2)
}

/// Returns the tokens, and for each batch the token index at which it ends and
/// the offset of the GO there.
fn lex(src: &[u8], errors: &mut Vec<usize>) -> (Vec<Tok>, Vec<(usize, usize)>) {
    let (mut toks, mut batches) = (Vec::<Tok>::new(), Vec::new());
    let mut open: Vec<usize> = Vec::new();
    let mut i = 0;
    let mut line_start = true;
    while i < src.len() {
        let c = src[i];
        let blank = space(src, i);
        if line_start && blank == 0 {
            let end = find(src, i, b"\n").unwrap_or(src.len());
            let line = &src[i..end];
            if let Some(valid) = separator(line) {
                if !valid {
                    errors.push(i);
                }
                errors.extend(open.drain(..).map(|t| toks[t].start));
                batches.push((toks.len(), i));
                // A block comment after GO can span lines.
                i = find(line, 0, b"/*").map_or(end, |p| i + p);
                line_start = false;
                continue;
            }
            // sqlcmd commands are lines of their own, such as `:r file`.
            if c == b':' && line.get(1).is_some_and(u8::is_ascii_alphabetic)
                || line.starts_with(b"!!")
            {
                i = end;
                continue;
            }
        }
        if blank > 0 {
            line_start |= c == b'\n';
            i += blank;
            continue;
        }
        if src[i..].starts_with(b"--") {
            i = find(src, i, b"\n").unwrap_or(src.len());
            continue;
        }
        // A backslash continues a line.
        if c == b'\\' && matches!(src.get(i + 1), Some(b'\n' | b'\r')) {
            i += 1;
            continue;
        }
        if src[i..].starts_with(b"/*") {
            let (start, mut depth) = (i, 1);
            i += 2;
            while i < src.len() && depth > 0 {
                let step = match src.get(i..i + 2) {
                    Some(b"/*") => 1,
                    Some(b"*/") => -1,
                    _ => 0,
                };
                depth += step;
                i += if step == 0 { 1 } else { 2 };
            }
            if depth > 0 {
                errors.push(start);
            }
            continue;
        }
        line_start = false;
        let start = i;
        let national = matches!(c, b'n' | b'N') && src.get(i + 1) == Some(&b'\'');
        let kind = if let Some(end) = parameter(src, i) {
            errors.push(start);
            i = end;
            Kind::Parameter
        } else if national || matches!(c, b'\'' | b'"' | b'[') {
            i += usize::from(national);
            let close = if src[i] == b'[' { b']' } else { src[i] };
            i += 1;
            // A doubled delimiter stays inside.
            loop {
                match src.get(i) {
                    None => {
                        errors.push(start);
                        break;
                    }
                    Some(&b) if b == close && src.get(i + 1) == Some(&close) => i += 2,
                    Some(&b) if b == close => {
                        i += 1;
                        break;
                    }
                    Some(_) => i += 1,
                }
            }
            if close == b'\'' {
                Kind::Str
            } else {
                Kind::Quoted
            }
        } else if let Some(end) = money(src, i) {
            i = end;
            Kind::Num
        } else if c.is_ascii_digit()
            || src.get(i + 1).is_some_and(u8::is_ascii_digit)
                && (c == b'$'
                    // `.10` is a number unless it continues a name.
                    || c == b'.'
                        && toks.last().is_none_or(|t| {
                            t.end < i || !matches!(t.kind, Kind::Word | Kind::Quoted)
                        }))
        {
            i += 1;
            while src.get(i).is_some_and(|&b| {
                b.is_ascii_alphanumeric()
                    || b == b'.'
                    || matches!(b, b'+' | b'-')
                        && matches!(src[i - 1], b'e' | b'E')
                        && !src[start..].starts_with(b"0x")
                    // A binary constant can go on after a line continuation.
                    || b == b'\\' && matches!(src.get(i + 1), Some(b'\n' | b'\r'))
                    || matches!(b, b'\n' | b'\r') && matches!(src[i - 1], b'\\' | b'\r')
            }) {
                i += 1;
            }
            Kind::Num
        } else if src[i..].starts_with(b"$(") {
            // A sqlcmd variable, possibly part of a longer name.
            i = find(src, i, b")").map_or(src.len(), |p| name_end(src, p + 1));
            Kind::Word
        } else if name_byte(c) {
            i = name_end(src, i).max(i + 1);
            if c == b'@' {
                Kind::Var
            } else {
                Kind::Word
            }
        } else {
            i += 1;
            Kind::Punct
        };
        let mut pair = 0;
        if c == b'(' && kind == Kind::Punct {
            open.push(toks.len());
        } else if c == b')' && kind == Kind::Punct {
            if let Some(at) = open.pop() {
                pair = at;
                toks[at].pair = toks.len();
            } else {
                errors.push(start);
            }
        }
        toks.push(Tok {
            kind,
            start,
            end: i,
            pair,
        });
    }
    errors.extend(open.into_iter().map(|t| toks[t].start));
    batches.push((toks.len(), src.len()));
    (toks, batches)
}

/// Fold a name: SQL Server compares names without case by default.
fn fold(parts: &[String]) -> Vec<String> {
    parts.iter().map(|p| p.to_lowercase()).collect()
}

impl<'a> Script<'a> {
    pub fn new(src: &'a [u8]) -> Self {
        let mut errors = Vec::new();
        let (toks, batches) = lex(src, &mut errors);
        let mut script = Self::from_tokens(src, toks);
        script.errors = errors;
        let mut start = 0;
        for (end, go) in batches {
            script.batch(start..end);
            script.separators.push(go);
            start = end;
        }
        script
    }

    fn from_tokens(src: &'a [u8], toks: Vec<Tok>) -> Self {
        let mut items: Vec<Item> = toks
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let text = &src[t.start..t.end];
                Item {
                    symbol: match t.kind {
                        Kind::Word => Symbol::Word(GRAMMAR.word(text)),
                        Kind::Quoted if text[0] == b'"' => Symbol::DoubleQuoted,
                        Kind::Quoted | Kind::Parameter => Symbol::Bracketed,
                        Kind::Var => Symbol::Var,
                        Kind::Str => Symbol::Str,
                        Kind::Num => Symbol::Num,
                        Kind::Punct => Symbol::Punct(text[0]),
                    },
                    tight: i > 0 && toks[i - 1].end == t.start,
                    query: false,
                }
            })
            .collect();
        let mut script = Self {
            src,
            toks,
            items: Vec::new(),
            modules: Vec::new(),
            statements: Vec::new(),
            separators: Vec::new(),
            errors: Vec::new(),
            skipped: Vec::new(),
        };
        // A group is a query if it begins with one. Inner groups come first.
        for i in (0..items.len()).rev().filter(|&i| script.punct(i, b'(')) {
            let close = script.toks[i].pair;
            let inner = items.get(i + 1).is_some_and(|item| item.query);
            items[i].query = if inner {
                let next = script.step(i + 1);
                close == 0
                    || next == close
                    || script.any(
                        next,
                        &["union", "except", "intersect", "order", "for", "option"],
                    )
            } else {
                script.any(i + 1, &["select", "with"])
                    || script.is(i + 1, "from") && !script.punct(i + 2, b')')
            };
        }
        script.items = items;
        script
    }

    /// The end of `rule` from `start`, or the token that no form allows there.
    /// The match has to end where `ends` says that a statement can.
    fn matches(
        &self,
        rule: &str,
        start: usize,
        end: usize,
        ends: impl Fn(usize) -> bool,
    ) -> Result<usize, usize> {
        let (stop, reached) = GRAMMAR.matches(rule, &self.items, start..end, false);
        #[cfg(test)]
        WORK.with(|work| work.set(work.get() + reached + 1 - start));
        stop.filter(|&stop| ends(stop)).ok_or(reached)
    }

    fn text(&self, i: usize) -> &'a [u8] {
        self.toks.get(i).map_or(b"", |t| &self.src[t.start..t.end])
    }

    fn kind(&self, i: usize) -> Option<Kind> {
        self.toks.get(i).map(|t| t.kind)
    }

    fn is(&self, i: usize, word: &str) -> bool {
        self.kind(i) == Some(Kind::Word) && self.text(i).eq_ignore_ascii_case(word.as_bytes())
    }

    fn any(&self, i: usize, words: &[&str]) -> bool {
        self.kind(i) == Some(Kind::Word) && words.iter().any(|w| self.is(i, w))
    }

    fn punct(&self, i: usize, c: u8) -> bool {
        self.kind(i) == Some(Kind::Punct) && self.text(i) == [c]
    }

    /// The token after this one, or after the group that it opens.
    fn step(&self, i: usize) -> usize {
        if self.punct(i, b'(') {
            i.max(self.toks[i].pair) + 1
        } else {
            i + 1
        }
    }

    fn part(&self, i: usize) -> Option<String> {
        let text = self.text(i);
        match self.kind(i)? {
            Kind::Word if matches!(self.items.get(i)?.symbol, Symbol::Word(w) if !GRAMMAR.reserved(w)) => {
                Some(String::from_utf8_lossy(text).into())
            }
            Kind::Parameter => Some(format!("{PARAMETER}{}", String::from_utf8_lossy(text))),
            Kind::Quoted if text.len() > 2 => {
                let close = if text[0] == b'[' { "]" } else { "\"" };
                let inner = String::from_utf8_lossy(&text[1..text.len() - 1]);
                Some(inner.replace(&close.repeat(2), close))
            }
            _ => None,
        }
    }

    /// An object name of up to four parts and the token after it. An omitted
    /// schema (`db..name`) is the default one.
    /// Leading dots omit the server, database or schema as well.
    fn name(&self, mut i: usize) -> Option<(Vec<String>, usize)> {
        while self.punct(i, b'.') {
            i += 1;
        }
        let mut parts = vec![self.part(i)?];
        i += 1;
        while self.punct(i, b'.') {
            if self.punct(i + 1, b'.') {
                parts.push("dbo".into());
                i += 1;
                continue;
            }
            // Keywords are names after a dot.
            let Some(part) = self.part(i + 1).or_else(|| {
                (self.kind(i + 1) == Some(Kind::Word))
                    .then(|| String::from_utf8_lossy(self.text(i + 1)).into())
            }) else {
                break;
            };
            parts.push(part);
            i += 2;
        }
        Some((parts, i))
    }

    /// Whether `WITH` at `i` begins common table expressions.
    fn cte(&self, i: usize) -> bool {
        if self.any(i + 1, WITH_OPTIONS) {
            return true;
        }
        if self.part(i + 1).is_none() {
            return false;
        }
        let after = if self.punct(i + 2, b'(') {
            self.step(i + 2)
        } else {
            i + 2
        };
        self.is(after, "as") && self.punct(after + 1, b'(')
    }

    /// Whether the one-part name at `i`, which a batch starts with, is a keyword
    /// with a letter missing, wrong or swapped. `SELCT 1` calls no procedure.
    fn misspelled(&self, i: usize) -> bool {
        if self.punct(i + 1, b'.') || !matches!(self.toks[i].kind, Kind::Word) {
            return false;
        }
        let name = self.text(i).to_ascii_lowercase();
        START
            .iter()
            .chain(&["throw"])
            .any(|word| typo(&name, word.as_bytes()))
    }

    /// Whether a statement may begin here, before looking at the one in
    /// progress.
    fn starts(&self, i: usize) -> bool {
        if i > 0 && self.punct(i - 1, b'.') {
            return false;
        }
        // GENERATED ALWAYS AS ROW END
        if i > 0
            && self.is(i, "end")
            && self.any(
                i - 1,
                &[
                    "row",
                    "transaction_id",
                    "sequence_number",
                    "suser_sid",
                    "suser_sname",
                ],
            )
        {
            return false;
        }
        if self.any(i, START) {
            if self.is(i, "with") {
                return self.cte(i);
            }
            // UPDATE(column) is a function of triggers. MERGE is a join hint.
            return !(self.is(i, "update") && self.punct(i + 1, b'(')
                || self.is(i, "merge") && self.is(i + 1, "join"));
        }
        if self.is(i, "throw") {
            return matches!(self.kind(i + 1), Some(Kind::Num | Kind::Var))
                || self.punct(i + 1, b';')
                || self.is(i + 1, "end")
                || self.any(i + 1, START)
                || self.is(i + 1, "throw")
                || i + 1 == self.toks.len();
        }
        if self.any(i, &["enable", "disable"]) {
            return self.is(i + 1, "trigger");
        }
        if self.is(i, "add") {
            return self.is(i + 1, "signature") && self.is(i + 2, "to")
                || self.is(i + 1, "counter") && self.is(i + 2, "signature")
                || self.is(i + 1, "sensitivity") && self.is(i + 2, "classification");
        }
        self.is(i, "revert")
            || self.is(i, "copy") && self.is(i + 1, "into")
            || self.any(i, &["dump", "load"])
                && self.any(
                    i + 1,
                    &[
                        "database",
                        "tran",
                        "transaction",
                        "certificate",
                        "service",
                        "master",
                        "log",
                    ],
                )
            || self.is(i, "lock") && self.is(i + 1, "table")
            || self.is(i, "rename") && self.any(i + 1, &["object", "database"])
            || self.is(i, "receive")
            || self.is(i, "send") && self.is(i + 1, "on")
            || self.is(i, "get") && self.is(i + 1, "conversation")
            || self.is(i, "move") && self.is(i + 1, "conversation")
            || self.label(i)
    }

    /// Whether the group at `open` is a query, possibly in more parentheses.
    fn query(&self, open: usize) -> bool {
        self.items.get(open).is_some_and(|item| item.query)
    }

    fn label(&self, i: usize) -> bool {
        self.part(i).is_some()
            && self.kind(i) == Some(Kind::Word)
            && self.punct(i + 1, b':')
            && !self.punct(i + 2, b':')
    }

    /// Whether the statement at `i` cannot be a part of the view or function
    /// before it, whose body begins at `body`. With `single`, the body is one
    /// query, which has been read if `finished`. A second query may be a damaged
    /// part of it, unless a semicolon ends the first.
    fn leaves_module(&self, i: usize, end: usize, body: &Body) -> bool {
        if !self.starts(i) || self.label(i) || self.any(i, &["else", "end"]) {
            return false;
        }
        if body.single && body.finished && self.punct(i - 1, b';') {
            return true;
        }
        if body.single && self.any(i, &["select", "with", "return"]) {
            return body.finished && self.writes(i, end);
        }
        if !body.single && !self.any(i, NOT_IN_FUNCTION) {
            return false;
        }
        if i == body.start {
            return self.begins(i, end);
        }
        if self.column(i, body) {
            return false;
        }
        // On a line of its own, a keyword begins a statement where the query could
        // end, unless the query goes on after it. Elsewhere it has to be certain.
        let fresh = self.fresh(i);
        match self.awaits_value(i) {
            true if !fresh => self.defines(i, end),
            true => self.begins(i, end),
            false => self.begins(i, end) || fresh && !body.list && !self.goes_on(i + 1, end),
        }
    }

    /// Whether a new line begins at `i`, or a semicolon is before it.
    fn fresh(&self, i: usize) -> bool {
        i == 0
            || self.punct(i - 1, b';')
            || self.src[self.toks[i - 1].end..self.toks[i].start].contains(&b'\n')
    }

    /// Whether the SELECT or WITH at `i` writes a table. No view does, so this
    /// is no second query of one.
    fn writes(&self, i: usize, end: usize) -> bool {
        let changes: &[&str] = match self.is(i, "with") {
            true => &["insert", "update", "delete", "merge"],
            false => &["into"],
        };
        let mut at = self.step(i);
        // Another statement would read on from there, so stop.
        while at < end && !self.any(at, &["from", "into", "with"]) && !self.starts(at) {
            #[cfg(test)]
            WORK.with(|work| work.set(work.get() + 1));
            at = self.step(at);
        }
        at < end && self.any(at, changes)
    }

    /// Whether a query goes on at `i`, after a word that it uses as a name.
    fn goes_on(&self, i: usize, end: usize) -> bool {
        i >= end
            || self.kind(i) == Some(Kind::Punct)
                && !matches!(self.text(i), b"(" | b")" | b":" | b"{")
            || self.any(
                i,
                &[
                    "as",
                    "join",
                    "inner",
                    "full",
                    "cross",
                    "outer",
                    "on",
                    "where",
                    "group",
                    "order",
                    "having",
                    "union",
                    "except",
                    "intersect",
                    "and",
                    "or",
                    "is",
                    "in",
                    "like",
                    "between",
                    "asc",
                    "desc",
                ],
            )
            || self.any(i, &["left", "right", "with"])
                && self.punct(i + 1, b'(') == self.is(i, "with")
    }

    /// Follow the select list of the body up to token `to`. All calls together
    /// read each token once.
    fn look(&self, body: &mut Body, to: usize) {
        while body.looked < to {
            #[cfg(test)]
            WORK.with(|work| work.set(work.get() + 1));
            let i = body.looked;
            if self.is(i, "select") {
                body.list = true;
            } else if self.is(i, "from") || self.punct(i, b';') {
                body.list = false;
            }
            body.looked = self.step(i);
        }
    }

    /// Whether the keyword at `i` can be a column of the query, with or without
    /// an alias: the list goes on after it, or its FROM follows. `id, delete FROM
    /// t` would otherwise be a statement, and so would `id delete FROM t`, which
    /// lacks the comma.
    fn column(&self, i: usize, body: &Body) -> bool {
        let next = match self.kind(i + 1) {
            Some(Kind::Str) => i + 2,
            _ => i + 1 + usize::from(self.part(i + 1).is_some()),
        };
        // Without a comma before it, the keyword is a column only on the line of
        // the query. A statement mostly has a line of its own.
        let listed = self.awaits_value(i) || !self.fresh(i);
        body.list && listed && (self.is(next, "from") || self.punct(next, b','))
    }

    /// Whether the token before `i` needs a value or name after it. In
    /// `SELECT a, close FROM t` no statement begins at CLOSE.
    fn awaits_value(&self, i: usize) -> bool {
        let Some(before) = i.checked_sub(1) else {
            return false;
        };
        self.any(
            before,
            &[
                "select", "distinct", "from", "join", "on", "where", "and", "or", "not", "by",
                "in", "like", "between", "case", "when", "then", "as",
            ],
        ) || self.kind(before) == Some(Kind::Punct)
            && !matches!(self.text(before), b")" | b";" | b"}" | b"*")
    }

    /// Whether a statement certainly begins at `i`: it is complete, or its first
    /// words have no other meaning. After a mistake, the keyword alone is no
    /// proof: `IF(a = 1, 2, 3)` in a query is a damaged IIF.
    fn begins(&self, i: usize, end: usize) -> bool {
        self.defines(i, end)
            || self.names_target(i, end)
            || self.opens_block(i) && (self.any(i + 1, &["try", "atomic"]) || self.starts(i + 1))
            || self
                .matches("statement", i, end, |stop| {
                    stop >= end || self.punct(stop, b';') || self.query(stop) || self.starts(stop)
                })
                .is_ok()
    }

    /// Whether the words at `i` define an object or change a table, and mean
    /// nothing else even in the middle of a line.
    fn defines(&self, i: usize, end: usize) -> bool {
        self.any(i, &["create", "alter", "drop", "truncate"]) && self.any(i + 1, OBJECTS)
            || self.created_table(i).is_some()
            || self.is(i, "create") && self.index(i, end).is_some()
            || (self.any(i, &["insert", "update"])
                || self.is(i, "delete") && self.is(i + 1, "from"))
                && self.names_target(i, end)
    }

    /// Whether a data change or EXEC begins at `i` and names what it is for. It
    /// may have a mistake after that.
    fn names_target(&self, i: usize, end: usize) -> bool {
        if self.any(i, &["exec", "execute"]) {
            let result = self.kind(i + 1) == Some(Kind::Var) && self.punct(i + 2, b'=');
            return self
                .name(i + 1 + 2 * usize::from(result))
                .is_some_and(|(_, next)| !self.goes_on(next, end) || next >= end);
        }
        let Some((_, next)) = self.target(i, end).and_then(|at| self.name(at)) else {
            return false;
        };
        match () {
            _ if self.is(i, "insert") => {
                self.is(i + 1, "into")
                    || self.punct(next, b'(')
                    || self.any(
                        next,
                        &[
                            "values", "select", "with", "exec", "execute", "default", "output",
                        ],
                    )
            }
            _ if self.is(i, "update") => self.is(next, "set"),
            _ => self.is(i, "delete") && (self.is(i + 1, "from") || self.is(next, "where")),
        }
    }

    /// The blocks with an END in the function whose body begins at `start`, last
    /// one first, and the token after the END that closes the body, if any does.
    /// CASE has an END as well.
    ///
    /// Where a BEGIN is missing, the body seems to close too early. SQL Server
    /// wants RETURN as the last statement of a function. So another END closes
    /// the body instead if RETURN precedes it outside of any block. A body that
    /// has closed after a RETURN is complete. It opens again only if RETURN is
    /// the last statement before that END and a function can hold all in between:
    /// a script can have a RETURN and a stray END as well. The scan stops at the next module, so that all scans
    /// together read each token once.
    fn blocks(&self, start: usize, end: usize) -> (Vec<Range<usize>>, Option<usize>) {
        // The first tokens of the open blocks, or `None` for CASE.
        let mut open: Vec<Option<usize>> = Vec::new();
        let mut closed = Vec::new();
        let mut over = None;
        let mut returned = false;
        // Whether RETURN is the last statement so far, outside of inner blocks.
        let mut ending = false;
        // Whether the body has closed after a RETURN.
        let mut complete = false;
        // Whether a function can hold all that follows its END so far.
        let mut held = true;
        let mut i = start;
        while i < end && !self.module_starts(i) {
            #[cfg(test)]
            WORK.with(|work| work.set(work.get() + 1));
            if self.starts(i) && !self.is(i, "end") {
                ending = open.len() == 1 && self.is(i, "return");
            }
            if let Some(over) = over.filter(|_| complete && self.starts(i)) {
                held &= !self.outside_functions(i, end, over);
                returned &= self.is(i, "end");
            }
            let conversation = self.is(i + 1, "conversation");
            if self.is(i, "case") {
                open.push(None);
            } else if self.punct(i, b';') || self.opens_block(i) {
                // No CASE goes on here, so one that is open lacks its END.
                open.truncate(
                    open.iter()
                        .rposition(Option::is_some)
                        .map_or(0, |at| at + 1),
                );
                if self.opens_block(i) {
                    open.push(Some(i));
                }
            } else if self.is(i, "end") && !conversation && self.starts(i) {
                let named = self.any(i + 1, &["try", "catch"]);
                while named && open.last() == Some(&None) {
                    open.pop();
                }
                let next = i + 1 + usize::from(named);
                match open.pop() {
                    Some(None) => {}
                    Some(Some(begin)) => {
                        closed.push(begin..next);
                        if open.is_empty() && over.is_none() && self.is(start, "begin") {
                            over = Some(next);
                            complete = ending;
                        }
                    }
                    None if returned && held => {
                        // The BEGIN is missing, so the block is the whole body.
                        closed.push(start..next);
                        over = Some(next);
                        returned = false;
                        complete = true;
                    }
                    None => {}
                }
            } else if self.is(i, "return") && open.is_empty() {
                returned = true;
            }
            i = self.step(i);
        }
        closed.sort_unstable_by_key(|block| std::cmp::Reverse(block.start));
        (closed, over)
    }

    /// Whether the statement at `i`, somewhere after token `over`, is one that no
    /// function can hold: one of `NOT_IN_FUNCTION`, output, a call of a procedure
    /// or a change of anything but a table variable.
    fn outside_functions(&self, i: usize, end: usize, over: usize) -> bool {
        let mut next = i + 1;
        if self.any(i, &["insert", "update", "delete", "merge"]) {
            next = self.target(i, end).unwrap_or(next + 1);
            return self.kind(next) != Some(Kind::Var);
        }
        if self.is(i, "select") {
            // Only where the query is surely a statement.
            while self.any(next, &["all", "distinct", "top"]) {
                next = self.step(next + usize::from(self.is(next, "top")));
            }
            return (i == over || self.punct(i - 1, b';')) && self.kind(next) != Some(Kind::Var);
        }
        self.any(i, NOT_IN_FUNCTION)
            || self.any(
                i,
                &[
                    "exec",
                    "execute",
                    "print",
                    "raiserror",
                    "throw",
                    "commit",
                    "rollback",
                    "save",
                    "waitfor",
                ],
            )
    }

    /// Whether the header of a module begins at `i`.
    fn module_starts(&self, i: usize) -> bool {
        if !self.any(i, &["create", "alter"]) {
            return false;
        }
        let at = i + 1 + 2 * usize::from(self.is(i + 1, "or") && self.is(i + 2, "alter"));
        self.any(at, &["proc", "procedure", "function", "trigger", "view"])
    }

    /// Whether BEGIN at `i` opens a block.
    fn opens_block(&self, i: usize) -> bool {
        self.is(i, "begin")
            && !self.any(
                i + 1,
                &[
                    "tran",
                    "transaction",
                    "distributed",
                    "dialog",
                    "conversation",
                ],
            )
    }

    /// Read `CREATE|ALTER PROCEDURE|FUNCTION|TRIGGER|VIEW`. Returns the module
    /// and the first token of its body, or `None` if this begins another
    /// statement. The span is complete once the body has been read.
    fn module(&self, start: usize, end: usize) -> Option<(Module, usize)> {
        if !self.any(start, &["create", "alter"]) {
            return None;
        }
        let alter = self.is(start, "alter");
        let mut i = start + 1;
        if self.is(i, "or") && self.is(i + 1, "alter") {
            i += 2;
        }
        let kind = match () {
            _ if self.any(i, &["proc", "procedure", "function"]) => "function",
            _ if self.is(i, "trigger") => "trigger",
            _ if self.is(i, "view") => "view",
            _ if self.is(start, "create")
                && self.is(i, "materialized")
                && self.is(i + 1, "view") =>
            {
                i += 1;
                "view"
            }
            _ => return None,
        };
        let returns = self.is(i, "function");
        let (name, mut i) = self.name(i + 1)?;
        let mut on = None;
        if kind == "trigger" {
            if !self.is(i, "on") {
                return None;
            }
            // ON DATABASE and ON ALL SERVER watch DDL, not a table.
            let ddl = self.is(i + 1, "all") && self.is(i + 2, "server")
                || self.is(i + 1, "database") && !self.punct(i + 2, b'.');
            if !ddl {
                self.name(i + 1)?;
                on = Some(i + 1);
            }
        }
        if returns {
            while i < end
                && !self.is(i, "returns")
                // Fabric can leave RETURNS to the external function.
                && !(self.is(i, "as") && self.is(i + 1, "external"))
            {
                i = self.step(i);
            }
        }
        // The body follows AS. `@p AS int` declares a parameter and `EXECUTE
        // AS OWNER` is an option. In a function AS is optional.
        while i < end {
            if returns && self.any(i, &["begin", "return"]) {
                break;
            }
            if self.is(i, "as")
                && self.kind(i - 1) != Some(Kind::Var)
                && !self.any(i - 1, &["exec", "execute"])
            {
                i += 1;
                break;
            }
            i = self.step(i);
        }
        if i >= end {
            return None;
        }
        // The body of a CLR routine is a method, not SQL.
        if self.is(i, "external") {
            i = self.name(i + 2).map_or(end, |(_, next)| next);
        }
        Some((
            Module {
                kind,
                name,
                alter,
                span: self.toks[start].start..self.toks[end - 1].end,
                on,
                returns,
                schema: None,
            },
            i,
        ))
    }

    /// Split one batch into modules and statements. Blocks and conditions
    /// only separate statements, so their keywords are dropped.
    fn batch(&mut self, range: Range<usize>) {
        let end = range.end;
        let mut i = range.start;
        let mut flow: Vec<Flow> = Vec::new();
        let mut in_module = false;
        let mut in_function = false;
        // Set while only a single statement or query can follow.
        let mut view = false;
        let mut single = false;
        let mut content = Body::default();
        let mut finished = false;
        let mut schema: Option<String> = None;
        while i < end {
            if self.punct(i, b';') {
                // `IF a = 1;` has no statement.
                if let Some(Flow::If { open, done: false } | Flow::Body(open)) = flow.last() {
                    self.errors.push(self.toks[*open].start);
                    flow.pop();
                    complete(&mut flow);
                }
                schema = None;
                i += 1;
                continue;
            }
            if let Some((mut module, body)) = self.module(i, end) {
                // A module is the first statement of its batch. Read on even
                // so: one module ends where the next begins.
                // Azure Synapse allows a materialized view anywhere.
                let materialized = self.is(i + 1, "materialized");
                let element = schema.is_some() || materialized;
                if self.batch_has_statement(range.start, i) && !element {
                    self.errors.push(self.toks[i].start);
                }
                self.unfinished(&mut flow);
                if in_module {
                    self.close(i);
                }
                in_module = true;
                in_function = module.returns;
                view = module.kind == "view";
                single = element;
                finished = false;
                module.schema.clone_from(&schema);
                let rule = match module.kind {
                    "function" if module.returns => "function",
                    "function" => "procedure",
                    kind => kind,
                };
                let body = self.matches(rule, i, end, |_| true).unwrap_or_else(|at| {
                    self.error(at, end);
                    body
                });
                self.modules.push(module);
                let external = body > 0 && self.is(body - 1, "as");
                let external = !external && (i..body).any(|k| self.is(k, "external"));
                if external {
                    // The module has no body that could hold what follows.
                    self.close(body.min(end));
                    (view, in_module, in_function) = (false, false, false);
                    finished = true;
                } else if body >= end {
                    self.error(end, end);
                    break;
                } else if in_function && !self.any(body, &["begin", "return"]) {
                    self.errors.push(self.toks[body].start);
                }
                content = Body {
                    start: body,
                    single: view || self.is(body, "return"),
                    finished: false,
                    looked: body,
                    list: false,
                    blocks: Vec::new(),
                    held: body,
                    over: None,
                };
                // RETURN with a query is the whole body. Before any other RETURN
                // a BEGIN is missing.
                let inline = self.is(body, "return")
                    && (self.query(body + 1) || self.any(body + 1, &["select", "with"]));
                if in_function && !inline {
                    (content.blocks, content.over) = self.blocks(body, end);
                    content.single &= content.over.is_none();
                }
                i = body;
                continue;
            }
            // Without GO, a statement that the view or function cannot hold ends
            // it. SQL Server rejects that, but a table stays a table.
            self.look(&mut content, i);
            let over = content.over.is_some_and(|over| i >= over);
            if (view || in_function) && (over || self.leaves_module(i, end, &content)) {
                self.errors.push(self.toks[i].start);
                // A block that is open here and closed later goes on after the
                // statement.
                while content.blocks.last().is_some_and(|block| block.start <= i) {
                    let end = content.blocks.pop().map_or(0, |block| block.end);
                    content.held = content.held.max(end);
                }
                if over || i >= content.held {
                    self.unfinished(&mut flow);
                    self.close(i);
                    (view, in_module, in_function) = (false, false, false);
                    finished = false;
                }
            }
            // Nothing follows the body of a function or view.
            if finished {
                self.errors.push(self.toks[i].start);
                finished = false;
            }
            if self.is(i, "else") {
                if let Some(Flow::If { done: true, .. }) = flow.last() {
                    flow.pop();
                    flow.push(Flow::Body(i));
                } else {
                    self.errors.push(self.toks[i].start);
                }
                i += 1;
                continue;
            }
            // Without ELSE, an IF is complete.
            settle(&mut flow);
            if self.opens_block(i) {
                let (kind, next) = match () {
                    _ if self.is(i + 1, "try") => (Block::Try, i + 2),
                    _ if self.is(i + 1, "catch") => (Block::Catch, i + 2),
                    _ if self.is(i + 1, "atomic") => (
                        Block::Plain,
                        self.matches("atomic", i, end, |_| true)
                            .unwrap_or_else(|at| {
                                self.error(at, end);
                                self.step(i + 3)
                            }),
                    ),
                    _ => (Block::Plain, i + 1),
                };
                flow.push(Flow::Block {
                    open: i,
                    kind,
                    empty: true,
                });
                i = next;
                continue;
            }
            if self.is(i, "end") && !self.is(i + 1, "conversation") {
                let kind = match () {
                    _ if self.is(i + 1, "try") => Block::Try,
                    _ if self.is(i + 1, "catch") => Block::Catch,
                    _ => Block::Plain,
                };
                settle(&mut flow);
                // An IF, ELSE or WHILE without a statement.
                while let Some(Flow::If { open, .. } | Flow::Body(open)) = flow.last() {
                    self.errors.push(self.toks[*open].start);
                    flow.pop();
                }
                match flow.pop() {
                    Some(Flow::Block {
                        kind: opened,
                        empty,
                        ..
                    }) if opened == kind && (!empty || kind == Block::Catch) => {}
                    _ => self.errors.push(self.toks[i].start),
                }
                i += if kind == Block::Plain { 1 } else { 2 };
                if kind == Block::Try {
                    let next = i + usize::from(self.punct(i, b';'));
                    if !(next < end && self.is(next, "begin") && self.is(next + 1, "catch")) {
                        self.errors.push(self.toks[i - 1].start);
                    }
                    continue;
                }
                complete(&mut flow);
                finished = in_function && flow.is_empty();
                continue;
            }
            if self.label(i) && i + 1 < end {
                complete(&mut flow);
                i += 2;
                continue;
            }
            let first = i == range.start && self.part(i).is_some() && !self.starts(i);
            let condition = self.any(i, &["if", "while"]);
            let known = condition || self.query(i) || self.is(i, "from") || self.starts(i);
            let rule = match () {
                _ if first => "bare_call",
                _ if view => "view_body",
                _ if in_function && self.is(i, "return") => "function_return",
                _ => "statement",
            };
            let matched = self.matches(rule, i, end, |stop| {
                condition
                    || stop >= end
                    || self.punct(stop, b';')
                    || self.query(stop)
                    || self.starts(stop)
            });
            let mut bare = first;
            let matched = matched.and_then(|stop| match first && self.misspelled(i) {
                true => Err(i),
                false => Ok(stop),
            });
            let stop = match matched {
                Ok(stop) => {
                    let (exact, _) = GRAMMAR.matches(rule, &self.items, i..end, true);
                    if exact != Some(stop) {
                        let span = self.toks[i].start..self.toks[stop - 1].end;
                        self.skipped.push(span);
                    }
                    stop
                }
                Err(at) => {
                    bare = false;
                    self.error(at, end);
                    let mut stop = i + 1;
                    if known && !condition {
                        stop = self.statement_end(i, end, in_function);
                    } else {
                        while stop < end && !self.punct(stop, b';') && !self.starts(stop) {
                            stop = self.step(stop);
                        }
                    }
                    stop.min(end)
                }
            };
            if self.is(i, "create")
                && self.any(i + 1, &["schema", "default", "rule"])
                && self.batch_has_statement(range.start, i)
            {
                self.errors.push(self.toks[i].start);
            }
            if self.is(i, "create") && self.is(i + 1, "schema") {
                let owner = usize::from(self.is(i + 2, "authorization"));
                schema = self.part(i + 2 + owner);
            } else if !(self.any(i, &["grant", "revoke", "deny"])
                || self.created_table(i).is_some()
                || view)
            {
                schema = None;
            }
            self.statements.push(Statement {
                range: i..stop,
                in_module,
                schema: schema.clone(),
                bare,
                rest: in_module && content.single && i > content.start,
            });
            match () {
                _ if self.is(i, "if") => flow.push(Flow::If {
                    open: i,
                    done: false,
                }),
                _ if self.is(i, "while") => flow.push(Flow::Body(i)),
                _ => complete(&mut flow),
            }
            finished = (view || in_function) && flow.is_empty();
            content.finished |= finished;
            // Nothing can follow the query in RETURN (...).
            if in_function
                && content.single
                && i == content.start
                && matched.is_ok()
                && self.punct(i + 1, b'(')
                && self.step(i + 1) == stop
            {
                content.over = (stop..end).find(|&at| self.starts(at) || self.punct(at, b';'));
            }
            if view && single {
                // Another element of CREATE SCHEMA can follow, for example.
                self.close(stop);
                (view, in_module, finished) = (false, false, false);
            }
            i = stop;
        }
        self.unfinished(&mut flow);
        if in_module {
            self.close(end);
        }
    }

    /// Report a token that no rule allows. At the end of a batch something is
    /// missing after the last token.
    fn error(&mut self, at: usize, end: usize) {
        if let Some(tok) = self.toks.get(at.min(end.saturating_sub(1))) {
            self.errors.push(tok.start);
        }
    }

    /// Report the blocks and conditions that the batch leaves open.
    fn unfinished(&mut self, flow: &mut Vec<Flow>) {
        settle(flow);
        for frame in flow.drain(..) {
            if let Flow::Block { open, .. } | Flow::If { open, done: false } | Flow::Body(open) =
                frame
            {
                self.errors.push(self.toks[open].start);
            }
        }
    }

    /// Whether anything but empty statements precedes token `i` in its batch.
    fn batch_has_statement(&self, start: usize, i: usize) -> bool {
        (start..i).any(|k| !self.punct(k, b';'))
    }

    /// End the module in progress before token `end`, without its `;`.
    fn close(&mut self, mut end: usize) {
        while end > 0 && self.punct(end - 1, b';') {
            end -= 1;
        }
        let stop = self.toks.get(end.wrapping_sub(1)).map(|t| t.end);
        if let (Some(module), Some(stop)) = (self.modules.last_mut(), stop) {
            module.span.end = stop.max(module.span.start);
        }
    }

    /// Where a statement that no rule matches ends: before the next keyword that
    /// begins one. This decides which keywords belong to the statement itself.
    fn statement_end(&self, start: usize, end: usize, in_function: bool) -> usize {
        let mut verb = start;
        // After WITH, the statement that uses the common table expressions.
        let mut expect_main = self.is(start, "with");
        // The query or EXEC that supplies the rows of an INSERT.
        let mut source = false;
        let mut set = false;
        let mut cases = 0;
        let mut granted = false;
        let mut i = self.step(start);
        while i < end {
            if self.punct(i, b';') {
                // `EXEC name;2` runs one of a group of procedures.
                if self.any(verb, &["exec", "execute"])
                    && self.kind(i + 1) == Some(Kind::Num)
                    && self.toks[i].end == self.toks[i + 1].start
                {
                    i += 2;
                    continue;
                }
                break;
            }
            if self.is(i, "values") {
                source = true;
            }
            if self.is(i, "case") {
                cases += 1;
            } else if cases > 0 {
                cases -= i32::from(self.is(i, "end"));
            } else if self.any(verb, &["grant", "revoke", "deny"]) && !granted {
                granted = self.any(i, &["to", "from"]);
            } else if self.starts(i)
                // SELECT 1 AS receive
                && (self.any(i, START)
                    || !self.any(i - 1, &["select", "as"]) && !self.punct(i - 1, b','))
            {
                let previous = i - 1;
                let goes_on = if self.any(previous, &["for", "as"])
                    || in_function
                        && previous == start
                        && self.is(start, "return")
                        && self.any(i, &["select", "with"])
                {
                    expect_main = self.is(i, "with");
                    true
                } else if self.is(i, "select") {
                    self.any(previous, &["union", "except", "intersect"])
                        || self.is(previous, "all")
                            && self.any(previous - 1, &["union", "except", "intersect"])
                        || std::mem::take(&mut expect_main)
                        // FROM t SELECT a
                        || self.is(verb, "from") && !std::mem::replace(&mut source, true)
                        || self.is(verb, "insert") && !std::mem::replace(&mut source, true)
                } else if self.any(i, &["exec", "execute"]) {
                    self.is(verb, "insert") && !std::mem::replace(&mut source, true)
                } else if self.any(i, &["insert", "update", "delete", "merge"]) {
                    if std::mem::take(&mut expect_main) {
                        verb = i;
                        true
                    } else {
                        // BULK INSERT, a security predicate AFTER INSERT, or a
                        // change to a partition function.
                        self.any(previous, &["then", "on", "bulk", "after", "before"])
                            || self.is(verb, "alter")
                                && (self.is(i, "merge")
                                    && (self.is(i + 1, "range") || self.is(verb + 1, "partition"))
                                    || self.is(previous, "start"))
                    }
                } else if self.is(i, "set") {
                    self.is(verb, "update") && !std::mem::replace(&mut set, true)
                        || self.any(previous, &["update", "delete"])
                        || self.is(verb, "alter")
                            && (self.punct(i + 1, b'(') || !self.is(verb + 1, "table"))
                } else if self.is(i, "fetch") {
                    self.any(previous, &["row", "rows"])
                        || self.any(i + 1, &["approx", "approximate"])
                } else if self.is(i, "with")
                    && self.any(verb, &["create", "alter"])
                    && self.is(i + 1, "xmlnamespaces")
                    && self.is(self.step(i + 2), "for")
                {
                    true
                } else if self.is(verb, "alter") {
                    // ALTER TABLE t ALTER COLUMN c, or DROP CONSTRAINT c.
                    self.is(i, "alter") && self.is(i + 1, "column")
                        || self.any(i, &["enable", "disable"])
                        || self.is(i, "drop") && !self.any(i + 1, OBJECTS)
                } else {
                    self.is(i, "bulk") && self.is(previous, "openrowset")
                };
                if !goes_on {
                    break;
                }
            }
            i = self.step(i);
        }
        i
    }

    /// The folded name of a table, or `None` for a temporary table. The linker
    /// reads the name in the file again, and uses this one behind an alias.
    fn table(&self, parts: &[String]) -> Option<Vec<String>> {
        let parts = fold(parts);
        let skipped = parts.last()?.starts_with('#');
        (!skipped && !parts.iter().any(|p| p.starts_with(PARAMETER))).then_some(parts)
    }

    /// `CREATE TABLE` statements outside modules: name and byte range. A
    /// temporary table is not an object of the schema.
    pub fn tables(&self) -> Vec<(Vec<String>, Range<usize>)> {
        self.statements
            .iter()
            .filter(|s| !s.in_module)
            .filter_map(|s| {
                let (mut name, _) = self.created_table(s.range.start)?;
                self.table(&name)?;
                name.splice(0..0, s.schema.clone().filter(|_| name.len() == 1));
                Some((name, self.bytes(&s.range)))
            })
            .collect()
    }

    /// The name that `CREATE [EXTERNAL] TABLE` declares and the token after it.
    fn created_table(&self, i: usize) -> Option<(Vec<String>, usize)> {
        let at = i + 1 + usize::from(self.is(i + 1, "external"));
        (self.is(i, "create") && self.is(at, "table"))
            .then(|| self.name(at + 1))
            .flatten()
    }

    /// `CREATE INDEX` statements outside modules. An index name belongs to its
    /// table and has one part. A full-text index has no name.
    pub fn indexes(&self) -> Vec<(Vec<String>, Range<usize>)> {
        self.statements
            .iter()
            .filter(|s| !s.in_module && self.is(s.range.start, "create"))
            .filter_map(|s| {
                let index = self.index(s.range.start, s.range.end)?;
                let name = self.part(index + 1).filter(|n| !n.starts_with(PARAMETER))?;
                Some((vec![name], self.bytes(&s.range)))
            })
            .collect()
    }

    /// The word INDEX in the `CREATE INDEX` at `start`.
    fn index(&self, start: usize, end: usize) -> Option<usize> {
        (start + 1..end.min(start + 6))
            .take_while(|&i| self.kind(i) == Some(Kind::Word))
            .find(|&i| self.is(i, "index"))
    }

    fn bytes(&self, range: &Range<usize>) -> Range<usize> {
        self.toks[range.start].start..self.toks[range.end - 1].end
    }

    /// Every table that a statement reads, writes or references, in order.
    pub fn references(&self) -> Vec<TableSite> {
        let mut sites = Vec::new();
        for on in self.modules.iter().filter_map(|m| m.on) {
            if let Some((name, _)) = self.name(on) {
                sites.extend(self.table(&name).map(|table| TableSite {
                    offset: self.toks[on].start,
                    table,
                    kind: "sql_trigger_table",
                    alter: None,
                }));
            }
        }
        for s in &self.statements {
            self.statement_references(s, &mut sites);
        }
        sites.sort_by_key(|s| s.offset);
        sites
    }

    fn statement_references(&self, s: &Statement, sites: &mut Vec<TableSite>) {
        let (start, end) = (s.range.start, s.range.end);
        if !s.rest && self.any(start, &["create", "alter"]) {
            let altered = self.is(start, "alter") && self.is(start + 1, "table");
            let alter = altered
                .then(|| self.name(start + 2))
                .flatten()
                .and_then(|(name, _)| self.table(&name));
            let created = self.created_table(start).map(|(name, _)| name);
            let permanent = created.is_some_and(|name| self.table(&name).is_some());
            // CREATE TABLE ... AS SELECT, which can write a temporary table.
            let selects = self.created_table(start).is_some()
                && (start..end).any(|i| {
                    self.is(i, "as") && (self.any(i + 1, &["select", "with"]) || self.query(i + 1))
                });
            if alter.is_none() && !permanent && !selects {
                return;
            }
            for i in (start..end).filter(|&i| self.is(i, "references")) {
                let target = self.name(i + 1).and_then(|(name, _)| self.table(&name));
                sites.extend(target.map(|table| TableSite {
                    offset: self.toks[i + 1].start,
                    table,
                    kind: "sql_foreign_key",
                    alter: alter.clone(),
                }));
            }
            if altered || !selects {
                return;
            }
        }
        if !s.rest
            && self.any(
                start,
                &[
                    "fetch", "grant", "revoke", "deny", "drop", "backup", "restore", "use", "dbcc",
                    "execute", "exec", "receive",
                ],
            )
        {
            return;
        }
        // Names of common table expressions hide tables of the same name. Only
        // those before the statement itself can stand for the table it writes.
        let mut ctes = Vec::new();
        let mut leading = 0;
        for i in (start..end).filter(|&i| self.is(i, "with") && self.cte(i)) {
            let mut at = self.with_list(i);
            while let Some(name) = self.part(at) {
                at += 1;
                if self.punct(at, b'(') {
                    at = self.step(at);
                }
                if !self.is(at, "as") {
                    break;
                }
                ctes.push(name.to_lowercase());
                at = self.step(at + 1);
                if !self.punct(at, b',') {
                    break;
                }
                at += 1;
            }
            if i == start {
                leading = ctes.len();
            }
        }
        let visible = |parts: &[String], ctes: &[String]| {
            let table = self.table(parts)?;
            let hidden = |n: &String| ctes.contains(n) || n == "inserted" || n == "deleted";
            (table.len() > 1 || !hidden(&table[0])).then_some(table)
        };
        let resolve = |parts: &[String]| visible(parts, &ctes);
        let target = self.target(start, end).filter(|_| !s.rest);
        // The aliases in the FROM clause of the statement itself. Those of a
        // query in parentheses mean nothing outside it.
        let mut aliases: Vec<(String, Option<Vec<String>>)> = Vec::new();
        // Whether a comma at each depth separates tables of a FROM clause.
        let mut from = vec![false];
        // How many of the outer depths belong to that FROM clause: the statement
        // and the parentheses around its joins.
        let mut own = 1;
        // The depths at which FROM belongs to TRIM(' ' FROM a).
        let mut trimmed = Vec::new();
        let mut i = start;
        while i < end {
            let mut source = false;
            if self.punct(i, b'(') {
                // FROM (a JOIN b ON ...) begins with a table.
                let listed = self.source_list(i, *from.last().unwrap_or(&false));
                own += usize::from(listed && own == from.len());
                from.push(listed);
                source = listed;
                if self.is(i.wrapping_sub(1), "trim") {
                    trimmed.push(from.len());
                }
            } else if self.punct(i, b')') {
                trimmed.retain(|&depth| depth != from.len());
                if from.len() > 1 {
                    from.pop();
                }
                own = own.min(from.len());
                // A derived table can have an alias as well. `UPDATE TOP (1) t`
                // has none.
                if own == from.len() && from.last() == Some(&true) {
                    let alias = self.alias(i + 1).map(|a| a.to_lowercase());
                    aliases.extend(alias.map(|a| (a, None)));
                }
            } else if self.punct(i, b',') {
                source = *from.last().unwrap_or(&false);
            } else if self.any(i, &["from", "join", "apply", "using"]) {
                source = !self.any(i.wrapping_sub(1), &["distinct", "system_time"])
                    && !trimmed.contains(&from.len());
                if let (true, Some(top)) = (source, from.last_mut()) {
                    *top = true;
                }
            } else if self.any(
                i,
                &[
                    "where",
                    "group",
                    "order",
                    "having",
                    "union",
                    "except",
                    "intersect",
                    "select",
                    "set",
                    "option",
                    "for",
                    "when",
                    "output",
                    "values",
                ],
            ) {
                if let Some(top) = from.last_mut() {
                    *top = false;
                }
            } else if self.is(i, "into") && target != Some(i + 1) && !s.rest {
                if let Some((name, next)) = self.name(i + 1) {
                    sites.extend(resolve(&name).map(|table| TableSite {
                        offset: self.toks[i + 1].start,
                        table,
                        kind: "sql_write",
                        alter: None,
                    }));
                    i = next;
                    continue;
                }
            }
            i += 1;
            if !source || Some(i) == target {
                continue;
            }
            let Some((name, next)) = self.name(i) else {
                // A table variable can have an alias that hides a table.
                if self.kind(i) == Some(Kind::Var) && own == from.len() {
                    let alias = self.alias(i + 1).map(|a| a.to_lowercase());
                    aliases.extend(alias.map(|a| (a, None)));
                }
                continue;
            };
            let hint = self.punct(next, b'(') && self.any(next + 1, HINTS);
            if self.punct(next, b'(') && !hint {
                // A table function. Its arguments are read as expressions.
                i = next;
                from.push(false);
                i += 1;
                continue;
            }
            let table = resolve(&name);
            if own == from.len() {
                if let Some(alias) = self.alias(if hint { self.step(next) } else { next }) {
                    aliases.push((alias.to_lowercase(), table.clone()));
                }
            }
            sites.extend(table.map(|table| TableSite {
                offset: self.toks[i].start,
                table,
                kind: "sql_read",
                alter: None,
            }));
            i = next;
        }
        let Some((at, (name, _))) = target.and_then(|t| Some((t, self.name(t)?))) else {
            return;
        };
        // UPDATE and DELETE can name an alias from their FROM clause. The target
        // of the other statements is always a table.
        let changes = self.any(self.verb(start, end), &["update", "delete"]);
        let alias = (changes && name.len() == 1)
            .then(|| name[0].to_lowercase())
            .and_then(|n| aliases.into_iter().find(|(a, _)| *a == n));
        let table = match alias {
            Some((_, table)) => table,
            None => visible(&name, &ctes[..leading]),
        };
        sites.extend(table.map(|table| TableSite {
            offset: self.toks[at].start,
            table,
            kind: "sql_write",
            alter: None,
        }));
    }

    /// The first common table expression after the WITH at `i`.
    fn with_list(&self, i: usize) -> usize {
        if self.any(i + 1, WITH_OPTIONS) {
            let next = self.step(i + 2);
            next + usize::from(self.punct(next, b','))
        } else {
            i + 1
        }
    }

    /// Whether the group at `open` lists tables: it follows FROM, JOIN or a
    /// comma between tables, and holds neither a query nor arguments.
    fn source_list(&self, open: usize, listed: bool) -> bool {
        let Some(before) = open.checked_sub(1) else {
            return false;
        };
        (self.any(before, &["from", "join", "apply", "using"])
            || listed && (self.punct(before, b',') || self.punct(before, b'(')))
            && !self.any(open + 1, &["select", "values", "with"])
    }

    fn alias(&self, i: usize) -> Option<String> {
        self.part(i + usize::from(self.is(i, "as")))
    }

    /// The keyword of a statement, after its common table expressions.
    fn verb(&self, start: usize, end: usize) -> usize {
        let mut verb = start;
        if self.is(start, "with") {
            while verb < end && !self.any(verb, MAIN) {
                verb = self.step(verb);
            }
        }
        verb
    }

    /// The first token of the table that a data change writes.
    fn target(&self, start: usize, end: usize) -> Option<usize> {
        let verb = self.verb(start, end);
        let mut i = verb + 1;
        // INSERT BULK is what bulk copy clients send.
        i += usize::from(self.is(verb, "insert") && self.is(i, "bulk"));
        match () {
            _ if self.is(verb, "truncate") => return Some(verb + 2),
            _ if self.is(verb, "bulk") => return Some(verb + 2),
            _ if self.is(verb, "update") && self.is(i, "statistics") => return None,
            _ if !self.any(verb, &["insert", "update", "delete", "merge"]) => return None,
            _ => {}
        }
        if self.is(i, "top") {
            i = self.step(i + 1);
            i += usize::from(self.is(i, "percent"));
        }
        i += usize::from(self.any(i, &["into", "from"]));
        // OPENQUERY(...) and similar are not tables of this database.
        let (_, next) = self.name(i)?;
        let function =
            self.punct(next, b'(') && !self.is(verb, "insert") && !self.any(next + 1, HINTS);
        let remote = self.any(i, &["openquery", "openrowset", "opendatasource"]);
        (i < end && !function && !remote).then_some(i)
    }

    /// The text in which the binder looks for calls: each called name as it is
    /// written and at its own offset, with EXEC where there is one. What carries
    /// the result of a call out of a routine stays too. The rest is blank.
    pub fn calls(&self) -> Vec<u8> {
        let mut out = self.src.to_vec();
        super::blank(&mut out);
        for m in &self.modules {
            out[m.span.start] = b';';
        }
        for s in &self.statements {
            let (start, end) = (s.range.start, s.range.end);
            if !s.rest && self.any(start, &["grant", "revoke", "deny", "drop", "alter"]) {
                continue;
            }
            if s.bare {
                // The binder takes a name right after GO, or the first one of
                // the file, for a procedure.
                let batch = self.toks[start].start;
                let before = self.separators.partition_point(|&go| go < batch);
                let go = before.checked_sub(1).map(|i| self.separators[i]);
                if let Some(go) = go.filter(|&go| !out[..go].trim_ascii_end().is_empty()) {
                    out[go..go + 2].copy_from_slice(b"GO");
                }
                self.procedure_call(start, start, &mut out);
                continue;
            }
            let result = s.in_module
                && (self.is(start, "return")
                    || self.any(start, &["set", "select"])
                        && self.kind(start + 1) == Some(Kind::Var));
            let mut i = start;
            while i < end {
                // A query calls functions, but no procedure.
                if !s.rest && self.any(i, &["exec", "execute"]) && !self.is(i + 1, "as") {
                    let mut at = i + 1;
                    if self.kind(at) == Some(Kind::Var) && self.punct(at + 1, b'=') {
                        at += 2;
                    }
                    self.procedure_call(i, at, &mut out);
                    i = at;
                }
                let name = self.name(i);
                let next = name.as_ref().map_or(i + 1, |(_, next)| *next);
                let called = self.punct(next, b'(')
                    && name.is_some_and(|(name, _)| self.function_call(i, &name, next));
                if called {
                    self.keep(i..next + 1, &mut out);
                } else if result && !(self.punct(i, b'(') && self.applied(i)) {
                    self.keep(i..next, &mut out);
                }
                i = next;
            }
            if result {
                self.separate(end, &mut out);
            }
        }
        out
    }

    /// Whether the parenthesis at `open` holds the arguments of a function.
    fn applied(&self, open: usize) -> bool {
        open > 0
            && matches!(self.kind(open - 1), Some(Kind::Word | Kind::Quoted))
            && !self.any(open - 1, &["return", "select"])
    }

    /// Copy tokens as they are written, except literals.
    fn keep(&self, range: Range<usize>, out: &mut [u8]) {
        for i in range {
            let t = self.toks[i];
            if !matches!(t.kind, Kind::Str | Kind::Parameter) {
                out[t.start..t.end].copy_from_slice(&self.src[t.start..t.end]);
            }
        }
    }

    /// Put a semicolon after the token before `next`, if there is room. Two
    /// names with only blanks between them would read as a name and its alias.
    fn separate(&self, next: usize, out: &mut [u8]) {
        let from = self.toks[next - 1].end;
        let at = (from..out.len()).find(|&at| !matches!(out[at], b'\n' | b'\r'));
        if let Some(at) = at.filter(|&at| out[at] == b' ') {
            out[at] = b';';
        }
    }

    /// Keep the call of the procedure at `i`, whose statement or EXEC starts at
    /// `verb`.
    fn procedure_call(&self, verb: usize, i: usize, out: &mut [u8]) {
        let Some((name, next)) = self.name(i) else {
            return;
        };
        if name.iter().any(|n| n.starts_with(PARAMETER)) {
            return;
        }
        self.keep(verb..next, out);
        self.separate(next, out);
    }

    /// A scalar function is called with its schema. Only FROM, JOIN and APPLY
    /// accept a function without one. The rest of `name(` are built-in
    /// functions, column lists, types and hints.
    fn function_call(&self, i: usize, name: &[String], open: usize) -> bool {
        let before = i.wrapping_sub(1);
        if self.any(
            before,
            &[
                "into",
                "insert",
                "table",
                "references",
                "on",
                "index",
                "update",
            ],
        ) || self.any(open + 1, HINTS)
        {
            return false;
        }
        if name.len() == 1 {
            return self.any(before, &["from", "join", "apply"]);
        }
        // Methods of xml columns: `T.c.value('...', 'int')`.
        name[0].eq_ignore_ascii_case("dbo")
            || !name.last().is_some_and(|last| {
                ["value", "nodes", "query", "exist", "modify", "write"]
                    .iter()
                    .any(|m| last.eq_ignore_ascii_case(m))
            })
    }
}

/// Comments and literals as T-SQL writes them. `[it's]` opens no literal. GO
/// stays, other client commands are blanked like comments.
pub(super) fn scan(src: &[u8], mode: super::Mask) -> Vec<u8> {
    use super::Mask;
    if mode == Mask::Calls {
        return Script::new(src).calls();
    }
    let (toks, batches) = lex(src, &mut Vec::new());
    let mut out = src.to_vec();
    super::blank(&mut out);
    for (_, at) in batches {
        let go = at..(at + 2).min(src.len());
        out[go.clone()].copy_from_slice(&src[go]);
    }
    for t in toks {
        out[t.start..t.end].copy_from_slice(&src[t.start..t.end]);
        let hidden = match t.kind {
            Kind::Str => mode != Mask::Comments,
            Kind::Quoted => mode == Mask::Literals,
            _ => false,
        };
        if hidden {
            let open = t.start + 1 + usize::from(matches!(src[t.start], b'n' | b'N'));
            let close = if src[open - 1] == b'[' {
                b']'
            } else {
                src[open - 1]
            };
            let closed = t.end > open && src[t.end - 1] == close;
            super::blank(&mut out[open..t.end - usize::from(closed)]);
        }
    }
    out
}
