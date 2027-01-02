//! A reader for the statements of PostgreSQL and SQLite. It splits a script
//! the way the database's own client does, and answers three questions from
//! the tokens: is a statement sound, which tables does it name, and where can
//! it hold a call. The shared grammar knows few of the constructs of either
//! dialect, so it only gets the statements that this reader does not accept.
use super::grammar::{class, Grammar, Terminal};
use super::{blank, entity_at, fingerprint, normalize, tables as table_sites, visited, BaseView};
use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Flavor {
    Postgres,
    Sqlite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lexeme {
    Word,
    /// A name in quotes, brackets or backticks.
    Quoted,
    /// A literal, including its prefix and delimiters.
    Text,
    Number,
    /// `$1`, `?1`, `@a`.
    Parameter,
    /// A psql variable. It can stand for any text, even none.
    Variable,
    Operator,
    Open,
    Close,
    OpenBracket,
    CloseBracket,
    Comma,
    Dot,
    Semicolon,
    /// An unterminated literal or a byte that no token starts with.
    Bad,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Token {
    pub kind: Lexeme,
    pub start: usize,
    pub end: usize,
}

/// Text that the client keeps from the database.
pub(super) struct Client {
    pub range: Range<usize>,
    /// Whether it also sends the statement before it, as `\gset` does.
    pub sends: bool,
}

/// `\if`, `\elif` or `\else`, and `\endif`, also as the preprocessor's.
enum Branch {
    If,
    Else,
    End,
}

pub(super) struct Script<'a> {
    pub src: &'a [u8],
    flavor: Flavor,
    pub tokens: Vec<Token>,
    pub statements: Vec<Statement>,
    pub client: Vec<Client>,
    comments: Vec<Range<usize>>,
    check: Option<Check>,
    resumed: usize,
}

/// A statement as a range of tokens without the semicolon.
#[derive(Clone, Debug)]
pub(super) struct Statement {
    pub range: Range<usize>,
    /// The offset at which it stops being a statement of the dialect.
    pub fault: Option<usize>,
}

/// Where a statement is wrong, if it is.
pub(super) type Check = fn(&Script, Range<usize>) -> Option<usize>;

fn name_start(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphabetic() || !c.is_ascii()
}

fn name_byte(c: u8) -> bool {
    name_start(c) || c.is_ascii_digit()
}

fn run(src: &[u8], from: usize, keep: impl Fn(u8) -> bool) -> usize {
    let len = src[from..].iter().take_while(|c| keep(**c)).count();
    visited(len + 1);
    from + len
}

fn line_end(src: &[u8], from: usize) -> usize {
    run(src, from, |c| c != b'\n')
}

/// The end of a literal whose opening quote is at `at`, or nothing when it
/// stays open. A doubled quote belongs to the literal.
fn quoted(src: &[u8], at: usize, close: u8, escapes: bool) -> Option<usize> {
    let mut i = at + 1;
    while i < src.len() {
        visited(1);
        if escapes && src[i] == b'\\' {
            i += 2;
        } else if src[i] == close {
            if close == b']' || src.get(i + 1) != Some(&close) {
                return Some(i + 1);
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    None
}

/// The dollar quote that opens at `at`: its tag's length and its end.
pub(super) fn dollar(src: &[u8], at: usize) -> Option<(usize, Option<usize>)> {
    let mut end = at + 1;
    if src.get(end).is_some_and(|c| name_start(*c)) {
        end = run(src, end, name_byte);
    }
    if src.get(at) != Some(&b'$') || src.get(end) != Some(&b'$') {
        return None;
    }
    let tag = &src[at..=end];
    // Another tag inside the body does not close it.
    let close = src[end + 1..]
        .windows(tag.len())
        .position(|w| w == tag)
        .map(|p| end + 1 + p + tag.len());
    Some((tag.len(), close))
}

fn sqlite_operator(src: &[u8], start: usize) -> usize {
    let rest = &src[start..];
    let long: [&[u8]; 9] = [
        b"->>", b"->", b"||", b"<<", b">>", b"<=", b">=", b"<>", b"==",
    ];
    let size = long
        .iter()
        .find(|o| rest.starts_with(o))
        .map_or(1, |o| o.len());
    start + if rest.starts_with(b"!=") { 2 } else { size }
}

/// Operator characters without a gap, which can be several operators of
/// PostgreSQL. All of them are found in one pass: `+++` is three.
#[derive(Default)]
struct Operators {
    range: Range<usize>,
    /// Behind the last character that standard operators lack, and behind the
    /// last that is no sign.
    special: usize,
    unsigned: usize,
}

impl Operators {
    /// The end of the operator at `at`.
    fn end(&mut self, src: &[u8], at: usize) -> usize {
        if !self.range.contains(&at) {
            *self = operators(src, at);
        }
        // A trailing sign belongs to the operand, unless the operator has a
        // character that standard operators lack.
        if self.special > at {
            self.range.end
        } else {
            self.unsigned.max(at + 1)
        }
    }
}

fn operators(src: &[u8], start: usize) -> Operators {
    let mut end = run(src, start, |c| b"~!@#^&|`?+-*/%<>=".contains(&c));
    for i in start + 1..end {
        if src[i..].starts_with(b"--")
            || src[i..].starts_with(b"/*")
            || src[i] == b'@' && placeholder(src, i).is_some()
        {
            end = i;
            break;
        }
    }
    let behind = |found: fn(&u8) -> bool| {
        let last = src[start..end].iter().rposition(found);
        last.map_or(0, |i| start + i + 1)
    };
    Operators {
        range: start..end,
        special: behind(|c| b"~!@#^&|`?%".contains(c)),
        unsigned: behind(|c| !matches!(c, b'+' | b'-')),
    }
}

/// `@extschema@`, `@extschema:name@` and build-time names such as `@VERSION@`.
fn placeholder(src: &[u8], at: usize) -> Option<usize> {
    let end = run(src, at + 1, |c| name_byte(c) || c == b':');
    let name = &src[at + 1..end];
    let known = name.starts_with(b"ext") || name.iter().all(|c| !c.is_ascii_lowercase());
    (src.get(end) == Some(&b'@') && name.len() > 1 && known && name_start(name[0]))
        .then_some(end + 1)
}

fn variable(src: &[u8], at: usize) -> Option<usize> {
    let quote = *src.get(at + 1)?;
    let (from, close) = match quote {
        b'\'' | b'"' => (at + 2, Some(quote)),
        b'{' if src.get(at + 2) == Some(&b'?') => (at + 3, Some(b'}')),
        _ => (at + 1, None),
    };
    let end = run(src, from, name_byte);
    match close {
        _ if end == from => None,
        Some(close) => (src.get(end) == Some(&close)).then_some(end + 1),
        None => Some(end),
    }
}

/// The end of `UESCAPE '!'` after a name that ends at `at`.
fn uescape(src: &[u8], at: usize) -> Option<usize> {
    let word = run(src, at, |c| c.is_ascii_whitespace());
    let space = word + "uescape".len();
    if !src.get(word..space)?.eq_ignore_ascii_case(b"uescape") {
        return None;
    }
    let open = run(src, space, |c| c.is_ascii_whitespace());
    (src.get(open) == Some(&b'\'') && src.get(open + 2) == Some(&b'\'')).then_some(open + 3)
}

/// The value of `U&"..."` or `U&'...'` without its quotes, or nothing when it
/// has an escape that stands for no character.
fn unescaped(text: &str) -> Option<String> {
    let src = text.as_bytes();
    let end = quoted(src, 2, *src.get(2)?, false)?;
    let escape = match uescape(src, end) {
        Some(_) => text[..text.len() - 1].chars().next_back()?,
        None => '\\',
    };
    let mut rest = text.get(3..end - 1)?;
    let mut units = Vec::new();
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        let doubled = rest.starts_with(escape);
        if c != escape || doubled {
            units.extend(c.encode_utf16(&mut [0; 2]).iter());
            rest = &rest[if c == escape { c.len_utf8() } else { 0 }..];
            continue;
        }
        let (from, size) = if rest.starts_with('+') {
            (1, 7)
        } else {
            (0, 4)
        };
        let digits = rest
            .get(from..size)
            .filter(|d| d.bytes().all(|c| c.is_ascii_hexdigit()))?;
        let code = u32::from_str_radix(digits, 16).ok()?;
        match char::from_u32(code) {
            Some(c) => units.extend(c.encode_utf16(&mut [0; 2]).iter()),
            // Half of a pair.
            None => units.push(u16::try_from(code).ok()?),
        }
        rest = &rest[size..];
    }
    String::from_utf16(&units).ok()
}

/// The end of a psql command that starts at the backslash `at`, its name and
/// whether it sends the query buffer.
fn psql_command(src: &[u8], at: usize) -> (usize, &[u8]) {
    let name_end = run(src, at + 1, |c| !c.is_ascii_whitespace() && c != b'\\');
    let name = &src[at + 1..name_end];
    if name.eq_ignore_ascii_case(b"copy")
        || matches!(name, b"h" | b"help" | b"ef" | b"ev" | b"sf" | b"sv")
        || name.starts_with(b"!")
    {
        return (line_end(src, name_end), name);
    }
    // Many commands can share a line, so none of them looks for its end first.
    let mut i = name_end;
    while let Some(&c) = src.get(i).filter(|c| **c != b'\n') {
        visited(1);
        match c {
            b'\\' if src.get(i + 1) == Some(&b'\\') => return (i + 2, name),
            b'\\' => return (i, name),
            b'\'' | b'"' | b'`' => i = argument(src, i),
            _ => i += 1,
        }
    }
    (i, name)
}

/// The end of a quoted argument of a psql command, which ends with its line.
fn argument(src: &[u8], at: usize) -> usize {
    let quote = src[at];
    let line = |i: usize| src.get(i).filter(|c| **c != b'\n');
    let mut i = at + 1;
    while let Some(&c) = line(i) {
        visited(1);
        i += 1;
        if quote == b'\'' && c == b'\\' || c == quote && line(i) == Some(&quote) {
            i += usize::from(line(i).is_some());
        } else if c == quote {
            break;
        }
    }
    i
}

const SENDS: &[&[u8]] = &[
    b"g",
    b"gx",
    b"gset",
    b"gexec",
    b"gdesc",
    b"crosstabview",
    b"watch",
    b"bind",
    b"bind_named",
    b"parse",
    b"sendpipeline",
    b"r",
    b"reset",
];

fn copies_from_stdin(words: &str) -> bool {
    let words = words.to_ascii_lowercase();
    let words: Vec<_> = words
        .split(|c: char| c.is_whitespace() || c == ';')
        .collect();
    words.windows(2).any(|w| w == ["from", "stdin"])
}

/// Split a script, or without a check a body, in which the client has no say.
pub(super) fn read(src: &[u8], flavor: Flavor, check: Option<Check>) -> Script<'_> {
    use Lexeme::*;
    let mut s = Script {
        src,
        flavor,
        tokens: Vec::new(),
        statements: Vec::new(),
        client: Vec::new(),
        comments: Vec::new(),
        check,
        resumed: 0,
    };
    let script = check.is_some();
    let postgres = flavor == Flavor::Postgres;
    // The first token of the open statement, its open parentheses, and the
    // open BEGIN and CASE of a BEGIN ATOMIC body.
    let (mut first, mut depth, mut blocks) = (0, 0usize, 0usize);
    let mut brackets = 0usize;
    let mut copies = 0;
    // From here on no line ends the rows of a COPY.
    let mut endless = usize::MAX;
    let mut operators = Operators::default();
    // The statement that was checked last at a line with CREATE, and how often.
    let mut checked = (0, 0);
    let mut i = 0;
    loop {
        if i >= src.len() {
            let Some(at) = s.close(first..s.tokens.len(), None) else {
                break;
            };
            (i, first, depth, blocks, brackets, copies) = (at, s.tokens.len(), 0, 0, 0, 0);
        }
        let c = src[i];
        let empty = s.tokens.len() == first;
        if c == b'\n' && copies > 0 {
            // The rows follow the line that sent the COPY.
            let start = i + 1;
            let mut at = if start < endless { start } else { src.len() };
            while at < src.len() {
                let end = line_end(src, at);
                if src[at..end].trim_ascii_end() == b"\\." {
                    copies -= 1;
                    s.client.push(Client {
                        range: start..end,
                        sends: false,
                    });
                    at = end;
                    break;
                }
                at = end + 1;
            }
            // Without the closing line the text is not known to be data.
            if at >= src.len() && s.client.last().is_none_or(|c| c.range.end != at) {
                copies = 0;
                endless = endless.min(start);
                i = start;
            } else {
                i = at;
            }
            continue;
        }
        if c.is_ascii_whitespace() || c == 0x0b {
            i += 1;
            continue;
        }
        if src[i..].starts_with(b"\xef\xbb\xbf") && i == 0 {
            i = 3;
            continue;
        }
        if src[i..].starts_with(b"--") {
            let start = i;
            i = line_end(src, i);
            s.comments.push(start..i);
            continue;
        }
        if src[i..].starts_with(b"/*") {
            let mut nested = 1;
            let start = i;
            i += 2;
            while i < src.len() && nested > 0 {
                if src[i..].starts_with(b"*/") {
                    nested -= 1;
                    i += 2;
                } else if postgres && src[i..].starts_with(b"/*") {
                    nested += 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if nested == 0 {
                s.comments.push(start..i);
            } else {
                i = src.len();
                s.tokens.push(Token {
                    kind: Bad,
                    start,
                    end: src.len(),
                });
            }
            continue;
        }
        let line_start = i == 0 || src[i - 1] == b'\n';
        let indent = src[..i]
            .iter()
            .rev()
            .take_while(|c| matches!(c, b' ' | b'\t'))
            .count();
        // The preprocessor also reads the lines inside a body, and it lets
        // them be indented.
        let directive = c == b'#' && postgres && (i == indent || src[i - indent - 1] == b'\n');
        if (line_start || directive)
            && ((empty || !script) && client_line(src, i, flavor)
                || !postgres && script && terminator(src, i))
        {
            let end = line_end(src, i);
            s.client.push(Client {
                range: i..end,
                sends: !empty,
            });
            i = end;
            if !empty {
                i = s.close(first..s.tokens.len(), None).unwrap_or(end);
                (first, depth) = (s.tokens.len(), 0);
            }
            continue;
        }
        // A backslash before a space lost the name of its command, which psql
        // reports. It becomes a bad token below.
        let named = |n: &u8| !n.is_ascii_whitespace() && *n != b';';
        if script && postgres && c == b'\\' && src.get(i + 1).is_some_and(named) {
            if src.get(i + 1) == Some(&b':') {
                i += 1;
                continue;
            }
            let (end, name) = psql_command(src, i);
            let sends = !empty && SENDS.contains(&name);
            if name.eq_ignore_ascii_case(b"copy")
                && copies_from_stdin(&String::from_utf8_lossy(&src[i..end]))
            {
                copies += 1;
            }
            s.client.push(Client {
                range: i..end,
                sends,
            });
            i = end;
            if sends {
                i = s.close(first..s.tokens.len(), None).unwrap_or(end);
                (first, depth, blocks, brackets) = (s.tokens.len(), 0, 0, 0);
            }
            continue;
        }
        let word = |end: usize| (Word, end);
        let text = |at: usize, escapes: bool| match quoted(src, at, b'\'', escapes) {
            Some(end) => (Text, end),
            None => (Bad, src.len()),
        };
        let name = |at: usize, close: u8| match quoted(src, at, close, false) {
            Some(end) if postgres && end == at + 2 => (Bad, end),
            Some(end) => (Quoted, end),
            None => (Bad, src.len()),
        };
        let next = src.get(i + 1).copied().unwrap_or(0);
        let (kind, end) = match c {
            b'\'' => text(i, false),
            b'"' => name(i, b'"'),
            b'`' if !postgres => name(i, b'`'),
            b'[' if !postgres => name(i, b']'),
            b'e' | b'E' if postgres && next == b'\'' => text(i + 1, true),
            b'x' | b'X' if next == b'\'' => match text(i + 1, false) {
                (Text, end)
                    if !postgres
                        && (!src[i + 2..end - 1].iter().all(u8::is_ascii_hexdigit)
                            || (end - i - 3) % 2 == 1) =>
                {
                    (Bad, end)
                }
                other => other,
            },
            b'b' | b'B' | b'n' | b'N' if postgres && next == b'\'' => text(i + 1, false),
            b'u' | b'U' if postgres && src[i + 1..].starts_with(b"&'") => {
                let (kind, end) = text(i + 2, false);
                (kind, uescape(src, end).unwrap_or(end))
            }
            b'u' | b'U' if postgres && src[i + 1..].starts_with(b"&\"") => {
                let (kind, end) = name(i + 2, b'"');
                (kind, uescape(src, end).unwrap_or(end))
            }
            b'$' if postgres && next.is_ascii_digit() => {
                let end = run(src, i + 1, |c| c.is_ascii_digit());
                let junk = src.get(end).is_some_and(|c| name_start(*c));
                (if junk { Bad } else { Parameter }, end)
            }
            b'$' if postgres => match dollar(src, i) {
                Some((_, Some(end))) => (Text, end),
                Some((_, None)) => (Bad, src.len()),
                None => (Bad, i + 1),
            },
            b'?' | b'@' | b'$' | b':' | b'#' if !postgres => {
                let end = run(src, i + 1, |c| name_byte(c) || matches!(c, b'$' | b':'));
                (
                    if c == b'?' || end > i + 1 {
                        Parameter
                    } else {
                        Bad
                    },
                    end,
                )
            }
            b'@' if placeholder(src, i).is_some() => word(placeholder(src, i).unwrap_or(i + 1)),
            b':' if matches!(next, b':' | b'=') => (Operator, i + 2),
            b':' => match variable(src, i).filter(|_| script) {
                // After a value in brackets this is a slice. Elsewhere a colon
                // alone stands between a key and its value in JSON_OBJECT.
                Some(end)
                    if brackets == 0
                        || matches!(next, b'\'' | b'"')
                        || matches!(
                            s.tokens.last().map(|t| t.kind),
                            Some(OpenBracket | Comma | Operator | Open)
                        ) =>
                {
                    (Variable, end)
                }
                _ => (Operator, i + 1),
            },
            b'(' => (Open, i + 1),
            b')' => (Close, i + 1),
            b'[' => (OpenBracket, i + 1),
            b']' => (CloseBracket, i + 1),
            b',' => (Comma, i + 1),
            b';' => (Semicolon, i + 1),
            b'\\' if script && next == b';' => (Semicolon, i + 2),
            b'.' if next == b'.' => (Operator, i + 2),
            b'.' if !next.is_ascii_digit() => (Dot, i + 1),
            b'0'..=b'9' | b'.' => number(src, i),
            _ if name_start(c) => word(run(src, i, |c| name_byte(c) || c == b'$')),
            _ if b"~!@#^&|`?+-*/%<>=".contains(&c) && (postgres || c != b'^') => {
                let end = if postgres {
                    operators.end(src, i)
                } else {
                    sqlite_operator(src, i)
                };
                (Operator, end)
            }
            _ => (Bad, i + 1),
        };
        let unicode = matches!(kind, Text | Quoted) && matches!(c, b'u' | b'U');
        let invalid = unicode
            && std::str::from_utf8(&src[i..end]).is_ok_and(|text| unescaped(text).is_none());
        let kind = if invalid { Bad } else { kind };
        s.tokens.push(Token {
            kind,
            start: i,
            end,
        });
        i = end;
        // A line that starts with CREATE starts a statement if the one before
        // cannot go on with it, which is then broken or lacks its semicolon.
        let at = s.tokens.len() - 1;
        let start = s.tokens[at].start;
        if line_start && at > first && s.is(at, "create") {
            if checked.0 != first {
                checked = (first, 0);
            }
            checked.1 += 1;
            let check = check.filter(|_| checked.1 <= CHECKS);
            visited(check.map_or(0, |_| at - first));
            let broken = check.is_some_and(|c| c(&s, first..at + 1).is_some_and(|f| f <= start));
            if broken {
                s.tokens.pop();
                i = s.close(first..at, Some(start)).unwrap_or(start);
                (first, depth, blocks, brackets) = (s.tokens.len(), 0, 0, 0);
                continue;
            }
        }
        match kind {
            OpenBracket => brackets += 1,
            CloseBracket => brackets = brackets.saturating_sub(1),
            Open => depth += 1,
            Close => depth = depth.saturating_sub(1),
            Word if postgres && depth == 0 => {
                let at = s.tokens.len() - 1;
                if s.is(at, "begin") && (blocks > 0 || s.routine(first..at))
                    || blocks > 0 && s.is(at, "case")
                {
                    blocks += 1;
                } else if s.is(at, "end") {
                    blocks = blocks.saturating_sub(1);
                }
            }
            Semicolon => {
                let at = s.tokens.len() - 1;
                let inside = if postgres {
                    // Only a rule holds statements in parentheses. Elsewhere
                    // an open parenthesis must not hide the next statement.
                    blocks > 0 || depth > 0 && s.leads(first..at, &["create", "rule"])
                } else {
                    s.leads(first..at, &["create", "trigger"])
                        && !(at > first + 1
                            && s.is(at - 1, "end")
                            && s.kind(at - 2) == Some(Semicolon))
                };
                if !inside {
                    if at > first {
                        if postgres && script && s.copies(first..at) {
                            copies += 1;
                        }
                        i = s.close(first..at, None).unwrap_or(i);
                    }
                    (first, depth, blocks, brackets) = (s.tokens.len(), 0, 0, 0);
                }
            }
            _ => {}
        }
    }
    s
}

/// A file in which more literals than this stay open is not SQL of this dialect.
const RESUMES: usize = 200;

/// How often one statement is checked at a line with CREATE. Only CREATE SCHEMA
/// goes on with such lines, and each check reads the statement from its start.
const CHECKS: usize = 200;

fn number(src: &[u8], at: usize) -> (Lexeme, usize) {
    let digits = |from: usize| run(src, from, |c| c.is_ascii_digit() || c == b'_');
    let radix = src[at] == b'0'
        && matches!(
            src.get(at + 1),
            Some(b'x' | b'X' | b'o' | b'O' | b'b' | b'B')
        );
    let mut end = if radix {
        run(src, at + 2, |c| c.is_ascii_hexdigit() || c == b'_')
    } else {
        digits(at)
    };
    if !radix {
        if src.get(end) == Some(&b'.') && src.get(end + 1) != Some(&b'.') {
            end = digits(end + 1);
        }
        if matches!(src.get(end), Some(b'e' | b'E')) {
            let sign = end + 1 + usize::from(matches!(src.get(end + 1), Some(b'+' | b'-')));
            if src.get(sign).is_some_and(u8::is_ascii_digit) {
                end = digits(sign);
            }
        }
    }
    let text = &src[at..end];
    let junk = src.get(end).is_some_and(|c| name_start(*c))
        || text.ends_with(b"_")
        || radix && text.len() == 2
        || [&b"__"[..], b"_.", b"._"]
            .iter()
            .any(|bad| text.windows(2).any(|w| w == *bad));
    (if junk { Lexeme::Bad } else { Lexeme::Number }, end)
}

// The sqlite3 shell takes a slash or GO alone on a line as a semicolon.
fn terminator(src: &[u8], at: usize) -> bool {
    let line = src[at..line_end(src, at)].trim_ascii_end();
    line == b"/" || line.eq_ignore_ascii_case(b"go")
}

// The sqlite3 shell reads a line that starts with a dot or a hash itself.
// PostgreSQL's extension sources pass through the C preprocessor.
fn client_line(src: &[u8], at: usize, flavor: Flavor) -> bool {
    let line = src[at..line_end(src, at)].trim_ascii_end();
    if flavor == Flavor::Sqlite {
        return matches!(line.first(), Some(b'.' | b'#'));
    }
    let Some(directive) = line.strip_prefix(b"#") else {
        return false;
    };
    let directive = directive.trim_ascii_start();
    let (word, rest) = directive.split_at(run(directive, 0, |c| c.is_ascii_alphabetic()));
    if word == b"include" {
        let close = match rest.trim_ascii_start() {
            [b'"', path @ ..] => path.iter().position(|c| *c == b'"').map(|i| &path[i + 1..]),
            [b'<', path @ ..] => path.iter().position(|c| *c == b'>').map(|i| &path[i + 1..]),
            _ => None,
        };
        // The preprocessor ignores a semicolon after the path.
        return close.is_some_and(|rest| matches!(rest, b"" | b";"));
    }
    [
        "define", "undef", "if", "ifdef", "ifndef", "elif", "else", "endif", "error", "pragma",
    ]
    .iter()
    .any(|d| word == d.as_bytes())
}

fn swallowed(text: &[u8]) -> Option<usize> {
    let mut line = 0;
    while let Some(next) = text[line..].iter().position(|c| *c == b'\n') {
        let before = text[line..line + next].trim_ascii_end();
        line += next + 1;
        let word = text.get(line..line + 7).unwrap_or(b"");
        let create = word.len() == 7
            && word[..6].eq_ignore_ascii_case(b"create")
            && word[6].is_ascii_whitespace();
        if create && matches!(before.last(), None | Some(b';' | b'/')) {
            return Some(line);
        }
    }
    None
}

impl Script<'_> {
    /// Whether the literal at `at` goes on with the one before: after a line
    /// break, or at once when a variable supplies either of them.
    pub(super) fn continues(&self, at: usize) -> bool {
        let (Some(before), Some(here)) = (
            at.checked_sub(1).map(|b| self.tokens[b]),
            self.tokens.get(at),
        ) else {
            return false;
        };
        let literal = |t: &Token| {
            self.src[t.start] == b'\'' && t.kind == Lexeme::Text
                || t.kind == Lexeme::Variable && self.src.get(t.start + 1) == Some(&b'\'')
        };
        let gap = &self.src[before.end..here.start];
        let starts = matches!(before.kind, Lexeme::Text) && self.src[before.start] != b'$'
            || literal(&before);
        starts
            && literal(here)
            && (gap.contains(&b'\n')
                || gap.is_empty()
                    && (before.kind == Lexeme::Variable || here.kind == Lexeme::Variable))
    }

    /// Add a statement, which at least breaks off at `broken`. If it is wrong
    /// and seems to have swallowed the next one, cut it there and return where
    /// to go on.
    fn close(&mut self, mut range: Range<usize>, broken: Option<usize>) -> Option<usize> {
        if range.is_empty() {
            return None;
        }
        let fault = self.check.and_then(|check| check(self, range.clone()));
        let resume = fault
            .filter(|_| self.resumed < RESUMES)
            .and_then(|_| self.resume(range.clone()));
        if let Some(at) = resume {
            self.resumed += 1;
            self.tokens.retain(|t| t.start < at);
            self.client.retain(|c| c.range.start < at);
            self.comments.retain(|c| c.start < at);
            range.end = self.tokens.len();
            if let Some(last) = self.tokens.last_mut().filter(|t| t.end > at) {
                (last.end, last.kind) = (at, Lexeme::Bad);
            }
        }
        self.statements.push(Statement {
            range,
            fault: fault
                .or(broken)
                .map(|f| f.min(resume.map_or(f, |at| at - 1))),
        });
        resume
    }

    // A literal that swallowed a statement: a line in it starts with CREATE
    // and the one before ends a statement, because then the quote that opens
    // the literal was meant to close one. Outside of literals this finds the
    // line that `read` could not tell from a part of the statement.
    fn resume(&self, range: Range<usize>) -> Option<usize> {
        let schema = self.leads(range.clone(), &["create", "schema"]);
        let start = self.tokens[range.start].start;
        range.into_iter().find_map(|i| {
            let t = self.tokens[i];
            let found = match (t.kind, self.src[t.start]) {
                (Lexeme::Word, _) => {
                    let line = t.start > start && self.src[t.start - 1] == b'\n';
                    (!schema && line && self.is(i, "create")).then_some(t.start)
                }
                (_, b'/') | (Lexeme::Text, b'$') => None,
                (Lexeme::Text | Lexeme::Quoted | Lexeme::Bad, _) => {
                    swallowed(&self.src[t.start..t.end]).map(|at| t.start + at)
                }
                _ => None,
            };
            found.filter(|at| *at > start)
        })
    }

    pub fn kind(&self, at: usize) -> Option<Lexeme> {
        self.tokens.get(at).map(|t| t.kind)
    }

    pub fn text(&self, at: usize) -> &[u8] {
        self.tokens
            .get(at)
            .map_or(b"", |t| &self.src[t.start..t.end])
    }

    pub fn is(&self, at: usize, word: &str) -> bool {
        self.kind(at) == Some(Lexeme::Word) && self.text(at).eq_ignore_ascii_case(word.as_bytes())
    }

    pub fn any(&self, at: usize, words: &[&str]) -> bool {
        self.kind(at) == Some(Lexeme::Word)
            && words
                .iter()
                .any(|w| self.text(at).eq_ignore_ascii_case(w.as_bytes()))
    }

    /// Whether `words` open the statement, apart from the modifiers that may
    /// stand between CREATE and the kind of object.
    pub fn leads(&self, range: Range<usize>, words: &[&str]) -> bool {
        let skip = |at: usize| self.any(at, &["or", "replace", "temp", "temporary", "unique"]);
        let mut at = range.start;
        words.iter().enumerate().all(|(n, word)| {
            while n > 0 && at < range.end && skip(at) {
                at += 1;
            }
            at += 1;
            at <= range.end && self.is(at - 1, word)
        })
    }

    /// What a line of the client does to the conditions around it.
    fn branch(&self, c: &Client) -> Option<Branch> {
        let text = self.src[c.range.clone()].trim_ascii_start();
        let text = text.strip_prefix(b"\\").or(text.strip_prefix(b"#"))?;
        let text = text.trim_ascii_start();
        Some(match &text[..run(text, 0, |c| c.is_ascii_alphabetic())] {
            b"if" | b"ifdef" | b"ifndef" => Branch::If,
            b"elif" | b"else" => Branch::Else,
            b"endif" => Branch::End,
            _ => return None,
        })
    }

    pub fn routine(&self, range: Range<usize>) -> bool {
        self.leads(range.clone(), &["create", "function"])
            || self.leads(range, &["create", "procedure"])
    }

    fn copies(&self, range: Range<usize>) -> bool {
        self.is(range.start, "copy")
            && range
                .clone()
                .any(|i| self.is(i, "from") && self.any(i + 1, &["stdin", "stdout"]))
    }

    /// The token after the one that closes the parenthesis at `at`.
    pub fn past(&self, at: usize, end: usize) -> usize {
        let mut depth = 0usize;
        for i in at..end {
            match self.kind(i) {
                Some(Lexeme::Open) => depth += 1,
                Some(Lexeme::Close) => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return i + 1;
                    }
                }
                _ => {}
            }
        }
        end
    }

    /// A possibly qualified name at `at`, and the token after it.
    pub fn name(&self, at: usize, end: usize) -> Option<(Vec<usize>, usize)> {
        let part = |i: usize| {
            // SQLite also reads a string as a name where it expects one.
            let text = self.flavor == Flavor::Sqlite && self.kind(i) == Some(Lexeme::Text);
            i < end
                && (text
                    || matches!(
                        self.kind(i),
                        Some(Lexeme::Word | Lexeme::Quoted | Lexeme::Variable)
                    ))
        };
        if !part(at) {
            return None;
        }
        let mut parts = vec![at];
        let mut i = at + 1;
        while i < end && self.kind(i) == Some(Lexeme::Dot) && part(i + 1) {
            parts.push(i + 1);
            i += 2;
        }
        Some((parts, i))
    }

    /// One part of a name without its quotes, as it is written.
    pub fn part(&self, at: usize) -> String {
        let text = String::from_utf8_lossy(self.text(at));
        match self.kind(at) {
            Some(Lexeme::Quoted | Lexeme::Text) => {
                if text.starts_with(['U', 'u']) {
                    return unescaped(&text).unwrap_or_default();
                }
                text.get(1..text.len().saturating_sub(1))
                    .unwrap_or("")
                    .to_owned()
            }
            // :"schema" and :schema name the same variable.
            Some(Lexeme::Variable) => text.replace(['"', '\''], ""),
            _ => text.into_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Use {
    Read,
    Write,
    ForeignKey,
    /// The table or view of a trigger.
    Trigger,
}

#[derive(Debug)]
pub(super) struct TableUse {
    pub how: Use,
    /// The tokens of the name's parts.
    pub name: Vec<usize>,
    /// The table that an ALTER TABLE changes, when it owns this use.
    pub alter: Option<Vec<usize>>,
}

#[derive(Clone, Copy, Default)]
struct Frame {
    /// FROM names a source here, and not an argument as in EXTRACT.
    query: bool,
    /// USING names a source: DELETE and MERGE.
    using: bool,
    sources: bool,
    expects: Option<bool>,
}

/// The tables that the statements in `range` read, write and refer to. Names
/// of common table expressions are left out where they are visible.
pub(super) fn tables(s: &Script, range: Range<usize>, found: &mut Vec<TableUse>) {
    use Lexeme::*;
    let mut frames = vec![Frame::default()];
    // Name, first token where it is visible, depth it belongs to.
    let mut ctes: Vec<(String, usize, usize)> = Vec::new();
    let mut alter = None;
    let end = range.end;
    let only = |at: usize| at + usize::from(s.is(at, "only"));
    let source = |at: usize| s.name(at, end);
    let mut i = range.start;
    while i < end {
        let depth = frames.len();
        let Some(frame) = frames.last_mut() else {
            return;
        };
        let mut next = i + 1;
        let owner: Option<Vec<usize>> = alter.clone();
        let mut add = |how, name: Vec<usize>| {
            found.push(TableUse {
                how,
                name,
                alter: owner.clone(),
            });
        };
        if let Some(write) = frame.expects {
            if s.any(i, &["only", "lateral"]) {
                i += 1;
                continue;
            }
            frame.expects = None;
            let statement = s.any(i, &["select", "with", "values", "table", "rows", "set"]);
            if let Some((name, after)) = source(i).filter(|_| !statement) {
                // In SQLite a table with arguments is a virtual table.
                let call = !write && s.flavor == Flavor::Postgres && s.kind(after) == Some(Open);
                let hidden = name.len() == 1 && s.kind(i) != Some(Variable) && {
                    let name = s.part(i);
                    ctes.iter()
                        .any(|(cte, from, _)| *from <= i && cte.eq_ignore_ascii_case(&name))
                };
                if !call && !(hidden && !write) {
                    add(if write { Use::Write } else { Use::Read }, name);
                }
                i = after;
                continue;
            }
            if s.kind(i) == Some(Open) {
                frames.push(Frame {
                    sources: true,
                    expects: Some(false),
                    ..Frame::default()
                });
                i += 1;
                continue;
            }
        }
        match s.kind(i) {
            Some(Open) => frames.push(Frame::default()),
            Some(Close) => {
                if depth > 1 {
                    frames.pop();
                }
                ctes.retain(|c| c.2 < depth);
            }
            Some(Semicolon) => {
                *frame = Frame::default();
                ctes.retain(|c| c.2 < depth);
                alter = None;
            }
            Some(Comma) if frame.sources => frame.expects = Some(false),
            Some(Word) if i == range.start || s.kind(i - 1) != Some(Dot) => {
                let starts = i == range.start
                    || matches!(
                        s.kind(i - 1),
                        Some(Semicolon | Open | Close | Text | Variable)
                    )
                    || s.any(
                        i - 1,
                        &[
                            "then",
                            "else",
                            "loop",
                            "begin",
                            "as",
                            "all",
                            "atomic",
                            "also",
                            "instead",
                            "query",
                            "plan",
                            "analyze",
                            "verbose",
                            "union",
                            "except",
                            "intersect",
                            "do",
                            "in",
                        ],
                    );
                if s.any(i, &["select", "perform"]) {
                    *frame = Frame {
                        query: true,
                        ..Frame::default()
                    };
                } else if s.is(i, "with") {
                    let recursive = s.is(i + 1, "recursive");
                    let mut at = i + 1 + usize::from(recursive);
                    while matches!(s.kind(at), Some(Word | Quoted)) {
                        let name = s.part(at);
                        let mut body = at + 1;
                        if s.kind(body) == Some(Open) {
                            body = s.past(body, end);
                        }
                        if !s.is(body, "as") {
                            break;
                        }
                        body += 1;
                        while s.any(body, &["not", "materialized"]) {
                            body += 1;
                        }
                        if s.kind(body) != Some(Open) {
                            break;
                        }
                        let after = s.past(body, end);
                        // A query without RECURSIVE can read the table it shadows.
                        ctes.push((name, if recursive { i } else { after }, depth));
                        at = after;
                        while at < end
                            && s.kind(at) != Some(Comma)
                            && s.any(at, &["search", "cycle"])
                        {
                            at += 1;
                        }
                        if s.kind(at) != Some(Comma) {
                            break;
                        }
                        at += 1;
                    }
                } else if s.is(i, "from") && frame.query && !s.is(i - 1, "distinct") {
                    // DELETE FROM names its target.
                    frame.expects = Some(s.is(i - 1, "delete"));
                    frame.sources = true;
                } else if s.is(i, "join") && frame.sources {
                    frame.expects = Some(false);
                } else if s.is(i, "using") && frame.using && s.kind(i + 1) != Some(Open) {
                    frame.expects = Some(false);
                    frame.sources = true;
                } else if s.is(i, "delete") && s.is(i + 1, "from") {
                    *frame = Frame {
                        query: true,
                        using: true,
                        ..Frame::default()
                    };
                } else if s.is(i, "into") && i > range.start && {
                    let verb = s.any(i - 1, &["insert", "merge"]);
                    verb || s.flavor == Flavor::Sqlite
                        && (s.is(i - 1, "replace")
                            || i > 2 && s.is(i - 2, "or") && s.is(i - 3, "insert"))
                } {
                    if let Some((name, after)) = source(only(i + 1)) {
                        *frame = Frame {
                            using: s.is(i - 1, "merge"),
                            ..Frame::default()
                        };
                        add(Use::Write, name);
                        next = after;
                    }
                } else if s.is(i, "update")
                    && starts
                    && !s.any(i + 1, &["set", "of", "on", "nowait", "skip"])
                {
                    let conflict = usize::from(s.is(i + 1, "or")) * 2;
                    if let Some((name, after)) = source(only(i + 1 + conflict)) {
                        *frame = Frame {
                            query: true,
                            ..Frame::default()
                        };
                        add(Use::Write, name);
                        next = after;
                    }
                } else if s.is(i, "truncate") && starts {
                    let mut at = i + 1 + usize::from(s.is(i + 1, "table"));
                    while let Some((name, after)) = source(only(at)) {
                        add(Use::Write, name);
                        next = after + usize::from(s.text(after) == b"*");
                        if s.kind(next) != Some(Comma) {
                            break;
                        }
                        at = next + 1;
                    }
                } else if s.is(i, "table")
                    && (starts || frame.expects.is_some())
                    && s.flavor == Flavor::Postgres
                {
                    if let Some((name, after)) = source(only(i + 1)) {
                        add(Use::Read, name);
                        next = after;
                    }
                } else if s.is(i, "copy") && starts && s.flavor == Flavor::Postgres {
                    let at = i + 1 + usize::from(s.is(i + 1, "binary"));
                    if let Some((name, after)) = source(at) {
                        next = after;
                        if s.kind(after) == Some(Open) {
                            next = s.past(after, end);
                        }
                        let write = s.is(next, "from");
                        add(if write { Use::Write } else { Use::Read }, name);
                    }
                } else if s.is(i, "references") {
                    if let Some((name, after)) = source(i + 1) {
                        add(Use::ForeignKey, name);
                        next = after;
                    }
                } else if s.is(i, "alter") && starts {
                    let mut at = i + 1 + usize::from(s.is(i + 1, "foreign"));
                    if s.is(at, "table") {
                        at += 1;
                        if s.is(at, "if") {
                            at += 2;
                        }
                        if let Some((name, after)) = source(only(at)) {
                            alter = Some(name);
                            next = after;
                        }
                    }
                } else if s.any(
                    i,
                    &[
                        "where",
                        "group",
                        "having",
                        "order",
                        "limit",
                        "returning",
                        "window",
                        "set",
                        "values",
                        "union",
                        "intersect",
                        "except",
                        "fetch",
                        "offset",
                    ],
                ) {
                    frame.sources = false;
                } else if s.any(i, &["loop", "begin"]) {
                    *frame = Frame::default();
                }
            }
            _ => {}
        }
        i = next;
    }
}

/// What the script declares, or what it needs the grammar for.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Declared {
    pub kind: &'static str,
    pub name: String,
    pub range: Range<usize>,
    /// Where the signature ends if it is more than the first line.
    pub header: Option<usize>,
}

/// Blank what the client keeps to itself: its commands, the rows after COPY
/// and preprocessor lines. A command that sends the statement before it leaves
/// a semicolon, and `project` still has to see the branches of a script.
/// Comments go too, because their rules differ by dialect. One that stays
/// open hides the rest of the file, so it leaves a stray sign.
pub(super) fn client(src: &[u8], masked: &mut [u8], flavor: Flavor, check: Check) {
    let s = read(src, flavor, Some(check));
    for c in s.client.iter().filter(|c| s.branch(c).is_none()) {
        blank(&mut masked[c.range.clone()]);
        if c.sends {
            masked[c.range.start] = b';';
        }
    }
    for c in &s.comments {
        blank(&mut masked[c.clone()]);
    }
    if let Some(open) = s.tokens.iter().find(|t| src[t.start..].starts_with(b"/*")) {
        blank(&mut masked[open.start..]);
        masked[open.start] = b')';
    }
}

// Including the semicolon.
pub(super) fn statement_end(s: &Script, range: &Range<usize>) -> usize {
    match s.kind(range.end) {
        Some(Lexeme::Semicolon) => s.tokens[range.end].end,
        _ => range.end.checked_sub(1).map_or(0, |i| s.tokens[i].end),
    }
}

// Declare the name at `at` and return the token after it. A name that a psql
// variable supplies is unknown, so it declares nothing.
pub(super) fn declare(
    s: &Script,
    kind: &'static str,
    at: usize,
    range: Range<usize>,
    out: &mut Vec<Declared>,
) -> Option<usize> {
    let (parts, after) = s.name(at, range.end)?;
    // Nobody can say which routine `hr.()` or `hr.f f()` is.
    let second = s.kind(after) == Some(Lexeme::Word)
        && matches!(s.kind(after + 1), Some(Lexeme::Open | Lexeme::Dot));
    if kind == "function" && (second || matches!(s.kind(after), Some(Lexeme::Quoted | Lexeme::Dot)))
    {
        return None;
    }
    if parts
        .last()
        .is_some_and(|p| s.kind(*p) != Some(Lexeme::Variable))
    {
        // Routines and policies include their semicolon, the others do not,
        // as for the declarations that the grammar reads.
        let end = match kind {
            "function" | "policy" => statement_end(s, &range),
            _ => s.tokens[range.end - 1].end,
        };
        out.push(Declared {
            kind,
            name: parts
                .iter()
                .map(|p| s.part(*p).replace("\"\"", "\""))
                .collect::<Vec<_>>()
                .join("."),
            range: s.tokens[range.start].start..end,
            header: None,
        });
    }
    Some(after)
}

pub(super) fn unless_exists(s: &Script, at: usize) -> usize {
    at + if s.is(at, "if") && s.is(at + 1, "not") && s.is(at + 2, "exists") {
        3
    } else {
        0
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Reference {
    pub how: Use,
    pub offset: usize,
    /// Quoted parts as written, others in lower case.
    pub table: Vec<String>,
    pub alter: Option<Vec<String>>,
    /// An offset in the declaration that has this use.
    pub owner: usize,
}

pub(super) fn folded(s: &Script, name: &[usize]) -> Vec<String> {
    name.iter()
        .map(|p| match s.kind(*p) {
            // A doubled quote stays, as in the keys of the table index.
            Some(Lexeme::Quoted | Lexeme::Text) => s.part(*p),
            _ => s.part(*p).to_ascii_lowercase(),
        })
        .collect()
}

pub(super) fn collect(s: &Script, uses: Vec<TableUse>, offset: usize, out: &mut Vec<Reference>) {
    out.extend(uses.into_iter().filter_map(|u| {
        // A variable names no known table, and one as the schema says nothing
        // about which schema it is.
        let known = |name: &[usize]| {
            (s.kind(*name.last()?) != Some(Lexeme::Variable)).then(|| {
                let from = name
                    .iter()
                    .rposition(|p| s.kind(*p) == Some(Lexeme::Variable))
                    .map_or(0, |p| p + 1);
                folded(s, &name[from..])
            })
        };
        let offset = offset + s.tokens[*u.name.first()?].start;
        Some(Reference {
            how: u.how,
            offset,
            owner: offset,
            table: known(&u.name)?,
            alter: match &u.alter {
                Some(name) => Some(known(name)?),
                None => None,
            },
        })
    }));
}

/// Emit what the reader declares and hide the script from the grammar, except
/// for a sign that no statement can hold where one of them breaks off.
pub(super) fn project(view: &mut BaseView, flavor: Flavor, check: Check, declared: Declares) {
    let src = view.masked.to_vec();
    let s = read(&src, flavor, Some(check));
    let (mut cursor, mut line) = (0, 1);
    let twins = twins(&s, declared);
    for statement in &s.statements {
        let mut found = Vec::new();
        declared(&s, statement.range.clone(), &mut found);
        found.retain(|d| !twins.iter().any(|(twin, _)| *twin == d.range));
        for d in found {
            let (start, end) = (d.range.start, d.range.end);
            // A block's declarations follow its start, so this only moves on.
            line += src[cursor..start.max(cursor)]
                .iter()
                .filter(|c| **c == b'\n')
                .count();
            cursor = start.max(cursor);
            let mut e = entity_at(&src, start, end, line, d.kind, d.name);
            if let Some(header) = d.header {
                let text = String::from_utf8_lossy(&src[start..header]);
                e.signature = normalize(&text).trim_end().to_owned();
                e.fingerprint = fingerprint(&e, &String::from_utf8_lossy(&src[start..end]));
            } else if !matches!(d.kind, "function" | "policy") {
                // These have their whole text as signature, like the
                // declarations that the grammar reads.
                let block = String::from_utf8_lossy(&src[start..end]);
                e.signature = normalize(&block).trim_end_matches([';', ' ']).to_owned();
                e.fingerprint = fingerprint(&e, &block);
            }
            view.declarations.push(e);
        }
    }
    blank(view.masked);
    for fault in s.statements.iter().filter_map(|s| s.fault) {
        // Line breaks stay where they are.
        let at = (0..=fault)
            .rev()
            .find(|i| src.get(*i).is_some_and(|c| !c.is_ascii_whitespace()));
        if let Some(at) = at {
            view.masked[at] = b')';
        }
    }
}

/// Only one branch of `\if` runs, so a name that several of them declare is
/// one declaration. The ranges of all but the first, and where that starts.
fn twins(s: &Script, declared: Declares) -> Vec<(Range<usize>, usize)> {
    let mut out = Vec::new();
    // The open conditions, each with the number of its branch.
    let mut path: Vec<(usize, usize)> = Vec::new();
    let mut branches = s
        .client
        .iter()
        .filter_map(|c| Some((c.range.start, s.branch(c)?)))
        .peekable();
    if branches.peek().is_none() {
        return out;
    }
    let mut known: HashMap<String, Vec<(Vec<(usize, usize)>, usize)>> = HashMap::new();
    for statement in &s.statements {
        let start = s.tokens[statement.range.start].start;
        while let Some((at, branch)) = branches.next_if(|b| b.0 < start) {
            match branch {
                Branch::If => path.push((at, 0)),
                Branch::Else => path
                    .iter_mut()
                    .next_back()
                    .into_iter()
                    .for_each(|p| p.1 += 1),
                Branch::End => drop(path.pop()),
            }
        }
        let mut found = Vec::new();
        declared(s, statement.range.clone(), &mut found);
        for d in found {
            let mut key = format!("{} {}", d.kind, d.name);
            if d.kind == "function" {
                // Overloads stay apart.
                let end = s.tokens.partition_point(|t| t.start < d.range.end);
                let from = s.tokens.partition_point(|t| t.start < d.range.start);
                if let Some(open) = (from..end).find(|i| s.kind(*i) == Some(Lexeme::Open)) {
                    for i in open..s.past(open, end) {
                        key.push(' ');
                        key.push_str(&String::from_utf8_lossy(s.text(i)).to_ascii_lowercase());
                    }
                }
            }
            let known = known.entry(key).or_default();
            let twin = known.iter().find(|(other, _)| {
                let fork = other.iter().zip(&path).find(|(a, b)| a != b);
                fork.is_some_and(|(a, b)| a.0 == b.0)
            });
            match twin {
                Some((_, first)) => out.push((d.range, *first)),
                None => known.push((path.clone(), d.range.start)),
            }
        }
    }
    out
}

/// Give the uses in a declaration that `project` leaves out to the one that
/// it keeps.
pub(super) fn own(s: &Script, declared: Declares, references: &mut [Reference]) {
    for (twin, first) in twins(s, declared) {
        for r in references.iter_mut().filter(|r| twin.contains(&r.offset)) {
            r.owner = first;
        }
    }
}

/// What one statement declares.
pub(super) type Declares = fn(&Script, Range<usize>, &mut Vec<Declared>);

/// The terminals of `range` for a grammar, and the token behind each.
pub(super) fn terminals(
    s: &Script,
    grammar: &Grammar,
    range: Range<usize>,
) -> Vec<(Terminal, usize)> {
    use class::*;
    let postgres = s.flavor == Flavor::Postgres;
    let mut out: Vec<(Terminal, usize)> = Vec::with_capacity(range.len());
    for i in range.clone() {
        let text = s.text(i);
        let class = match s.tokens[i].kind {
            Lexeme::Word => {
                out.push((grammar.bare(text), i));
                continue;
            }
            Lexeme::Quoted => IDENT | BARE,
            Lexeme::Text => {
                // A literal goes on after a line break.
                if i > range.start && postgres && s.continues(i) {
                    continue;
                }
                TEXT
            }
            Lexeme::Number
                if text[0] == b'0' && text.get(1).is_some_and(u8::is_ascii_alphabetic)
                    || !text.iter().any(|c| b".eE".contains(c)) =>
            {
                NUMBER | INT
            }
            Lexeme::Number => NUMBER,
            Lexeme::Parameter => PARAM,
            Lexeme::Variable => match text.get(1) {
                Some(b'\'') if i > range.start && s.continues(i) => continue,
                Some(b'\'') => TEXT,
                Some(b'"') => IDENT | BARE,
                Some(b'{') => NUMBER,
                _ => IDENT | BARE | TEXT | INT | NUMBER | PARAM,
            },
            Lexeme::Operator
                if !matches!(
                    text,
                    b"+" | b"-"
                        | b"*"
                        | b"/"
                        | b"%"
                        | b"^"
                        | b"<"
                        | b">"
                        | b"="
                        | b"<="
                        | b">="
                        | b"<>"
                        | b"!="
                        | b"::"
                        | b":="
                        | b"=>"
                        | b":"
                        | b".."
                ) =>
            {
                OP
            }
            _ => 0,
        };
        out.push((grammar.mark(text, class), i));
    }
    out
}

/// Match `rule` and return the offset of the first token that does not fit.
pub(super) fn mismatch(
    s: &Script,
    grammar: &Grammar,
    rule: &str,
    mut tokens: Vec<(Terminal, usize)>,
) -> Option<usize> {
    loop {
        let only: Vec<_> = tokens.iter().map(|t| t.0).collect();
        let Err(far) = grammar.accepts(rule, &only) else {
            return None;
        };
        // A variable can also be empty or stand for more than one token.
        let variable = [Some(far), far.checked_sub(1)]
            .into_iter()
            .flatten()
            .find(|at| {
                tokens.get(*at).is_some_and(|(_, i)| {
                    s.kind(*i) == Some(Lexeme::Variable)
                        && !matches!(s.text(*i).get(1), Some(b'\'' | b'"'))
                })
            });
        // At the end it can be a whole query.
        if variable.is_some_and(|at| at > 0 && at + 1 == tokens.len()) {
            return None;
        }
        let Some(variable) = variable else {
            let last = tokens.last().map(|t| t.1);
            return tokens
                .get(far)
                .map(|t| s.tokens[t.1].start)
                .or(last.map(|i| s.tokens[i].end - 1))
                .or(Some(0));
        };
        tokens.remove(variable);
    }
}

/// References as the sites that the table index resolves.
pub(super) fn sites(content: &[u8], references: Vec<Reference>) -> Vec<table_sites::Site> {
    let (mut cursor, mut line) = (0, 1);
    let mut out = Vec::new();
    for r in references {
        line += content[cursor..r.offset]
            .iter()
            .filter(|c| **c == b'\n')
            .count();
        cursor = r.offset;
        let mut add = |kind, table| {
            out.push(table_sites::Site {
                offset: r.owner,
                line,
                table,
                kind,
                alter: r.alter.clone(),
            });
        };
        match r.how {
            Use::Read => add("sql_read", r.table),
            Use::Write => add("sql_write", r.table),
            Use::ForeignKey => add("sql_foreign_key", r.table),
            Use::Trigger => {
                // The index of trigger subjects, which has the views, only
                // knows their short names.
                add(
                    "sql_trigger_table",
                    r.table.last().cloned().into_iter().collect(),
                );
                if r.table.len() > 1 {
                    add("sql_read", r.table);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{assert_linear, texts};
    use super::*;

    fn script(text: &str) -> Script<'_> {
        read(text.as_bytes(), Flavor::Postgres, Some(|_, _| None))
    }

    #[test]
    fn psql_commands_on_one_line_take_work_that_grows_with_it() {
        for piece in [
            "a \\gset ",
            "\\gse ",
            "\\gse 'a\\\\' \"b\" ",
            "\\x\\\\ ",
            "\\a 'b ",
            "\\copy a ",
        ] {
            assert_linear(piece, 6, |text| {
                script(text);
            });
        }
    }

    #[test]
    fn operators_on_one_line_take_work_that_grows_with_it() {
        for piece in ["+", "-+", "+*", "a+", "@+"] {
            assert_linear(piece, 6, |text| {
                script(text);
            });
        }
    }

    #[test]
    fn copies_without_an_end_take_work_that_grows_with_the_text() {
        assert_linear("COPY a FROM stdin;\n", 6, |text| {
            script(text);
        });
    }

    #[test]
    fn a_long_schema_is_not_checked_at_each_of_its_lines() {
        for head in ["CREATE SCHEMA s\n", "SELECT 1;\nCREATE SCHEMA s\n"] {
            assert_linear("CREATE TABLE t (a int)\n", 40, |text| {
                script(&format!("{head}{text}"));
            });
        }
    }

    /// The same as `psql_command`, but it looks for the end of the line first.
    #[test]
    fn a_psql_command_ends_as_in_its_line_alone() {
        let plain = |src: &[u8]| {
            let end = line_end(src, 0);
            let mut i = run(src, 1, |c| !c.is_ascii_whitespace() && c != b'\\');
            while i < end {
                match src[i] {
                    b'\\' if src.get(i + 1) == Some(&b'\\') => return i + 2,
                    b'\\' => return i,
                    quote @ (b'\'' | b'"') => {
                        let close = quoted(&src[..end], i, quote, quote == b'\'');
                        i = close.unwrap_or(end).min(end);
                    }
                    _ => i += 1,
                }
            }
            end
        };
        for text in texts(&["\\", "'", "\"", "a", " ", "\n"], 6) {
            let text = format!("\\a{text}");
            let src = text.as_bytes();
            assert_eq!(psql_command(src, 0).0, plain(src), "{text:?}");
        }
    }

    /// Against the rule in PostgreSQL's scan.l, applied at each operator anew.
    #[test]
    fn operators_end_as_when_each_is_read_alone() {
        let plain = |src: &[u8], at: usize| {
            let mut end = run(src, at, |c| b"~!@#^&|`?+-*/%<>=".contains(&c));
            let comment = |i: &usize| matches!(&src[*i..], [b'-', b'-', ..] | [b'/', b'*', ..]);
            end = (at + 1..end).find(comment).unwrap_or(end);
            if !src[at..end].iter().any(|c| b"~!@#^&|`?%".contains(c)) {
                while end > at + 1 && matches!(src[end - 1], b'+' | b'-') {
                    end -= 1;
                }
            }
            end
        };
        for text in texts(&["+", "-", "*", "/", "@", "a"], 6) {
            let src = text.as_bytes();
            for t in script(&text).tokens {
                if t.kind == Lexeme::Operator {
                    assert_eq!(t.end, plain(src, t.start), "{text:?} at {}", t.start);
                }
            }
        }
    }
}
