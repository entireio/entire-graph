//! The syntax of Jinja itself: where tags are, which blocks they form, and
//! whether each follows the grammar. The rules are those of `lexer.py`,
//! `parser.py` and `ext.py` in Jinja, and of the tags that dbt adds.
use std::ops::Range;

/// Expressions nested deeper than this are not checked.
const DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TagKind {
    Expression,
    Statement,
    /// `{# #}`, and the tags of `{% raw %}`.
    Comment,
    /// `{{ }}` inside `{% raw %}`. Literal text to this template.
    Raw,
}

#[derive(Clone, Debug)]
pub(super) struct Tag {
    pub kind: TagKind,
    pub span: Range<usize>,
    /// Without delimiters and whitespace control.
    pub inner: Range<usize>,
}

/// What is wrong, and where.
pub(super) type Damage = (usize, String);

#[derive(Default)]
pub(super) struct Template {
    pub tags: Vec<Tag>,
    pub damage: Vec<Damage>,
}

pub(super) fn word_byte(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphanumeric() || !c.is_ascii()
}

pub(super) fn word(text: &[u8]) -> &[u8] {
    let size = text.iter().take_while(|c| word_byte(**c)).count();
    &text[..size]
}

#[cfg(test)]
thread_local! {
    /// The bytes and items that the scans of this module and its parent visit.
    pub(super) static WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Count the steps of a scan, so that a test can bound them.
pub(super) fn work(_steps: usize) {
    #[cfg(test)]
    WORK.with(|w| w.set(w.get() + _steps));
}

/// The end of a Jinja string that starts at `i`.
pub(super) fn string_end(src: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    while j < src.len() {
        work(1);
        match src[j] {
            b'\\' => j += 1,
            c if c == src[i] => return Some(j + 1),
            _ => {}
        }
        j += 1;
    }
    None
}

fn opens(src: &[u8], i: usize) -> bool {
    src[i] == b'{' && matches!(src.get(i + 1), Some(b'{' | b'%' | b'#'))
}

pub(super) struct Ending {
    /// Where the content ends, and where the tag does.
    content: usize,
    pub end: usize,
    /// Whether the strings and brackets were complete.
    whole: bool,
    /// Whether a comma stands outside them. Only for a whole tag.
    list: bool,
}

/// What ends the text at one level of brackets.
#[derive(Clone, Copy)]
struct Level {
    /// The bracket that closes more than the level opened.
    close: usize,
    /// The last comma of the level itself.
    comma: Option<usize>,
}

/// Finds the ends of the tags of one text.
///
/// A string can reach over the tags after it, and each of those is then read
/// again: with `{{ a \'` on every line, every string runs to the end of the
/// file. Two such readings are in step once the same string or bracket closes
/// for both, whatever they opened before. So what follows is kept for each of
/// these places, and no text is read for every tag.
pub(super) struct Endings<'a> {
    src: &'a [u8],
    /// For `'` and `"`: where a string ends that holds the byte at an index.
    strings: [Vec<usize>; 2],
    /// The level that follows a closed string or bracket. None when damage
    /// comes first.
    levels: std::collections::HashMap<usize, Option<Level>>,
}

const OPEN: usize = usize::MAX;

impl<'a> Endings<'a> {
    pub(super) fn new(src: &'a [u8]) -> Self {
        Self {
            src,
            strings: Default::default(),
            levels: Default::default(),
        }
    }

    /// The same as `string_end`.
    fn string(&mut self, i: usize) -> Option<usize> {
        let (src, quote) = (self.src, self.src[i]);
        let ends = &mut self.strings[usize::from(quote == b'"')];
        if ends.is_empty() {
            work(src.len());
            // Backwards, as an escape decides where the reading goes on.
            *ends = vec![OPEN; src.len() + 2];
            for j in (0..src.len()).rev() {
                ends[j] = match src[j] {
                    b'\\' => ends[j + 2],
                    c if c == quote => j + 1,
                    _ => ends[j + 1],
                };
            }
        }
        Some(ends[i + 1]).filter(|end| *end != OPEN)
    }

    fn level(&mut self, start: usize) -> Option<Level> {
        let src = self.src;
        // The brackets around a place, each with what it has passed.
        struct Around {
            close: u8,
            places: usize,
            comma: Option<usize>,
        }
        let mut around: Vec<Around> = Vec::new();
        let (mut places, mut comma) = (Vec::new(), None);
        let mut i = start;
        let found = loop {
            work(1);
            let Some(&c) = src.get(i) else {
                break None;
            };
            let close = match c {
                b'\'' | b'"' => match self.string(i) {
                    Some(end) => {
                        i = end;
                        None
                    }
                    None => break None,
                },
                b'{' if opens(src, i) => break None,
                b'(' | b'[' | b'{' => {
                    around.push(Around {
                        close: match c {
                            b'(' => b')',
                            b'[' => b']',
                            _ => b'}',
                        },
                        places: places.len(),
                        comma: comma.take(),
                    });
                    i += 1;
                    continue;
                }
                b')' | b']' | b'}' => Some(c),
                _ => {
                    if c == b',' {
                        comma = Some(i);
                    }
                    i += 1;
                    continue;
                }
            };
            if let Some(c) = close {
                let level = Level { close: i, comma };
                let outer = around.pop();
                for place in places.drain(outer.as_ref().map_or(0, |o| o.places)..) {
                    self.levels.insert(place, Some(level));
                }
                let Some(outer) = outer else {
                    return Some(level);
                };
                if outer.close != c {
                    break None;
                }
                comma = outer.comma;
                i += 1;
            }
            match self.levels.get(&i) {
                Some(Some(level)) => {
                    // What the other reading passed before may be text here.
                    comma = level.comma.filter(|at| *at >= i).or(comma);
                    i = level.close;
                }
                Some(None) => break None,
                None => places.push(i),
            }
        };
        for place in places {
            self.levels.insert(place, None);
        }
        found
    }

    /// Where the tag ends whose content starts at `open`. A delimiter inside
    /// its strings and brackets belongs to the content. None when nothing
    /// closes the tag before the next one.
    pub(super) fn tag(&mut self, open: usize, close: &[u8]) -> Option<Ending> {
        let src = self.src;
        let content = |i: usize| i - usize::from(i > open && matches!(src[i - 1], b'-' | b'+'));
        if let Some(level) = self.level(open) {
            // `%}` ends where the bracket in it closes too much.
            let at = level.close.checked_sub(usize::from(close != b"}}"));
            if let Some(i) = at.filter(|i| *i >= open && src[*i..].starts_with(close)) {
                return Some(Ending {
                    content: content(i),
                    end: i + close.len(),
                    whole: true,
                    list: level.comma.is_some(),
                });
            }
        }
        // Something is missing. Take the next delimiter as the end.
        (open..src.len())
            .take_while(|i| !opens(src, *i))
            .find(|i| src[*i..].starts_with(close))
            .map(|i| Ending {
                content: content(i),
                end: i + close.len(),
                whole: false,
                list: false,
            })
    }
}

/// PostgreSQL writes nested arrays as `'{{1,2},{3,4}}'`.
///
/// A tag that is none is read again from its second byte, so the content of a
/// whole tag, which can hold other tags, is not read here.
fn array_literal(src: &[u8], start: usize, inner: &Range<usize>, whole: bool, list: bool) -> bool {
    let inner = &src[inner.clone()];
    if inner.is_empty() {
        return true;
    }
    if whole {
        return list || number(inner) && quoted(src, start);
    }
    let (mut i, mut depth) = (0, 0usize);
    while i < inner.len() {
        match inner[i] {
            b'\'' | b'"' => match string_end(inner, i) {
                Some(end) => {
                    i = end;
                    continue;
                }
                None => return true,
            },
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => return true,
            _ => {}
        }
        i += 1;
    }
    number(inner) && quoted(src, start)
}

fn number(text: &[u8]) -> bool {
    let text = text.trim_ascii();
    !text.is_empty() && text.iter().all(|c| c.is_ascii_digit() || *c == b'.')
}

fn quoted(src: &[u8], start: usize) -> bool {
    start > 0 && matches!(src[start - 1], b'\'' | b'"')
}

/// Keywords of Jinja, of the extensions that dbt loads, and of dbt.
fn known(keyword: &[u8]) -> bool {
    let name = keyword.strip_prefix(b"end").unwrap_or(keyword);
    block(name)
        || matches!(
            keyword,
            b"else"
                | b"elif"
                | b"raw"
                | b"endraw"
                | b"extends"
                | b"print"
                | b"include"
                | b"from"
                | b"import"
                | b"do"
                | b"break"
                | b"continue"
                | b"debug"
                | b"pluralize"
        )
}

fn block(keyword: &[u8]) -> bool {
    matches!(
        keyword,
        b"for"
            | b"if"
            | b"block"
            | b"macro"
            | b"set"
            | b"with"
            | b"autoescape"
            | b"call"
            | b"filter"
            | b"trans"
            | b"materialization"
            | b"docs"
            | b"test"
            | b"data_test"
            | b"snapshot"
    )
}

/// Whether Oracle's `MLE LANGUAGE JAVASCRIPT [PURE]` ends the text. The braces
/// after it hold the source of a routine, and no template. Every tag asks, so
/// look back a fixed distance only.
fn introduces_source(text: &[u8]) -> bool {
    let mut words = text[text.len().saturating_sub(128)..]
        .split(u8::is_ascii_whitespace)
        .rev()
        .filter(|w| !w.is_empty())
        .skip_while(|w| w.eq_ignore_ascii_case(b"pure"))
        .skip(1);
    let mut next = |word: &[u8]| words.next().is_some_and(|w| w.eq_ignore_ascii_case(word));
    next(b"language") && next(b"mle")
}

/// The tags of a text, and what is wrong with them. A text without a single
/// whole tag is no template unless something in it can only be one.
pub(super) fn read(src: &str) -> Template {
    let bytes = src.as_bytes();
    let mut endings = Endings::new(bytes);
    let mut out = Template::default();
    let (mut i, mut raw) = (0, None);
    let mut comments = true;
    // Whether anything but a broken tag in quotes was found.
    let mut certain = false;
    // Whether any `}}` may still follow.
    let mut closes = true;
    while i + 1 < bytes.len() {
        if !opens(bytes, i) {
            i += 1;
            continue;
        }
        let start = i;
        if bytes[i + 1] == b'{' && introduces_source(&bytes[..start]) {
            // The first closing braces end it, whatever its quotes say.
            let end = closes.then(|| src[start..].find("}}")).flatten();
            work(end.unwrap_or(if closes { src.len() - start } else { 0 }));
            closes = end.is_some();
            i = end.map_or(start + 2, |n| start + n + 2);
            continue;
        }
        let (mut kind, close) = match bytes[i + 1] {
            b'{' => (TagKind::Expression, b"}}".as_slice()),
            b'%' => (TagKind::Statement, b"%}".as_slice()),
            _ => (TagKind::Comment, b"#}".as_slice()),
        };
        i += 1;
        let mut from = start + 2;
        if matches!(bytes.get(from), Some(b'-' | b'+')) {
            from += 1;
        }
        let end = if kind != TagKind::Comment {
            endings.tag(from, close)
        } else if raw.is_some() || !comments {
            continue;
        } else {
            let end = bytes[from..].windows(2).position(|w| w == close);
            comments = end.is_some();
            end.map(|n| Ending {
                content: from + n,
                end: from + n + 2,
                whole: true,
                list: false,
            })
        };
        let name = word(bytes[from..].trim_ascii_start());
        if raw.is_some() && kind == TagKind::Statement && name != b"endraw" {
            continue;
        }
        let Some(Ending {
            content: to,
            end,
            whole,
            list,
        }) = end
        else {
            if raw.is_some() {
                continue;
            }
            let plausible = match kind {
                TagKind::Statement => known(name),
                TagKind::Comment => true,
                _ => name.first().is_some_and(|c| !c.is_ascii_digit()),
            };
            if !plausible || quoted(bytes, start) && !certain {
                continue;
            }
            // Read the rest of the line, so the names in it still count.
            let rest = &bytes[from..];
            let size = (0..rest.len())
                .find(|n| rest[*n] == b'\n' || opens(rest, *n))
                .unwrap_or(rest.len());
            out.damage.push((start, "unclosed template tag".into()));
            if kind != TagKind::Comment {
                out.tags.push(Tag {
                    kind,
                    span: start..from + size,
                    inner: from..from + size,
                });
                i = from + size;
            }
            certain = true;
            continue;
        };
        let inner = from..to.max(from);
        match kind {
            TagKind::Expression
                if (whole || quoted(bytes, start))
                    && array_literal(bytes, start, &inner, whole, list) =>
            {
                continue
            }
            TagKind::Statement if !name.first().is_some_and(u8::is_ascii_alphabetic) => continue,
            // `like '{%a%}'`
            TagKind::Statement if !known(name) && quoted(bytes, start) => continue,
            TagKind::Statement if matches!(name, b"raw" | b"endraw") => {
                if name == b"raw" {
                    raw = Some(start);
                } else if raw.take().is_none() {
                    out.damage.push((start, "endraw without raw".into()));
                }
                kind = TagKind::Comment;
            }
            TagKind::Expression if raw.is_some() => kind = TagKind::Raw,
            _ => {}
        }
        if !matches!(kind, TagKind::Comment | TagKind::Raw) {
            let text = src.get(inner.clone()).unwrap_or_default();
            if !whole {
                out.damage.push((
                    start,
                    "template tag with an unclosed string or bracket".into(),
                ));
            } else if let Some(problem) = check(text, kind) {
                out.damage.push((start, problem));
            }
        }
        certain = true;
        out.tags.push(Tag {
            kind,
            span: start..end,
            inner,
        });
        i = end;
    }
    if let Some(start) = raw {
        out.damage.push((start, "raw without endraw".into()));
    }
    out
}

// ---------------------------------------------------------------- blocks

pub(super) struct Block {
    /// The tag that opens it, and each `elif` and `else`.
    pub branches: Vec<usize>,
    /// The tag that ends it, or that ends the block around it, or the number
    /// of tags.
    pub end: usize,
    pub closed: bool,
}

/// Blocks by the position of the tag that opens them.
pub(super) fn blocks(
    src: &str,
    tags: &[Tag],
    damage: &mut Vec<Damage>,
) -> std::collections::HashMap<usize, Block> {
    let mut out = std::collections::HashMap::new();
    let mut open: Vec<(usize, &str)> = Vec::new();
    // How many blocks of a kind are open. An end that fits none of them must
    // not look through all.
    let mut kinds: std::collections::HashMap<&str, usize> = Default::default();
    for (i, tag) in tags.iter().enumerate() {
        if tag.kind != TagKind::Statement {
            continue;
        }
        let text = src.get(tag.inner.clone()).unwrap_or_default().trim_start();
        let keyword = &text[..word(text.as_bytes()).len()];
        let top = open.last().copied();
        if let Some(name) = keyword.strip_prefix("end").filter(|n| block(n.as_bytes())) {
            let some = kinds.get(name).is_some_and(|n| *n > 0);
            let at = some.then(|| {
                open.iter().rposition(|(_, k)| {
                    work(1);
                    *k == name
                })
            });
            let Some(at) = at.flatten() else {
                damage.push((tag.span.start, format!("{keyword} without {name}")));
                continue;
            };
            for (n, (start, keyword)) in open.drain(at..).enumerate() {
                if let Some(n) = kinds.get_mut(keyword) {
                    *n -= 1;
                }
                if n > 0 {
                    let problem = format!("{keyword} without end{keyword}");
                    damage.push((tags[start].span.start, problem));
                }
                if let Some(block) = out.get_mut(&start) {
                    let block: &mut Block = block;
                    block.end = i;
                    block.closed = n == 0;
                }
            }
        } else if matches!(keyword, "else" | "elif") {
            let fits = top.filter(|(_, k)| *k == "if" || *k == "for" && keyword == "else");
            match fits.and_then(|(start, _)| out.get_mut(&start)) {
                Some(block) => block.branches.push(i),
                None => damage.push((tag.span.start, format!("{keyword} outside a block"))),
            }
        } else if block(keyword.as_bytes()) && !(keyword == "set" && assigns(text)) {
            open.push((i, keyword));
            *kinds.entry(keyword).or_default() += 1;
            out.insert(
                i,
                Block {
                    branches: vec![i],
                    end: tags.len(),
                    closed: false,
                },
            );
        }
    }
    for (start, keyword) in open {
        let problem = format!("{keyword} without end{keyword}");
        damage.push((tags[start].span.start, problem));
    }
    out
}

/// Whether `set` takes a value. Otherwise it is a block, also with a filter,
/// as in `set x | f(a=1)`.
fn assigns(text: &str) -> bool {
    let target = text.split('|').next().unwrap_or_default();
    target.contains('=')
}

// --------------------------------------------------------------- grammar

#[derive(Clone, Copy, Debug, PartialEq)]
enum Token<'a> {
    Name(&'a str),
    Number,
    Text,
    /// An operator or a bracket.
    Sign(&'static str),
    Unknown,
    End,
}

const SIGNS: &[&str] = &[
    "//", "**", "==", "!=", "<=", ">=", "+", "-", "/", "*", "%", "~", "[", "]", "(", ")", "{", "}",
    ">", "<", "=", ".", ":", "|", ",", ";",
];

fn tokens(text: &str) -> Vec<Token<'_>> {
    let bytes = text.as_bytes();
    let (mut i, mut out) = (0, Vec::new());
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if matches!(c, b'\'' | b'"') {
            let end = string_end(bytes, i);
            out.push(end.map_or(Token::Unknown, |_| Token::Text));
            i = end.unwrap_or(bytes.len());
        } else if c.is_ascii_digit() {
            let start = i;
            let digits = |i: &mut usize| {
                while bytes
                    .get(*i)
                    .is_some_and(|c| *c == b'_' || c.is_ascii_alphanumeric())
                {
                    *i += 1;
                }
            };
            digits(&mut i);
            let after_dot = out.last() == Some(&Token::Sign("."));
            if !after_dot
                && bytes.get(i) == Some(&b'.')
                && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
            {
                i += 1;
                digits(&mut i);
            }
            if bytes[i - 1].eq_ignore_ascii_case(&b'e')
                && matches!(bytes.get(i), Some(b'+' | b'-'))
                && !text[start..i].starts_with("0x")
            {
                i += 1;
                digits(&mut i);
            }
            let number = bytes[start..i].iter().all(|c| !c.is_ascii_alphabetic())
                || text[start..i].starts_with(['0'])
                || text[start..i].contains(['e', 'E']);
            out.push(if number {
                Token::Number
            } else {
                Token::Unknown
            });
        } else if word_byte(c) {
            let size = word(&bytes[i..]).len();
            out.push(Token::Name(&text[i..i + size]));
            i += size;
        } else if let Some(sign) = SIGNS.iter().find(|s| text[i..].starts_with(**s)) {
            out.push(Token::Sign(sign));
            i += sign.len();
        } else {
            out.push(Token::Unknown);
            i += 1;
        }
    }
    out
}

/// A recursive reader of one tag. Each rule returns whether it applied.
struct Reader<'a> {
    tokens: Vec<Token<'a>>,
    at: usize,
    depth: usize,
    /// Nested too deep to say.
    gave_up: bool,
}

/// What the grammar says against a tag, if anything.
pub(super) fn check(text: &str, kind: TagKind) -> Option<String> {
    if kind == TagKind::Expression && text.trim().is_empty() {
        return Some("template tag without an expression".into());
    }
    let mut r = Reader {
        tokens: tokens(text),
        at: 0,
        depth: 0,
        gave_up: false,
    };
    let keyword = match r.peek() {
        Token::Name(name) if kind == TagKind::Statement => name,
        _ => "",
    };
    // `{{ ('a') }}` is valid and pointless: the name of a call is missing.
    if let [Token::Sign("("), inner @ .., Token::Sign(")")] = &r.tokens[..] {
        let constant = |t: &Token| matches!(t, Token::Text | Token::Sign(","));
        if inner.iter().all(constant) {
            return Some("call without a name".into());
        }
    }
    let fine = if kind == TagKind::Statement {
        if !known(keyword.as_bytes()) {
            return Some(format!("unknown template statement {keyword}"));
        }
        r.at += 1;
        r.statement(keyword)
    } else {
        r.tuple(true)
    };
    if fine && r.peek() == Token::End || r.gave_up {
        return None;
    }
    Some(if kind == TagKind::Statement {
        format!("malformed template statement {keyword}")
    } else {
        "malformed template expression".into()
    })
}

impl<'a> Reader<'a> {
    fn look(&self, n: usize) -> Token<'a> {
        self.tokens.get(self.at + n).copied().unwrap_or(Token::End)
    }

    fn peek(&self) -> Token<'a> {
        self.look(0)
    }

    fn sign(&mut self, sign: &str) -> bool {
        let found = matches!(self.peek(), Token::Sign(s) if s == sign);
        self.at += usize::from(found);
        found
    }

    fn any(&mut self, signs: &[&str]) -> bool {
        signs.iter().any(|s| self.sign(s))
    }

    fn word(&mut self, word: &str) -> bool {
        let found = self.peek() == Token::Name(word);
        self.at += usize::from(found);
        found
    }

    fn name(&mut self) -> bool {
        // Not `matches!(self.peek(), Token::Name(_))`: rustc 1.91.1 makes
        // that false for a name from `-C opt-level=2` on.
        let found = matches!(self.tokens.get(self.at), Some(Token::Name(_)));
        self.at += usize::from(found);
        found
    }

    fn statement(&mut self, keyword: &str) -> bool {
        match keyword {
            "if" | "elif" => self.tuple(false) && self.colon(),
            "else" => self.colon(),
            "for" => {
                let named = self.target() && self.word("in") && self.tuple(false);
                let filtered = !self.word("if") || self.expression();
                self.word("recursive");
                named && filtered && self.colon()
            }
            "set" => {
                if !self.target() {
                    return false;
                }
                if self.sign("=") {
                    self.tuple(true)
                } else {
                    self.filters() && self.colon()
                }
            }
            "macro" => self.name() && self.signature() && self.colon(),
            // dbt also accepts a generic test without arguments on the page,
            // but its parser requires them.
            "test" | "data_test" => self.name() && self.signature() && self.colon(),
            "snapshot" | "docs" => self.name(),
            "materialization" => {
                if !self.name() {
                    return false;
                }
                while self.sign(",") {
                    let value = match self.peek() {
                        Token::Name("default") => false,
                        Token::Name("adapter" | "supported_languages") => true,
                        _ => return false,
                    };
                    self.at += 1;
                    if value && !(self.sign("=") && self.expression()) {
                        return false;
                    }
                }
                true
            }
            "call" => {
                if self.peek() == Token::Sign("(") && !self.signature() {
                    return false;
                }
                // The value must be a call, so it ends in a parenthesis.
                self.expression() && self.tokens.last() == Some(&Token::Sign(")"))
            }
            "filter" => {
                self.tokens.insert(self.at, Token::Sign("|"));
                self.filters()
            }
            "with" => {
                let mut first = true;
                while !matches!(self.peek(), Token::End | Token::Sign(":")) {
                    if !(first || self.sign(",")) || !self.target_one() || !self.sign("=") {
                        return false;
                    }
                    if !self.expression() {
                        return false;
                    }
                    first = false;
                }
                self.colon()
            }
            "autoescape" => self.expression(),
            "block" => {
                let named = self.name();
                self.word("scoped");
                self.word("required");
                named
            }
            "print" => {
                while self.peek() != Token::End {
                    if !self.expression() || self.peek() != Token::End && !self.sign(",") {
                        return false;
                    }
                }
                true
            }
            "do" => self.tuple(true),
            "extends" => self.expression(),
            // Other templates are not followed, so their forms do not matter.
            "include" | "import" | "from" | "trans" | "pluralize" => {
                self.at = self.tokens.len();
                true
            }
            // A block may be named again at its end.
            "endblock" => {
                self.name();
                true
            }
            _ => true,
        }
    }

    /// Python writes a colon after the head of a block. Jinja allows it.
    fn colon(&mut self) -> bool {
        self.sign(":");
        true
    }

    fn signature(&mut self) -> bool {
        if !self.sign("(") {
            return false;
        }
        let (mut first, mut defaults) = (true, false);
        while !self.sign(")") {
            if !(first || self.sign(",")) {
                return false;
            }
            // A trailing comma is an error in Jinja: a name has to follow.
            if !self.name() {
                return false;
            }
            if self.sign("=") {
                defaults = true;
                if !self.expression() {
                    return false;
                }
            } else if defaults {
                return false;
            }
            first = false;
        }
        true
    }

    fn target_one(&mut self) -> bool {
        if self.sign("(") {
            return self.target() && self.sign(")");
        }
        if !self.name() {
            return false;
        }
        !self.sign(".") || self.name()
    }

    fn target(&mut self) -> bool {
        if !self.target_one() {
            return false;
        }
        while self.sign(",") {
            if matches!(
                self.peek(),
                Token::Name("in") | Token::Sign("=") | Token::End
            ) {
                break;
            }
            if !self.target_one() {
                return false;
            }
        }
        true
    }

    fn tuple(&mut self, conditional: bool) -> bool {
        loop {
            let one = if conditional {
                self.expression()
            } else {
                self.either()
            };
            if !one {
                return false;
            }
            if !self.sign(",") {
                return true;
            }
            if matches!(self.peek(), Token::End | Token::Sign(")")) {
                return true;
            }
        }
    }

    fn expression(&mut self) -> bool {
        self.depth += 1;
        if self.depth > DEPTH {
            self.gave_up = true;
            return false;
        }
        let mut fine = self.either();
        while fine && self.word("if") {
            fine = self.either() && (!self.word("else") || self.expression());
        }
        self.depth -= 1;
        fine
    }

    /// `or`, `and`, `not`, comparisons and arithmetic. Their precedence does
    /// not matter here.
    fn either(&mut self) -> bool {
        loop {
            while self.word("not") {}
            if !self.unary() {
                return false;
            }
            let joined = self.word("or") || self.word("and");
            if joined {
                continue;
            }
            let compared = self.word("in")
                || self.peek() == Token::Name("not") && self.look(1) == Token::Name("in") && {
                    self.at += 2;
                    true
                }
                || self.any(&[
                    "==", "!=", "<=", ">=", "<", ">", "+", "-", "~", "**", "*", "//", "/", "%",
                ]);
            if !compared {
                return true;
            }
            // `not` binds less than an operator: `a == not b` is an error.
            if self.peek() == Token::Name("not") {
                return false;
            }
        }
    }

    fn unary(&mut self) -> bool {
        while self.any(&["-", "+"]) {}
        if !self.primary() {
            return false;
        }
        loop {
            if self.sign(".") {
                let number = self.peek() == Token::Number;
                self.at += usize::from(number);
                if !(number || self.name()) {
                    return false;
                }
            } else if self.sign("[") {
                if !self.subscript() {
                    return false;
                }
            } else if self.peek() == Token::Sign("(") {
                if !self.call() {
                    return false;
                }
            } else if self.peek() == Token::Sign("|") {
                if !self.filters() {
                    return false;
                }
            } else if self.word("is") {
                self.word("not");
                if !self.dotted() {
                    return false;
                }
                match self.peek() {
                    Token::Name("else" | "or" | "and" | "if" | "in" | "not" | "recursive") => {}
                    Token::Name("is") => return false,
                    Token::Name(_) | Token::Text | Token::Number | Token::Sign("[" | "{")
                        if !self.primary() =>
                    {
                        return false;
                    }
                    _ => {}
                }
            } else {
                return true;
            }
        }
    }

    fn primary(&mut self) -> bool {
        match self.peek() {
            // Names that only an operator can use. Jinja would read them as
            // variables, which nobody means.
            Token::Name("if" | "else" | "and" | "or" | "in" | "is" | "not") => false,
            Token::Name(_) | Token::Number => {
                self.at += 1;
                true
            }
            Token::Text => {
                while self.peek() == Token::Text {
                    self.at += 1;
                }
                true
            }
            Token::Sign("(") => {
                self.at += 1;
                self.sign(")") || self.nested(|r| r.tuple(true)) && self.sign(")")
            }
            Token::Sign("[") => {
                self.at += 1;
                self.items("]", |r| r.expression())
            }
            Token::Sign("{") => {
                self.at += 1;
                self.items("}", |r| r.expression() && r.sign(":") && r.expression())
            }
            _ => false,
        }
    }

    fn nested(&mut self, read: impl Fn(&mut Self) -> bool) -> bool {
        self.depth += 1;
        if self.depth > DEPTH {
            self.gave_up = true;
            return false;
        }
        let fine = read(self);
        self.depth -= 1;
        fine
    }

    fn items(&mut self, close: &str, read: impl Fn(&mut Self) -> bool) -> bool {
        loop {
            if self.sign(close) {
                return true;
            }
            if !self.nested(&read) {
                return false;
            }
            if !self.sign(",") {
                return self.sign(close);
            }
        }
    }

    fn subscript(&mut self) -> bool {
        let mut first = true;
        while !self.sign("]") {
            if !(first || self.sign(",")) {
                return false;
            }
            first = false;
            let mut parts = 0;
            loop {
                let ends = |t| matches!(t, Token::Sign("]" | "," | ":"));
                if !ends(self.peek()) && !self.expression() {
                    return false;
                }
                if parts == 2 || !self.sign(":") {
                    break;
                }
                parts += 1;
            }
            if parts == 0 && self.tokens.get(self.at.wrapping_sub(1)) == Some(&Token::Sign("[")) {
                return false;
            }
        }
        true
    }

    fn call(&mut self) -> bool {
        self.at += 1;
        let mut keyed = false;
        self.sign(")") || {
            loop {
                let spread = self.any(&["**", "*"]);
                let key = matches!(self.peek(), Token::Name(_)) && self.look(1) == Token::Sign("=");
                if key {
                    self.at += 2;
                } else if keyed && !spread {
                    return false;
                }
                keyed |= key || spread;
                if !self.expression() {
                    return false;
                }
                if !self.sign(",") {
                    return self.sign(")");
                }
                if self.sign(")") {
                    return true;
                }
            }
        }
    }

    fn dotted(&mut self) -> bool {
        if !self.name() {
            return false;
        }
        while self.sign(".") {
            if !self.name() {
                return false;
            }
        }
        true
    }

    fn filters(&mut self) -> bool {
        while self.sign("|") {
            if !self.dotted() || self.peek() == Token::Sign("(") && !self.call() {
                return false;
            }
        }
        true
    }
}

#[test]
fn the_grammar_accepts_jinja_and_rejects_damage() {
    let problems = |src: &str| {
        let mut template = read(src);
        blocks(src, &template.tags, &mut template.damage);
        template.damage.len()
    };
    for src in [
        "{{ a }}{{ a.b[0].c(1, x='y', *d, **e) | f(1) | g }}{{ 'a' 'b' ~ 1.5e-3 }}",
        "{{ a if b else c if d }}{{ not a and b is not none or c not in [1, 2,] }}",
        "{{ {'a': {'b': 1}} }}{{ x[1:2], x[:], x[::2] }}{{ (1,) }}{{ -a ** 2 // 3 % 4 }}",
        "{%- for a, b in c.items() if a recursive -%}{% else %}{% endfor %}",
        "{% set a, b = 1, 2 %}{% set ns.x = 1 %}{% set q | trim(a=1) %}{% endset %}",
        "{% macro m(a, b='x, y') -%}{% endmacro %}{% call(x) m(1) %}{% endcall %}",
        "{% materialization a, adapter='b', supported_languages=['sql'] %}{% endmaterialization %}",
        "{% test t(model) %}{% endtest %}{% snapshot s %}{% endsnapshot %}{% do a.append(1) %}",
        "{% if a: %}{% elif b == 'c' %}{% else %}{% endif %}{% filter f | g %}{% endfilter %}",
        "{% with a = 1, b = 2 %}{% endwith %}{% block b scoped %}{% endblock b %}{% print a, b %}",
        "{% raw %}{{ ( }} {% if %} {# {% endraw %}{# {{ ( #}",
        "{{ a is divisibleby 3 and b is defined }}{{ 'x' if a is string else 'y' }}",
        "select '{{1,2},{3,4}}', '{%', '{{'",
    ] {
        assert_eq!(problems(src), 0, "{src}");
    }
    for src in [
        "{{ ref('a') }",
        "{{ ref('a' }}",
        "{{ ref 'a') }}",
        "{{ ref('a) }}",
        "{{ ('a') }}",
        "{{ ref('a')) }}",
        "{{ ref ref('a') }}",
        "{{ ref('a' b) }}",
        "{{ a b }}",
        "{{ a | }}",
        "{{ a + }}",
        "{{ a if }}",
        "{{  }}",
        "{# a",
        "a {% if b",
        "{% if %}{% endif %}",
        "{% fi a %}",
        "{% if a %}",
        "{% endif %}",
        "{% for a im b %}{% endfor %}",
        "{% macro m( %}{% endmacro %}",
        "{% macro m %}{% endmacro %}",
        "{% macro m() %}",
        "{% snapshot s %}{% endsnapsho %}",
        "{% else %}",
        "{% raw %}",
        "{% if a %}{% endfor %}{% endif %}",
        "{% set a b = 1 %}",
        "{% call m %}{% endcall %}",
    ] {
        assert!(problems(src) > 0, "{src}");
    }
}

/// What `Endings::tag` answers, read from the start for each tag.
#[cfg(test)]
fn plain_ending(src: &[u8], open: usize, close: &[u8]) -> Option<(usize, usize, bool)> {
    let content = |i: usize| i - usize::from(i > open && matches!(src[i - 1], b'-' | b'+'));
    let (mut brackets, mut i) = (Vec::new(), open);
    while i < src.len() {
        if brackets.is_empty() && src[i..].starts_with(close) {
            return Some((content(i), i + close.len(), true));
        }
        match src[i] {
            b'\'' | b'"' => match string_end(src, i) {
                Some(end) => {
                    i = end;
                    continue;
                }
                None => break,
            },
            b'{' if opens(src, i) => break,
            b'(' => brackets.push(b')'),
            b'[' => brackets.push(b']'),
            b'{' => brackets.push(b'}'),
            c @ (b')' | b']' | b'}') if brackets.pop() != Some(c) => break,
            _ => {}
        }
        i += 1;
    }
    (open..src.len())
        .take_while(|i| !opens(src, *i))
        .find(|i| src[*i..].starts_with(close))
        .map(|i| (content(i), i + close.len(), false))
}

// What an earlier tag left behind must not change where a later one ends.
#[test]
fn endings_do_not_depend_on_the_tags_before() {
    let parts = [
        "{{", "}}", "{%", "%}", "{", "}", "(", ")", "[", "]", "'", "\"", "\\", "\\'", ",", "a",
        " ", "-", "%", "\n",
    ];
    let (mut seed, mut whole, mut reached) = (7u64, 0, 0);
    for round in 0..20_000 {
        let mut text = String::new();
        for _ in 0..5 + round % 60 {
            // Knuth's MMIX generator.
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            text.push_str(parts[(seed >> 33) as usize % parts.len()]);
        }
        let src = text.as_bytes();
        let mut endings = Endings::new(src);
        for start in (0..src.len()).filter(|i| opens(src, *i)) {
            let close = if src[start + 1] == b'{' { b"}}" } else { b"%}" };
            let found = endings.tag(start + 2, close);
            let plain = plain_ending(src, start + 2, close);
            if let (Some(found), Some((to, _, true))) = (&found, plain) {
                let list = array_literal(src, 0, &(start + 2..to), false, false);
                assert_eq!(found.list || to == start + 2, list, "{text:?} at {start}");
                whole += 1;
                reached += usize::from((start + 2..to).any(|i| opens(src, i)));
            }
            let found = found.map(|e| (e.content, e.end, e.whole));
            assert_eq!(found, plain, "{text:?} at {start}");
        }
    }
    assert!(whole > 1000 && reached > 100, "{whole} {reached}");
}
