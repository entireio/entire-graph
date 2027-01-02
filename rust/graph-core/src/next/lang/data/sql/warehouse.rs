//! Statement reader for the cloud warehouse dialects: BigQuery, Snowflake,
//! Redshift, Databricks, Hive and Trino. The shared grammar knows little of
//! their syntax, so masking single clauses would never end. This reader takes
//! whole statements instead. It reports what they declare, the tables they
//! read or write and the text that can hold calls. A statement it accepts is
//! hidden from the grammar. Any other leaves a mark that no grammar accepts, so
//! that the file always reports it. What differs by dialect is data in `Spec`.
use super::dialects::Pipeline;
use super::*;
use std::borrow::Cow;
use std::ops::Range;

#[path = "warehouse/expressions.rs"]
mod expressions;
#[path = "warehouse/options.rs"]
mod options;
#[path = "warehouse/procedural.rs"]
mod procedural;
#[path = "warehouse/work.rs"]
mod work;

use expressions::List;
use std::collections::{BTreeMap, HashMap, HashSet};
use work::{visit, Ended, Slack, Way, Work};

/// How names compare once their quotes are gone.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Fold {
    /// As written.
    Exact,
    /// Ignoring case, quoted or not.
    Lower,
    /// A bare name is upper case. A quoted one is as written.
    Upper,
}

pub(super) struct Spec {
    /// `#` starts a comment.
    pub hash_comments: bool,
    /// `//` starts a comment.
    pub slash_comments: bool,
    pub nested_comments: bool,
    /// A backslash escapes the next character of a literal.
    pub backslash: bool,
    /// `"x"` is a literal. Otherwise it is a name.
    pub double_quoted_literals: bool,
    /// Literals in three quotes, in which the prefix `r` keeps an escaped quote.
    pub triple_quotes: bool,
    /// `r'...'` reads backslashes as written.
    pub raw_literals: bool,
    /// `` `project.dataset.table` `` is three names, and a bare first name may
    /// contain dashes.
    pub quoted_paths: bool,
    /// `FROM t, t.items` reads a column of `t`.
    pub correlated_paths: bool,
    /// A table expression sees itself without `RECURSIVE`.
    pub recursive: bool,
    /// `DECLARE` opens a section that lasts until `BEGIN`.
    pub declare_section: bool,
    /// `SELECT ... INTO t` creates a table.
    pub select_into: bool,
    /// `LIVE.t` is the table `t` of the same pipeline.
    pub live_schema: bool,
    /// `IDENTIFIER('a.b')` is the name `a.b`.
    pub identifier_clause: bool,
    /// `#t` names a temporary table.
    pub hash_names: bool,
    /// A name may start with a digit.
    pub digit_names: bool,
    /// `"t$partitions"` is a part of the table `t`, and `a@b` is a name.
    pub metadata_tables: bool,
    /// `"x"` is a name where only a name can stand, although it is a literal
    /// elsewhere.
    pub literal_names: bool,
    /// `CREATE TABLE t` needs neither columns nor a query.
    pub bare_tables: bool,
    /// `MAP a USING 'script'` and `REDUCE` start a query.
    pub transform: bool,
    /// `->>` passes the result of a statement to the next one.
    pub flow: bool,
    /// `CREATE FUNCTION f() RETURNS INT RETURN 1`, without AS.
    pub return_body: bool,
    /// `FROM f(1)` calls a function. Otherwise only `TABLE(f(1))` does.
    pub table_calls: bool,
    /// Procedural SQL in files of its own: packages, `IS`, `PRINT`, calls and
    /// assignments as statements.
    pub procedural: bool,
    /// `SELECT a, FROM t`, and a comma after the last column of a table.
    pub trailing_commas: bool,
    /// `'a' 'b'` is one literal.
    pub joined_literals: bool,
    /// `SELECT 1 'a'` names a column.
    pub literal_aliases: bool,
    pub fold: Fold,
    /// Words between `CREATE` and the kind of object.
    pub modifiers: &'static [&'static str],
    /// Further kinds of object that become symbols.
    pub kinds: &'static [(&'static str, &'static str)],
    /// Kinds of object that do not.
    pub objects: &'static [&'static str],
    /// Statements that neither declare nor read a table.
    pub commands: &'static [&'static str],
}

/// The metadata tables of the Hive, Iceberg, Delta Lake and Hudi connectors.
const PARTS: &[&str] = &[
    "all_entries",
    "all_manifests",
    "entries",
    "files",
    "history",
    "manifests",
    "metadata_log_entries",
    "partitions",
    "properties",
    "refs",
    "snapshots",
    "timeline",
];

/// What a dialect gets unless it says otherwise.
pub(super) const BASE: Spec = Spec {
    hash_comments: false,
    slash_comments: false,
    nested_comments: false,
    backslash: false,
    double_quoted_literals: false,
    triple_quotes: false,
    raw_literals: false,
    quoted_paths: false,
    correlated_paths: false,
    recursive: false,
    declare_section: false,
    select_into: false,
    live_schema: false,
    identifier_clause: false,
    hash_names: false,
    digit_names: false,
    metadata_tables: false,
    literal_names: false,
    bare_tables: false,
    transform: false,
    flow: false,
    return_body: false,
    table_calls: true,
    procedural: false,
    trailing_commas: false,
    joined_literals: false,
    literal_aliases: false,
    fold: Fold::Lower,
    modifiers: &[],
    kinds: &[],
    objects: &[],
    commands: &[],
};

// The reader needs no guess or clause of another dialect.
pub(super) const fn pipeline(base: &'static BaseRules) -> Pipeline {
    Pipeline {
        base,
        guesses: &[],
        clauses: &[],
    }
}

// No statement of the shared grammar contains it.
const UNREAD: u8 = b'}';

/// Hide the declarations and statements the reader accepts.
pub(super) fn declarations(spec: &Spec, view: &mut BaseView) {
    let read = read(spec, view.masked);
    // The first list counts where a routine was read twice.
    let mut parameters = HashMap::new();
    for (at, names) in &read.parameters {
        parameters.entry(*at).or_insert(names);
    }
    let (mut cursor, mut line) = (0, 1);
    for d in &read.declarations {
        line += newlines(&view.masked[cursor..d.span.start]);
        cursor = d.span.start;
        let mut declared = entity_at(
            view.masked,
            d.span.start,
            d.span.end,
            line,
            d.kind,
            d.name.clone(),
        );
        // The signature can hold a whole statement, whose parentheses are not
        // a list of parameters.
        let inputs = parameters.get(&d.span.start);
        declared.parameter_names = Some(inputs.map(|p| (*p).clone()).unwrap_or_default());
        view.declarations.push(declared);
    }
    let mut from = 0;
    view.skipped.extend(read.skipped);
    for kept in &read.kept {
        // A block can fail after one of its statements did.
        blank(&mut view.masked[from..kept.start.max(from)]);
        from = from.max(kept.end);
    }
    blank(&mut view.masked[from..]);
    // The grammar may accept what this reader does not understand, and a
    // routine body never reaches it. This byte is an error in any place.
    for &(mut at) in &read.unread {
        // A letter such as é takes several bytes, and all of them go.
        while at > 0 && view.masked[at] & 0xC0 == 0x80 {
            view.masked[at] = b' ';
            at -= 1;
        }
        let rest = view.masked[at + 1..].iter_mut();
        rest.take_while(|b| **b & 0xC0 == 0x80)
            .for_each(|b| *b = b' ');
        view.masked[at] = UNREAD;
    }
}

/// Comments and literals as the dialect writes them, for `SqlRules::scan`.
pub(super) fn scan(spec: &Spec, src: &[u8], mode: Mask) -> Vec<u8> {
    if matches!(mode, Mask::Calls | Mask::RoutineBody) {
        return read(spec, src).code;
    }
    let mut masked = cells(spec, src).into_owned();
    let mut i = 0;
    while i < masked.len() {
        let t = token(spec, &masked, i);
        i = t.end;
        match t.kind {
            Kind::Comment => blank(&mut masked[t.start..t.end]),
            Kind::Literal | Kind::Name | Kind::Dollar if mode == Mask::Literals => {
                let (from, to) = contents(spec, &masked[t.start..t.end], t.kind);
                blank(&mut masked[t.start + from..t.end - to]);
            }
            // Without an end it hides the rest, except from `declarations`.
            Kind::Broken if mode == Mask::Literals => blank(&mut masked[t.start + 1..t.end]),
            _ => {}
        }
    }
    masked
}

// How many bytes stand before and after the contents of a literal or a name.
fn contents(spec: &Spec, text: &[u8], kind: Kind) -> (usize, usize) {
    if kind == Kind::Dollar {
        let width = text
            .iter()
            .skip(1)
            .position(|b| *b == b'$')
            .map_or(1, |p| p + 2);
        return (width, width);
    }
    let (prefix, raw) = literal_prefix(spec, text, 0).unwrap_or_default();
    let width = if quoted(spec, text, prefix, raw).1 {
        3
    } else {
        1
    };
    (prefix + width, width)
}

/// The text in which calls can occur, including SQL routine bodies.
pub(super) fn calls(spec: &Spec, src: &str) -> String {
    String::from_utf8(read(spec, src.as_bytes()).code).unwrap_or_else(|_| src.to_owned())
}

/// Every table a file reads or writes, in order, for `SqlRules::tables`.
pub(super) fn sites(spec: &Spec, src: &[u8]) -> TableSites {
    let (mut cursor, mut line) = (0, 1);
    let found = read(spec, src).sites.into_iter().map(|s| {
        line += newlines(&src[cursor..s.offset]);
        cursor = s.offset;
        tables::Site {
            offset: s.offset,
            line,
            table: s.table,
            kind: s.kind,
            alter: s.alter,
        }
    });
    TableSites {
        sites: found.collect(),
        ..TableSites::default()
    }
}

/// The parts of a declared `IDENTIFIER('a.b')`, for `SqlRules::declared_name`.
/// The linker reads any other name itself.
pub(super) fn declared_name(spec: &Spec, text: &str) -> Option<Vec<String>> {
    let head = text[..text.find('(')?].trim_end();
    let at = head.len() - head.bytes().rev().take_while(|b| word_char(*b)).count();
    let named = text.get(at..)?;
    (head[at..].eq_ignore_ascii_case("IDENTIFIER")).then_some(())?;
    let end = named.find(')').map_or(named.len(), |p| p + 1);
    let mut out = Out::new(end);
    let name = Reader::new(spec, &named.as_bytes()[..end], 0, &mut out).name()?;
    (!name.written.is_empty()).then_some(name.written)
}

/// The parts of a name without the schema `LIVE`, for `SqlRules::name`.
pub(super) fn name_in_pipeline(spec: &Spec, text: &str) -> Option<(Vec<String>, usize)> {
    let src = text.as_bytes();
    let gap = |mut at: usize| {
        while at < src.len() {
            let t = token(spec, src, at);
            if !matches!(t.kind, Kind::Space | Kind::Comment) {
                break;
            }
            at = t.end;
        }
        at
    };
    let (mut parts, mut at, mut end) = (Vec::new(), 0, 0);
    while at < src.len() {
        let t = token(spec, src, at);
        let named = match t.kind {
            Kind::Word | Kind::Name => true,
            Kind::Literal => src[at] == b'"',
            Kind::Number => src[at..t.end].iter().any(u8::is_ascii_alphabetic),
            _ => false,
        };
        if !named {
            break;
        }
        parts.push(text.get(at..t.end)?.to_owned());
        end = t.end;
        at = gap(end);
        if src.get(at) != Some(&b'.') {
            break;
        }
        at = gap(at + 1);
    }
    if parts.len() > 1 && parts[0].eq_ignore_ascii_case("live") {
        parts.remove(0);
    }
    (!parts.is_empty()).then_some((parts, end))
}

fn newlines(text: &[u8]) -> usize {
    text.iter().filter(|b| **b == b'\n').count()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Word,
    /// A quoted name.
    Name,
    Literal,
    /// A literal in dollar quotes.
    Dollar,
    Number,
    Mark,
    /// A literal or quoted name without an end.
    Broken,
    Comment,
    Space,
}

#[derive(Clone, Copy)]
struct Tok {
    kind: Kind,
    start: usize,
    end: usize,
}

fn word_start(b: u8) -> bool {
    b == b'_' || b.is_ascii_alphabetic() || !b.is_ascii()
}

fn word_char(b: u8) -> bool {
    word_start(b) || b.is_ascii_digit() || b == b'$'
}

fn find(text: &[u8], from: usize, end: &[u8]) -> Option<usize> {
    let tail = text.get(from..)?;
    tail.windows(end.len())
        .position(|w| w == end)
        .map(|p| from + p + end.len())
}

// A prefix such as r or rb belongs to the literal that follows it.
fn literal_prefix(spec: &Spec, text: &[u8], i: usize) -> Option<(usize, bool)> {
    if !spec.raw_literals {
        return None;
    }
    // No prefix has more than two letters.
    let word = text[i..].iter().take(3);
    let len = word.take_while(|b| word_char(**b)).count();
    let prefix = &text[i..i + len];
    let raw = prefix.iter().any(|b| b.eq_ignore_ascii_case(&b'r'));
    let known = matches!(
        prefix.to_ascii_lowercase().as_slice(),
        b"r" | b"b" | b"br" | b"rb"
    );
    let quote = text.get(i + len);
    (known && (quote == Some(&b'\'') || quote == Some(&b'"'))).then_some((len, raw))
}

// The end of the quoted text at `i`, and whether three quotes open it.
fn quoted(spec: &Spec, text: &[u8], i: usize, raw: bool) -> (Option<usize>, bool) {
    let quote = text[i];
    let name = quote == b'`' || quote == b'"' && !spec.double_quoted_literals;
    let triple = spec.triple_quotes && !name && text[i..].starts_with(&[quote; 3]);
    // A raw literal in BigQuery still keeps its escaped quote.
    let escapes = spec.backslash && !name && (!raw || spec.triple_quotes);
    let mut j = i + if triple { 3 } else { 1 };
    while j < text.len() {
        if escapes && text[j] == b'\\' {
            j += 2;
        } else if triple && text[j..].starts_with(&[quote; 3]) {
            return (Some(j + 3), true);
        } else if !triple && text[j] == quote {
            if text.get(j + 1) != Some(&quote) {
                return (Some(j + 1), false);
            }
            j += 2;
        } else {
            j += 1;
        }
    }
    (None, triple)
}

fn token(spec: &Spec, text: &[u8], i: usize) -> Tok {
    let rest = &text[i..];
    let tok = |kind, end| Tok {
        kind,
        start: i,
        end,
    };
    let line = || {
        let len = rest.iter().position(|b| matches!(b, b'\n' | b'\r'));
        i + len.unwrap_or(rest.len())
    };
    let b = rest[0];
    if b.is_ascii_whitespace() {
        return tok(Kind::Space, i + 1);
    }
    if rest.starts_with(b"--")
        || spec.hash_comments && b == b'#'
        || spec.slash_comments && rest.starts_with(b"//")
    {
        return tok(Kind::Comment, line());
    }
    if rest.starts_with(b"/*") {
        let mut depth = 1;
        let mut j = i + 2;
        while j < text.len() && depth > 0 {
            if text[j..].starts_with(b"*/") {
                depth -= 1;
                j += 2;
            } else if spec.nested_comments && text[j..].starts_with(b"/*") {
                depth += 1;
                j += 2;
            } else {
                j += 1;
            }
        }
        // A comment without an end hides the rest of the file.
        return tok(
            if depth > 0 {
                Kind::Broken
            } else {
                Kind::Comment
            },
            j,
        );
    }
    // A command of the client, such as !set or \timing, takes its line.
    if matches!(b, b'!' | b'\\')
        && rest.get(1).is_some_and(u8::is_ascii_alphabetic)
        && matches!(
            text[..i].iter().rev().find(|b| !matches!(b, b' ' | b'\t')),
            None | Some(b'\n')
        )
    {
        return tok(Kind::Comment, line());
    }
    if let Some((len, raw)) = literal_prefix(spec, text, i) {
        let end = quoted(spec, text, i + len, raw).0;
        return end.map_or(tok(Kind::Broken, text.len()), |e| tok(Kind::Literal, e));
    }
    match b {
        b'\'' | b'"' | b'`' => {
            let name = b == b'`' || b == b'"' && !spec.double_quoted_literals;
            let kind = if name { Kind::Name } else { Kind::Literal };
            let end = quoted(spec, text, i, false).0;
            end.map_or(tok(Kind::Broken, text.len()), |e| tok(kind, e))
        }
        b'$' => {
            if rest.get(1) == Some(&b'{') {
                let line = rest.split(|b| *b == b'\n').next().unwrap_or_default();
                return match find(line, 0, b"}") {
                    Some(end) => word(spec, text, tok(Kind::Word, i + end)),
                    None => tok(Kind::Broken, i + line.len()),
                };
            }
            let len = 1 + rest[1..]
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                .count();
            // Hive has no such quotes: a.$elem$ is a path.
            if rest.get(len) == Some(&b'$') && !spec.procedural {
                let end = find(text, i + len + 1, &rest[..=len]);
                return end.map_or(tok(Kind::Broken, text.len()), |e| tok(Kind::Dollar, e));
            }
            tok(Kind::Word, i + len)
        }
        _ if word_start(b) => word(spec, text, tok(Kind::Word, i + 1)),
        b'#' if spec.hash_names && rest.get(1).is_some_and(|b| word_start(*b)) => {
            word(spec, text, tok(Kind::Word, i + 1))
        }
        _ if b.is_ascii_digit() => {
            let alnum = |from: usize| {
                let digits = |b: &&u8| b.is_ascii_alphanumeric() || **b == b'_';
                from + text[from..].iter().take_while(digits).count()
            };
            let mut j = alnum(i);
            if text.get(j) == Some(&b'.') && text.get(j + 1).is_some_and(u8::is_ascii_digit) {
                j = alnum(j + 1);
            } else if text.get(j) == Some(&b'.')
                && !text
                    .get(j + 1)
                    .is_some_and(|b| *b == b'.' || word_start(*b))
            {
                j += 1;
            }
            let exponent = matches!(text[j - 1], b'e' | b'E') && !rest.starts_with(b"0x");
            if exponent && matches!(text.get(j), Some(b'+' | b'-')) {
                j = alnum(j + 1);
            }
            tok(Kind::Number, j)
        }
        _ => tok(Kind::Mark, i + 1),
    }
}

// A name may continue with a variable of the client, as in db_${env}.
// Presto: a@b and a:b are names. `a::b` is not.
fn joined(text: &[u8], at: usize) -> bool {
    matches!(text[at], b'@' | b':') && text.get(at + 1).is_some_and(|b| word_char(*b))
}

fn word(spec: &Spec, text: &[u8], mut tok: Tok) -> Tok {
    while let Some(&b) = text.get(tok.end) {
        if text[tok.end..].starts_with(b"${") {
            tok.end = find(text, tok.end, b"}").unwrap_or(text.len());
        } else if word_char(b) || spec.metadata_tables && joined(text, tok.end) {
            tok.end += 1;
        } else {
            break;
        }
    }
    tok
}

// BigQuery allows a hint such as @{a=1} or @5 almost anywhere.
fn drop_hints(text: &[u8], toks: &mut Vec<Tok>) {
    let (mut inside, mut hint) = (false, false);
    let mut next = toks
        .iter()
        .skip(1)
        .map(|t| (t.kind, text[t.start]))
        .collect::<Vec<_>>();
    next.push((Kind::Space, b' '));
    let mut n = 0;
    toks.retain(|t| {
        let after = next[n];
        n += 1;
        let drop =
            inside || hint || text[t.start] == b'@' && (after.1 == b'{' || after.0 == Kind::Number);
        if inside {
            inside = text[t.start] != b'}';
        } else if hint {
            hint = false;
            inside = text[t.start] == b'{';
        } else {
            hint = drop;
        }
        !drop
    });
}

// Collapse doubled quotes and escapes in the contents of a literal, without
// shifting what follows.
fn unescape(spec: &Spec, literal: &[u8], before: usize, after: usize, text: &mut [u8]) {
    let quote = literal[before - 1];
    let raw = literal_prefix(spec, literal, 0).is_some_and(|(_, raw)| raw);
    let mut i = 0;
    while i + 1 < text.len() {
        if text[i] == b'\\' && spec.backslash && !raw {
            text[i] = b' ';
            // \n is a line break, and a second backslash stays one.
            if text[i + 1].is_ascii_alphanumeric() {
                text[i + 1] = b' ';
            }
            i += 1;
        } else if after == 1 && text[i] == quote && text[i + 1] == quote {
            text[i] = b' ';
            i += 1;
        }
        i += 1;
    }
}

struct Declaration {
    span: Range<usize>,
    kind: &'static str,
    name: String,
}

#[derive(Clone)]
struct Found {
    offset: usize,
    table: Vec<String>,
    kind: &'static str,
    alter: Option<Vec<String>>,
    /// A name of one part, which can be that of a table in `Out::scopes`.
    bare: Option<String>,
    /// Not a table. All tables of the literal at `offset` stand here.
    literal: bool,
}

/// What is known about the SQL in a literal. It depends on nothing around the
/// literal but the depth. So it is kept for the whole file, and however often
/// the text around it is read again, the work in the literal is done once.
struct Literal {
    /// Where its contents start in the file.
    base: usize,
    text: Vec<u8>,
    toks: Vec<Tok>,
    closes: Vec<usize>,
    /// Whether it holds statements, or else an expression.
    script: bool,
    sites: Vec<Found>,
    work: Work,
    /// The depth from which on all was read that can be.
    from: usize,
}

struct Out {
    declarations: Vec<Declaration>,
    /// The parameters of a routine, by where its declaration starts.
    parameters: Vec<(usize, Vec<String>)>,
    sites: Vec<Found>,
    /// Table expressions and temporary tables: where the scope of each starts,
    /// its name, and where the scope ends.
    scopes: BTreeMap<(usize, String), usize>,
    /// By where they start in the file.
    literals: HashMap<usize, Literal>,
    /// Statements left to the grammar.
    kept: Vec<Range<usize>>,
    /// Where a statement could not be read.
    unread: Vec<usize>,
    /// The text without literals and comments.
    code: Vec<u8>,
    /// For `BaseView::skipped`.
    skipped: Vec<Range<usize>>,
    /// Whether the statement at hand was accepted for words that can occur, in
    /// any order.
    vague: bool,
}

impl Out {
    fn new(len: usize) -> Self {
        Self {
            declarations: Vec::new(),
            parameters: Vec::new(),
            sites: Vec::new(),
            scopes: BTreeMap::new(),
            literals: HashMap::new(),
            kept: Vec::new(),
            unread: Vec::new(),
            code: vec![b' '; len],
            skipped: Vec::new(),
            vague: false,
        }
    }

    /// Put the tables of each literal that was accepted where it stands.
    fn with_literals(&mut self) {
        let mut next = 0;
        while let Some(site) = self.sites.get(next) {
            next += 1;
            if site.literal {
                // It can stand here more than once.
                let inner = self.literals.remove(&site.offset);
                self.sites.extend(inner.into_iter().flat_map(|l| l.sites));
            }
        }
        self.sites.retain(|site| !site.literal);
    }

    /// Remove the uses of names that stand for no table of the database. Only
    /// now is it known where each of them is in scope: a procedure can turn out
    /// to have no end, and what follows it was read as a part of it.
    fn only_tables(&mut self) {
        let mut scopes = std::mem::take(&mut self.scopes).into_iter().peekable();
        // How far the scopes of a name reach that start before this use.
        let mut reach = HashMap::<String, usize>::new();
        self.sites.retain(|site| {
            while let Some(((_, name), end)) = scopes.next_if(|((at, _), _)| *at <= site.offset) {
                let far = reach.entry(name).or_default();
                *far = end.max(*far);
            }
            let far = site.bare.as_ref().and_then(|name| reach.get(name));
            far.is_none_or(|far| *far <= site.offset)
        });
    }

    /// What was read again was found again.
    fn once(&mut self) {
        let mut sites: Vec<Found> = Vec::with_capacity(self.sites.len());
        for site in self.sites.drain(..) {
            let same = |s: &&Found| s.offset == site.offset;
            let mut here = sites.iter().rev().take_while(same);
            if !here.any(|s| (s.kind, &s.table, &s.alter) == (site.kind, &site.table, &site.alter))
            {
                sites.push(site);
            }
        }
        self.sites = sites;
        let mut seen = HashSet::new();
        self.declarations
            .retain(|d| seen.insert((d.span.start, d.span.end, d.kind, d.name.clone())));
    }
}

// A Databricks notebook saved as SQL has this comment between two statements.
const CELL: &[u8] = b"-- COMMAND ----------";

fn cells<'t>(spec: &Spec, text: &'t [u8]) -> Cow<'t, [u8]> {
    let mut text = Cow::Borrowed(text);
    let mut i = 0;
    while let Some(end) = find(&text, i, CELL).filter(|_| spec.live_schema) {
        i = end;
        let start = end - CELL.len();
        if start == 0 || text[start - 1] == b'\n' {
            text.to_mut()[start..end].fill(b' ');
            text.to_mut()[start] = b';';
        }
    }
    text
}

fn read(spec: &Spec, text: &[u8]) -> Out {
    let text: &[u8] = &cells(spec, text);
    let mut out = Out::new(text.len());
    for (code, b) in out.code.iter_mut().zip(text) {
        if matches!(b, b'\n' | b'\r') {
            *code = *b;
        }
    }
    let mut reader = Reader::new(spec, text, 0, &mut out);
    reader.script();
    reader.leave(0);
    out.with_literals();
    out.declarations.sort_by_key(|d| d.span.start);
    out.sites.sort_by_key(|s| s.offset);
    out.only_tables();
    out.once();
    out.kept.sort_by_key(|k| k.start);
    out
}

#[derive(Clone)]
struct Name {
    at: usize,
    end: usize,
    /// The parts without the quotes around them.
    label: String,
    /// The parts as written, with their quotes.
    written: Vec<String>,
    /// The parts in the one spelling of all that mean the same.
    key: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Open,
    Close,
    Same,
}

// Where an expression ends, besides closing delimiters and semicolons.
#[derive(Clone, Copy)]
struct Stops {
    /// At the words that start a clause of a query.
    clauses: bool,
    /// Also at the words that continue a FROM clause.
    joins: bool,
    words: &'static [&'static str],
}

const CLAUSES: Stops = Stops {
    clauses: true,
    joins: false,
    words: &[],
};
const NONE: Stops = Stops {
    clauses: false,
    ..CLAUSES
};
const JOINS: &[&str] = &[
    "JOIN", "INNER", "LEFT", "RIGHT", "FULL", "CROSS", "NATURAL", "ASOF", "SEMI", "ANTI",
];
// Words that can never be a bare name.
const RESERVED: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "GROUP",
    "HAVING",
    "UNION",
    "INTERSECT",
    "JOIN",
    "ON",
    "AS",
    "AND",
    "OR",
    "NOT",
    "WHEN",
    "THEN",
    "ELSE",
    "CASE",
    "CREATE",
    "INTO",
    "WITH",
    "ORDER",
];
const EXPLAIN: &[&str] = &[
    "ANALYZE",
    "AST",
    "AUTHORIZATION",
    "CBO",
    "CODEGEN",
    "DEBUG",
    "REWRITE",
    "COST",
    "DDL",
    "DEPENDENCY",
    "DETAIL",
    "EXPRESSION",
    "EXTENDED",
    "FORMATTED",
    "JOINCOST",
    "LOCKS",
    "LOGICAL",
    "ONLY",
    "OPERATOR",
    "PLAN",
    "REOPTIMIZATION",
    "SUMMARY",
    "USING",
    "TEXT",
    "JSON",
    "TABULAR",
    "VECTORIZATION",
    "VERBOSE",
];
const DEPTH: usize = 128;

struct Reader<'t, 'o> {
    spec: &'t Spec,
    text: &'t [u8],
    /// Offset of `text` in the file. Zero outside literals.
    base: usize,
    toks: Vec<Tok>,
    i: usize,
    out: &'o mut Out,
    stops: Stops,
    /// Table expressions and temporary tables in scope, and since where.
    local: Vec<(String, usize)>,
    /// For each opening parenthesis the index of the one that closes it.
    closes: Vec<usize>,
    /// The same where a semicolon ends nothing, once `balanced` needs it.
    pairs: Vec<usize>,
    /// Inside brackets, where a colon separates two bounds.
    slicing: bool,
    /// Where a star can stand besides after a word such as SELECT.
    starts: usize,
    /// After an option that is a name, which no literal follows.
    named: usize,
    /// The last item of a SELECT has an alias without AS.
    doubt: bool,
    /// Where the statement being read starts.
    head: usize,
    /// How many names a command can still have in any place.
    names: usize,
    /// After |>, where a grouping can have an alias.
    in_pipe: bool,
    /// The names in the last list of parameters.
    inputs: Vec<String>,
    /// In a SHOW of Hive, where a pattern can follow a name.
    shows: bool,
    /// What the statement being read creates.
    heading: Option<(usize, &'static str, Name)>,
    aliases: Vec<String>,
    depth: usize,
    blocks: usize,
    declaring: bool,
    /// The block of a function inside a query, which no semicolon ends.
    inline: Option<usize>,
    /// A package can announce a routine without a body.
    package: bool,
    /// Inside a routine, whose own tables are not declarations.
    routine: bool,
    in_literal: bool,
    created: Option<Name>,
    work: Work,
}

// For each opening parenthesis the index of the one that closes it.
fn closes(text: &[u8], toks: &[Tok]) -> Vec<usize> {
    let (mut open, mut closes) = (Vec::new(), vec![0; toks.len()]);
    for (n, t) in toks.iter().enumerate() {
        match (t.kind, text[t.start]) {
            (Kind::Mark, b'(') => open.push(n),
            (Kind::Mark, b')') => {
                if let Some(at) = open.pop() {
                    closes[at] = n;
                }
            }
            (Kind::Mark, b';') => open.clear(),
            _ => {}
        }
    }
    closes
}

impl<'t, 'o> Reader<'t, 'o> {
    fn new(spec: &'t Spec, text: &'t [u8], base: usize, out: &'o mut Out) -> Self {
        let mut toks = Vec::new();
        let mut i = 0;
        while i < text.len() {
            let t = token(spec, text, i);
            i = t.end;
            if !matches!(t.kind, Kind::Space | Kind::Comment) {
                toks.push(t);
            }
        }
        if spec.quoted_paths {
            drop_hints(text, &mut toks);
        }
        for t in &toks {
            let code = &mut out.code[base + t.start..base + t.end];
            if !matches!(t.kind, Kind::Literal | Kind::Dollar | Kind::Broken) {
                code.copy_from_slice(&text[t.start..t.end]);
            }
        }
        visit(toks.len());
        let closes = closes(text, &toks);
        Self::over(spec, text, base, out, toks, closes)
    }

    /// Read tokens that are known already.
    fn over(
        spec: &'t Spec,
        text: &'t [u8],
        base: usize,
        out: &'o mut Out,
        toks: Vec<Tok>,
        closes: Vec<usize>,
    ) -> Self {
        Self {
            spec,
            text,
            base,
            toks,
            i: 0,
            out,
            stops: NONE,
            local: Vec::new(),
            closes,
            pairs: Vec::new(),
            slicing: false,
            starts: usize::MAX,
            named: usize::MAX,
            doubt: false,
            head: 0,
            names: 0,
            in_pipe: false,
            inputs: Vec::new(),
            shows: false,
            heading: None,
            aliases: Vec::new(),
            depth: 0,
            blocks: 0,
            declaring: false,
            inline: None,
            package: false,
            routine: false,
            in_literal: false,
            created: None,
            work: Work::default(),
        }
    }

    // Tokens

    fn tok(&self, k: usize) -> Option<Tok> {
        visit(1);
        self.toks.get(self.i + k).copied()
    }

    fn bytes(&self, t: Tok) -> &'t [u8] {
        &self.text[t.start..t.end]
    }

    fn mark(&self, k: usize, mark: u8) -> bool {
        self.tok(k)
            .is_some_and(|t| t.kind == Kind::Mark && self.text[t.start] == mark)
    }

    // A word after a dot or an @ is a name, whatever it spells.
    fn is(&self, k: usize, word: &str) -> bool {
        visit(1);
        let at = self.i + k;
        self.toks.get(at).is_some_and(|t| {
            t.kind == Kind::Word
                && self.bytes(*t).eq_ignore_ascii_case(word.as_bytes())
                && !at
                    .checked_sub(1)
                    .is_some_and(|p| matches!(self.bytes(self.toks[p]), b"." | b"@"))
        })
    }

    fn any(&self, k: usize, words: &[&str]) -> bool {
        words.iter().any(|w| self.is(k, w))
    }

    // Never past the last token, so that an incomplete statement just ends.
    fn skip(&mut self, n: usize) {
        self.i = (self.i + n).min(self.toks.len());
    }

    fn eat(&mut self, word: &str) -> bool {
        let found = self.is(0, word);
        self.skip(usize::from(found));
        found
    }

    fn eat_any(&mut self, words: &[&str]) -> bool {
        let found = self.any(0, words);
        self.skip(usize::from(found));
        found
    }

    fn word(&mut self, word: &str) -> Option<()> {
        self.eat(word).then_some(())
    }

    fn punct(&mut self, mark: u8) -> Option<()> {
        self.mark(0, mark).then(|| self.skip(1))
    }

    fn done(&self) -> bool {
        self.tok(0).is_none() || self.mark(0, b';') || self.flows()
    }

    fn flows(&self) -> bool {
        self.spec.flow && self.pair(0, b"->") && self.pair(1, b">>")
    }

    // Whether two marks touch, as in := or |>.
    fn pair(&self, k: usize, pair: &[u8; 2]) -> bool {
        self.mark(k, pair[0])
            && self.mark(k + 1, pair[1])
            && self.toks[self.i + k].end == self.toks[self.i + k + 1].start
    }

    fn kind(&self, k: usize) -> Option<Kind> {
        self.tok(k).map(|t| t.kind)
    }

    // WITH also starts clauses. A table expression has a query after its name,
    // or a plain list of columns.
    fn query_at(&self, mut k: usize) -> bool {
        let word = |k| match self.kind(k) {
            Some(Kind::Literal) => self.spec.literal_names,
            kind => matches!(kind, Some(Kind::Word | Kind::Name)),
        };
        const AFTER: &[&str] = &["AS", "MATERIALIZED", "MAX"];
        loop {
            if self.is(k, "SELECT") {
                return true;
            }
            let name = k + 1 + usize::from(self.is(k + 1, "RECURSIVE"));
            if !self.is(k, "WITH")
                || !word(name)
                // WITH CREDENTIALS AS 'text'
                || self.is(name + 1, "AS") && self.kind(name + 2) == Some(Kind::Literal)
            {
                return false;
            }
            let session = self.is(name, "SESSION") && word(name + 1);
            if self.any(name + 1, AFTER)
                || self.is(name, "FUNCTION") && word(name + 1)
                || session && (self.mark(name + 2, b'=') || self.mark(name + 2, b'.'))
            {
                return true;
            }
            if !self.mark(name + 1, b'(') {
                return false;
            }
            // WITH a (WITH b (... A column can also have the name with.
            let inner = self.behind(name + 1);
            if self.is(inner, "WITH") && word(inner + 1) {
                k = inner;
                continue;
            }
            return self.opens_query(inner)
                || word(name + 2)
                    && (self.mark(name + 3, b',')
                        || self.mark(name + 3, b')')
                            && (self.any(name + 4, AFTER) || self.mark(name + 4, b'(')));
        }
    }

    // The first token behind any number of opening parentheses.
    fn behind(&self, mut k: usize) -> usize {
        while self.mark(k, b'(') {
            k += 1;
        }
        k
    }

    fn nested_query(&self, k: usize) -> bool {
        let k = self.behind(k);
        self.query_at(k) || self.opens_query(k)
    }

    // The ways a query starts other than WITH.
    fn opens_query(&self, k: usize) -> bool {
        self.any(k, &["SELECT", "FROM", "VALUES"]) || self.transform_at(k)
    }

    // MAP and REDUCE are also functions, types and names.
    fn transform_at(&self, k: usize) -> bool {
        self.spec.transform
            && self.any(k, &["MAP", "REDUCE"])
            && (self.mark(k + 1, b'*')
                || self.kind(k + 1) == Some(Kind::Word)
                    && (self.mark(k + 2, b',')
                        || self.mark(k + 2, b'.')
                        || self.any(k + 2, &["USING", "ROW"])))
    }

    fn deeper(&mut self) -> Option<()> {
        self.depth += 1;
        if self.depth >= DEPTH {
            self.limited();
        }
        (self.depth < DEPTH).then_some(())
    }

    /// Read one level deeper. Any reader that can reach itself goes through
    /// this or calls `deeper`, so that no file exhausts the stack.
    fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        self.deeper()?;
        let found = read(self)?;
        self.depth -= 1;
        Some(found)
    }

    // Names

    /// (a, b.c) or, for all of them, (a INT, b TEXT).
    fn labels(&mut self) -> Option<()> {
        self.members(false)
    }

    // Names, each with a type or none of them. A type of the user's own looks
    // like a second name, so only some lists can have one.
    fn members(&mut self, custom: bool) -> Option<()> {
        self.punct(b'(')?;
        let mut typed = None;
        loop {
            self.label()?;
            while self.punct(b'.').is_some() {
                self.label()?;
            }
            let more = !self.mark(0, b',') && !self.mark(0, b')');
            (typed.unwrap_or(more) == more).then_some(())?;
            typed = Some(more);
            if more {
                // (age salary) lacks a comma.
                let known = self.any(0, expressions::TYPES) || self.kind(0) != Some(Kind::Word);
                (custom || known || self.mark(1, b'(') || self.mark(1, b'.')).then_some(())?;
                self.kind_of_value()?;
            }
            if self.punct(b',').is_none() {
                return self.punct(b')');
            }
        }
    }

    fn name(&mut self) -> Option<Name> {
        if self.any(0, RESERVED) {
            return None;
        }
        // TABLE TABLE a
        let doubled = self.any(0, &["TABLE", "VIEW"])
            && matches!(self.kind(1), Some(Kind::Word | Kind::Name))
            && !self.any(1, RESERVED)
            && !self.any(1, &["SET", "ADD", "RENAME", "DROP", "ALTER"])
            && !(self.is(1, "IF") && !self.is(2, "NOT"));
        (!doubled).then_some(())?;
        let first = self.tok(0)?;
        if self.spec.identifier_clause && self.is(0, "IDENTIFIER") && self.mark(1, b'(') {
            return self.identifier(first.start);
        }
        let (mut label, mut written) = (Vec::new(), Vec::new());
        let mut end;
        loop {
            let t = self.tok(0)?;
            let raw = String::from_utf8_lossy(self.bytes(t)).into_owned();
            self.skip(1);
            end = t.end;
            let named = match t.kind {
                Kind::Literal => self.spec.literal_names && raw.starts_with('"'),
                kind => kind == Kind::Name,
            };
            let digits = self.spec.digit_names && raw.contains(|c: char| c.is_alphabetic());
            match t.kind {
                _ if named => {
                    let quote = &raw[..1];
                    let mut text = raw[1..raw.len() - 1].to_owned();
                    if let Some((table, part)) = text.rsplit_once('$') {
                        let metadata = PARTS.iter().any(|p| part.eq_ignore_ascii_case(p));
                        if self.spec.metadata_tables && metadata && !table.is_empty() {
                            text.truncate(table.len());
                        }
                    }
                    if text.is_empty() {
                        return None;
                    }
                    // `a.b` is two names in BigQuery.
                    let split = if self.spec.quoted_paths { '.' } else { '\0' };
                    written.extend(
                        text.split(split)
                            .map(|part| format!("{quote}{part}{quote}")),
                    );
                    // A doubled quote stays, as in the names of other readers.
                    label.push(text);
                }
                Kind::Word | Kind::Number
                    if t.kind == Kind::Word || !written.is_empty() || digits =>
                {
                    let mut text = raw;
                    while self.spec.quoted_paths && written.is_empty() && self.mark(0, b'-') {
                        let (Some(dash), Some(next)) = (self.tok(0), self.tok(1)) else {
                            break;
                        };
                        if dash.start != end
                            || next.start != dash.end
                            || !matches!(next.kind, Kind::Word | Kind::Number)
                        {
                            break;
                        }
                        text.push('-');
                        text.push_str(&String::from_utf8_lossy(self.bytes(next)));
                        end = next.end;
                        self.skip(2);
                    }
                    written.push(text.clone());
                    label.push(text);
                }
                _ => return None,
            }
            if !self.mark(0, b'.') {
                break;
            }
            // a.(b.c) is a path into an extension.
            if self.mark(1, b'(') {
                break;
            }
            // Snowflake omits the schema in db..table.
            self.skip(1);
            if self.spec.flow {
                self.punct(b'.');
            }
            // `hr. AS SELECT 1` lost the rest of its name.
            let apart = self
                .tok(0)
                .is_some_and(|t| t.start > self.toks[self.i - 1].end);
            let word = self.tok(0).map_or(&b""[..], |t| self.bytes(t));
            let reserved = |w: &&str| word.eq_ignore_ascii_case(w.as_bytes());
            if apart && RESERVED.iter().any(reserved) {
                return None;
            }
        }
        Some(Name {
            at: first.start,
            end,
            label: label.join("."),
            key: self.folded(&written),
            written,
        })
    }

    fn folded(&self, written: &[String]) -> Vec<String> {
        let fold = |part: &String| {
            let name = names::Segment::parse(part);
            match self.spec.fold {
                Fold::Exact => name.text,
                Fold::Lower => name.text.to_lowercase(),
                Fold::Upper if name.quote == 0 => name.text.to_uppercase(),
                Fold::Upper => name.text,
            }
        };
        written.iter().map(fold).collect()
    }

    // BigQuery: ON t [AS] a UNNEST(a.b) [AS c] [WITH OFFSET [AS] d] (c)
    fn unnested(&mut self) -> Option<()> {
        let alias = |r: &mut Self| {
            let bare = matches!(r.kind(0), Some(Kind::Word | Kind::Name));
            if r.eat("AS") || bare && !r.any(0, &["UNNEST", "WITH"]) {
                r.name()?;
            }
            Some(())
        };
        alias(self)?;
        while self.eat("UNNEST") {
            self.raw()?;
            alias(self)?;
            if self.is(0, "WITH") && self.is(1, "OFFSET") {
                self.skip(2);
                alias(self)?;
            }
        }
        // The columns follow.
        self.mark(0, b'(').then_some(())
    }

    // IDENTIFIER('a.b') names a table. Any other expression in it names one
    // that is not known here, so it has no parts.
    fn identifier(&mut self, at: usize) -> Option<Name> {
        let fixed = self
            .tok(2)
            .filter(|t| t.kind == Kind::Literal && self.mark(3, b')'));
        self.skip(1);
        self.arguments()?;
        let mut end = self.toks[self.i - 1].end;
        let (mut label, mut written) = (String::new(), Vec::new());
        if let Some(t) = fixed {
            let name = String::from_utf8_lossy(&self.text[t.start + 1..t.end - 1]);
            written.extend(name.split('.').map(str::to_owned));
            let plain = written.iter().map(|p| names::Segment::parse(p).text);
            label = plain.collect::<Vec<_>>().join(".");
        }
        // IDENTIFIER('a').b
        if self.punct(b'.').is_some() {
            let rest = self.name()?;
            end = rest.end;
            if fixed.is_some() {
                label = format!("{label}.{}", rest.label);
                written.extend(rest.written);
            }
        }
        Some(Name {
            at,
            end,
            label,
            key: self.folded(&written),
            written,
        })
    }

    // t@branch, t@v5 and t@20240101 name a state of a table.
    fn branch(&mut self) {
        if self.mark(0, b'@') {
            self.skip(2);
        }
    }

    fn if_not_exists(&mut self) {
        if self.is(0, "IF") && self.is(1, "NOT") && self.is(2, "EXISTS") {
            self.skip(3);
        } else if self.is(0, "IF") && self.is(1, "EXISTS") {
            self.skip(2);
        }
    }

    // What a statement makes does not exist before.
    fn unless(&mut self) -> Option<()> {
        let other = self.is(0, "IF")
            && (self.any(1, &["EXISTS", "IF"]) || self.is(1, "NOT") && !self.is(2, "EXISTS"));
        (!other).then(|| self.if_not_exists())
    }

    fn hide(&mut self, start: usize, end: usize) {
        blank(&mut self.out.code[self.base + start..self.base + end]);
    }

    fn site(&mut self, name: &Name, kind: &'static str) {
        self.site_of(name, kind, None);
    }

    fn site_of(&mut self, name: &Name, kind: &'static str, alter: Option<Vec<String>>) {
        // A column list after the name must not read as a call.
        self.hide(name.at, name.end);
        let (mut key, mut table) = (name.key.as_slice(), name.written.as_slice());
        if self.spec.live_schema && key.len() > 1 && key[0] == "live" {
            (key, table) = (&key[1..], &table[1..]);
        }
        // Neither a variable nor a computed name is a known table.
        if key
            .first()
            .is_none_or(|t| t.is_empty() || t.starts_with('$') && !t.starts_with("${"))
        {
            return;
        }
        self.out.sites.push(Found {
            offset: self.base + name.at,
            table: table.to_vec(),
            kind,
            alter,
            bare: (key.len() == 1).then(|| key[0].clone()),
            literal: false,
        });
    }

    fn table(&mut self, kind: &'static str) -> Option<Name> {
        let name = self.name()?;
        self.site(&name, kind);
        Some(name)
    }

    // Expressions

    // Also FULL OUTER UNION ALL BY NAME.
    fn set_operator(&self) -> bool {
        let k = self.set_mode();
        self.any(k, &["UNION", "INTERSECT"])
            || self.any(k, &["EXCEPT", "MINUS"])
                && (self.any(
                    k + 1,
                    &[
                        "ALL",
                        "DISTINCT",
                        "SELECT",
                        "CORRESPONDING",
                        "TABLE",
                        "FROM",
                        "VALUES",
                    ],
                ) || self.mark(k + 1, b'(') && self.nested_query(k + 1))
    }

    fn set_mode(&self) -> usize {
        let mode = usize::from(self.any(0, &["LEFT", "FULL", "INNER", "RECURSIVE"]));
        mode + usize::from(mode > 0 && self.is(1, "OUTER"))
    }

    fn set_operation(&mut self) -> Option<()> {
        self.skip(self.set_mode() + 1);
        const MODES: &[&str] = &["ALL", "DISTINCT", "STRICT", "BY", "NAME", "CORRESPONDING"];
        while !self.after_same() && self.eat_any(MODES) {}
        if self.is(0, "ON") || self.mark(0, b'(') && self.after("BY") {
            self.eat("ON");
            self.raw()?;
        }
        Some(())
    }

    // EXPLAIN TEXT TEXT
    fn after_same(&self) -> bool {
        let previous = self.i.checked_sub(1).map(|p| self.bytes(self.toks[p]));
        let next = self.tok(0).map(|t| self.bytes(t));
        matches!((previous, next), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b))
    }

    fn after(&self, word: &str) -> bool {
        let previous = self.i.checked_sub(1).map(|p| self.toks[p]);
        previous.is_some_and(|t| self.bytes(t).eq_ignore_ascii_case(word.as_bytes()))
    }

    // |>, or | before an operator where the dialect allows it.
    fn pipes(&self) -> usize {
        const OPERATORS: &[&str] = &[
            "SELECT",
            "EXTEND",
            "WHERE",
            "AGGREGATE",
            "ORDER",
            "LIMIT",
            "JOIN",
            "UNION",
            "PIVOT",
            "UNPIVOT",
        ];
        if self.pair(0, b"|>") {
            2
        } else {
            usize::from(self.spec.live_schema && self.mark(0, b'|') && self.any(1, OPERATORS))
        }
    }

    fn clause(&self) -> bool {
        if self.any(0, &["WHERE", "HAVING"]) {
            return true;
        }
        if self.any(
            0,
            &["GROUP", "ORDER", "CLUSTER", "DISTRIBUTE", "SORT", "CONNECT"],
        ) {
            return self.any(1, &["BY", "SIBLINGS", "ALL"])
                || self.is(1, "AND") && self.is(2, "ORDER");
        }
        if self.is(0, "FROM") {
            // IS [NOT] DISTINCT FROM compares two values.
            let back = |n: usize, w: &str| {
                self.i
                    .checked_sub(n)
                    .and_then(|p| self.toks.get(p))
                    .is_some_and(|t| self.bytes(*t).eq_ignore_ascii_case(w.as_bytes()))
            };
            return !(back(1, "DISTINCT") && (back(2, "IS") || back(2, "NOT")));
        }
        self.any(0, &["QUALIFY", "LIMIT", "OFFSET", "INTO", "LATERAL"])
            || self.is(0, "FETCH")
                && (self.any(1, &["FIRST", "NEXT"])
                    || self.spec.flow && self.kind(1) == Some(Kind::Number))
            || self.is(0, "START") && self.is(1, "WITH")
            || self.is(0, "WINDOW") && self.is(2, "AS")
    }

    // f(TABLE t), f(input => TABLE(t)) and ML.PREDICT(MODEL m, TABLE t).
    fn table_argument(&mut self) -> Option<()> {
        self.skip(1);
        if self.failed(Way::Table) {
            return Some(());
        }
        let place = self.place();
        let open = self.punct(b'(').is_some();
        if let Some(name) = self.name() {
            let end = self.mark(0, b')') || !open && self.mark(0, b',');
            if end || !open && self.any(0, &["PARTITION", "ORDER", "WITH", "DISTRIBUTE"]) {
                self.site(&name, "sql_read");
                if open {
                    self.punct(b')')?;
                }
                return Some(());
            }
        }
        self.back(Way::Table, place);
        Some(())
    }

    // Queries

    fn query(&mut self) -> Option<()> {
        self.deeper()?;
        let (stops, scope) = (self.stops, self.local.len());
        self.stops = Stops {
            clauses: true,
            joins: false,
            ..stops
        };
        if self.is(0, "WITH") {
            self.with()?;
        }
        if self.any(0, &["INSERT", "UPDATE", "DELETE", "MERGE"]) {
            self.write()?;
        } else if self.pipes() == 0 {
            self.term()?;
        }
        if self.after(")") && self.is(0, "AS") && self.pair(2, b"|>") {
            self.skip(2);
        }
        loop {
            if self.set_operator() {
                self.set_operation()?;
                self.term()?;
            } else if self.pipes() > 0 {
                self.pipe()?;
            } else {
                break;
            }
        }
        self.leave(scope);
        self.stops = stops;
        self.depth -= 1;
        Some(())
    }

    fn with(&mut self) -> Option<()> {
        self.word("WITH")?;
        if self.is(0, "SESSION") && !self.is(1, "AS") {
            self.skip(1);
            let stops = self.stops;
            self.stops.words = &["WITH"];
            self.assignments()?;
            self.stops = stops;
            if !self.eat("WITH") {
                return Some(());
            }
        }
        if self.is(0, "FUNCTION") && !self.is(1, "AS") {
            while self.eat("FUNCTION") {
                self.inline_function()?;
            }
            if !self.eat("WITH") {
                return Some(());
            }
        }
        let recursive = self.eat("RECURSIVE") || self.spec.recursive;
        loop {
            let name = self.name()?;
            self.hide(name.at, name.end);
            if self.mark(0, b'(') && !self.nested_query(0) {
                self.labels()?;
            }
            if self.eat("MAX") {
                self.word("RECURSION")?;
                self.word("LEVEL")?;
                self.skip(1);
            }
            // Spark does not need AS.
            (self.eat("AS") || self.spec.transform).then_some(())?;
            self.eat("NOT");
            self.eat("MATERIALIZED");
            let key = name.key.join(".");
            if recursive {
                self.enter(key);
                self.paren_query()?;
            } else {
                self.paren_query()?;
                self.enter(key);
            }
            // WITH DEPTH AS d MAX 10
            if self.is(0, "WITH") && self.is(1, "DEPTH") {
                self.depth_column()?;
            }
            // Some dialects allow a comma after the last one.
            if self.punct(b',').is_none() {
                return Some(());
            }
            if self.is(0, "SELECT") || self.pipes() > 0 {
                return self.spec.trailing_commas.then_some(());
            }
        }
    }

    // WITH DEPTH [AS d] [BETWEEN 1 AND 9 | MAX 9]
    fn depth_column(&mut self) -> Option<()> {
        self.skip(2);
        if self.eat("AS") || !self.boundary() && !self.any(0, &["MAX", "BETWEEN"]) {
            self.label()?;
        }
        if self.eat("BETWEEN") {
            self.operand_only()?;
            self.word("AND")?;
            self.operand_only()?;
        } else if self.eat("MAX") {
            self.operand_only()?;
        }
        Some(())
    }

    // WITH FUNCTION f(a int) RETURNS int RETURN a + 1 SELECT f(1). Only this
    // query knows the function.
    fn inline_function(&mut self) -> Option<()> {
        const NEXT: &[&str] = &["FUNCTION", "WITH", "SELECT", "TABLE", "VALUES"];
        let name = self.name()?;
        self.hide(name.at, name.end);
        self.parameters()?;
        loop {
            if self.eat("RETURN") {
                let stops = self.stops;
                self.stops.words = NEXT;
                self.expr()?;
                self.stops = stops;
                return Some(());
            } else if self.any(0, &["BEGIN", "IF", "CASE", "WHILE", "LOOP", "REPEAT"]) {
                let inline = self.inline.replace(self.blocks + 1);
                let read = self.block();
                self.inline = inline;
                read?;
                break;
            } else if self.kind(0) == Some(Kind::Dollar) {
                self.skip(1);
                break;
            } else if self.eat("RETURNS") {
                self.kind_of_value()?;
            } else if self.done() {
                return None;
            } else {
                self.option()?;
            }
        }
        self.punct(b',');
        Some(())
    }

    fn paren_query(&mut self) -> Option<()> {
        self.deeper()?;
        self.punct(b'(')?;
        let stops = std::mem::replace(&mut self.stops, NONE);
        self.query()?;
        self.stops = stops;
        self.depth -= 1;
        self.punct(b')')
    }

    fn term(&mut self) -> Option<()> {
        let (aliases, sites) = (self.aliases.len(), self.out.sites.len());
        if self.mark(0, b'(') {
            self.paren_query()?;
        } else if self.is(0, "SELECT") || self.transform_at(0) {
            let start = self.i;
            self.select()?;
            if std::mem::take(&mut self.doubt) && !self.any(0, &["FROM", "INTO"]) {
                // SELECT a FRMO or SELECT COUNT(*) t WHERE b
                let bare = self.i == start + 3 && self.kind(1 - 1) != Some(Kind::Mark);
                let clause = self.any(0, &["WHERE", "GROUP", "ORDER", "HAVING"]);
                (!(bare && self.toks[start + 1].kind == Kind::Word || clause)).then_some(())?;
            }
        } else if self.eat("FROM") {
            self.from()?;
            // FROM t INSERT ... SELECT ... INSERT ... SELECT ...
            let stops = self.stops;
            if self.is(0, "INSERT") {
                self.stops.words = &["INSERT"];
            }
            let bodies = self.any(0, &["INSERT", "SELECT"]) || self.transform_at(0);
            let from_first =
                bodies || self.spec.transform || self.spec.quoted_paths || self.spec.flow;
            (from_first && (bodies || !self.clause())).then_some(())?;
            while self.any(0, &["INSERT", "SELECT"]) || self.transform_at(0) {
                if self.is(0, "INSERT") {
                    self.insert_target()?;
                }
                self.select()?;
                self.clauses()?;
            }
            self.stops = stops;
        } else if self.eat("VALUES") {
            self.list(List::Select)?;
            // VALUES (1, 2) AS t (a, b), but not VALUES (1) (2)
            let digits = self
                .tok(1)
                .is_some_and(|t| self.bytes(t)[0].is_ascii_digit());
            if self.mark(0, b'(') && !digits {
                self.labels()?;
            }
        } else if self.eat("TABLE") {
            if self.spec.quoted_paths && self.kind(0) == Some(Kind::Literal) {
                // GoogleSQL: TABLE 'a.csv'
                self.skip(1);
            } else {
                self.table("sql_read")?;
            }
            self.branch();
        } else {
            return None;
        }
        self.clauses()?;
        self.correlated(sites, aliases);
        self.aliases.truncate(aliases);
        Some(())
    }

    // FROM t, t.items reads a column of t.
    fn correlated(&mut self, sites: usize, aliases: usize) {
        if !self.spec.correlated_paths {
            return;
        }
        let aliases: HashSet<&String> = self.aliases[aliases..].iter().collect();
        if aliases.is_empty() {
            return;
        }
        let mut found = self.out.sites.split_off(sites);
        visit(found.len());
        found.retain(|s| s.table.len() < 2 || !aliases.contains(&s.table[0]));
        self.out.sites.append(&mut found);
    }

    fn select(&mut self) -> Option<()> {
        self.skip(1);
        // SELECT WITH DIFFERENTIAL_PRIVACY OPTIONS (...) a
        if self.is(0, "WITH") && self.kind(1) == Some(Kind::Word) {
            self.skip(2);
            if self.eat("OPTIONS") {
                self.raw()?;
            }
        }
        // SELECT INTO a, b x, y FROM t sets variables.
        if self.spec.select_into && self.eat("INTO") {
            self.name()?;
            while self.punct(b',').is_some() {
                self.name()?;
            }
        }
        while self.any(0, &["DISTINCT", "ALL"]) && !self.mark(1, b',') {
            self.skip(1);
        }
        if self.is(0, "AS") && (self.any(1, &["STRUCT", "VALUE"]) || self.spec.quoted_paths) {
            // BigQuery: SELECT AS a.b, the name of a message type
            self.skip(1);
            self.name()?;
        }
        if self.is(0, "TOP") && self.kind(1) == Some(Kind::Number) {
            self.skip(2);
        } else if self.spec.procedural && self.is(0, "TOP") && !self.boundary_at(2) {
            self.skip(1);
            self.operand_only()?;
        }
        self.starts = self.i;
        let script = self.is(0, "TRANSFORM")
            && self
                .close(1)
                .is_some_and(|k| self.any(k + 1, &["USING", "ROW", "RECORDWRITER"]));
        if self.spec.transform && (script || self.after("MAP") || self.after("REDUCE")) {
            return self.transform();
        }
        self.list(List::Select)?;
        // Redshift: SELECT * EXCLUDE (a) or SELECT *, 1 AS b EXCLUDE a
        if self.spec.select_into && self.eat("EXCLUDE") {
            if self.mark(0, b'(') {
                self.labels()?;
            } else {
                self.label()?;
            }
        }
        Some(())
    }

    // TRANSFORM (a) ROW FORMAT ... USING 'script' AS (b INT) ROW FORMAT ...
    fn transform(&mut self) -> Option<()> {
        self.list(List::Plain)?;
        let script = self.toks[self.i..]
            .iter()
            .take_while(|t| self.bytes(**t) != b";")
            .any(|t| self.bytes(*t).eq_ignore_ascii_case(b"USING"));
        script.then_some(())?;
        while !self.done() && !self.mark(0, b')') && !self.clause() {
            if self.is(0, "INSERT") || self.set_operator() || self.transform_at(0) {
                break;
            }
            if self.eat("AS") && !self.mark(0, b'(') {
                self.list(List::Select)?;
            } else {
                self.option()?;
            }
        }
        // WITH lacks SERDEPROPERTIES.
        (!self.after("WITH")).then_some(())
    }

    fn clauses(&mut self) -> Option<()> {
        // SELECT a BULK COLLECT INTO b and SELECT a INTO b FROM c
        if self.spec.procedural && self.is(0, "BULK") && self.is(1, "COLLECT") {
            self.skip(2);
        }
        let first = self.i;
        while self.clause() || self.is(0, "FOR") && self.any(1, &["READ", "UPDATE"]) {
            if self.is(0, "FROM") {
                (self.i == first || self.created.is_some()).then_some(())?;
                self.skip(1);
                self.from()?;
            } else if self.is(0, "LATERAL") {
                self.lateral()?;
            } else if self.eat("FOR") {
                while self.eat_any(&["READ", "UPDATE", "ONLY"]) {}
            } else if self.is(0, "INTO") && self.spec.select_into && !self.routine {
                self.skip(1);
                self.eat_any(&["TEMP", "TEMPORARY"]);
                self.eat("TABLE");
                self.created = Some(self.name()?);
            } else if self.eat("INTO") {
                // Variables, as in INTO :a, :b
                self.eat("STRICT");
                self.list(List::Plain)?;
                if self.eat("FROM") {
                    self.from()?;
                }
            } else {
                self.clause_body()?;
            }
        }
        // Db2: WITH UR USE AND KEEP SHARE LOCKS
        if self.spec.procedural && self.is(0, "WITH") && self.any(1, &["RR", "RS", "CS", "UR"]) {
            self.skip(2);
            if self.eat("USE") {
                self.word("AND")?;
                self.word("KEEP")?;
                self.skip(1);
                self.word("LOCKS")?;
            }
        }
        Some(())
    }

    fn clause_body(&mut self) -> Option<()> {
        if self.eat_any(&["WHERE", "HAVING", "QUALIFY"]) {
            return self.expr();
        }
        if self.eat("GROUP") {
            // GROUP AND ORDER BY is an operator after |>.
            if self.eat("AND") {
                self.word("ORDER")?;
            }
            if self.eat("ALL") {
                return Some(());
            }
            self.word("BY")?;
            if self.any(0, &["ALL", "DISTINCT", "AUTO"]) {
                let all = !self.is(0, "DISTINCT");
                self.skip(1);
                if all && (self.ended() || self.mark(0, b')') || self.boundary()) {
                    return Some(());
                }
            }
            loop {
                if self.is(0, "GROUPING") && self.is(1, "SETS") {
                    self.skip(1);
                }
                self.expr()?;
                self.eat_any(&["ASC", "DESC"]);
                if self.eat("AS") || self.in_pipe && !self.boundary() {
                    self.label()?;
                    self.eat_any(&["ASC", "DESC"]);
                }
                if self.eat("NULLS") {
                    self.eat_any(&["FIRST", "LAST"]).then_some(())?;
                }
                if self.punct(b',').is_none() {
                    break;
                }
            }
            if self.is(0, "GROUPING") && self.is(1, "SETS") {
                self.skip(2);
                self.grouped()?;
            }
            if self.is(0, "WITH") && self.any(1, &["ROLLUP", "CUBE", "TOTALS"]) {
                self.skip(2);
            }
            return Some(());
        }
        if self.eat_any(&["ORDER", "CLUSTER", "DISTRIBUTE", "SORT"]) {
            self.eat("SIBLINGS");
            if self.eat("ALL") {
                return Some(());
            }
            self.word("BY")?;
            self.list(List::Order)?;
            return Some(());
        }
        if self.eat("START") {
            self.word("WITH")?;
            return self.expr();
        }
        if self.eat("CONNECT") {
            self.word("BY")?;
            self.eat("NOCYCLE");
            return self.expr();
        }
        if self.eat("WINDOW") {
            loop {
                self.label()?;
                self.word("AS")?;
                if self.mark(0, b'(') {
                    self.window()?;
                } else {
                    self.label()?;
                }
                if self.punct(b',').is_none() {
                    return Some(());
                }
            }
        }
        if self.eat("FETCH") {
            self.eat_any(&["FIRST", "NEXT"]);
            if !self.any(0, &["ROW", "ROWS"]) {
                self.expr()?;
            }
            self.eat_any(&["ROW", "ROWS"]);
            if self.eat("WITH") {
                return self.word("TIES");
            }
            self.eat("ONLY");
            return Some(());
        }
        // LIMIT 5, LIMIT ALL, LIMIT 2, 5 and OFFSET 5 ROWS
        self.eat_any(&["LIMIT", "OFFSET"]).then_some(())?;
        if !self.eat("ALL") {
            self.expr()?;
            if self.spec.transform && self.punct(b',').is_some() {
                self.expr()?;
            }
            self.eat_any(&["ROW", "ROWS"]);
        }
        Some(())
    }

    fn pipe(&mut self) -> Option<()> {
        self.skip(self.pipes());
        if self.set_operator() {
            self.set_operation()?;
            if self.is(0, "WITH") && self.is(1, "DEPTH") {
                self.depth_column()?;
            }
            loop {
                if self.eat("TABLE") {
                    self.table("sql_read")?;
                } else if self.mark(0, b'(') && (self.pair(1, b"|>") || self.mark(1, b')')) {
                    self.subpipeline()?;
                } else {
                    self.paren_query()?;
                }
                let more = self.mark(1, b'(') || self.is(1, "TABLE");
                if !more || self.punct(b',').is_none() {
                    break;
                }
            }
            if self.eat("AS") || !self.boundary() {
                self.name()?;
            }
            return Some(());
        }
        if self.any(0, JOINS) {
            return self.joins(0);
        }
        if self.any(0, &["FORK", "TEE", "LOG"]) {
            self.skip(1);
            if self.eat("OPTIONS") {
                self.raw()?;
            }
            while self.mark(0, b'(') {
                self.subpipeline()?;
                self.punct(b',');
            }
            return Some(());
        }
        if self.is(0, "WITH") {
            return self.with();
        }
        let stops = std::mem::replace(&mut self.stops, CLAUSES);
        let piped = std::mem::replace(&mut self.in_pipe, true);
        self.operator_of_pipe()?;
        self.stops = stops;
        self.in_pipe = piped;
        Some(())
    }

    fn operator_of_pipe(&mut self) -> Option<()> {
        if self.eat("IF") {
            loop {
                if self.eat("OPTIONS") {
                    self.raw()?;
                }
                self.expr()?;
                self.word("THEN")?;
                self.subpipeline()?;
                if !self.eat("ELSEIF") {
                    break;
                }
            }
            if self.eat("ELSE") {
                self.subpipeline()?;
            }
        } else if self.is(0, "INSERT") {
            self.insert_target()?;
            while !self.done() && !self.mark(0, b')') && self.pipes() == 0 {
                self.option()?;
            }
        } else if self.is(0, "CREATE") {
            self.skip(1);
            while !self.eat("TABLE") {
                self.any(0, self.spec.modifiers)
                    .then_some(())
                    .or_else(|| self.any(0, &["OR", "REPLACE"]).then_some(()))?;
                self.skip(1);
            }
            self.if_not_exists();
            self.created = Some(self.name()?);
            while !self.done() && !self.mark(0, b')') && self.pipes() == 0 {
                self.option()?;
            }
        } else if self.is(0, "SELECT") {
            self.select()?;
            self.clauses()?;
        } else if self.clause() {
            self.clauses()?;
        } else if self.eat("AS") {
            self.label()?;
        } else if self.eat_any(&["DISTINCT", "FINISH"]) {
        } else if self.any(0, &["EXTEND", "AGGREGATE", "WINDOW"]) {
            self.skip(1);
            if self.eat("WITH") {
                self.label()?;
                if self.eat("OPTIONS") {
                    self.raw()?;
                }
            }
            if !self.is(0, "GROUP") {
                loop {
                    self.expr()?;
                    if !self.any(0, &["ASC", "DESC"]) {
                        self.alias()?;
                    }
                    self.eat_any(&["ASC", "DESC"]);
                    if self.eat("NULLS") {
                        self.eat_any(&["FIRST", "LAST"]).then_some(())?;
                    }
                    if self.punct(b',').is_none() || self.is(0, "GROUP") {
                        break;
                    }
                    if self.pipes() > 0 || self.done() || self.mark(0, b')') {
                        break;
                    }
                }
            }
            self.clauses()?;
        } else if self.eat("SET") || self.spec.transform && self.eat("EVAL") {
            self.assignments()?;
        } else if self.any(0, &["DROP", "RENAME"]) {
            let drop = self.eat("DROP");
            self.eat("RENAME");
            loop {
                self.label()?;
                if !drop {
                    self.eat("AS");
                    self.label()?;
                }
                if self.punct(b',').is_none() || self.pipes() > 0 {
                    break;
                }
            }
        } else if self.eat("CALL") {
            self.name()?;
            self.arguments()?;
            if self.eat("AS") || !self.boundary() {
                self.label()?;
            }
        } else if self.eat("ASSERT") {
            self.list(List::Plain)?;
        } else if self.any(
            0,
            &[
                "TABLESAMPLE",
                "PIVOT",
                "UNPIVOT",
                "MATCH_RECOGNIZE",
                "GAP",
                "BIN",
            ],
        ) {
            self.decorations(None)?;
        } else if self.eat("DESCRIBE") {
        } else {
            // EXPORT DATA, STATIC_DESCRIBE, MATCH and further ones
            self.any(0, &["EXPORT", "STATIC_DESCRIBE", "TUMBLE"])
                .then_some(())?;
            self.skip(1);
            while !self.done() && !self.mark(0, b')') && self.pipes() == 0 {
                self.option()?;
            }
        }
        Some(())
    }

    // (|> WHERE a |> SELECT b)
    fn subpipeline(&mut self) -> Option<()> {
        self.deeper()?;
        self.punct(b'(')?;
        while self.pipes() > 0 {
            self.pipe()?;
        }
        self.depth -= 1;
        self.punct(b')')
    }

    // The FROM clause

    fn from(&mut self) -> Option<()> {
        // Hive: FROM UNIQUEJOIN PRESERVE a (a.key), b (b.key)
        if self.is(0, "UNIQUEJOIN") && self.any(1, &["PRESERVE"])
            || self.is(0, "UNIQUEJOIN") && self.kind(1) == Some(Kind::Word) && self.spec.transform
        {
            self.skip(1);
            loop {
                self.eat("PRESERVE");
                self.table("sql_read")?;
                if !self.mark(0, b'(') {
                    self.eat("AS");
                    self.name()?;
                }
                self.raw()?;
                if self.punct(b',').is_none() {
                    return Some(());
                }
            }
        }
        self.item()?;
        self.joins(0)
    }

    // HASH JOIN and LOOKUP JOIN
    fn join_at(&self) -> bool {
        !self.set_operator() && self.any(0, JOINS)
            || self.any(0, &["HASH", "LOOKUP", "DIRECTED"]) && self.is(1, "JOIN")
    }

    // JOIN t APPROX NEAREST 5 BY DISTANCE a - b
    fn nearest_at(&self) -> bool {
        self.any(0, &["APPROX", "EXACT"]) && self.is(1, "NEAREST")
    }

    // The joins after an item. Each condition belongs to one of them, and
    // `open` of them wait for theirs.
    fn joins(&mut self, mut open: usize) -> Option<()> {
        let stops = self.stops;
        self.stops.joins = true;
        self.stops.clauses = true;
        loop {
            if self.mark(0, b',') {
                self.skip(1);
                if self.is(0, "LATERAL") {
                    self.lateral()?;
                } else {
                    // Redshift and Hive take FROM a, b ON c.
                    self.item()?;
                    open += 1;
                }
            } else if self.is(0, "LATERAL") {
                self.lateral()?;
            } else if self.nearest_at() {
                self.skip(2);
                if !self.is(0, "BY") {
                    self.expr()?;
                }
                self.word("BY")?;
                self.eat_any(&["DISTANCE", "SIMILARITY"]).then_some(())?;
                self.expr()?;
            } else if self.join_at() {
                while !self.eat("JOIN") {
                    if !self.any(0, JOINS)
                        && !self.any(0, &["OUTER", "DIRECTED", "ANY", "HASH", "LOOKUP"])
                    {
                        return None;
                    }
                    self.skip(1);
                }
                self.item()?;
                open += 1;
            } else if self.is(0, "ON") {
                open = open.checked_sub(1)?;
                self.skip(1);
                self.expr()?;
            } else if self.spec.transform
                && self.any(0, &["PIVOT", "UNPIVOT"])
                && (self.mark(1, b'(') || self.is(2, "NULLS"))
            {
                // Databricks: a JOIN b ON c PIVOT (...)
                self.decorations(None)?;
            } else if self.is(0, "USING") {
                open = open.checked_sub(1)?;
                self.skip(1);
                self.labels()?;
                if self.eat("AS") {
                    self.label()?;
                }
            } else if self.eat("MATCH_CONDITION") {
                self.grouped()?;
            } else {
                break;
            }
        }
        self.stops = stops;
        Some(())
    }

    // LATERAL VIEW f(x) t AS a, b, or else a FROM item.
    fn lateral(&mut self) -> Option<()> {
        if !self.is(1, "VIEW") {
            return self.item();
        }
        self.skip(2);
        self.eat("OUTER");
        self.name()?;
        self.arguments()?;
        if !self.is(0, "AS") && !self.boundary() {
            self.name()?;
        }
        if self.eat("AS") || !self.boundary() {
            self.name()?;
            while self.mark(0, b',') && self.kind(1) != Some(Kind::Mark) && !self.is(1, "LATERAL") {
                self.skip(1);
                self.name()?;
            }
        }
        Some(())
    }

    // Whether the FROM item ends here, so that no alias follows.
    fn boundary_at(&self, k: usize) -> bool {
        self.tok(k).is_none_or(|t| {
            t.kind == Kind::Mark && !b"([{@:?*+-$".contains(&self.text[t.start])
                || self.any(k, RESERVED) && !self.any(k, &["NOT", "CASE"])
        })
    }

    fn boundary(&self) -> bool {
        const OTHER: &[&str] = &[
            "SET",
            "USING",
            "VALUES",
            "INSERT",
            "SELECT",
            "WHEN",
            "REPLACE",
            "WITH",
            "PIVOT",
            "UNPIVOT",
            "LATERAL",
            "ON",
            "THEN",
            "TABLE",
            "MATCH_CONDITION",
            "MATCH_RECOGNIZE",
            "TABLESAMPLE",
            "ASSERT_ROWS_MODIFIED",
            "RETURNING",
        ];
        let quoted = self.spec.literal_names
            && self
                .tok(0)
                .is_some_and(|t| t.kind == Kind::Literal && self.text[t.start] == b'"');
        !(quoted || matches!(self.kind(0), Some(Kind::Word | Kind::Name)))
            || self.clause()
            || self.set_operator()
            || self.any(0, RESERVED)
            || self.join_at()
            || self.nearest_at()
            || self.transform_at(0)
            || self.is(0, "FOR") && self.any(1, &["READ", "UPDATE"])
            || self.any(0, OTHER)
            || self.any(0, self.stops.words)
    }

    fn item(&mut self) -> Option<()> {
        self.eat("LATERAL");
        let mut name = None;
        if self.mark(0, b'(') {
            self.deeper()?;
            self.skip(1);
            let stops = std::mem::replace(&mut self.stops, NONE);
            if self.query_at(0)
                || self.any(0, &["FROM", "VALUES"])
                || self.is(0, "TABLE") && self.kind(1) != Some(Kind::Mark)
                || self.transform_at(0)
            {
                self.query()?;
            } else if self.spec.live_schema && self.any(0, &["DESC", "DESCRIBE"]) {
                // (DESCRIBE HISTORY t)
                self.skip(1);
                while !self.mark(0, b')') {
                    self.option()?;
                }
            } else {
                self.stops.clauses = true;
                self.from()?;
                // The item was the first operand of a set operation.
                while self.set_operator() {
                    self.set_operation()?;
                    self.term()?;
                }
                (!self.is(0, "FROM")).then_some(())?;
                self.clauses()?;
            }
            self.stops = stops;
            self.punct(b')')?;
            self.depth -= 1;
        } else if self.mark(0, b'@') {
            self.stage();
            if self.mark(0, b'(') {
                self.raw()?;
            }
        } else if self.kind(0) == Some(Kind::Literal)
            && !(self.spec.literal_names && self.text[self.toks[self.i].start] == b'"')
        {
            // FROM 'a.csv', but not FROM (('a'), ('b'))
            (!(self.after("(") && self.mark(1, b')'))).then_some(())?;
            while self.kind(0) == Some(Kind::Literal) {
                self.skip(1);
            }
        } else if self.spec.quoted_paths && self.is(0, "GROUP") && self.is(1, "ROWS") {
            // The rows of the group around this query
            self.skip(2);
        } else if self.eat("VALUES") {
            self.values()?;
        } else if self.is(0, "STREAM") && self.mark(1, b'(') {
            self.skip(1);
            self.table_argument_or_call()?;
        } else {
            if self.is(0, "STREAM") && self.kind(1) == Some(Kind::Word) && !self.is(1, "AS") {
                self.skip(1);
            }
            // Redshift: UNPIVOT t.a AS v AT k
            let unpivot =
                self.spec.select_into && self.is(0, "UNPIVOT") && self.kind(1) == Some(Kind::Word);
            self.skip(usize::from(unpivot));
            let array = self.is(0, "ARRAY") && self.mark(1, b'[');
            (!array).then_some(())?;
            let found = self.name()?;
            if self.mark(0, b'(') && found.label.eq_ignore_ascii_case("semantic_view") {
                // SEMANTIC_VIEW(v DIMENSIONS a.b METRICS a.c WHERE a.d > 1)
                self.skip(1);
                self.table("sql_read")?;
                let stops = self.stops;
                self.stops.words = &["DIMENSIONS", "METRICS", "FACTS"];
                while !self.mark(0, b')') {
                    self.eat_any(&["DIMENSIONS", "METRICS", "FACTS", "WHERE"])
                        .then_some(())?;
                    self.list(List::Select)?;
                }
                self.stops = stops;
                self.skip(1);
            } else if self.mark(0, b'(') && found.label.eq_ignore_ascii_case("graph_table") {
                self.balanced()?;
            } else if self.spec.transform && self.mark(0, b'(') && self.is(1, "ON") {
                self.partitioned_function()?;
            } else if self.mark(0, b'(') {
                const CALLS: &[&str] = &["TABLE", "UNNEST", "JSON_TABLE", "NEAREST", "LATERAL"];
                let call = |w: &&str| found.label.eq_ignore_ascii_case(w);
                // Hive: FROM t ('a' = 'b') sets properties of the table.
                let properties = self.spec.transform
                    && self.kind(1) == Some(Kind::Literal)
                    && self.mark(2, b'=');
                let calls = self.spec.table_calls || CALLS.iter().any(call);
                (calls || properties).then_some(())?;
                if properties {
                    self.site(&found, "sql_read");
                }
                self.arguments()?;
            } else if unpivot || self.mark(0, b'[') {
                // A path into a column of another item.
                while self.mark(0, b'[') || self.mark(0, b'.') {
                    if self.punct(b'.').is_some() {
                        self.name()?;
                        continue;
                    }
                    self.subscript()?;
                }
            } else {
                self.branch();
                self.site(&found, "sql_read");
                name = Some(found);
            }
        }
        self.decorations(name)
    }

    // Parentheses around text that is not SQL, where a semicolon ends nothing.
    fn balanced(&mut self) -> Option<()> {
        if !self.mark(0, b'(') {
            let t = self.tok(0)?;
            (t.kind != Kind::Broken && !self.mark(0, b')')).then_some(())?;
            self.skip(1);
            return Some(());
        }
        if self.pairs.is_empty() {
            self.pairs = pairs(self.text, &self.toks);
        }
        let end = self.pairs[self.i];
        (end > 0).then(|| self.i = end + 1)
    }

    fn table_argument_or_call(&mut self) -> Option<()> {
        if !self.failed(Way::Stream) {
            let place = self.place();
            self.skip(1);
            if let Some(name) = self.name() {
                if self.punct(b')').is_some() {
                    self.site(&name, "sql_read");
                    return Some(());
                }
            }
            self.back(Way::Stream, place);
        }
        self.arguments()
    }

    fn values(&mut self) -> Option<()> {
        // VALUES ROW (1, 2), (3, 4), struct(1, 2) or Spark's VALUES 1, 2
        loop {
            self.expr()?;
            let more = self.mark(1, b'(')
                || self.mark(2, b'(')
                || matches!(self.kind(1), Some(Kind::Literal | Kind::Number));
            if !more || self.punct(b',').is_none() {
                return Some(());
            }
        }
    }

    // @db.schema.stage/path/file.csv has no spaces.
    fn stage(&mut self) {
        while let Some(t) = self.tok(0) {
            self.skip(1);
            let next = self.tok(0);
            if next.is_none_or(|n| {
                n.start != t.end || matches!(self.text[n.start], b'(' | b')' | b';' | b',')
            }) {
                break;
            }
        }
    }

    // What can follow a table: time travel, samples, pivots and an alias.
    fn decorations(&mut self, name: Option<Name>) -> Option<()> {
        let mut alias = None;
        loop {
            const STATES: &[&str] = &[
                "SYSTEM",
                "SYSTEM_TIME",
                "SYSTEM_VERSION",
                "TIMESTAMP",
                "VERSION",
            ];
            let at = usize::from(self.is(0, "FOR"));
            if self.any(at, STATES) && self.any(at + 1, &["AS", "TIME", "BEFORE"]) {
                self.skip(at + 1);
                // FOR SYSTEM_TIME AS OF, FOR SYSTEM TIME AS OF, TIMESTAMP BEFORE
                self.eat("TIME");
                if !self.eat("BEFORE") {
                    self.word("AS")?;
                    self.word("OF")?;
                }
                self.travel()?;
            } else if self.is(0, "CHANGES") && self.is(1, "FROM") && self.any(2, STATES) {
                self.skip(1);
                while self.eat_any(&["FROM", "TO"]) {
                    self.skip(1);
                    self.travel()?;
                    self.eat_any(&["INCLUSIVE", "EXCLUSIVE"]);
                }
            } else if self.is(0, "WATERMARK") && !self.mark(1, b'(') && self.spec.live_schema {
                self.skip(1);
                self.expr()?;
                if self.eat("AS") {
                    self.label()?;
                }
                self.word("DELAY")?;
                self.word("OF")?;
                self.travel()?;
            } else if self.is(0, "IDENTIFIED") && self.is(1, "BY") {
                self.skip(2);
                self.name()?;
            } else if self.is(0, "BIN") && self.is(1, "BY")
                || self.is(0, "GAP") && self.is(1, "FILL")
            {
                self.skip(2);
                self.raw()?;
            } else if self.is(0, "AT") && self.spec.select_into && self.kind(1) == Some(Kind::Word)
            {
                self.skip(2);
            } else if self.any(
                0,
                &[
                    "AT",
                    "BEFORE",
                    "END",
                    "CHANGES",
                    "SEED",
                    "REPEATABLE",
                    "PARTITION",
                    "WITH",
                    "PIVOT",
                    "UNPIVOT",
                ],
            ) && self.mark(1, b'(')
            {
                self.skip(1);
                self.raw()?;
            } else if self.is(0, "MATCH_RECOGNIZE") && self.mark(1, b'(') {
                self.skip(2);
                self.rows_pattern()?;
            } else if self.is(0, "UNPIVOT") && self.is(2, "NULLS") {
                self.skip(3);
                self.raw()?;
            } else if self.any(0, &["TABLESAMPLE", "SAMPLE"])
                && (self.mark(1, b'(') || self.mark(2, b'('))
            {
                self.skip(if self.mark(1, b'(') { 1 } else { 2 });
                self.raw()?;
            } else if self.is(0, "WITH") && self.is(1, "ORDINALITY") {
                self.skip(2);
            } else if self.is(0, "WITH") && self.any(1, &["OFFSET", "WEIGHT"]) {
                self.skip(2);
                if self.eat("AS") || !self.boundary() {
                    self.name()?;
                }
            } else if self.is(0, "AS") || alias.is_none() && !self.boundary() {
                self.eat("AS");
                let at = self.i;
                let named = self.name()?;
                (alias.is_none() && self.i == at + 1).then_some(())?;
                alias = Some(named.key.join("."));
                if self.mark(0, b'(') {
                    self.labels()?;
                }
            } else {
                break;
            }
        }
        // Without an alias a table goes by its own last name.
        let implicit = name.and_then(|n| {
            let last = n.key.last().cloned();
            last.filter(|l| n.key.len() == 1 || *l != n.key[0])
        });
        self.aliases.extend(alias.or(implicit));
        Some(())
    }

    // PARTITION BY a ORDER BY b MEASURES c AS d PATTERN (e+) DEFINE e AS f > 1)
    fn rows_pattern(&mut self) -> Option<()> {
        let stops = std::mem::replace(&mut self.stops, NONE);
        const WORDS: &[&str] = &[
            "ONE",
            "ALL",
            "ROW",
            "ROWS",
            "PER",
            "MATCH",
            "MATCHES",
            "AFTER",
            "SKIP",
            "TO",
            "PAST",
            "LAST",
            "FIRST",
            "NEXT",
            "SHOW",
            "OMIT",
            "EMPTY",
            "WITH",
            "UNMATCHED",
            "INITIAL",
            "SEEK",
        ];
        while !self.mark(0, b')') {
            if self.any(0, &["PARTITION", "ORDER"]) {
                self.skip(1);
                self.word("BY")?;
                self.list(List::Order)?;
            } else if self.eat("MEASURES") {
                self.list(List::Select)?;
            } else if self.eat("PATTERN") {
                self.balanced()?;
            } else if self.any(0, &["DEFINE", "SUBSET"]) {
                let define = self.eat("DEFINE");
                self.eat("SUBSET");
                loop {
                    self.label()?;
                    if define {
                        self.word("AS")?;
                    } else {
                        self.punct(b'=')?;
                    }
                    self.expr()?;
                    if self.punct(b',').is_none() {
                        break;
                    }
                }
            } else if !self.eat_any(WORDS) {
                // SKIP TO LAST a
                self.any(0, &["DEFINE"]).then_some(()).or_else(|| {
                    let skip = self.after("TO") || self.after("LAST") || self.after("FIRST");
                    skip.then_some(())
                })?;
                self.label()?;
            }
        }
        self.stops = stops;
        self.punct(b')')
    }

    fn travel(&mut self) -> Option<()> {
        let stops = self.stops;
        self.stops = Stops {
            clauses: true,
            joins: true,
            words: &["TO", "INCLUSIVE", "EXCLUSIVE"],
        };
        self.expr()?;
        self.stops = stops;
        Some(())
    }

    // Statements that write

    fn write(&mut self) -> Option<()> {
        if self.is(0, "INSERT") {
            self.insert()
        } else if self.eat("UPDATE") {
            self.target()?;
            self.subscripts()?;
            self.nested_path()?;
            self.branch();
            self.decorations(None)?;
            if self.spec.procedural && self.eat("FROM") {
                // Teradata: UPDATE a FROM b SET ...
                self.item()?;
            }
            self.word("SET")?;
            self.stops = CLAUSES;
            self.assignments()?;
            self.clauses()?;
            if self.spec.procedural && self.is(0, "ELSE") && self.is(1, "INSERT") {
                self.skip(1);
                return self.insert();
            }
            self.returning()
        } else if self.eat("DELETE") {
            // Only some dialects can leave it out.
            let short = self.spec.quoted_paths || self.spec.select_into || self.spec.procedural;
            (self.eat("FROM") || short).then_some(())?;
            self.table("sql_write")?;
            self.nested_path()?;
            self.branch();
            self.decorations(None)?;
            if self.spec.procedural && self.eat("ALL") {
                return Some(());
            }
            if self.eat("USING") {
                self.from()?;
            }
            self.stops = CLAUSES;
            self.clauses()?;
            self.returning()
        } else {
            self.merge()
        }
    }

    // ASSERT_ROWS_MODIFIED 1 THEN RETURN a and RETURNING a
    fn returning(&mut self) -> Option<()> {
        if self.eat("ASSERT_ROWS_MODIFIED") {
            self.expr()?;
        }
        if self.eat("THEN") {
            self.word("RETURN")?;
            if self.eat("WITH") {
                self.word("ACTION")?;
                if self.eat("AS") {
                    self.label()?;
                }
            }
            return self.list(List::Select);
        }
        if self.eat("RETURNING") {
            return self.list(List::Select);
        }
        Some(())
    }

    fn schema_evolution(&mut self) {
        if self.is(0, "WITH") && self.is(1, "SCHEMA") {
            self.skip(3);
        }
    }

    fn insert_target(&mut self) -> Option<()> {
        self.word("INSERT")?;
        self.schema_evolution();
        if self.eat("OR") {
            self.eat_any(&["IGNORE", "REPLACE", "UPDATE"])
                .then_some(())?;
        }
        self.eat("ONCE");
        let start = self.i;
        self.eat("OVERWRITE");
        // INTO ONCE t BY NAME, but INTO once BY NAME
        let flow = self.eat("INTO") && self.spec.live_schema;
        if flow && !self.boundary_at(1) && !self.is(1, "BY") {
            self.eat("ONCE");
        }
        // BigQuery: INSERT t (a) VALUES (1)
        (self.i > start || self.spec.quoted_paths).then_some(())?;
        // INSERT OVERWRITE tabel t
        let bare = self.after("OVERWRITE") && !self.is(0, "TABLE");
        let place = self.any(0, &["LOCAL", "DIRECTORY"]);
        (!bare || place || !self.spec.procedural).then_some(())?;
        self.eat("TABLE");
        self.eat("LOCAL");
        if self.eat("DIRECTORY") {
            while !self.nested_query(0) && !self.is(0, "TABLE") {
                // HPL/SQL: a path without quotes, and a query made of literals
                if self.spec.procedural && self.mark(0, b'/') {
                    self.skip(1);
                    self.label()?;
                } else if self.spec.procedural && self.kind(0) == Some(Kind::Literal) {
                    self.expr()?;
                    if self.done() {
                        return Some(());
                    }
                } else {
                    self.option()?;
                }
            }
            return Some(());
        }
        self.table("sql_write")?;
        self.nested_path()?;
        self.branch();
        loop {
            self.if_not_exists();
            if self.is(0, "PARTITION") || self.is(0, "WITH") && self.mark(1, b'(') {
                self.skip(1);
                self.raw()?;
            } else if self.mark(0, b'(') && !self.nested_query(0) {
                self.labels()?;
            } else if self.is(0, "BY") && self.is(1, "NAME") {
                self.skip(2);
            } else if self.is(0, "SEQUENCE") && self.is(1, "BY") {
                // Databricks: REPLACE USING (a) SEQUENCE BY b SELECT ...
                self.skip(2);
                self.name()?;
            } else if self.is(0, "REPLACE") {
                self.skip(1);
                if self.eat("USING") {
                    self.raw()?;
                } else if self.eat_any(&["WHERE", "ON"]) {
                    let stops = self.stops;
                    self.stops.words = &["TABLE", "VALUES", "MAP", "REDUCE"];
                    self.expr()?;
                    self.stops = stops;
                    // A query in parentheses reads as part of the condition.
                    if self.done() {
                        return Some(());
                    }
                }
            } else if self.is(0, "AS") || !self.boundary() && !self.is(0, "DEFAULT") {
                (!self.spec.quoted_paths && !bare).then_some(())?;
                if !self.is(1, "REPLACE") {
                    self.word("AS")?;
                }
                self.eat("AS");
                self.name()?;
            } else {
                return Some(());
            }
        }
    }

    fn insert(&mut self) -> Option<()> {
        // INSERT ALL WHEN a THEN INTO t ... ELSE INTO u ... SELECT ...
        let at = 1 + usize::from(self.is(1, "OVERWRITE"));
        if self.any(at, &["ALL", "FIRST"]) && self.any(at + 1, &["INTO", "WHEN"]) {
            self.skip(at + 1);
            while !self.query_at(0) && !self.mark(0, b'(') {
                if self.eat("WHEN") {
                    let stops = self.stops;
                    self.stops.words = &["THEN"];
                    self.expr()?;
                    self.stops = stops;
                    self.word("THEN")?;
                }
                self.eat("ELSE");
                self.word("INTO")?;
                self.table("sql_write")?;
                if self.mark(0, b'(') && !self.nested_query(0) {
                    self.labels()?;
                }
                if self.eat("VALUES") {
                    self.raw()?;
                }
            }
            return self.query();
        }
        let start = self.i;
        self.insert_target()?;
        if self.is(0, "DEFAULT") && self.is(1, "VALUES") {
            self.skip(2);
            return Some(());
        }
        // REPLACE WHERE a (SELECT b) was read as a condition.
        let replace = |t: &Tok| self.bytes(*t).eq_ignore_ascii_case(b"REPLACE");
        if self.done() && self.after(")") && self.toks[start..self.i].iter().any(replace) {
            return Some(());
        }
        self.query()?;
        // ON CONFLICT (a) DO UPDATE SET b = 1
        if self.is(0, "ON") && self.is(1, "CONFLICT") {
            self.skip(2);
            if self.mark(0, b'(') {
                self.labels()?;
            } else if self.is(0, "ON") {
                self.skip(1);
                self.word("UNIQUE")?;
                self.word("CONSTRAINT")?;
                self.label()?;
            }
            self.word("DO")?;
            if !self.eat("NOTHING") {
                self.word("UPDATE")?;
                self.word("SET")?;
                self.assignments()?;
                self.clauses()?;
            }
        }
        self.returning()
    }

    // GoogleSQL: DELETE a.(b.c)[0].d in an UPDATE
    fn nested_path(&mut self) -> Option<()> {
        while self.spec.quoted_paths && self.punct(b'.').is_some() {
            if self.mark(0, b'(') {
                self.raw()?;
            } else {
                self.name()?;
            }
            self.subscripts()?;
        }
        Some(())
    }

    // HPL/SQL can also write to a query.
    fn target(&mut self) -> Option<()> {
        if self.spec.procedural && self.mark(0, b'(') {
            return self.paren_query();
        }
        self.table("sql_write").map(|_| ())
    }

    fn merge(&mut self) -> Option<()> {
        self.word("MERGE")?;
        self.schema_evolution();
        (self.eat("INTO") || self.spec.quoted_paths || self.spec.procedural).then_some(())?;
        self.target()?;
        self.branch();
        self.decorations(None)?;
        self.word("USING")?;
        self.item()?;
        self.word("ON")?;
        self.stops = Stops {
            words: &["WHEN", "REMOVE"],
            ..NONE
        };
        self.expr()?;
        self.stops = NONE;
        // Redshift: MERGE ... ON a REMOVE DUPLICATES
        if self.eat("REMOVE") {
            return self.word("DUPLICATES");
        }
        self.actions()?;
        self.returning()
    }

    // COPY INTO t FROM @stage, COPY INTO @stage FROM t and COPY t FROM 's3://'.
    fn copy(&mut self) -> Option<()> {
        self.skip(1);
        let into = self.eat("INTO");
        let file = self.mark(0, b'@') || self.kind(0) == Some(Kind::Literal);
        if self.mark(0, b'@') {
            self.stage();
        } else if self.kind(0) == Some(Kind::Literal) {
            self.skip(1);
        } else {
            self.table("sql_write")?;
        }
        while !self.is(0, "FROM") {
            if self.done() {
                // COPY INTO t reads the stage of the table.
                return (into && !file).then_some(());
            }
            self.option()?;
        }
        self.skip(1);
        if self.mark(0, b'(') {
            self.paren_query()?;
        } else if self.mark(0, b'@') {
            self.stage();
        } else if self.kind(0) == Some(Kind::Literal) {
            self.skip(1);
        } else {
            self.table("sql_read")?;
        }
        let first = self.i;
        self.rest()?;
        // JSON 'auto' and AVRO 'auto'
        let cut = self.spec.select_into && (self.after("JSON") || self.after("AVRO"));
        (!cut).then_some(())?;
        // Redshift needs a way to sign in.
        const KEYS: &[&str] = &["IAM_ROLE", "CREDENTIALS", "ACCESS_KEY_ID", "AUTHORIZATION"];
        let signed = self.toks[first..self.i].iter().any(|t| {
            let text = self.bytes(*t);
            KEYS.iter().any(|k| text.eq_ignore_ascii_case(k.as_bytes()))
        });
        (signed || into || !self.spec.select_into).then_some(())
    }

    // [AUTO CDC | APPLY CHANGES] [INTO t] FROM s KEYS (a) ...
    fn changes_at(&self, k: usize) -> bool {
        self.is(k, "AUTO") && self.is(k + 1, "CDC")
            || self.is(k, "APPLY") && self.is(k + 1, "CHANGES")
    }

    fn changes(&mut self) -> Option<()> {
        self.skip(2);
        self.eat("ONCE");
        if self.eat("INTO") {
            self.table("sql_write")?;
        }
        self.word("FROM")?;
        let stops = std::mem::replace(&mut self.stops, CLAUSES);
        self.item()?;
        self.stops = stops;
        self.rest().map(|_| ())
    }

    fn load(&mut self) -> Option<()> {
        self.skip(1);
        while !self.any(0, &["INTO", "OVERWRITE"]) {
            self.option()?;
        }
        while self.eat_any(&["INTO", "OVERWRITE", "TEMP", "TEMPORARY", "TABLE"]) {}
        self.table("sql_write")?;
        self.rest().map(|_| ())
    }

    /// Clauses up to the end of the statement. Returns whether one of them is
    /// a query. Reports the tables that a new one copies.
    fn rest(&mut self) -> Option<bool> {
        let (mut query, first) = (false, self.i);
        while !self.done() {
            if self.kind(0) == Some(Kind::Broken) || self.mark(0, b')') {
                return None;
            }
            let changes = self.after("MODIFY");
            if self.i > first && !changes && self.is(0, "AS") && self.query_at(1) {
                // DISTSTYLE AS SELECT 1 lacks the style, but not MODIFY AS SELECT 1.
                self.complete()?;
            }
            let like = self.any(0, &["LIKE", "CLONE", "COPY"])
                && matches!(self.kind(1), Some(Kind::Word | Kind::Name))
                && !self.any(1, &["GRANTS", "TAGS", "FILE"])
                && self.kind(2) != Some(Kind::Literal);
            if like {
                self.skip(1);
                self.table("sql_read")?;
                // LIKE t ('a' = 'b') lacks TBLPROPERTIES.
                (!self.spec.transform || !self.mark(0, b'(')).then_some(())?;
            } else if self.spec.procedural
                && self.mark(0, b'(')
                && self.any_back(2, "PARTITIONED")
                && self.after("BY")
            {
                // Hive: each column has a type, or none of them does. Athena
                // also has (bucket(16, a), b).
                let close = self.close(0)?;
                let transforms = self.toks[self.i..self.i + close].windows(3).any(|t| {
                    matches!(self.bytes(t[0]), b"(" | b",")
                        && t[1].kind == Kind::Word
                        && self.bytes(t[2]) == b"("
                });
                if transforms {
                    self.raw()?;
                } else {
                    self.columns()?;
                }
            } else if self.is(0, "REPLICA") && self.is(1, "OF") {
                self.skip(2);
                self.table("sql_read")?;
                query = true;
            } else if self.is(0, "FLOW") && self.changes_at(1) {
                self.skip(1);
                self.nested(Self::changes)?;
                return Some(true);
            } else if self.eat("AS") {
                if self.query_at(0)
                    || self.any(0, &["VALUES", "TABLE", "FROM"])
                    || self.transform_at(0)
                    || self.mark(0, b'(') && self.nested_query(0)
                {
                    self.query()?;
                    query = true;
                    self.trailer()?;
                } else {
                    // Hive: STORED AS textfile
                    let stored = !self.spec.procedural
                        || self.any_back(2, "STORED")
                        || self.kind(0) != Some(Kind::Word);
                    (stored && !self.done() && !self.is(0, "AS")).then_some(())?;
                    if self.mark(0, b'(') {
                        self.raw()?;
                    }
                }
            } else if self.spec.live_schema && self.is(0, "WITH") && self.is(1, "METRICS") {
                self.skip(2);
            } else if self.query_at(0) && !self.is(1, "ON") && !self.mark(1, b',') {
                // ALTER DEFAULT PRIVILEGES GRANT SELECT ON TABLES has none. Only
                // Spark has CREATE TABLE a (b int) SELECT 1 without AS.
                (self.spec.live_schema || !self.next_statement()).then_some(())?;
                self.query()?;
                query = true;
                self.trailer()?;
            } else {
                // COMMENT 'a', WITH (a = 1) and b = 2 have a form of their own.
                let formed = |k| {
                    self.mark(k, b'(') || self.mark(k, b'=') || self.kind(k) == Some(Kind::Literal)
                };
                self.out.vague |= !formed(0) && !formed(1) || self.mark(0, b'=');
                self.option()?;
            }
        }
        // A query reads its own end, which can be a comma.
        if !query {
            self.complete()?;
        }
        Some(query)
    }

    // WITH NO DATA, WITH NO SCHEMA BINDING or WITH CHECK OPTION.
    fn trailer(&mut self) -> Option<()> {
        if self.eat("WITH") {
            // WITH NO BINDING lacks SCHEMA, and WITH NO SCHEMA lacks BINDING.
            let torn = self.is(1, "BINDING") || self.is(1, "SCHEMA") && !self.is(2, "BINDING");
            (!(self.is(0, "NO") && torn)).then_some(())?;
            while self.eat_any(&["NO", "DATA", "SCHEMA", "BINDING", "CHECK", "OPTION"]) {}
        }
        // HPL/SQL: PRIMARY INDEX (a) ON COMMIT PRESERVE ROWS, from Teradata.
        while self.spec.procedural && !self.ended() {
            if self.eat("ON") {
                self.word("COMMIT")?;
                self.eat_any(&["DELETE", "PRESERVE"]).then_some(())?;
                self.word("ROWS")?;
            } else {
                self.eat("UNIQUE");
                self.word("PRIMARY")?;
                self.word("INDEX")?;
                self.punct(b'(')?;
                self.label()?;
                while self.punct(b',').is_some() {
                    self.label()?;
                }
                self.punct(b')')?;
            }
        }
        self.ended().then_some(())
    }

    // Declarations

    // The last token of the statement, without its semicolon.
    fn end(&self) -> usize {
        let last = self.toks[..self.i]
            .iter()
            .rfind(|t| self.bytes(**t) != b";");
        last.map_or(0, |t| t.end)
    }

    fn declare(&mut self, start: usize, kind: &'static str, name: &Name) {
        if name.label.is_empty() {
            return;
        }
        let span = self.base + self.toks[start].start..self.base + self.end();
        self.out.declarations.push(Declaration {
            span,
            kind,
            name: name.label.clone(),
        });
    }

    fn create(&mut self) -> Option<()> {
        let start = self.i;
        let create = self.eat_any(&["CREATE", "DEFINE"]);
        if create && self.eat("OR") {
            self.skip(1);
        } else if !create {
            self.eat("REPLACE");
        }
        let mut temporary = false;
        let mut event = false;
        while self.any(0, self.spec.modifiers) {
            temporary |= self.any(0, &["TEMP", "TEMPORARY", "VOLATILE"]);
            event |= self.is(0, "EVENT");
            (!self.after_same()).then_some(())?;
            self.skip(1);
        }
        if self.eat("TABLE") {
            if self.eat("FUNCTION") {
                return self.routine(start, false);
            }
            return self.create_table(start, temporary, event);
        }
        if self.eat("VIEW") {
            return self.create_view(start);
        }
        if self.spec.procedural && self.eat("PACKAGE") {
            return self.package(start);
        }
        if self.any(0, &["FUNCTION", "PROCEDURE", "MACRO"])
            || self.spec.procedural && self.is(0, "PROC")
        {
            let macros = self.is(0, "MACRO");
            self.skip(1);
            return self.routine(start, macros);
        }
        let kinds = self.spec.kinds;
        if let Some((_, kind)) = kinds.iter().find(|(word, _)| self.is(0, word)) {
            return self.create_object(start, kind);
        }
        if self.is(0, "TYPE") && self.any(0, self.spec.objects) && !self.spec.procedural {
            self.skip(1);
            self.name()?;
            self.word("AS")?;
            return if self.mark(0, b'(') {
                self.members(true)
            } else {
                self.kind_of_value()
            };
        }
        if self.any(0, self.spec.objects) {
            // CREATE FILE n1 lacks FORMAT.
            (!self.is(0, "FILE") || self.is(1, "FORMAT")).then_some(())?;
            self.names = 1;
            self.skip(1);
            if self.spec.procedural && self.kind(0) == Some(Kind::Literal) {
                // CREATE DATABASE 'a' || b
                self.expr()?;
            }
            if self.done() {
                return (self.i > 0 && self.spec.procedural && !self.any_before(self.spec.objects))
                    .then_some(());
            }
            while !self.done() {
                if self.is(0, "COPY") && self.is(1, "INTO") {
                    return self.copy();
                }
                if self.is(0, "AS") && self.changes_at(1) {
                    self.skip(1);
                    return self.changes();
                }
                if self.is(0, "AS") && self.any(1, &["INSERT", "MERGE"]) {
                    self.skip(1);
                    return self.write();
                }
                if self.is(0, "AS") && self.query_at(1) {
                    self.skip(1);
                    return self.query();
                }
                if self.query_at(0) {
                    return self.query();
                }
                self.out.vague = true;
                self.option()?;
            }
            return self.complete();
        }
        None
    }

    fn create_table(&mut self, start: usize, temporary: bool, event: bool) -> Option<()> {
        self.unless()?;
        let name = self.name()?;
        self.hide(name.at, name.end);
        self.heading = Some((start, "table", name.clone()));
        self.unless()?;
        let clauses = self.i;
        // Teradata: CREATE VOLATILE TABLE a, NO LOG, NO FALLBACK (...)
        while self.spec.procedural && self.punct(b',').is_some() {
            self.eat("NO");
            self.eat_any(&["LOG", "FALLBACK"]).then_some(())?;
        }
        let mut typed = true;
        if self.mark(0, b'(') && !self.nested_query(0) {
            typed = self.columns()?;
        } else if self.mark(0, b'(') {
            self.paren_query()?;
        }
        let listed = self.i > clauses;
        let query = self.rest()?;
        // Redshift: CREATE EXTERNAL TABLE a STORED AS parquet has no columns.
        let external = self.toks[start..clauses]
            .iter()
            .any(|t| self.bytes(*t).eq_ignore_ascii_case(b"EXTERNAL"));
        let empty = self.spec.select_into && external && !listed && !query;
        (query || typed && !empty).then_some(())?;
        if self.i == clauses && !self.spec.bare_tables && !event {
            return None;
        }
        if !self.routine {
            self.declare(start, "table", &name);
        } else if temporary {
            self.enter(name.key.join("."));
        } else {
            self.site(&name, "sql_write");
        }
        Some(())
    }

    fn create_view(&mut self, start: usize) -> Option<()> {
        self.unless()?;
        let name = self.name()?;
        self.hide(name.at, name.end);
        self.heading = Some((start, "view", name.clone()));
        self.unless()?;
        let clauses = self.i;
        if self.mark(0, b'(') {
            self.columns()?;
        }
        // A view may also come from a provider or a YAML text.
        let other = |r: &Self| {
            r.toks[clauses..r.i]
                .iter()
                .any(|t| t.kind == Kind::Dollar || r.bytes(*t).eq_ignore_ascii_case(b"USING"))
        };
        if !self.rest()? && !other(self) {
            return None;
        }
        // CREATE VIEW a SELECT 1 lacks AS.
        let asks = |t: &Tok| self.bytes(*t).eq_ignore_ascii_case(b"AS");
        let first = |t: &Tok| self.bytes(*t).eq_ignore_ascii_case(b"SELECT");
        let made = &self.toks[clauses..self.i];
        let select = made.iter().position(first).unwrap_or(made.len());
        (select == made.len() || made[..select].iter().any(asks)).then_some(())?;
        if !self.routine {
            self.declare(start, "view", &name);
        }
        Some(())
    }

    // Objects beside tables, views and routines: an index or a stream names
    // its table after ON, a task has a statement or block after AS or THEN.
    fn create_object(&mut self, start: usize, kind: &'static str) -> Option<()> {
        self.skip(1);
        while self.any(0, &["ACCESS", "POLICY", "QUERY", "VIEW"]) {
            self.skip(1);
        }
        self.unless()?;
        // Some dialects name the index or policy themselves.
        let name = if self.is(0, "ON") {
            Name {
                at: 0,
                end: 0,
                label: String::new(),
                written: Vec::new(),
                key: Vec::new(),
            }
        } else {
            self.name()?
        };
        self.hide(name.at, name.end);
        self.heading = Some((start, kind, name.clone()));
        let clauses = self.i;
        let runs = matches!(kind, "task" | "alert" | "scheduled_query");
        while !self.done() {
            if self.mark(0, b'(') {
                // CREATE INDEX i ON t USING f() names no column.
                let empty = kind == "index" && self.mark(1, b')') && !self.spec.quoted_paths;
                (!empty).then_some(())?;
                if kind == "policy" {
                    let sites = self.out.sites.len();
                    self.raw()?;
                    self.out.sites.truncate(sites);
                } else {
                    self.raw()?;
                }
            } else if kind == "semantic_view" && self.is(0, "TABLES") && self.mark(1, b'(') {
                self.semantic_tables()?;
            } else if matches!(kind, "index" | "stream") && self.eat("ON") {
                while self.eat_any(&["TABLE", "VIEW", "EXTERNAL", "DYNAMIC", "EVENT"]) {}
                if self.eat("STAGE") {
                    self.name()?;
                } else {
                    self.table("sql_read")?;
                }
                if kind == "index" && self.spec.quoted_paths {
                    self.unnested()?;
                }
            } else if runs && self.is(0, "WHEN") {
                self.skip(1);
                self.expr()?;
            } else if runs && self.is(0, "EXECUTE") && self.is(1, "AS") {
                self.skip(2);
            } else if runs && self.is(0, "CLONE") {
                self.skip(1);
                self.name()?;
                self.declare(start, kind, &name);
                return Some(());
            } else if runs && self.eat_any(&["AS", "THEN", "DO"]) {
                let routine = std::mem::replace(&mut self.routine, true);
                if self.any(0, &["BEGIN", "DECLARE"]) {
                    self.block()?;
                } else if self.nested(Self::statement)? != Step::Same {
                    return None;
                }
                self.routine = routine;
                self.declare(start, kind, &name);
                return Some(());
            } else {
                self.option()?;
            }
        }
        self.complete()?;
        // A policy on no table and a task without a body are incomplete.
        // and so is an index that names no columns.
        let columns = self.toks[clauses..self.i]
            .iter()
            .any(|t| self.bytes(*t) == b"(");
        if runs || self.i == clauses || kind == "index" && !columns {
            return None;
        }
        self.declare(start, kind, &name);
        Some(())
    }

    // TABLES (o AS shop.orders PRIMARY KEY (id), shop.users)
    fn semantic_tables(&mut self) -> Option<()> {
        self.skip(2);
        loop {
            if self.is(1, "AS") {
                self.skip(2);
            }
            self.table("sql_read")?;
            while !self.mark(0, b',') && !self.mark(0, b')') {
                self.option()?;
            }
            if self.punct(b',').is_none() {
                return self.punct(b')');
            }
        }
    }

    fn routine(&mut self, start: usize, is_macro: bool) -> Option<()> {
        self.unless()?;
        let name = self.name()?;
        let (outer, scope) = (self.routine, self.local.len());
        self.routine = true;
        self.stops = NONE;
        if !self.package {
            self.heading = Some((start, "function", name.clone()));
        }
        self.inputs.clear();
        let parameters = self.mark(0, b'(');
        if parameters {
            self.parameters()?;
        } else if self.spec.procedural && !is_macro {
            self.bare_parameters()?;
        }
        let at = self.base + self.toks[start].start;
        let inputs = std::mem::take(&mut self.inputs);
        self.out.parameters.push((at, inputs));
        let clauses = self.i;
        if is_macro {
            self.expr()?;
        }
        // CREATE EXTERNAL FUNCTION f() ... AS 'https://example.com'
        let head = &self.toks[start..clauses];
        let external = |t: &Tok| self.bytes(*t).eq_ignore_ascii_case(b"EXTERNAL");
        let external = head.iter().take(5).any(external);
        let (mut foreign, mut body, mut script) = (external, None, false);
        let (mut language_end, mut returned) = (0, 0);
        while !self.ended() {
            if self.kind(0) == Some(Kind::Broken) || self.mark(0, b')') {
                return None;
            }
            if self.eat("LANGUAGE") {
                let language = self.bytes(self.tok(0)?);
                let quotes = |b: &u8| matches!(b, b'\'' | b'"' | b'`');
                let language: Vec<u8> = language.iter().copied().filter(|b| !quotes(b)).collect();
                foreign = !language.eq_ignore_ascii_case(b"sql")
                    && !language.eq_ignore_ascii_case(b"plpgsql");
                script = !external && language.eq_ignore_ascii_case(b"javascript");
                self.skip(1);
                language_end = self.i;
            } else if self.eat("RETURNS") {
                self.returns()?;
                returned = self.i;
            } else if self.spec.procedural && self.eat("RETURN") {
                self.kind_of_value()?;
            } else if self.eat("RETURN") {
                self.spec.return_body.then(|| self.returned())??;
            } else if self.spec.procedural
                && self.any(0, &["AS", "IS"])
                && matches!(self.kind(1), Some(Kind::Word | Kind::Name))
            {
                // Declarations can stand before BEGIN without a keyword.
                self.skip(1);
                self.declaring = true;
                self.block()?;
            } else if self.any(0, &["BEGIN", "DECLARE"]) {
                self.block()?;
            } else if self.any(0, &["IF", "CASE", "WHILE", "LOOP", "REPEAT"]) {
                self.block()?;
            } else if self.eat("AS") {
                if matches!(self.kind(0), Some(Kind::Literal | Kind::Dollar)) {
                    body = self.tok(0);
                    self.skip(1);
                } else if self.query_at(0) || self.mark(0, b'(') && self.nested_query(0) {
                    self.query()?;
                } else if !self.any(0, &["BEGIN", "DECLARE", "OWNER", "CALLER", "RESTRICTED"]) {
                    self.expr()?;
                }
            } else {
                // CREATE FUNCTION f() INT lacks RETURNS.
                (self.i > clauses || !parameters || !self.any(0, expressions::TYPES))
                    .then_some(())?;
                self.option()?;
            }
        }
        if !self.closed() {
            self.complete()?;
        }
        // LANGUAGE PYTHON needs a body or a handler after it, and JAVASCRIPT
        // always a body.
        // and CREATE FUNCTION f() RETURNS INT does nothing.
        if self.i == clauses && !self.package
            || self.i == returned
                && !(self.package || self.spec.procedural || self.spec.quoted_paths)
            || self.spec.flow && body.is_none() && (script || foreign && self.i == language_end)
        {
            return None;
        }
        // CREATE FUNCTION f AS 'com.example.Class' has no parameters.
        if let Some(t) = body.filter(|_| parameters && !foreign) {
            self.body(t);
        }
        self.leave(scope);
        self.routine = outer;
        if !outer {
            self.declare(start, "function", &name);
        }
        Some(())
    }

    // RETURNS int NOT NULL, RETURNS TABLE (a int) and RETURNS TABLE<a INT64>
    fn returns(&mut self) -> Option<()> {
        if self.is(0, "NULL") && self.is(1, "ON") || self.is(0, "STRICT") {
            return self.option();
        }
        if self.is(0, "TABLE") && self.mark(1, b'(') {
            self.skip(1);
            if self.mark(1, b')') {
                self.skip(2);
                return Some(());
            }
            return self.columns().map(|_| ());
        }
        if self.is(0, "TABLE") && !self.mark(1, b'<') {
            self.skip(1);
            return Some(());
        }
        if !self.spec.procedural && matches!(self.kind(1), Some(Kind::Word | Kind::Name)) {
            // Databricks names the returned table, Redshift has SETOF t.
            self.eat("SETOF");
        }
        self.kind_of_value()
    }

    // CREATE PACKAGE [BODY] p AS ... END. Its routines go by p.name.
    fn package(&mut self, start: usize) -> Option<()> {
        self.eat("BODY");
        let name = self.name()?;
        self.hide(name.at, name.end);
        self.eat_any(&["AS", "IS"]).then_some(())?;
        while !self.eat("END") {
            let at = self.i;
            let prefix = self.eat_any(&["CREATE", "ALTER"]);
            if prefix && self.eat("OR") || self.is(0, "REPLACE") {
                self.word("REPLACE")?;
            }
            if self.eat_any(&["FUNCTION", "PROCEDURE", "PROC"]) {
                let members = self.out.declarations.len();
                self.package = true;
                self.routine(at, false)?;
                self.package = false;
                for member in &mut self.out.declarations[members..] {
                    member.name = format!("{}.{}", name.label, member.name);
                }
            } else {
                self.variable()?;
            }
            if !self.closed() {
                self.punct(b';')?;
            }
        }
        if !self.done() {
            self.name()?;
        }
        self.declare(start, "module", &name);
        Some(())
    }

    fn returned(&mut self) -> Option<()> {
        self.eat("QUERY");
        if self.done() {
            return Some(());
        }
        if self.query_at(0) || self.any(0, &["VALUES", "TABLE", "FROM"]) && !self.mark(1, b'(') {
            self.query()
        } else {
            self.expr()
        }
    }

    // SQL in a literal is read on its own. A mistake in it stays inside.
    fn body(&mut self, t: Tok) {
        if self.knows_literal(t) {
            return;
        }
        let Some(from) = self.nested(|r| r.literal(t)) else {
            self.depth -= 1;
            self.out.unread.push(self.base + t.end - 1);
            return;
        };
        self.found_literal(t, from);
    }

    // Everything found in the literal goes into its own list, in `literals`.
    // Returns the depth around the literal from which on that holds.
    fn literal(&mut self, t: Tok) -> Option<usize> {
        let at = self.base + t.start;
        let known = self.out.literals.remove(&at);
        let mut literal = known.unwrap_or_else(|| self.new_literal(t));
        let sites = std::mem::replace(&mut self.out.sites, std::mem::take(&mut literal.sites));
        let scope = self.local.len();
        let local = std::mem::take(&mut self.local);
        let (toks, closes) = (literal.toks, literal.closes);
        let mut inner = Reader::over(
            self.spec,
            &literal.text,
            literal.base,
            self.out,
            toks,
            closes,
        );
        inner.work = literal.work;
        inner.local = local;
        inner.depth = self.depth;
        inner.routine = true;
        inner.in_literal = true;
        if literal.script {
            inner.script();
        } else {
            let sites = inner.out.sites.len();
            if inner.expr().is_none() || inner.tok(0).is_some() {
                inner.out.sites.truncate(sites);
                if !inner.toks.is_empty() {
                    inner.keep(0, inner.toks.len(), false);
                }
            }
        }
        inner.leave(scope);
        let slack = std::mem::take(&mut inner.work.slack).all();
        self.local = inner.local;
        (literal.toks, literal.closes, literal.work) = (inner.toks, inner.closes, inner.work);
        literal.sites = std::mem::replace(&mut self.out.sites, sites);
        // One level of the depth is that of the literal itself.
        let from = (self.depth - 1).saturating_sub(slack);
        literal.from = from;
        self.out.literals.insert(at, literal);
        Some(from)
    }

    fn new_literal(&mut self, t: Tok) -> Literal {
        let raw = self.bytes(t);
        let (width, after) = contents(self.spec, raw, t.kind);
        let mut text = raw[width..raw.len() - after].to_vec();
        if t.kind == Kind::Literal {
            unescape(self.spec, raw, width, after, &mut text);
        }
        let base = self.base + t.start + width;
        let inner = Reader::new(self.spec, &text, base, self.out);
        let script = inner.toks.iter().any(|t| inner.bytes(*t) == b";")
            || inner.nested_query(0)
            || inner.any(
                0,
                &[
                    "BEGIN", "DECLARE", "INSERT", "UPDATE", "DELETE", "MERGE", "CALL",
                ],
            );
        let (toks, closes) = (inner.toks, inner.closes);
        Literal {
            base,
            text,
            toks,
            closes,
            script,
            sites: Vec::new(),
            work: Work::default(),
            from: usize::MAX,
        }
    }

    // Scripts

    fn script(&mut self) {
        let mut open = Vec::new();
        let mut slack = Slack::default();
        while self.i < self.toks.len() {
            let at = self.i;
            slack.add(std::mem::take(&mut self.work.slack));
            match self.step(false) {
                Step::Open => open.push(at),
                Step::Close => drop(open.pop()),
                Step::Same => {}
            }
        }
        self.work.slack.add(slack);
        // A block without an end is an error of the file.
        for at in open {
            self.keep(at, at + 1, false);
        }
    }

    fn keep(&mut self, from: usize, to: usize, verbatim: bool) {
        let span = self.toks[from].start..self.toks[to - 1].end;
        self.out.unread.push(self.base + span.end - 1);
        if verbatim && !self.in_literal {
            self.out.kept.push(span);
        }
    }

    // A block up to its END, with the declarations before it.
    fn block(&mut self) -> Option<()> {
        self.deeper()?;
        let (outer, scope) = (self.blocks, self.local.len());
        let mut levels = Vec::new();
        let end = loop {
            let level = self.level(outer);
            if let Some(known) = self.known_end(&level) {
                break known;
            }
            if self.tok(0).is_none() {
                break Ended::default();
            }
            // HPL/SQL: the body of a routine can be one statement.
            const MORE: &[&str] = &["DECLARE", "BEGIN"];
            let single = self.spec.procedural
                && self.declaring
                && self.any(0, procedural::HEADS)
                && !self.any(0, MORE);
            if single {
                self.declaring = false;
            }
            levels.push((level, self.step_of_block()));
            if self.blocks == outer && !self.declaring {
                break Ended::here(self.i);
            }
        };
        self.keep_end(levels, end);
        self.blocks = outer;
        self.declaring = false;
        self.i = end.at?;
        // A temporary table of the block is not one of the script.
        self.leave(scope);
        self.depth -= 1;
        Some(())
    }

    /// One statement, or the head of a block. An unreadable one is left to the
    /// grammar, without anything found in it.
    fn step(&mut self, in_block: bool) -> Step {
        let start = self.i;
        let (sites, declarations) = (self.out.sites.len(), self.out.declarations.len());
        let heading = self.heading.take();
        let (depth, blocks, routine) = (self.depth, self.blocks, self.routine);
        self.names = 0;
        let scope = self.local.len();
        self.stops = CLAUSES;
        // A block can stand in a query, which has aliases of its own.
        let aliases = std::mem::take(&mut self.aliases);
        let outer = std::mem::take(&mut self.out.vague);
        let step = self.statement();
        let vague = std::mem::replace(&mut self.out.vague, outer);
        if let Some(step) = step {
            if vague {
                let span = self.toks[start].start..self.toks[self.i - 1].end;
                let base = self.base;
                self.out.skipped.push(base + span.start..base + span.end);
            }
            self.heading = heading;
            self.aliases = aliases;
            match step {
                Step::Open => self.blocks += 1,
                Step::Close => self.blocks -= 1,
                Step::Same => {}
            }
            return step;
        }
        self.correlated(sites, 0);
        self.aliases = aliases;
        (self.depth, self.blocks, self.routine) = (depth, blocks, routine);
        self.declaring = false;
        self.package = false;
        self.created = None;
        let end = self.toks[start..]
            .iter()
            .position(|t| self.bytes(*t) == b";");
        self.i = end.map_or(self.toks.len(), |p| start + p + 1);
        visit(self.i - start);
        self.give_up(scope, start);
        // What was read before the mistake still counts.
        let heading = std::mem::replace(&mut self.heading, heading);
        if let Some((start, kind, name)) = heading.filter(|_| !routine) {
            if self.out.declarations.len() == declarations {
                self.declare(start, kind, &name);
            }
        }
        let declared = self.out.declarations.len() > declarations;
        // The grammar would spend all its time on a statement that is too deep.
        let deep = self.too_deep(start, in_block);
        self.keep(start, self.i, !declared && !deep);
        self.reads_blocks_again();
        Step::Same
    }

    fn until(&mut self, words: &'static [&'static str]) -> Option<()> {
        self.stops = Stops { words, ..NONE };
        self.expr()?;
        self.stops = CLAUSES;
        self.eat_any(words).then_some(())
    }

    fn statement(&mut self) -> Option<Step> {
        const LOOPS: &[&str] = &["LOOP", "WHILE", "FOR", "REPEAT", "BEGIN"];
        // <<label>> and label:
        if self.pair(0, b"<<") && self.pair(3, b">>") {
            self.skip(5);
            if self.done() {
                return Some(Step::Same);
            }
        } else if self.mark(1, b':') && self.any(2, LOOPS) {
            self.skip(2);
        } else if self.spec.procedural && self.mark(1, b':') && self.any(2, procedural::HEADS) {
            self.skip(2);
        }
        let start = self.i;
        self.head = start;
        // TRUNCATE TRUNCATE TABLE a
        let doubled = self.kind(0) == Some(Kind::Word)
            && self.kind(1) == Some(Kind::Word)
            && self.is(1, &String::from_utf8_lossy(self.bytes(self.toks[start])))
            && self.any(
                0,
                &[
                    "TRUNCATE", "SET", "DELETE", "UPDATE", "INSERT", "CREATE", "ALTER",
                ],
            );
        (!doubled).then_some(())?;
        let inside = self.blocks > 0 || self.routine || self.spec.procedural;
        if let Some(step) = self.procedural() {
            return step;
        }
        if self.punct(b';').is_some() {
            // Only BigQuery has no empty statement.
            let empty = self.i > 1 && self.bytes(self.toks[self.i - 2]) == b";";
            return (!empty || !self.spec.quoted_paths).then_some(Step::Same);
        }
        if self.is(0, "BEGIN") {
            self.skip(1);
            self.eat("NOT");
            self.eat("ATOMIC");
            // After a section of declarations it opens a block even at the end.
            if self.done() && !self.declaring
                || self.any(0, &["TRANSACTION", "WORK", "READ", "ISOLATION"])
                || self.is(0, "NAME") && self.kind(1) == Some(Kind::Word)
            {
                self.i = start;
                self.command(start)?;
                return self.finish();
            }
            self.declaring = false;
            return Some(Step::Open);
        }
        if self.eat("END") {
            if self.inline == Some(self.blocks) {
                self.eat_any(&["IF", "CASE", "WHILE", "LOOP", "REPEAT"]);
                return Some(Step::Close);
            }
            const KINDS: &[&str] = &[
                "IF",
                "CASE",
                "WHILE",
                "LOOP",
                "FOR",
                "REPEAT",
                "TRANSACTION",
                "WORK",
            ];
            if !self.line_ends(start) {
                self.eat_any(KINDS);
            }
            // The label of the block
            if !self.done() && !self.line_ends(start) {
                self.label()?;
            }
            if !self.line_ends(start) {
                self.finish()?;
            }
            // Outside a block this ends a transaction.
            return Some(if self.blocks > 0 {
                Step::Close
            } else {
                Step::Same
            });
        }
        if self.eat("IF") {
            self.until(&["THEN"])?;
            return Some(Step::Open);
        }
        if self.is(0, "CASE") {
            self.skip(1);
            if !self.is(0, "WHEN") {
                self.stops = Stops {
                    words: &["WHEN"],
                    ..NONE
                };
                self.expr()?;
            }
            return Some(Step::Open);
        }
        if self.eat("WHILE") {
            self.until(if self.spec.procedural {
                &["DO", "LOOP", "THEN", "BEGIN"]
            } else {
                &["DO", "LOOP"]
            })?;
            return Some(Step::Open);
        }
        if self.any(0, &["LOOP", "REPEAT"]) {
            self.skip(1);
            return Some(Step::Open);
        }
        if self.eat("FOR") {
            return self.for_loop();
        }
        if self.blocks > 0 {
            if self.eat_any(&["ELSE", "EXCEPTION"]) {
                return Some(Step::Same);
            }
            if self.eat_any(&["ELSEIF", "ELSIF", "WHEN"]) {
                self.until(&["THEN"])?;
                return Some(Step::Same);
            }
            if self.eat("UNTIL") {
                self.stops = NONE;
                self.expr()?;
                return self.is(0, "END").then_some(Step::Same);
            }
        }
        if self.eat("DECLARE") {
            if self.is(1, "HANDLER") && self.spec.procedural {
                self.any(0, &["CONTINUE", "EXIT"]).then_some(())?;
                self.skip(2);
                self.word("FOR")?;
                self.eat("NOT");
                self.skip(1);
                return self.nested(Self::statement);
            }
            if self.is(1, "HANDLER") {
                while !self.any(0, &["BEGIN", "SET", "INSERT", "UPDATE", "CALL", "SELECT"]) {
                    (!self.done()).then_some(())?;
                    self.skip(1);
                }
                return Some(Step::Same);
            }
            // Inside a block of Hive's, DECLARE is one statement.
            self.declaring =
                self.spec.declare_section && (self.blocks == 0 || !self.spec.procedural);
            if self.is(0, "BEGIN") {
                return Some(Step::Same);
            }
            self.variable()?;
        } else if self.spec.flow
            && self.is(0, "WITH")
            && self.is(2, "AS")
            && self.is(3, "PROCEDURE")
        {
            return self.inline_procedure();
        } else if self.spec.procedural
            && self.any(0, &["FUNCTION", "PROCEDURE", "PROC"])
            && self.kind(1) == Some(Kind::Word)
        {
            self.skip(1);
            self.routine(start, false)?;
        } else if self.spec.procedural && self.is(0, "PACKAGE") && self.kind(1) == Some(Kind::Word)
        {
            self.skip(1);
            self.package(start)?;
        } else if self.query_at(0)
            || self.mark(0, b'(')
            || self.any(0, &["FROM", "VALUES"])
            || self.is(0, "TABLE")
            || self.transform_at(0)
        {
            self.query()?;
            if let Some(name) = self.created.take() {
                self.hide(name.at, name.end);
                self.declare(start, "table", &name);
            }
        } else if self.is(0, "DELETE")
            && self.spec.transform
            && self.any(1, &["JAR", "JARS", "FILE", "FILES", "ARCHIVE", "ARCHIVES"])
            && !self.any(2, &["WHERE"])
        {
            self.command(start)?;
        } else if self.any(0, &["INSERT", "UPDATE", "DELETE", "MERGE"]) {
            self.write()?;
        } else if self.is(0, "CREATE")
            || self.is(0, "REPLACE") && self.is(1, "TABLE")
            || self.spec.procedural
                && self.is(0, "REPLACE")
                && self.any(1, &["FUNCTION", "PROCEDURE", "PROC", "PACKAGE"])
            || self.is(0, "DEFINE") && self.spec.flow
        {
            self.create()?;
        } else if self.is(0, "ALTER") {
            self.alter()?;
        } else if self.changes_at(0) {
            self.changes()?;
        } else if self.is(0, "COPY") && self.is(1, "JOB") && self.kind(2) == Some(Kind::Word) {
            self.command(start)?;
        } else if self.is(0, "COPY") && !self.spec.procedural {
            self.copy()?;
        } else if self.is(0, "CLONE") && self.is(1, "DATA") {
            self.skip(2);
            self.word("INTO")?;
            self.table("sql_write")?;
            self.word("FROM")?;
            loop {
                self.from()?;
                self.clauses()?;
                if !self.set_operator() {
                    break;
                }
                self.set_operation()?;
            }
        } else if self.eat("PREPARE") {
            self.name()?;
            if self.mark(0, b'(') {
                self.parameters()?;
            }
            self.eat_any(&["AS", "FROM"]).then_some(())?;
            return self.nested(Self::statement);
        } else if self.is(0, "UNLOAD") && self.mark(1, b'(') {
            // The query is a literal, but a fixed one.
            self.skip(2);
            if let Some(t) = self
                .tok(0)
                .filter(|t| matches!(t.kind, Kind::Literal | Kind::Dollar))
            {
                self.body(t);
            }
            self.skip(1);
            self.punct(b')')?;
            self.words()?;
        } else if self.is(0, "LOAD") && self.is(1, "DATA") {
            self.load()?;
        } else if self.eat("TRUNCATE") {
            self.eat("TABLE");
            self.if_not_exists();
            self.table("sql_write")?;
            self.rest()?;
        } else if self.eat("CALL")
            || self.spec.procedural && !self.is(1, "IMMEDIATE") && self.eat("EXEC")
        {
            self.name()?;
            if self.mark(0, b'(') {
                self.arguments()?;
            } else if self.spec.procedural
                && !self.any(0, &["INTO", "USING"])
                && !self.ended()
                && !self.line_ends(start)
            {
                self.list(List::Plain)?;
            }
            if self.eat("INTO") {
                self.list(List::Plain)?;
            }
            if self.eat("USING") {
                self.list(List::Select)?;
            }
        } else if self.is(0, "EXPLAIN") && self.tok(1).is_some() && !self.mark(1, b';') {
            self.skip(1);
            while !(self.is(0, "ANALYZE") && self.is(1, "TABLE")
                || self.is(0, "ANALYZE")
                    && self.kind(1) == Some(Kind::Word)
                    && self
                        .tok(2)
                        .is_none_or(|t| b";.".contains(&self.text[t.start])))
                && !self.after_same()
                && self.eat_any(EXPLAIN)
            {}
            // EXPLAIN USING SELECT 1 lacks the format.
            (!self.after("USING") || !self.query_at(0)).then_some(())?;
            if self.mark(0, b'(') && !self.nested_query(0) {
                self.raw()?;
            }
            return self.nested(Self::statement);
        } else if self.eat("RETURN") {
            self.returned()?;
        } else if self.eat("PERFORM") {
            self.list(List::Select)?;
            self.clauses()?;
        } else if self.any(0, &["EXECUTE", "EXEC"]) && self.is(1, "IMMEDIATE") {
            self.skip(2);
            if let Some(t) = self.tok(0).filter(|t| t.kind == Kind::Dollar) {
                self.body(t);
            }
            self.stops.words = &["USING"];
            // Snowflake also runs a file.
            self.eat("FROM");
            if self.mark(0, b'@') {
                self.stage();
            } else {
                self.expr()?;
            }
            while self.any(0, &["INTO", "USING"]) {
                self.skip(1);
                if self.mark(0, b'(') {
                    self.raw()?;
                } else {
                    self.list(List::Select)?;
                }
            }
        } else if self.is(0, "LET") {
            self.skip(1);
            self.variable()?;
        } else if self.any(0, &["SET", "OPEN", "EXPORT", "CACHE"]) {
            // These can take a value or a query.
            // SET alone lists the settings.
            let settings = self.is(0, "SET") && self.spec.transform;
            self.skip(1);
            // HPL/SQL: SET CURRENT SCHEMA = a
            if self.spec.procedural && self.is(0, "CURRENT") && self.is(1, "SCHEMA") {
                self.skip(1);
            }
            if settings && !self.any(0, &["VAR", "VARIABLE"]) && self.blocks == 0 {
                // The value of a setting is any text, and its key one word.
                let key = self.toks[self.i..]
                    .iter()
                    .take_while(|t| !matches!(self.bytes(**t), b"=" | b";"));
                let words =
                    |t: &[Tok]| t.iter().all(|t| t.kind == Kind::Word) && t[0].end < t[1].start;
                let key: Vec<Tok> = key.copied().collect();
                let split =
                    self.mark(key.len(), b'=') && !self.is(0, "TAG") && key.windows(2).any(words);
                let doubled = self.mark(1, b'=') && self.mark(2, b'=');
                (!split && !doubled && !self.mark(0, b'.')).then_some(())?;
                let first = self.i;
                while !self.done() {
                    self.skip(1);
                }
                // SET a 1 and SET a = 1 1 are nothing that a typist meant.
                let set = &self.toks[first..self.i];
                let value = set.iter().position(|t| self.bytes(*t) == b"=");
                self.out.vague |=
                    value.is_none_or(|p| set[p + 1..].windows(2).any(|t| t[0].end < t[1].start));
                let open = self.after("=") && self.spec.identifier_clause;
                (!open).then_some(())?;
            } else {
                (!self.done() && !self.mark(0, b'=')).then_some(())?;
                let set = self.after("SET");
                let free = self.kind(0) == Some(Kind::Name)
                    || self.kind(0) == Some(Kind::Word)
                        && !options::known(self.bytes(self.tok(0)?));
                if set && free {
                    // SET a = 1 and SET a TO 1
                    self.name()?;
                    self.subscripts()?;
                    self.any_mark(b"=:,")
                        .then_some(())
                        .or_else(|| self.is(0, "TO").then_some(()))?;
                }
                self.names = 1;
                let first = self.i;
                self.rest()?;
                // Trino: SET SESSION a = 1
                let session = self.any_back(self.i - first, "SESSION") && self.i == first + 2;
                let trino = !self.spec.flow && !self.spec.select_into && !self.spec.transform;
                (!(session && trino && !self.spec.quoted_paths)).then_some(())?;
            }
        } else if self.is(0, "EXECUTE") && self.kind(1) == Some(Kind::Literal) {
            // PL/pgSQL: EXECUTE 'DROP TABLE ' || a INTO b USING c
            self.skip(1);
            self.expr()?;
            while self.eat_any(&["INTO", "USING"]) {
                self.eat("STRICT");
                self.list(List::Plain)?;
            }
        } else if self.any(0, self.spec.commands)
            && !(self.spec.procedural && self.any(0, &["EXIT", "FETCH", "GET", "LEAVE"]))
            || self.is(0, "REPLACE") && self.any(1, &["ACTIVE", "RESOURCE"])
        {
            self.command(start)?;
        } else if self.spec.procedural && self.calls_or_sets() {
            // f(x), p.f(x), a := 1, a = 1, (a, b) = (1, 2) and PRINT a
            self.eat("PRINT");
            self.expr()?;
            if self.mark(0, b':') && self.mark(1, b'=') {
                self.skip(2);
                self.returned()?;
            }
            // a = 1, b = 2
            while self.punct(b',').is_some() {
                self.assignments()?;
            }
        } else if self.declaring && !(self.spec.procedural && self.any(0, procedural::HEADS)) {
            self.variable()?;
        } else if inside && self.any(0, &["LEAVE", "ITERATE", "EXIT", "BREAK", "CONTINUE"]) {
            self.skip(1);
            let next = self.is(0, "WHEN") || self.spec.procedural && self.any(0, procedural::HEADS);
            if !self.done() && !next && !self.line_ends(start) {
                self.label()?;
            }
            if self.eat("WHEN") {
                self.expr()?;
            }
        } else if inside && self.is(0, "GET") {
            self.skip(1);
            self.eat_any(&["CURRENT", "STACKED"]);
            self.word("DIAGNOSTICS")?;
            if self.is(0, "EXCEPTION") && self.kind(1) == Some(Kind::Number) {
                self.skip(2);
            }
            loop {
                self.name()?;
                self.punct(b':');
                self.punct(b'=')?;
                self.expr()?;
                if self.punct(b',').is_none() {
                    break;
                }
            }
        } else if self.is(0, "CLOSE") && !self.spec.procedural {
            self.skip(1);
            self.label()?;
        } else if self.is(0, "FETCH") {
            // FETCH [NEXT] [FROM] c INTO a, b
            self.skip(1);
            self.eat_any(&["NEXT", "FIRST", "LAST", "PRIOR", "FORWARD", "BACKWARD"]);
            self.eat_any(&["FROM", "IN"]);
            self.name()?;
            if self.eat("BULK") {
                self.word("COLLECT")?;
            }
            self.word("INTO")?;
            self.list(List::Plain)?;
            if self.eat("LIMIT") {
                self.expr()?;
            }
        } else if inside
            && (self.pair(1, b":=")
                || self.mark(1, b'=')
                || self.mark(1, b'.')
                || self.mark(1, b'['))
        {
            self.expr()?;
            if self.pair(0, b":=") {
                self.skip(2);
                self.returned()?;
            }
        } else if inside
            && (self.any(
                0,
                &[
                    "BREAK", "CONTINUE", "LEAVE", "ITERATE", "EXIT", "RAISE", "NULL",
                ],
            ) || self.any(
                0,
                &["FETCH", "CLOSE", "GET", "ASSERT", "SIGNAL", "RESIGNAL"],
            ))
        {
            self.skip(1);
            self.rest()?;
        } else {
            return None;
        }
        if self.line_ends(start) {
            return Some(Step::Same);
        }
        self.finish()
    }

    // Snowflake: WITH p AS PROCEDURE (a INT) ... AS $$...$$ CALL p(1)
    fn inline_procedure(&mut self) -> Option<Step> {
        self.skip(1);
        let name = self.name()?;
        self.hide(name.at, name.end);
        self.skip(2);
        self.parameters()?;
        let (mut foreign, mut body) = (false, None);
        while !self.is(0, "CALL") {
            if self.done() {
                return None;
            }
            if self.eat("LANGUAGE") {
                foreign = !self.is(0, "SQL");
            }
            if self.after("AS") {
                body = self.tok(0);
            }
            if self.eat("RETURNS") {
                self.returns()?;
            } else {
                self.option()?;
            }
        }
        if let Some(t) = body.filter(|t| !foreign && matches!(t.kind, Kind::Literal | Kind::Dollar))
        {
            self.body(t);
        }
        self.nested(Self::statement)
    }

    fn calls_or_sets(&self) -> bool {
        let mut k = 1;
        while self.mark(k, b'.') {
            k += 2;
        }
        self.is(0, "PRINT")
            || self.kind(0) == Some(Kind::Word)
                && !self.any(0, RESERVED)
                && (self.mark(k, b'(')
                    || self.mark(k, b'=')
                    || self.mark(k, b':') && self.mark(k + 1, b'=')
                    // A member without arguments: list.DELETE;
                    || k > 1 && self.mark(k, b';'))
    }

    fn any_back(&self, n: usize, word: &str) -> bool {
        self.i.checked_sub(n).is_some_and(|p| {
            self.bytes(self.toks[p])
                .eq_ignore_ascii_case(word.as_bytes())
        })
    }

    fn any_before(&self, words: &[&str]) -> bool {
        self.i.checked_sub(1).is_some_and(|p| {
            let text = self.bytes(self.toks[p]);
            words
                .iter()
                .any(|w| text.eq_ignore_ascii_case(w.as_bytes()))
        })
    }

    fn any_mark(&self, marks: &[u8]) -> bool {
        marks.iter().any(|m| self.mark(0, *m))
    }

    fn subscripts(&mut self) -> Option<()> {
        while self.mark(0, b'[') {
            self.subscript()?;
        }
        Some(())
    }

    // Commands whose arguments look like nothing else. Reads one as a whole or
    // moves nowhere.
    fn hive_command(&mut self) -> bool {
        let start = self.i;
        let words = |r: &Self, a: &str, b: &str| r.is(0, a) && r.is(1, b);
        if words(self, "RELOAD", "FUNCTION")
            || words(self, "RELOAD", "FUNCTIONS")
            || words(self, "SHOW", "GRANT")
        {
            self.skip(2);
        } else if words(self, "ABORT", "TRANSACTIONS") || words(self, "KILL", "QUERY") {
            let list = self.kind(2);
            self.skip(2);
            while matches!(list, Some(Kind::Number | Kind::Literal)) && self.kind(0) == list {
                self.skip(1);
            }
        } else if self.any(0, &["DESC", "DESCRIBE"]) && self.is(1, "FUNCTION") {
            // DESCRIBE FUNCTION EXTENDED <=> and DESCRIBE FUNCTION or
            self.skip(2);
            self.eat("EXTENDED");
            if self.kind(0) == Some(Kind::Word) {
                self.skip(1);
            } else {
                let signs = |t: &Tok| b"!<>=+-*/%&|^~".contains(&self.text[t.start]);
                let count = self.toks[self.i..].iter().take(3).take_while(|t| signs(t));
                self.skip(count.count());
            }
            if self.after("FUNCTION") || self.after("EXTENDED") {
                self.i = start;
            }
        }
        if !self.done() {
            self.i = start;
        }
        self.i > start
    }

    // DESCRIBE QUERY SELECT a, and without QUERY
    fn describes_query(&mut self) -> bool {
        let at = 1 + usize::from(self.is(1, "QUERY"));
        let query = self.any(0, &["DESC", "DESCRIBE"])
            && (self.query_at(at)
                || self.is(at, "FROM")
                || at == 2 && self.any(at, &["VALUES", "TABLE"]));
        self.skip(if query { at } else { 0 });
        query
    }

    // Hive: noop(ON t PARTITION BY a ORDER BY b, f('c'))
    fn partitioned_function(&mut self) -> Option<()> {
        self.deeper()?;
        self.skip(2);
        if self.mark(0, b'(') {
            self.item()?;
        } else {
            let source = self.name()?;
            if self.mark(0, b'(') && self.is(1, "ON") {
                self.partitioned_function()?;
            } else {
                self.site(&source, "sql_read");
            }
            if !self.mark(0, b')')
                && !self.any(0, &["PARTITION", "ORDER", "DISTRIBUTE", "CLUSTER", "SORT"])
                && !self.mark(1, b'(')
            {
                self.label()?;
            }
        }
        while self.eat_any(&["PARTITION", "ORDER", "DISTRIBUTE", "CLUSTER", "SORT"]) {
            self.word("BY")?;
            self.list(List::Order)?;
        }
        if !self.mark(0, b')') {
            loop {
                self.label()?;
                self.grouped()?;
                if self.punct(b',').is_none() {
                    break;
                }
            }
        }
        self.depth -= 1;
        self.punct(b')')
    }

    fn command(&mut self, start: usize) -> Option<()> {
        // The client takes the rest as it is: ADD JAR /a/b.jar and DFS -ls /.
        const FILES: &[&str] = &["JAR", "JARS", "FILE", "FILES", "ARCHIVE", "ARCHIVES"];
        let client = self.spec.transform
            && (self.any(0, &["ADD", "LIST", "DELETE"]) && self.any(1, FILES)
                || self.any(0, &["DFS", "RESET", "COMPILE"])
                || self.is(0, "SOURCE") && self.tok(1).is_some());
        if self.is(0, "RESET") && self.is(1, "SESSION") {
            // Trino: RESET SESSION a.b and RESET SESSION AUTHORIZATION
            self.skip(2);
            self.name()?;
            self.done().then_some(())?;
        } else if client {
            self.out.vague = true;
            while !self.done() {
                // ${a without its end, but not a path that ends in /*
                let dollar = |t: Tok| self.text[t.start] == b'$';
                let cut = self.kind(0) == Some(Kind::Broken) && self.tok(0).is_some_and(dollar);
                (!cut).then_some(())?;
                self.skip(1);
            }
        } else if self.spec.transform && self.hive_command() {
        } else if self.spec.transform && self.describes_query() {
            self.query()?;
            self.done().then_some(())?;
        } else if self.is(0, "DROP") {
            self.names = 1;
            self.dropped()?;
        } else if self.eat("COMMENT") {
            self.if_not_exists();
            self.word("ON")?;
            // COMMENT ON COLUMN a.b IS 'text'
            let kind = self.bytes(self.tok(0)?);
            (options::known(kind) && !self.is(1, "IS")).then_some(())?;
            self.skip(1);
            self.names = 1;
            while !self.is(0, "IS") {
                // Databricks: COMMENT ON TABLE t COLUMN (a IS 'text')
                if self.done() && self.after(")") && self.spec.live_schema {
                    return Some(());
                }
                (!self.done() && self.kind(0) != Some(Kind::Literal)).then_some(())?;
                self.option()?;
            }
            self.skip(1);
            if !self.eat("NULL") {
                self.expr()?;
            }
            self.done().then_some(())?;
        } else if self.eat("ASSERT") {
            self.expr()?;
            if self.eat("AS") {
                self.expr()?;
            }
            self.done().then_some(())?;
        } else if self.eat("CANCEL") {
            self.expr()?;
            if !self.done() {
                self.expr()?;
            }
        } else if self.eat("USE") {
            const KINDS: &[&str] = &[
                "CATALOG",
                "SCHEMA",
                "DATABASE",
                "NAMESPACE",
                "ROLE",
                "WAREHOUSE",
                "SECONDARY",
                "ROLES",
            ];
            while (self.mark(1, b':')
                || matches!(self.kind(1), Some(Kind::Word | Kind::Name | Kind::Literal)))
                && self.eat_any(KINDS)
            {}
            if self.kind(0) == Some(Kind::Literal) || self.mark(0, b':') {
                self.expr()?;
            } else {
                self.name()?;
            }
            self.eat("SESSION");
            // USE SECONDARY ROLES ALL
            (self.done() && !self.after("ROLES")).then_some(())?;
        } else if self.any(0, &["GRAPH", "PUT"])
            || self.spec.flow && self.any(0, &["GET", "LS", "LIST", "RM", "REMOVE"])
        {
            // A language of its own, or a path without quotes.
            self.out.vague = true;
            self.skip(1);
            (!self.done()).then_some(())?;
            while !self.done() {
                if self.mark(0, b'(') {
                    self.balanced()?;
                } else {
                    self.skip(1);
                }
            }
        } else {
            let describes = self.spec.transform && self.any(0, &["DESC", "DESCRIBE"]);
            let lone = self.tok(2).is_none() || self.mark(2, b';');
            self.names = match (describes, self.is(0, "SHOW")) {
                (true, _) => 2,
                (_, true) => usize::from(lone),
                _ if self.is(0, "UNSET") && self.is(1, "TAG") => 2,
                _ => 1,
            };
            const ALONE: &[&str] = &[
                "COMMIT", "ROLLBACK", "ABORT", "END", "BEGIN", "START", "ANALYZE", "VACUUM",
                "RESET", "BREAK", "LEAVE", "CONTINUE", "ITERATE", "EXIT", "RAISE", "QUIT", "CLOSE",
                "RETURN",
            ];
            let alone = self.any(0, ALONE);
            let grant = self.any(0, &["GRANT", "REVOKE", "DENY"]);
            self.skip(1);
            (alone || !self.done()).then_some(())?;
            let first = self.i;
            self.shows = self.spec.transform && self.after("SHOW");
            let read = self.words();
            self.shows = false;
            read?;
            let given = self.toks[first..self.i].iter().any(|t| {
                let text = self.bytes(*t);
                text.eq_ignore_ascii_case(b"TO") || text.eq_ignore_ascii_case(b"FROM")
            });
            // GRANT ALL ON TABLE TO r lacks the name of the table.
            let nameless = self.toks[first..self.i].windows(3).any(|t| {
                let [on, kind, to] = [t[0], t[1], t[2]].map(|t| self.bytes(t));
                on.eq_ignore_ascii_case(b"ON")
                    && ["TABLE", "VIEW", "SCHEMA", "DATABASE", "FUNCTION"]
                        .iter()
                        .any(|k| kind.eq_ignore_ascii_case(k.as_bytes()))
                    && (to.eq_ignore_ascii_case(b"TO") || to.eq_ignore_ascii_case(b"FROM"))
            });
            // GRANT SELECT t TO r lacks ON.
            const RIGHTS: &[&str] = &["SELECT", "INSERT", "UPDATE", "DELETE"];
            let [right, _, to] = [0, 1, 2].map(|k| self.toks.get(first + k).copied());
            let word = |t: Option<Tok>, words: &[&str]| {
                let text = t.map_or(&b""[..], |t| self.bytes(t));
                words
                    .iter()
                    .any(|w| text.eq_ignore_ascii_case(w.as_bytes()))
            };
            let direct = word(right, RIGHTS) && word(to, &["TO", "FROM"]);
            (!grant || given && !nameless && !direct).then_some(())?;
            // SHOW PARTITIONS t
            let shows = self
                .bytes(self.toks[first - 1])
                .eq_ignore_ascii_case(b"SHOW");
            (!shows || !self.after("PARTITIONS") || self.i > first + 1).then_some(())?;
            // SHOW FROM a does not say what.
            (!shows || !word(right, &["FROM", "IN", "LIKE"])).then_some(())?;
        }
        self.hide(self.toks[start].start, self.toks[self.i - 1].end);
        Some(())
    }

    // DECLARE a, b INT DEFAULT 1, a CONSTANT INT := 1 and c CURSOR FOR SELECT 1
    fn variable(&mut self) -> Option<()> {
        while self.variables()? {}
        Some(())
    }

    // The names of one type. Whether a comma and further ones follow.
    fn variables(&mut self) -> Option<bool> {
        if self.eat("OR") {
            self.word("REPLACE")?;
        }
        if matches!(self.kind(1), Some(Kind::Word | Kind::Name)) && !self.is(1, "DEFAULT") {
            self.eat_any(&["VARIABLE", "VAR"]);
        }
        self.if_not_exists();
        if self.spec.procedural && self.is(0, "TYPE") && self.is(2, "IS") {
            self.skip(1);
            return self.table_type().map(|()| false);
        }
        // DECLARE CURSOR c IS SELECT 1 and DECLARE GLOBAL TEMPORARY TABLE t (a INT)
        let leading = self.is(0, "CURSOR") && self.any(2, &["IS", "AS", "FOR", "WITH", "WITHOUT"]);
        self.skip(usize::from(leading));
        if self.spec.procedural && self.any(0, &["GLOBAL", "TEMPORARY"]) {
            self.eat("GLOBAL");
            self.word("TEMPORARY")?;
            self.word("TABLE")?;
            self.create_table(self.i - 1, true, false)?;
            return Some(false);
        }
        loop {
            self.punct(b'@');
            self.name()?;
            if self.punct(b',').is_none() {
                break;
            }
        }
        self.eat("CONSTANT");
        const KINDS: &[&str] = &[
            "NO",
            "SCROLL",
            "BINARY",
            "INSENSITIVE",
            "SENSITIVE",
            "ASENSITIVE",
        ];
        while self.eat_any(KINDS) {}
        if leading || self.eat("CURSOR") {
            if self.mark(0, b'(') {
                self.parameters()?;
            }
            while self.eat_any(&[
                "WITH", "WITHOUT", "HOLD", "RETURN", "TO", "CALLER", "CLIENT", "ONLY",
            ]) {}
            self.eat_any(&["FOR", "IS", "AS"]).then_some(())?;
            if self.nested_query(0) {
                self.query()?;
            } else {
                self.expr()?;
            }
            return Some(false);
        }
        if self.eat("EXCEPTION") {
            if self.mark(0, b'(') {
                self.raw()?;
            }
            return Some(false);
        }
        if self.is(0, "ALIAS") && self.is(1, "FOR") {
            self.skip(2);
            return self.expr().map(|()| false);
        }
        if self.eat("CONDITION") {
            if self.eat("FOR") {
                self.eat("SQLSTATE");
                self.eat("VALUE");
                self.expr()?;
            }
            if self.spec.procedural && self.punct(b',').is_some() {
                return Some(true);
            }
            return Some(false);
        }
        let value = |r: &Self| {
            r.mark(0, b':') && r.mark(1, b'=')
                || r.mark(0, b'=')
                || r.is(0, "DEFAULT") && !r.mark(1, b'.')
        };
        // Databricks needs neither a type nor a value.
        if !value(self) && !(self.done() && self.spec.identifier_clause) {
            if self.spec.procedural {
                self.eat("AS");
            }
            self.kind_of_value()?;
            self.eat("VARYING");
        }
        while !self.done() && !self.line_ends(self.head) {
            if self.punct(b',').is_some() {
                return Some(true);
            }
            if self.eat("NOT") {
                self.eat_any(&["NULL", "CASESPECIFIC", "CS"])
                    .then_some(())?;
                continue;
            }
            if self.spec.procedural {
                if self.eat("CHARACTER") {
                    self.word("SET")?;
                    self.label()?;
                    continue;
                }
                if self.eat_any(&["NULL", "CASESPECIFIC", "CS", "WITH"]) {
                    continue;
                }
            }
            value(self).then_some(())?;
            self.skip(if self.mark(0, b':') { 2 } else { 1 });
            self.returned()?;
            if self.punct(b',').is_some() {
                return Some(true);
            }
        }
        Some(false)
    }

    // A block ends with its own semicolon.
    fn ended(&self) -> bool {
        self.done() || self.closed()
    }

    fn closed(&self) -> bool {
        self.i
            .checked_sub(1)
            .is_some_and(|p| self.bytes(self.toks[p]) == b";")
    }

    fn finish(&mut self) -> Option<Step> {
        // HPL/SQL: BREAK END LOOP
        const LAST: &[&str] = &["END", "ELSE", "ELSEIF", "ELSIF", "EXCEPTION", "WHEN"];
        let last = self.blocks > 0 && self.any(0, LAST) || self.is(0, "ELSE");
        if self.spec.procedural && last {
            return Some(Step::Same);
        }
        if !self.ended() {
            return None;
        }
        if self.flows() {
            self.skip(3);
        } else if !self.closed() {
            self.punct(b';');
        }
        Some(Step::Same)
    }

    // FOR r IN (SELECT ...) DO, FOR i IN 1 TO 9 LOOP and FOR r AS SELECT ... DO.
    fn for_loop(&mut self) -> Option<Step> {
        const ENDS: &[&str] = &["DO", "LOOP"];
        if !self.query_at(0) {
            self.name()?;
            self.eat_any(&["IN", "AS"]).then_some(())?;
        }
        self.eat("REVERSE");
        if self.query_at(0) || self.mark(0, b'(') && self.nested_query(0) {
            self.stops.words = ENDS;
            self.query()?;
            self.stops = CLAUSES;
            self.eat_any(ENDS).then_some(())?;
        } else {
            self.stops = Stops {
                words: ENDS,
                ..NONE
            };
            self.expr()?;
            if self.eat("TO") {
                self.expr()?;
            }
            if self.eat("BY") || self.spec.procedural && self.eat("STEP") {
                self.expr()?;
            }
            self.stops = CLAUSES;
            self.eat_any(ENDS).then_some(())?;
        }
        Some(Step::Open)
    }

    fn alter(&mut self) -> Option<()> {
        let start = self.i;
        if !self.is(1, "TABLE") {
            self.skip(1);
            self.names = 1;
            // ALTER needs a kind of object, its name and a change.
            let kind = self.bytes(self.tok(0)?);
            (!self.is(0, "IF") && options::known(kind)).then_some(())?;
            self.skip(1);
            let first = self.i;
            self.rest()?;
            // ALTER SCHEMA a, ALTER VIEW IF EXISTS a and ALTER FUNCTION f(INT)
            // do nothing yet, and ALTER VIEW a TO b lacks a word.
            let end = std::mem::replace(&mut self.i, first);
            self.if_not_exists();
            let named = self.name().is_some();
            if named && self.mark(0, b'(') {
                self.balanced()?;
            }
            let only = self.i >= end && named && self.names == 0;
            // ALTER USER a 'b' lacks PASSWORD.
            let literal = self.kind(0) == Some(Kind::Literal) && !self.after("MAPPING");
            (!named || !literal).then_some(())?;
            let bare = named && self.any(0, &["TO", "COLUMN"]);
            self.i = end;
            // ALTER USER a RENAME b lacks TO.
            let renames = self.toks[first..end]
                .iter()
                .rposition(|t| self.bytes(*t).eq_ignore_ascii_case(b"RENAME"));
            let renamed = renames.is_none_or(|k| {
                self.toks[first + k..end]
                    .iter()
                    .any(|t| self.bytes(*t).eq_ignore_ascii_case(b"TO"))
            });
            return (self.i > first && !only && !bare && renamed).then_some(());
        }
        self.skip(2);
        self.if_not_exists();
        (!(self.is(0, "EXISTS") && matches!(self.kind(1), Some(Kind::Word | Kind::Name))))
            .then_some(())?;
        let owner = self.name()?;
        (!self.done() && !self.any(0, &["COLUMN", "TO", "TYPE"])).then_some(())?;
        while !self.done() {
            if self.is(0, "APPEND") && self.is(1, "FROM") {
                // Redshift moves the rows of one table to another.
                self.site(&owner, "sql_write");
                self.skip(2);
                self.table("sql_read")?;
            } else if self.eat("REFERENCES") {
                let target = self.name()?;
                self.site_of(&target, "sql_foreign_key", Some(owner.written.clone()));
            } else if self.is(0, "CHANGE") && self.spec.transform {
                // CHANGE [COLUMN] a b INT, or else CHANGE COLUMN a COMMENT 'b'
                self.skip(1);
                self.eat("COLUMN");
                self.name()?;
                const ACTIONS: &[&str] = &["TYPE", "COMMENT", "SET", "DROP", "AFTER", "FIRST"];
                if !self.any(0, ACTIONS) {
                    self.label()?;
                    self.kind_of_value()?;
                }
            } else if self.spec.quoted_paths
                && self.any(0, expressions::TYPES)
                && !self.mark(1, b'=')
                && self.any_back(2, "COLUMN")
            {
                // GoogleSQL: ALTER COLUMN a INT64
                self.kind_of_value()?;
            } else if self.is(0, "ADD") && self.adds_column() {
                self.attributes()?;
            } else if self.is(0, "TYPE") && !self.mark(1, b'=') && !self.any(1, RESERVED) {
                self.skip(1);
                self.kind_of_value()?;
            } else if self.any(0, &["USING", "DEFAULT", "CHECK", "WHERE"])
                && !self.mark(1, b'=')
                && !self.after("DROP")
                && !self.after("BY")
                && !self.boundary_at(1)
            {
                self.skip(1);
                self.expr()?;
            } else {
                self.out.vague = true;
                self.option()?;
            }
        }
        self.complete()?;
        // ALTER COLUMN a and RENAME COLUMN a do nothing yet.
        let back = |n: usize, words: &[&str]| {
            self.i.checked_sub(n).is_some_and(|p| {
                let text = self.bytes(self.toks[p]);
                words
                    .iter()
                    .any(|w| text.eq_ignore_ascii_case(w.as_bytes()))
            })
        };
        const ACTS: &[&str] = &["ALTER", "RENAME", "CHANGE", "MODIFY", "ADD"];
        let mut n = 2;
        while back(n, &["."]) {
            n += 2;
        }
        const ALONE: &[&str] = &["REFRESH", "RECLUSTER"];
        let part = back(1, &["TABLE"])
            || back(1, &["PARTITION"]) && !back(2, &["BY"])
            || back(2, &["CONSTRAINT"]) && back(3, &["ADD"]);
        let exists = usize::from(back(n, &["EXISTS"]) && back(n + 1, &["IF"])) * 2;
        let n = if back(n + 2, &["DROP"]) || back(n + 3, &["DROP"]) {
            n
        } else {
            n + exists
        };
        let open = back(n, &["COLUMN"]) && back(n + 1, ACTS) || back(n, ACTS) || part;
        (!open || back(1, ALONE)).then_some(())?;
        self.hide(self.toks[start].start, self.end());
        Some(())
    }

    // ADD [COLUMN] [IF NOT EXISTS] a INT
    fn adds_column(&mut self) -> bool {
        let start = self.i;
        self.skip(1);
        let column = self.eat("COLUMN");
        self.if_not_exists();
        const OTHER: &[&str] = &[
            "CONSTRAINT",
            "PRIMARY",
            "FOREIGN",
            "UNIQUE",
            "CHECK",
            "PARTITION",
            "COLUMNS",
            "SEARCH",
            "ROW",
            "FIELD",
            "PARTITIONS",
            "GENERATED",
            "VERSION",
            "TAG",
            "TAGS",
            "DATA",
            "DEFAULT",
            "INDEX",
            "STORAGE",
        ];
        let other = !column && self.any(0, OTHER);
        if !other && self.name().is_some() {
            self.punct(b':');
            if self.kind_of_value().is_some() {
                return true;
            }
        }
        self.i = start;
        false
    }
}

// For each opening parenthesis the one that closes it, across semicolons. None
// closes behind a literal without an end.
fn pairs(text: &[u8], toks: &[Tok]) -> Vec<usize> {
    visit(toks.len());
    let (mut open, mut pairs) = (Vec::new(), vec![0; toks.len()]);
    for (n, t) in toks.iter().enumerate() {
        match (t.kind, text[t.start]) {
            (Kind::Broken, _) => open.clear(),
            (Kind::Mark, b'(') => open.push(n),
            (Kind::Mark, b')') => {
                if let Some(at) = open.pop() {
                    pairs[at] = n;
                }
            }
            _ => {}
        }
    }
    pairs
}

/// What one file yields in `dialect`: declarations as `kind name`, and tables
/// as `line kind name`.
#[cfg(test)]
pub(super) fn summary(dialect: SqlDialect, sql: &str) -> (Vec<String>, Vec<String>) {
    let p = super::prepare(sql.as_bytes(), dialect);
    assert!(
        clean_tree(&p.masked).is_some(),
        "{sql}\nleft: {}",
        String::from_utf8_lossy(&p.masked).trim()
    );
    assert_eq!(p.masked.len(), sql.len());
    let declared = p.ddl.iter().map(|e| format!("{} {}", e.kind, e.name));
    (declared.collect(), uses(dialect, sql))
}

/// Tables as `line kind name`, folded as the linker does.
#[cfg(test)]
fn uses(dialect: SqlDialect, sql: &str) -> Vec<String> {
    let rules = names::Rules::of(dialect);
    let read = dialect.rules().tables.expect("warehouse dialect");
    let fold = |part: &String| rules.fold(&names::Segment::parse(part));
    let found = read(sql.as_bytes()).sites.into_iter().map(|s| {
        let table: Vec<_> = s.table.iter().map(fold).collect();
        format!("{} {} {}", s.line, &s.kind[4..], table.join("."))
    });
    found.collect()
}

#[cfg(test)]
pub(super) fn assert_reads(dialect: SqlDialect, cases: &[(&str, &[&str], &[&str])]) {
    for (sql, declared, used) in cases {
        let found = summary(dialect, sql);
        assert_eq!(found.0, *declared, "{sql}");
        assert_eq!(found.1, *used, "{sql}");
    }
}

// An unfinished file must neither panic nor lose its offsets.
#[test]
fn every_prefix_of_a_script_is_read() {
    let sql = "CREATE OR REPLACE TABLE a.b (x ARRAY<INT>, y INT REFERENCES c (y)) AS WITH q AS (SELECT 1) SELECT * FROM q JOIN d USING (x) WHERE x IN ('a', \"b\");
MERGE WITH SCHEMA EVOLUTION INTO a USING (b) ON a.x = b.x WHEN MATCHED THEN UPDATE SET *;
CREATE PROCEDURE p(a INT) LANGUAGE SQL AS $$ BEGIN FOR r IN (SELECT 1) DO CALL f(1); END FOR; END; $$;
INSERT ALL WHEN 1 > 0 THEN INTO t VALUES (1) SELECT `x` FROM @s/p (A => 'b'); -- end";
    for dialect in [
        SqlDialect::BigQuery,
        SqlDialect::Snowflake,
        SqlDialect::Redshift,
        SqlDialect::Databricks,
        SqlDialect::Hive,
        SqlDialect::Trino,
    ] {
        for end in 0..=sql.len() {
            let text = &sql[..end];
            let p = super::prepare(text.as_bytes(), dialect);
            assert_eq!(p.masked.len(), end);
            assert_eq!((dialect.pipeline().base.calls)(text).len(), end);
            uses(dialect, text);
            for mode in [Mask::Comments, Mask::Literals, Mask::Calls] {
                assert_eq!(dialect.scan(text.as_bytes(), mode).len(), end);
            }
        }
    }
}

#[cfg(test)]
#[path = "warehouse/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "warehouse/loose_tests.rs"]
mod loose_tests;

#[cfg(test)]
#[path = "warehouse/limits_tests.rs"]
mod limits_tests;
