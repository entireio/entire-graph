//! Exact SQL names. A stored qualified name joins its parts with dots, so
//! `"hr.eu".fn` and `hr.eu.fn` look alike there. This reads the parts from the
//! source again and decides which definitions a written name can mean.
//! The rules per dialect are in `notes/sql-qualified-names.md`.
use super::*;
use crate::model::{File, Inventory, Symbol};
use crate::next::pattern::bytes::Regex;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

#[path = "candidates.rs"]
mod candidates;
use self::candidates::{Candidates, Query};
#[path = "families.rs"]
mod families;
#[cfg(test)]
pub(crate) use self::candidates::{EVERY, READS};
use self::families::{lists_all, lists_most, supplied, Home, Supplied};

/// Whether a script repeats what others define, as a migration does.
pub(crate) fn derived(path: &str) -> bool {
    path.rsplit('/').next().is_some_and(|s| s.contains("--"))
        || path.split('/').any(|part| {
            matches!(
                part.to_ascii_lowercase().as_str(),
                "migration"
                    | "migrations"
                    | "update"
                    | "updates"
                    | "upgrade"
                    | "upgrades"
                    | "downgrade"
                    | "downgrades"
            )
        })
}

/// One part of a name. `text` has no delimiters and no doubled quotes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Segment {
    pub text: String,
    /// The opening delimiter, or 0 for a bare word.
    pub quote: u8,
}

#[derive(Clone, Debug)]
pub(crate) struct Path {
    /// An empty part stands for the schema left out in `db..name`.
    pub parts: Vec<Segment>,
    /// Where each part is, without its delimiters.
    pub spans: Vec<Range<usize>>,
    pub start: usize,
    pub end: usize,
    /// A dot follows with no readable part behind it, so the name is damaged
    /// or cut short. It names nothing for sure.
    pub broken: bool,
}

impl Path {
    /// What a reader found behind the name here, if that is another name:
    /// `UPDATE o ... FROM dbo.orders o` writes `dbo.orders`, not `o`.
    pub fn meant(mut self, table: &[String]) -> Self {
        // Some readers leave a doubled quote as it is written.
        let parse = |part: &String| {
            let mut part = Segment::parse(part);
            if part.quote == 0 && part.text.contains("\"\"") {
                part = Segment {
                    text: part.text.replace("\"\"", "\""),
                    quote: b'"',
                };
            }
            part
        };
        let parts: Vec<_> = table.iter().map(parse).collect();
        let last = parts.last().map(|s| s.text.to_lowercase());
        // So do options: TABLE 'x' DB 'x' writes `x.x`, where only `x` stands.
        let longer = table.len() > self.parts.len();
        if last.is_some_and(|last| longer || last != self.last().to_lowercase()) {
            self.parts = parts;
            self.broken = false;
        }
        self
    }

    /// Whether the name starts after an opening mark or a dot that belongs to
    /// it, as in `[hr.t`, so that it is the rest of a damaged one.
    pub fn torn(&self, src: &[u8]) -> bool {
        let before = self.start.checked_sub(1).and_then(|i| src.get(i));
        self.broken || matches!(before, Some(b'[' | b'"' | b'`' | b'.'))
    }

    pub fn last(&self) -> &str {
        self.parts.last().map_or("", |s| &s.text)
    }

    /// Where the last part starts, without its delimiter.
    pub fn at(&self) -> usize {
        self.spans.last().map_or(self.start, |s| s.start)
    }
}

impl Segment {
    /// Whether only the program that runs the script knows this part.
    fn open(&self) -> bool {
        self.quote == 0 && self.text.starts_with('{')
    }

    /// Read one part as it is written, with its delimiters.
    pub fn parse(spelling: &str) -> Self {
        let quote = spelling.bytes().next().unwrap_or(0);
        let close = if quote == b'[' {
            ']'
        } else {
            char::from(quote)
        };
        let inner = matches!(quote, b'"' | b'`' | b'[')
            .then(|| spelling[1..].strip_suffix(close))
            .flatten();
        match inner {
            Some(text) => Self {
                text: text.replace(&format!("{close}{close}"), &close.to_string()),
                quote,
            },
            None => Self {
                text: spelling.to_owned(),
                quote: 0,
            },
        }
    }

    /// The part as its source writes it.
    fn spelling(&self) -> String {
        let close = match self.quote {
            0 => return self.text.clone(),
            b'[' => ']',
            quote => char::from(quote),
        };
        let text = self.text.replace(close, &format!("{close}{close}"));
        format!("{}{text}{close}", char::from(self.quote))
    }
}

/// When two spellings name the same object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fold {
    /// Bare words fold to lower case. Quoted names are exact.
    Lower,
    /// Bare words fold to upper case. Quoted names are exact.
    Upper,
    /// Case never matters, or the server's collation decides.
    Ignore,
    /// Case always matters.
    Exact,
    /// Undetermined: as `Lower`, but brackets and backticks ignore case,
    /// because every dialect that has them does.
    Mixed,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Rules {
    dialect: SqlDialect,
    fold: Fold,
    /// The schemas of a definition that names none.
    defaults: &'static [&'static str],
    /// The schema that every bare name can mean, before those on the search
    /// path unless the path lists it.
    system: Option<&'static str>,
    /// A bare name in a schema never reaches any other than the default.
    strict: bool,
    /// How many parts in a row a name can leave out, as in `db..name`.
    omitted: usize,
    /// How many dots can come first, as in `..name`.
    leading: usize,
    /// The third part from the end names a database, a catalog or a project.
    databases: bool,
    /// A bracket always quotes a name. There are no arrays.
    brackets: bool,
    /// `$$` opens a string or a body.
    dollars: bool,
    /// The first part may hold dashes, and one pair of backticks may
    /// surround a whole path.
    bigquery: bool,
    /// The same words, where only a table can stand. No other dialect accepts
    /// a dash there, so an undetermined file reads them too.
    dashes: bool,
    /// `name@link` is in another database.
    links: bool,
    /// What `USE x` selects.
    scope: Scope,
    /// A bare word can start with a digit, as in `2024_sales`.
    digits: bool,
    /// A bare word can contain `@`, but does not end with it in Db2, where that
    /// is the terminator of a script.
    signs: bool,
    /// A fourth part names another server.
    servers: bool,
    /// `EXECUTE x` runs a routine, not a prepared statement.
    execute: bool,
    /// `SET PATH` orders the schemas of tables too, not only of routines.
    path_tables: bool,
    /// One string holds the whole list in `SET search_path = 'a,b'`.
    lists: bool,
    hooks: Hooks,
}

/// The dialect's own readers, where the other rules are not enough.
#[derive(Clone, Copy, Default)]
struct Hooks {
    name: Option<dialects::ReadName>,
    fold: Option<fn(&str) -> String>,
    declared: Option<dialects::DeclaredName>,
}

// A cached resolution holds this text, and an address differs in every run.
impl std::fmt::Debug for Hooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let set = [
            self.name.is_some(),
            self.fold.is_some(),
            self.declared.is_some(),
        ];
        write!(f, "{set:?}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Schema,
    /// A database that holds schemas.
    Database,
    /// The same, but `USE db.schema` and CREATE SCHEMA select a schema, and
    /// `USE db` goes back to the default one.
    Snowflake,
}

impl Rules {
    /// The rules of a dialect with what its `SqlRules` override.
    pub(super) fn of(dialect: SqlDialect) -> Self {
        let own = dialect.rules();
        Self {
            hooks: Hooks {
                name: own.name,
                fold: own.fold,
                declared: own.declared_name,
            },
            ..Self::standard(dialect)
        }
    }

    fn standard(dialect: SqlDialect) -> Self {
        use SqlDialect::*;
        let base = Self {
            dialect,
            fold: Fold::Ignore,
            defaults: &[],
            system: None,
            strict: false,
            omitted: 0,
            leading: 0,
            databases: !matches!(
                dialect,
                MySql | MariaDb | Oracle | Hive | Teradata | ClickHouse | Sqlite
            ),
            brackets: matches!(dialect, SqlServer | Sqlite),
            dollars: !matches!(
                dialect,
                SqlServer | Oracle | MySql | MariaDb | BigQuery | Sqlite | Db2 | Teradata | Hive
            ),
            bigquery: false,
            dashes: false,
            links: false,
            scope: Scope::Schema,
            digits: false,
            signs: matches!(dialect, SqlServer | Db2),
            servers: false,
            execute: false,
            path_tables: false,
            lists: false,
            hooks: Hooks::default(),
        };
        match dialect {
            Generic => Self {
                fold: Fold::Mixed,
                defaults: &["public", "dbo"],
                system: Some("pg_catalog"),
                digits: true,
                lists: true,
                ..base
            },
            PostgreSql | CockroachDb => Self {
                fold: Fold::Lower,
                // The script of an extension runs with its own schema selected.
                defaults: if dialect == PostgreSql {
                    &["public", "@extschema@"]
                } else {
                    &["public"]
                },
                system: Some("pg_catalog"),
                scope: Scope::Database,
                ..base
            },
            Redshift => Self {
                defaults: &["public"],
                scope: Scope::Database,
                ..base
            },
            Sqlite | DuckDb => Self {
                defaults: &["main"],
                lists: dialect == DuckDb,
                ..base
            },
            SqlServer => Self {
                defaults: &["dbo"],
                strict: true,
                omitted: 2,
                leading: 3,
                servers: true,
                execute: true,
                scope: Scope::Database,
                ..base
            },
            MySql | MariaDb | Teradata => Self {
                strict: true,
                leading: usize::from(dialect != Teradata),
                digits: dialect != Teradata,
                execute: dialect == Teradata,
                ..base
            },
            Oracle => Self {
                fold: Fold::Upper,
                strict: true,
                links: true,
                ..base
            },
            Db2 => Self {
                fold: Fold::Upper,
                ..base
            },
            Snowflake => Self {
                fold: Fold::Upper,
                defaults: &["public"],
                omitted: 1,
                scope: Scope::Snowflake,
                ..base
            },
            BigQuery => Self {
                fold: Fold::Exact,
                bigquery: true,
                ..base
            },
            ClickHouse => Self {
                fold: Fold::Exact,
                defaults: &["default"],
                digits: true,
                ..base
            },
            Databricks | Hive => Self {
                defaults: &["default"],
                digits: true,
                path_tables: dialect == Databricks,
                ..base
            },
            Trino => Self {
                digits: true,
                ..base
            },
        }
    }

    /// The one spelling of all those that name the same object.
    pub fn fold(&self, s: &Segment) -> String {
        if let Some(fold) = self.hooks.fold {
            return fold(&s.spelling());
        }
        match self.fold {
            Fold::Exact => s.text.clone(),
            Fold::Ignore => s.text.to_lowercase(),
            Fold::Mixed if matches!(s.quote, b'[' | b'`') => s.text.to_lowercase(),
            _ if s.quote != 0 => s.text.clone(),
            Fold::Upper => s.text.to_uppercase(),
            Fold::Lower | Fold::Mixed => s.text.to_lowercase(),
        }
    }

    /// The same for a name that a query gives to a part of itself. BigQuery
    /// ignores the case of these alone.
    pub fn alias(&self, s: &Segment) -> String {
        if self.bigquery {
            s.text.to_lowercase()
        } else {
            self.fold(s)
        }
    }

    fn same(&self, a: &Segment, b: &Segment) -> bool {
        if self.hooks.fold.is_some() {
            return self.fold(a) == self.fold(b);
        }
        let fold = match self.fold {
            Fold::Mixed if [a.quote, b.quote].iter().any(|q| matches!(q, b'[' | b'`')) => {
                Fold::Ignore
            }
            Fold::Mixed => Fold::Lower,
            fold => fold,
        };
        match fold {
            Fold::Exact => a.text == b.text,
            Fold::Ignore => a.text.to_lowercase() == b.text.to_lowercase(),
            _ if (a.quote == 0) == (b.quote == 0) => {
                a.text == b.text || a.quote == 0 && a.text.to_lowercase() == b.text.to_lowercase()
            }
            _ => {
                let (bare, quoted) = if a.quote == 0 { (a, b) } else { (b, a) };
                quoted.text
                    == if fold == Fold::Upper {
                        bare.text.to_uppercase()
                    } else {
                        bare.text.to_lowercase()
                    }
            }
        }
    }

    /// Whether the shorter of two names is the end of the longer one.
    fn ends(&self, a: &[&Segment], b: &[&Segment]) -> bool {
        !a.is_empty()
            && !b.is_empty()
            && a.iter()
                .rev()
                .zip(b.iter().rev())
                .all(|(a, b)| a.text.is_empty() && self.default(b) || self.same(a, b))
    }

    fn default(&self, s: &Segment) -> bool {
        self.defaults.iter().any(|d| s.text.eq_ignore_ascii_case(d))
    }

    /// Whether a name is in another database or on another server.
    pub fn remote(&self, src: &[u8], path: &Path) -> bool {
        let servers = self.servers || self.fold == Fold::Mixed;
        self.links && src.get(path.end) == Some(&b'@') || servers && path.parts.len() > 3
    }

    /// These rules where a table stands: `FROM my-project.sales.orders`.
    pub fn tables(mut self) -> Self {
        self.dashes = self.bigquery || self.fold == Fold::Mixed;
        self
    }

    fn word(&self, c: u8) -> bool {
        word(c) || self.signs && c == b'@'
    }
}

/// The rules for one file, by its detected dialect.
pub(crate) fn rules(f: &File) -> Rules {
    // A test names the dialect with the first folder.
    #[cfg(test)]
    if let Some(dialect) = tests::dialect(&f.path) {
        return Rules::of(dialect);
    }
    Rules::of(f.sql().dialect)
}

/// The rules for a statement that only SQLite has, in any file.
pub(crate) fn sqlite_rules() -> Rules {
    Rules::of(SqlDialect::Sqlite)
}

fn word(c: u8) -> bool {
    c == b'_' || c == b'$' || c == b'#' || c.is_ascii_alphanumeric() || !c.is_ascii()
}

/// Whether a word that starts with a digit is a name and not a number such as
/// 0xFF, 1e5 or 10L.
fn digit_name(word: &[u8]) -> bool {
    let rest = word.trim_ascii_start();
    let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    let suffix = rest[digits..].to_ascii_lowercase();
    !(suffix.is_empty()
        || matches!(
            suffix.as_slice(),
            b"l" | b"s" | b"y" | b"d" | b"f" | b"bd" | b"n"
        )
        || suffix[0] == b'e' && suffix[1..].iter().all(u8::is_ascii_digit)
        || digits == 1
            && matches!(suffix[0], b'x' | b'b')
            && suffix[1..].iter().all(u8::is_ascii_hexdigit))
}

fn skip(src: &[u8], mut at: usize) -> usize {
    loop {
        let Some(rest) = src.get(at..) else {
            return src.len();
        };
        if rest.first().is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        } else if let Some(end) = comment(rest) {
            at += end;
        } else {
            return at;
        }
    }
}

fn comment(rest: &[u8]) -> Option<usize> {
    if rest.starts_with(b"--") {
        return Some(rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len()));
    }
    // Some dialects nest block comments. Without a second opening mark, or
    // without its end, the first closing mark ends the comment.
    if rest.starts_with(b"/*") {
        let (mut depth, mut i) = (1, 2);
        while i + 1 < rest.len() {
            match &rest[i..i + 2] {
                b"/*" => depth += 1,
                b"*/" => depth -= 1,
                _ => {
                    i += 1;
                    continue;
                }
            }
            i += 2;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    rest.starts_with(b"/*").then(|| {
        rest[2..]
            .windows(2)
            .position(|w| w == b"*/")
            .map_or(rest.len(), |i| i + 4)
    })
}

/// Where a placeholder ends that a program fills in, as in Python's
/// `{schema}.t`. Before a dot no dialect has anything else that looks like it.
fn placeholder(src: &[u8], at: usize, rules: &Rules) -> Option<usize> {
    let own = matches!(rules.dialect, SqlDialect::ClickHouse | SqlDialect::DuckDb)
        // ${x} belongs to a shell, and {{x}} to a template.
        || at > 0 && matches!(src[at - 1], b'$' | b'{' | b'%' | b'#');
    let word = src.get(at..)?.strip_prefix(b"{").filter(|_| !own)?;
    let len = word
        .iter()
        .take_while(|&&c| c == b'_' || c.is_ascii_alphanumeric())
        .count();
    let end = at + len + 2;
    let named = len > 0 && !word[0].is_ascii_digit() && word.get(len) == Some(&b'}');
    (named && src.get(end) == Some(&b'.')).then_some(end)
}

/// How far a bracket looks for its end. Each one of a line could read all of the
/// line otherwise. SQL Server has names of 128 characters at most.
const BRACKETED: usize = 1024;

/// The part at `at`, where its text is, and where it ends.
fn segment(
    src: &[u8],
    at: usize,
    first: bool,
    rules: &Rules,
) -> Option<(Segment, Range<usize>, usize)> {
    let quote = *src.get(at)?;
    if let Some(end) = placeholder(src, at, rules) {
        let text = String::from_utf8_lossy(&src[at..end]).into_owned();
        return Some((Segment { text, quote: 0 }, at..end, end));
    }
    let close = match quote {
        b'"' | b'`' => quote,
        b'[' => b']',
        _ => {
            // @extschema@ is a placeholder in PostgreSQL extensions.
            let start = at + usize::from(quote == b'@');
            // Before any scan, because a run of these would read itself again.
            if !matches!(src.get(start), Some(&c) if word(c) && c != b'$') {
                return None;
            }
            let len = |ok: &dyn Fn(u8) -> bool| {
                let size = src[start..].iter().take_while(|&&c| ok(c)).count();
                visited(size + 1);
                start + size
            };
            let mut end = len(&|c| rules.word(c));
            if !rules.servers {
                end -= src[start..end]
                    .iter()
                    .rev()
                    .take_while(|c| **c == b'@')
                    .count();
            }
            match src.get(start) {
                Some(b'0'..=b'9')
                    if (rules.digits || rules.bigquery && !first)
                        && digit_name(&src[start..end]) => {}
                Some(b'0'..=b'9') => return None,
                _ => {}
            }
            if (rules.bigquery || rules.dashes) && first && src.get(end) == Some(&b'-') {
                let long = len(&|c| word(c) || c == b'-');
                // Two dashes start a comment.
                let whole = src[long - 1] != b'-' && !src[end..long].windows(2).any(|w| w == b"--");
                if whole && (rules.dashes || src.get(long) == Some(&b'.')) {
                    end = long;
                }
            }
            end += usize::from(quote == b'@' && src.get(end) == Some(&b'@'));
            let text = String::from_utf8_lossy(&src[at..end]).into_owned();
            return Some((Segment { text, quote: 0 }, at..end, end));
        }
    };
    let mut text = Vec::new();
    let mut i = at + 1;
    loop {
        visited(1);
        match *src.get(i)? {
            b'\n' => return None,
            _ if quote == b'[' && i - at > BRACKETED => return None,
            c if c == close => {
                if src.get(i + 1) != Some(&close) {
                    break;
                }
                text.push(c);
                i += 2;
            }
            c => {
                text.push(c);
                i += 1;
            }
        }
    }
    // [f(1)] is a list.
    if text.is_empty() || quote == b'[' && !rules.brackets && text.contains(&b'(') {
        return None;
    }
    let text = String::from_utf8_lossy(&text).into_owned();
    Some((Segment { text, quote }, at + 1..i, i + 1))
}

/// The whole name that starts at `at`.
pub(crate) fn path_at(src: &[u8], at: usize, rules: &Rules) -> Option<Path> {
    if let Some(name) = rules.hooks.name {
        return read_path(src, at, name);
    }
    let mut path = Path {
        parts: Vec::new(),
        spans: Vec::new(),
        start: at,
        end: at,
        broken: false,
    };
    // `..t` leaves out the database and the schema. MySQL has one dot for the
    // database in force, which says nothing more than the name alone.
    let dots = src.get(at..)?.iter().take_while(|&&c| c == b'.').count();
    if dots > rules.leading {
        return None;
    }
    if rules.leading > 1 {
        for dot in at..at + dots {
            path.parts.push(Segment {
                text: String::new(),
                quote: 0,
            });
            path.spans.push(dot..dot);
        }
    }
    let first = at + dots;
    let mut next = first;
    while let Some((part, span, end)) = segment(src, next, next == first, rules) {
        if rules.bigquery && part.quote == b'`' && part.text.contains('.') {
            let mut from = span.start;
            for text in part.text.split('.') {
                path.spans.push(from..from + text.len());
                from += text.len() + 1;
                path.parts.push(Segment {
                    text: text.to_owned(),
                    quote: b'`',
                });
            }
        } else {
            path.parts.push(part);
            path.spans.push(span);
        }
        path.broken = false;
        path.end = end;
        let mut dot = skip(src, end);
        if src.get(dot) != Some(&b'.') {
            break;
        }
        let omitted = src[dot + 1..].iter().take_while(|&&c| c == b'.').count();
        // Elsewhere two dots are a range, as in PL/SQL loops.
        if omitted > rules.omitted {
            path.broken = true;
            break;
        }
        for _ in 0..omitted {
            dot += 1;
            path.parts.push(Segment {
                text: String::new(),
                quote: 0,
            });
            path.spans.push(dot..dot);
        }
        next = skip(src, dot + 1);
        path.broken = true;
    }
    while path.parts.last().is_some_and(|s| s.text.is_empty()) {
        path.parts.pop();
        path.spans.pop();
    }
    (!path.parts.is_empty()).then_some(path)
}

/// The name at `at` as the dialect's own reader splits it.
fn read_path(src: &[u8], at: usize, name: dialects::ReadName) -> Option<Path> {
    let text = src.get(at..)?;
    let text = text.get(..1024).unwrap_or(text);
    let text = match std::str::from_utf8(text) {
        Ok(text) => text,
        Err(e) => std::str::from_utf8(&text[..e.valid_up_to()]).ok()?,
    };
    let (spelled, size) = name(text).filter(|(_, size)| *size > 0)?;
    let mut path = Path {
        parts: Vec::new(),
        spans: Vec::new(),
        start: at,
        end: at + size,
        broken: false,
    };
    let mut from = 0;
    for spelling in &spelled {
        let start = from + text.get(from..)?.find(spelling.as_str())?;
        from = start + spelling.len();
        let part = Segment::parse(spelling);
        let mark = usize::from(part.quote != 0);
        path.spans.push(at + start + mark..at + from - mark);
        path.parts.push(part);
    }
    (!path.parts.is_empty()).then_some(path)
}

/// Every name in `src` from `at`, in order. The flag is false when a dot
/// precedes it, so that its first parts are something else than names.
fn paths<'a>(
    src: &'a [u8],
    mut at: usize,
    rules: &'a Rules,
) -> impl Iterator<Item = (Path, bool)> + 'a {
    let mut brackets = Brackets::default();
    std::iter::from_fn(move || {
        while at < src.len() {
            visited(1);
            let c = src[at];
            if let Some(end) = comment(&src[at..]) {
                at += end;
                continue;
            }
            let leading = || {
                let after = |b: u8| word(b) || matches!(b, b'"' | b'`' | b']' | b')' | b'}' | b'.');
                rules.leading > 0 && !src[..at].last().is_some_and(|&b| after(b))
            };
            if !word(c)
                && !matches!(c, b'"' | b'`' | b'[' | b'@' | b'{')
                && !(c == b'.' && leading())
            {
                at += 1;
                continue;
            }
            let run = || src[at..].iter().take_while(|&&c| word(c)).count();
            if c.is_ascii_digit() && !(rules.digits && digit_name(&src[at..at + run()])) {
                at += run();
                continue;
            }
            // name@link(...) calls the name, not the link.
            if c == b'@'
                && (rules.links || rules.fold == Fold::Mixed)
                && at > 0
                && (word(src[at - 1]) || src[at - 1] == b'"')
            {
                at += 1 + src[at + 1..].iter().take_while(|&&c| word(c)).count();
                continue;
            }
            let before = src[..at].trim_ascii_end();
            visited(at - before.len());
            // a[1] and ARRAY[x] are not names in brackets.
            let index = c == b'['
                && !rules.brackets
                && (before.len() == at
                    && before
                        .last()
                        .is_some_and(|&b| word(b) || matches!(b, b')' | b']' | b'"'))
                    || before
                        .len()
                        .checked_sub(5)
                        .is_some_and(|i| before[i..].eq_ignore_ascii_case(b"array")));
            let tables = rules.tables();
            let rules = if tables.dashes && table_position(before) {
                &tables
            } else {
                rules
            };
            let known = c == b'[' && at < brackets.barren;
            let found = (!index && !known)
                .then(|| path_at(src, at, rules))
                .flatten();
            let Some(path) = found else {
                if c == b'[' && !index && !known && rules.hooks.name.is_none() {
                    brackets.failed(src, at, rules);
                }
                // What follows a quote without its end is not code for sure.
                let mut open = || match c {
                    b'[' => brackets.unclosed(src, at),
                    _ => unclosed(&src[at..]),
                };
                at += if !index && open() {
                    src[at..].iter().take_while(|&&c| c != b'\n').count().max(1)
                } else {
                    1
                };
                continue;
            };
            at = path.end;
            let whole = !before.ends_with(b".") || range(before);
            return Some((path, whole));
        }
        None
    })
}

/// What one bracket shows about those behind it. Without this, every bracket of
/// a text that closes none of them would read the rest again.
#[derive(Default)]
struct Brackets {
    /// No bracket before this offset starts a name.
    barren: usize,
    /// The first `]` or `;` behind the last bracket that was looked at.
    stop: usize,
}

impl Brackets {
    /// The bracket at `at` starts no name. `segment` has the same rules.
    fn failed(&mut self, src: &[u8], at: usize, rules: &Rules) {
        let (mut i, mut list) = (at + 1, None);
        self.barren = loop {
            match src.get(i) {
                None | Some(b'\n') => break i,
                Some(b']') if src.get(i + 1) == Some(&b']') => i += 1,
                // Those behind the last parenthesis can hold a name.
                // Nor can those that are too far away.
                Some(b']') => break list.unwrap_or(at + 1).max(i.saturating_sub(BRACKETED)),
                Some(b'(') if !rules.brackets => list = Some(i),
                _ => {}
            }
            i += 1;
        };
        visited(i - at);
    }

    /// Whether nothing closes the one at `at`. A list can span lines.
    fn unclosed(&mut self, src: &[u8], at: usize) -> bool {
        if self.stop <= at {
            let rest = src[at + 1..].iter();
            self.stop = at + 1 + rest.take_while(|b| !matches!(b, b']' | b';')).count();
            visited(self.stop - at);
        }
        src.get(self.stop) != Some(&b']')
    }
}

/// Whether the quoted name that starts `src` has no end.
fn unclosed(src: &[u8]) -> bool {
    match src[0] {
        quote @ (b'"' | b'`') => !src[1..]
            .iter()
            .inspect(|_| visited(1))
            .take_while(|&&c| c != b'\n')
            .any(|&c| c == quote),
        _ => false,
    }
}

/// Whether `before` ends with the dots of a range, as in `FOR i IN 1..n(x)`.
/// Elsewhere they are a mistake in a name.
fn range(before: &[u8]) -> bool {
    static LOOP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\bfor(?:all)?\s+\w+\s+in\b[^;]*\.\.$"));
    let Some(rest) = before.strip_suffix(b"..") else {
        return false;
    };
    let number = last_word(rest).1;
    !number.is_empty() && number.iter().all(u8::is_ascii_digit)
        || LOOP.is_match(&before[before.len().saturating_sub(400)..])
}

/// Whether only a table, a view or a declared name can follow `before`.
fn table_position(before: &[u8]) -> bool {
    let (rest, verb) = last_word(before);
    let is =
        |word: &[u8], any: &[&str]| any.iter().any(|w| word.eq_ignore_ascii_case(w.as_bytes()));
    if is(verb, &["exists"]) {
        return is(last_word(rest).1, &["not", "if"]);
    }
    if !is(
        verb,
        &[
            "from",
            "join",
            "into",
            "update",
            "table",
            "view",
            "function",
            "procedure",
            "using",
        ],
    ) {
        return false;
    }
    // extract(day FROM a-b) subtracts.
    let mut depth = 0;
    for (i, c) in rest.iter().enumerate().rev().take(400) {
        match c {
            b')' => depth += 1,
            b'(' if depth == 0 => {
                let word = last_word(&rest[..i]).1;
                return !is(
                    word,
                    &["extract", "substring", "trim", "overlay", "position"],
                );
            }
            b'(' => depth -= 1,
            b';' => break,
            _ => {}
        }
    }
    true
}

/// Whether `path` stands where an object does, and not a column.
fn object_position(src: &[u8], path: &Path) -> bool {
    let before = &src[..path.start];
    let verbs = [
        "insert",
        "delete",
        "merge",
        "references",
        "exec",
        "execute",
        "call",
        "proc",
    ];
    let verb = last_word(before).1;
    table_position(before)
        || verbs
            .iter()
            .any(|w| verb.eq_ignore_ascii_case(w.as_bytes()))
        || src.get(skip(src, path.end)) == Some(&b'(')
}

/// Where the next routine starts in a routine's text. A damaged body runs on
/// until something ends it, and the calls of the next one are not its own.
pub(crate) fn own_end(src: &[u8]) -> usize {
    static NEXT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?ix); \s* (?: (?P<verb>\w+) \s+ (?:or\s+(?:replace|alter)\s+)? (?:function|procedure|proc)\s+[\w"`\[]
                | (?:function|procedure)\s+[\w"`\[\]]+\s*\. )"#,
        )
    });
    // These name a routine inside a body.
    let inside = [
        "alter", "call", "comment", "drop", "end", "exec", "execute", "perform",
    ];
    // Or without the semicolon between them, after the end of a quoted body.
    static JOINED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(\$\w*\$)\s*(?P<next>create)\s+(?:or\s+replace\s+)?(?:function|procedure)\b",
        )
    });
    let joined = JOINED.captures_iter(src).find_map(|c| {
        let (tag, next) = (c.get(1)?, c.name("next")?);
        let before = &src[..tag.start()];
        let open = before
            .windows(tag.len())
            .filter(|w| *w == tag.as_bytes())
            .count()
            % 2
            == 1;
        open.then_some(next.start())
    });
    let next = NEXT
        .captures_iter(src)
        .find(|c| {
            !c.name("verb").is_some_and(|v| {
                inside
                    .iter()
                    .any(|w| v.as_bytes().eq_ignore_ascii_case(w.as_bytes()))
            })
        })
        .and_then(|c| c.get(0))
        .map_or(src.len(), |m| m.start() + 1);
    joined.map_or(next, |joined| joined.min(next))
}

/// The word that ends `src`, and the text before it.
fn last_word(src: &[u8]) -> (&[u8], &[u8]) {
    let src = src.trim_ascii_end();
    let len = src.iter().rev().take_while(|&&c| word(c)).count();
    src.split_at(src.len() - len)
}

/// A text with many places from which a scan can start. Whoever takes it as a
/// plain slice can read all of it each time, so a test counts all of it then. The
/// methods count what they really read.
struct Text<'a>(&'a [u8]);

impl std::ops::Deref for Text<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        visited(self.0.len());
        self.0
    }
}

impl<'a> Text<'a> {
    /// The bytes before `at`, the nearest one first.
    fn back(&self, at: usize) -> impl Iterator<Item = &'a u8> {
        let src: &'a [u8] = self.0;
        src[..at].iter().rev().inspect(|_| visited(1))
    }

    fn ahead(&self, at: usize) -> impl Iterator<Item = &'a u8> {
        let src: &'a [u8] = self.0;
        src[at..].iter().inspect(|_| visited(1))
    }

    fn part(&self, range: Range<usize>) -> &'a [u8] {
        visited(range.len());
        &self.0[range]
    }

    /// Where the text before `at` ends without the white space.
    fn trimmed(&self, at: usize) -> usize {
        at - self
            .back(at)
            .take_while(|c| c.is_ascii_whitespace())
            .count()
    }

    /// The first match from `at`. `^` matches there too.
    fn find(&self, pattern: &Regex, at: usize) -> Option<(usize, usize)> {
        let found = pattern.find(&self.0[at..]);
        visited(found.as_ref().map_or(self.0.len() - at, |m| m.end()));
        found.map(|m| (at + m.start(), at + m.end()))
    }

    /// Where the match at `at` ends. The pattern has to start with `^`.
    fn after(&self, pattern: &Regex, at: usize) -> Option<usize> {
        let end = pattern.find(self.0.get(at..)?)?.end();
        visited(end);
        Some(at + end)
    }
}

/// Whether `path` is called without an argument list: `CALL p`, `EXEC p @x`,
/// `EXEC @rc = p`, or PL/SQL's `p;`.
fn invoked(text: &Text, path: &Path, rules: &Rules) -> bool {
    let src = text.0;
    let is =
        |word: &[u8], any: &[&str]| any.iter().any(|w| word.eq_ignore_ascii_case(w.as_bytes()));
    let bare = path.parts.len() == 1 && path.parts[0].quote == 0;
    let name = path.last().as_bytes();
    if path.parts[0].quote == 0 && path.parts[0].text.starts_with('@') {
        return false;
    }
    let before = src[..path.start].trim_ascii_end();
    if (rules.servers || rules.fold == Fold::Mixed) && batch(text, path, rules) {
        return true;
    }
    let (mut rest, mut verb) = last_word(before);
    if let Some(assigned) = before.strip_suffix(b"=") {
        let (at, _) = last_word(assigned);
        let Some(at) = at.strip_suffix(b"@") else {
            return false;
        };
        (rest, verb) = last_word(at);
    }
    if is(verb, &["call", "exec", "execute"]) && !rest.ends_with(b".") {
        // Elsewhere EXECUTE x runs a prepared statement or a string.
        return !(bare
            && (!rules.execute && is(verb, &["execute"])
                || is(
                    name,
                    &["as", "function", "immediate", "on", "procedure", "sql"],
                )));
    }
    let statement = before.ends_with(b";") || is(verb, &["begin", "else", "loop", "then"]);
    let word = [
        "begin", "commit", "continue", "end", "exit", "null", "return", "rollback",
    ];
    statement && src.get(skip(src, path.end)) == Some(&b';') && !(bare && is(name, &word))
}

/// Whether `path` opens a batch of SQL Server: `hr.p @x = 1` runs `hr.p`
/// without EXEC there, and only there.
fn batch(src: &Text, path: &Path, rules: &Rules) -> bool {
    static GO: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?im)^[ \t]*go(?:[ \t]+\d+)?[ \t\r]*$"));
    let end = src.trimmed(path.start);
    let first = if end == 0 {
        // Only GO shows the dialect of an undetermined file. Nothing but the
        // first name of a text gets here.
        rules.servers || GO.is_match(src)
    } else {
        last_go(src, end).is_some_and(|line| GO.is_match(src.part(line..end)))
    };
    if !first || path.broken {
        return false;
    }
    let word = [
        "begin",
        "call",
        "checkpoint",
        "commit",
        "end",
        "exec",
        "execute",
        "print",
        "return",
        "rollback",
        "throw",
    ];
    if path.parts.len() == 1
        && path.parts[0].quote == 0
        && word.iter().any(|w| path.last().eq_ignore_ascii_case(w))
    {
        return false;
    }
    let next = skip(src.0, path.end);
    let value = ["null", "default"];
    let gap = src.part(path.end..next);
    match src.ahead(next).next() {
        None | Some(b';' | b'@' | b',' | b'\'' | b'-' | b'$' | b'0'..=b'9') => true,
        Some(_) => {
            gap.contains(&b'\n')
                || value.iter().any(|w| {
                    let end = next + w.len();
                    end <= src.0.len() && src.part(next..end).eq_ignore_ascii_case(w.as_bytes())
                })
        }
    }
}

/// Where the line that ends at `end` starts, if it can be GO with its count. This
/// looks at two words at most, because a file can be one line with any number of
/// names.
fn last_go(src: &Text, end: usize) -> Option<usize> {
    let blank = |c: &&u8| matches!(c, b' ' | b'\t');
    let back = |end: usize, ok: &dyn Fn(&&u8) -> bool| end - src.back(end).take_while(ok).count();
    let mut go = back(end, &|c| c.is_ascii_digit() || !c.is_ascii());
    if go < end {
        go = back(go, &blank);
    }
    let start = go.checked_sub(2)?;
    if !src.part(start..go).eq_ignore_ascii_case(b"go") {
        return None;
    }
    let line = back(start, &blank);
    matches!(src.back(line).next(), None | Some(b'\n')).then_some(line)
}

/// The names that are called. `text` has its comments and literals blanked, as
/// `calls` returns it.
pub(crate) fn sites(text: &str, rules: &Rules) -> Vec<Path> {
    let src = text.as_bytes();
    let text = Text(src);
    // x.a b(...) names columns or repeats a name by mistake. Nothing is called.
    let mut alias = None;
    paths(src, 0, rules)
        .filter(move |(path, _)| {
            let after = alias.replace((path.end, path.parts.len() > 1));
            !after.is_some_and(|(end, qualified)| qualified && skip(src, end) == path.start)
        })
        .filter(|(path, whole)| {
            *whole
                && !path.broken
                && !rules.remote(src, path)
                && (src.get(skip(src, path.end)) == Some(&b'(') || invoked(&text, path, rules))
        })
        .filter_map(|(mut path, _)| {
            // @x.value(...) is a method of a variable, but @fn(...) is an
            // operator before a call.
            let single = path.parts.len() == 1;
            let first = path.parts.first_mut()?;
            if first.quote == 0 && first.text.starts_with('@') && !first.text.ends_with('@') {
                if !single {
                    return None;
                }
                first.text.remove(0);
                path.spans[0].start += 1;
                path.start += 1;
            }
            Some(path)
        })
        .collect()
}

/// A call whose result the routine returns.
pub(crate) struct Returned {
    pub name: String,
    pub kind: &'static str,
    pub detail: String,
    /// Where the last part of the callee's name is.
    pub at: usize,
}

/// `RETURN hr.fn(x)`, and `v := hr.fn(x)` before `RETURN v`. The patterns that
/// all languages share read neither a qualifier nor an upper-case RETURN.
/// `text` is blanked as for `sites`.
pub(crate) fn returned(text: &str) -> Vec<Returned> {
    static RETURN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\breturn\s+(?:\(\s*)?(?:query\s+)?(?:select\s+)?"));
    static ASSIGN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)(?: (?P<plain>@?[a-z_]\w*)\s*:= | \b(?:set|select)\s+(?P<set>@?[a-z_]\w*)\s*:?= )\s*
            | \bselect\s+(?P<into>)",
        )
    });
    static INTO: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\s*into\s+(?:strict\s+)?(@?[a-z_]\w*)"));
    static VARIABLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(@?[a-z_]\w*)\s*\)?\s*(?:;|$|\bend\b)"));
    let src = text.as_bytes();
    let rules = Rules::of(SqlDialect::Generic);
    let call = |at: usize| {
        let path = path_at(src, at, &rules).filter(|p| !p.broken)?;
        (src.get(skip(src, path.end)) == Some(&b'(')).then_some(path)
    };
    let lower = |b: &[u8]| String::from_utf8_lossy(b).to_lowercase();
    let mut assigned = Vec::new();
    for c in ASSIGN.captures_iter(src) {
        let Some(all) = c.get(0) else { continue };
        let found = call(all.end());
        if let Some(v) = c.name("plain").or_else(|| c.name("set")) {
            assigned.push((all.start(), lower(v.as_bytes()), found));
        } else if let Some(path) = found {
            // SELECT hr.fn(x) INTO v
            let end = paren_end(src, skip(src, path.end)).and_then(|e| src.get(e..));
            if let Some(v) = end.and_then(|e| INTO.captures(e)).and_then(|c| c.get(1)) {
                assigned.push((all.start(), lower(v.as_bytes()), Some(path)));
            }
        }
    }
    let mut out = Vec::new();
    for m in RETURN.find_iter(src) {
        if let Some(path) = call(m.end()) {
            out.push(Returned {
                name: path.last().to_owned(),
                kind: "return_flow",
                detail: path.last().to_owned(),
                at: path.at(),
            });
            continue;
        }
        let Some(v) = VARIABLE.captures(&src[m.end()..]).and_then(|c| c.get(1)) else {
            continue;
        };
        let v = lower(v.as_bytes());
        // The last assignment counts, even if it is not a call.
        let last = assigned
            .iter()
            .rev()
            .find(|(at, name, _)| *at < m.start() && *name == v);
        if let Some((_, _, Some(path))) = last {
            out.push(Returned {
                name: path.last().to_owned(),
                kind: "assigned_return_flow",
                detail: format!("{} -> {v}", path.last()),
                at: path.at(),
            });
        }
    }
    out
}

/// Spell each placeholder before a dot as a word that the grammar knows. Returns
/// these words with what they stand for.
pub(super) fn fill(src: &mut [u8], dialect: SqlDialect) -> Vec<(String, String)> {
    static OPEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\w+\}\."));
    if !crate::next::use_family("SQL") || !OPEN.is_match(src) {
        return Vec::new();
    }
    let mut filled = Vec::new();
    let rules = Rules::standard(dialect);
    let code = dialect.scan(src, Mask::Literals);
    for at in (0..code.len()).filter(|&i| code[i] == b'{') {
        if let Some(end) = placeholder(&code, at, &rules) {
            let text = |src: &[u8]| String::from_utf8_lossy(&src[at..end]).into_owned();
            let written = text(src);
            (src[at], src[end - 1]) = (b'_', b'_');
            filled.push((text(src), written));
        }
    }
    filled.sort_unstable();
    filled.dedup();
    filled
}

/// What `SqlRules::references` does unless a dialect replaces it.
pub(super) fn references(src: &[u8], masked: &mut [u8], dialect: SqlDialect) {
    // Other selections read the text as it is.
    if crate::next::use_family("SQL") {
        let code = dialect.scan(src, Mask::RoutineBody);
        project(&code, masked, &Rules::of(dialect));
    }
}

/// Spell the names that the grammar cannot read in a way that it can: names in
/// brackets, parts left out, more than three parts, and words with a dash, an
/// `@` or a digit in front. `code` is the text without comments and string
/// contents, as `scan` leaves it for `Mask::RoutineBody`. Every offset and line
/// break holds, and names are read from the original text.
pub(super) fn project(code: &[u8], masked: &mut [u8], rules: &Rules) {
    for (path, whole) in paths(code, 0, rules) {
        if !whole || path.broken || rules.bigquery && path.parts[0].quote == b'`' {
            continue;
        }
        // Two dots in a column are a mistake, and the grammar reports it.
        let omitted = path.parts.iter().any(|p| p.text.is_empty());
        if omitted && !object_position(code, &path) {
            continue;
        }
        let mut named = Vec::new();
        for (part, span) in path.parts.iter().zip(&path.spans) {
            if part.text.is_empty() {
                masked[span.start] = b' ';
                continue;
            }
            named.push(span.clone());
            if part.quote == 0 {
                for i in span.clone() {
                    if matches!(code[i], b'-' | b'@') || i == span.start && code[i].is_ascii_digit()
                    {
                        masked[i] = b'_';
                    }
                }
                continue;
            }
            // A doubled delimiter is one character of the name.
            for i in span.clone() {
                if code[i] == b'"' || code[i] == b']' {
                    masked[i] = b'_';
                }
            }
            if part.quote == b'[' {
                masked[span.start - 1] = b'"';
                masked[span.end] = b'"';
            }
        }
        // The grammar reads three parts. The first ones become one word.
        if let Some(extra) = named.len().checked_sub(3).filter(|&n| n > 0) {
            let quoted = |i: usize| path.parts[i].quote != 0;
            let last = path.spans.iter().position(|s| *s == named[extra]);
            let end = named[extra].end + usize::from(last.is_some_and(quoted));
            let head = &mut masked[path.start..end];
            if !head.contains(&b'\n') {
                for c in head {
                    if !c.is_ascii_alphanumeric() {
                        *c = b'_';
                    }
                }
            }
        }
    }
}

/// A bare name that is syntax or a built-in function.
pub(crate) fn builtin(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "array"
            | "cast"
            | "coalesce"
            | "count"
            | "date_part"
            | "exists"
            | "extract"
            | "function"
            | "greatest"
            | "if"
            | "least"
            | "lower"
            | "max"
            | "min"
            | "nullif"
            | "procedure"
            | "sum"
            | "upper"
            | "values"
    )
}

/// The schemas that a statement selects, or None once it resets them.
type Selected = Option<Vec<Vec<Segment>>>;

#[derive(Clone)]
struct Synonym {
    path: Vec<Segment>,
    target: Vec<Segment>,
    public: bool,
}

/// `ALTER TABLE a.t SET SCHEMA b`, `ALTER SCHEMA b TRANSFER a.t`.
#[derive(Debug)]
struct Move {
    at: usize,
    path: Vec<Segment>,
    schema: Vec<Segment>,
    /// What the statement names, if it says so.
    routine: Option<bool>,
}

/// What one file says about names besides its definitions.
struct Facts<'a> {
    file: &'a File,
    rules: Rules,
    /// The system that its dialect belongs to, if anything tells the dialect.
    family: Option<SqlDialect>,
    /// Its neighbours or a trial decided the dialect.
    guessed: bool,
    /// Its definitions.
    defs: Range<usize>,
    /// The databases that the file selects. None for one that nobody can read.
    databases: Vec<(usize, Option<Segment>)>,
    /// The types it creates, each with the one it is derived from.
    under: Vec<(Vec<Segment>, Vec<Segment>)>,
    /// What stands alone in its text, and so is no schema.
    words: std::sync::OnceLock<HashSet<String>>,
    /// In order of their offsets.
    selected: Vec<(usize, Selected)>,
    /// Which of them set `search_path`. That one replaces the lookup in the
    /// schema of the caller, which PostgreSQL does not have.
    searched: HashSet<usize>,
    /// `SET PATH`: where to look for routines.
    paths: Vec<(usize, Selected)>,
    /// `SET search_path` clauses of routines.
    clauses: Vec<(usize, Vec<Vec<Segment>>)>,
    /// Other places that assign it, such as a clause whose SET is misspelled.
    doubtful: Vec<usize>,
    /// The same clauses in `ALTER FUNCTION`, with the routine's name.
    alters: Vec<(Vec<Segment>, Vec<Vec<Segment>>)>,
    synonyms: Vec<Synonym>,
    moves: Vec<Move>,
    /// A dollar quote has no end, so statements and bodies cannot be told apart.
    unclosed: bool,
}

impl<'a> Facts<'a> {
    fn read(f: &'a File, rules: Rules) -> Self {
        static HINT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"(?i)\b(?:use|search_path|current_schema|schema|database|dataset_id|dataset_project_id|catalog|synonym|alias|path|current_path|under)\b",
            )
        });
        static SELECT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"(?ix)(?:
                \b(?P<path>set\s+(?:session\s+|local\s+)?search_path\s*(?:=|to\b))
                | \b(?P<reset>reset\s+search_path\b)
                | \b(?P<config>select\s+(?:pg_catalog\s*\.\s*)?set_config\s*\()
                | \b(?P<routines>set\s+(?:current\s+)?(?:path|current_path)\b\s*=?)
                | \b(?P<alter>alter\s+(?:function|procedure|routine)\b)
                | \b(?P<create>create\s+(?:or\s+replace\s+)?(?:transient\s+)?schema\b
                    (?:\s+if\s+not\s+exists\b)?(?:\s+authorization\b)?)
                | \b(?P<schema>set\s+(?:(?:current|session|local|global)\s+)?schema\b\s*(?:=|to\b)?
                    | alter\s+session\s+set\s+current_schema\s*=
                    | set\s+@@dataset_id\s*=
                    | (?:set\s+session|ss)\s+database\b
                    | use\s+schema\b)
                | (?P<project>\bset\s+@@dataset_project_id\s*= | \b(?:use|set)\s+catalog\b
                    | \bcreate\s+(?:or\s+replace\s+)?(?:transient\s+)?database\b(?:\s+if\s+not\s+exists\b)?)
                | \b(?P<use>use\b(?:\s+database\b)?|database\b)
                )\s*",
            )
        });
        static CLAUSE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)\bset\s+search_path\s*(?:=|to\b)\s*"));
        static SYNONYM: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"(?i)\bcreate\s+(?:or\s+(?:replace|alter)\s+)?(?:(?:non)?editionable\s+)?(?P<public>public\s+)?(?:synonym|alias)\s+(?:if\s+not\s+exists\s+)?",
            )
        });
        static UNDER: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)\bcreate\s+(?:or\s+replace\s+)?(?:(?:non)?editionable\s+)?type\s+")
        });
        static PARENT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"(?i)^(?:\s+(?:force|authid\s+\w+|accessible\s+by\s*\([^)]*\)))*\s+under\s+",
            )
        });
        let src = f.content.as_slice();
        let mut facts = Self {
            file: f,
            rules,
            family: None,
            guessed: false,
            defs: 0..0,
            databases: Vec::new(),
            under: Vec::new(),
            words: std::sync::OnceLock::new(),
            selected: Vec::new(),
            searched: HashSet::new(),
            moves: Vec::new(),
            paths: Vec::new(),
            clauses: Vec::new(),
            doubtful: Vec::new(),
            alters: Vec::new(),
            synonyms: Vec::new(),
            unclosed: rules.dollars && open_dollar(src),
        };
        if !HINT.is_match(src) {
            return facts;
        }
        let dialect = f.sql().dialect;
        let code = dialect.scan(src, Mask::Literals);
        let code = Text(&code);
        let routines = Spans::of(f.symbols.iter().filter(|s| s.kind == "function"));
        let mut lines = Lines::default();
        // The next semicolon and the next SET clause.
        let (mut stop, mut set) = (Ahead::default(), Ahead::default());
        let mut elements = Ahead::default();
        for c in SELECT.captures_iter(&code) {
            let Some(all) = c.get(0) else { continue };
            if c.name("path").is_some() {
                let list = schemas(src, all.end(), &facts.rules);
                if routines.hold(all.start()) {
                    facts.clauses.push((all.start(), list.unwrap_or_default()));
                } else if lines.statement_start(&code, all.start()) {
                    facts.searched.insert(all.start());
                    facts.selected.push((all.start(), list));
                }
                continue;
            }
            // SQL Server needs no semicolon between statements.
            let line = || {
                let mut before = code.back(all.start());
                before.find(|b| !matches!(b, b' ' | b'\t'))
            };
            let start = lines.statement_start(&code, all.start())
                || rules.servers && c.name("use").is_some() && matches!(line(), None | Some(b'\n'));
            if !start {
                continue;
            }
            if c.name("reset").is_some() {
                facts.selected.push((all.start(), None));
                continue;
            }
            if c.name("config").is_some() {
                if let Some(list) = configured(src, all.end(), &facts.rules) {
                    facts.searched.insert(all.start());
                    facts.selected.push((all.start(), list));
                }
                continue;
            }
            if c.name("routines").is_some() {
                let current = facts.selected(all.start()).cloned();
                let list = search_path(src, all.end(), &facts.rules, &current.unwrap_or_default());
                facts.paths.push((all.start(), Some(list)));
                continue;
            }
            let Some(path) = name_or_literal(src, all.end(), &facts.rules) else {
                // USE $(name) selects a database that only the caller knows.
                if c.name("use").or(c.name("project")).is_some() {
                    facts.databases.push((all.start(), None));
                }
                continue;
            };
            let end = path.end.min(code.0.len());
            if c.name("project").is_some() {
                // Only Snowflake goes on in the database that it creates.
                let word = all.as_bytes().trim_ascii_end();
                let create = word.first().is_some_and(|b| b.eq_ignore_ascii_case(&b'c'));
                if !create || rules.scope == Scope::Snowflake {
                    facts
                        .databases
                        .push((all.start(), path.parts.into_iter().next()));
                }
                continue;
            }
            if c.name("alter").is_some() {
                let stop = stop.from(end, |from| {
                    let size = code.ahead(from).position(|&b| b == b';')?;
                    Some((from + size, ()))
                });
                let set = set.from(end, |from| code.find(&CLAUSE, from));
                let set = set.filter(|(at, _)| stop.is_none_or(|(stop, ())| *at < stop));
                let list = set.and_then(|(_, at)| schemas(src, at, &facts.rules));
                if let Some(list) = list {
                    facts.alters.push((path.parts, list));
                }
                continue;
            }
            let snowflake = facts.rules.scope == Scope::Snowflake;
            if c.name("create").is_some() {
                let end = schema_elements(&code, path.end, &mut elements);
                if let Some(end) = end {
                    let before = facts.selected(all.start()).cloned();
                    facts.selected.push((all.start(), Some(vec![path.parts])));
                    facts.selected.push((end, before));
                } else if snowflake {
                    facts.selected.push((all.start(), Some(vec![path.parts])));
                }
                continue;
            }
            // Only the next byte counts, because a line can hold many of these.
            let blank = |b: &&u8| **b != b'\n' && b.is_ascii_whitespace();
            let mut next = code.ahead(end).skip_while(blank);
            if !matches!(next.next(), None | Some(b'\n' | b';')) {
                continue;
            }
            let word = path.parts.len() == 1 && path.parts[0].quote == 0;
            let user = word
                && [
                    "user",
                    "session_user",
                    "system_user",
                    "current_user",
                    "default",
                ]
                .iter()
                .any(|w| path.last().eq_ignore_ascii_case(w));
            let long = path.parts.len() > 1;
            if c.name("use").is_some()
                && (long || rules.scope != Scope::Schema || rules.fold == Fold::Mixed)
                || long && snowflake
            {
                facts
                    .databases
                    .push((all.start(), path.parts.first().cloned()));
            }
            let list = (!(c.name("use").is_none() && user)).then(|| vec![path.parts]);
            if c.name("use").is_none() || facts.rules.scope == Scope::Schema {
                // In PostgreSQL SET SCHEMA is SET search_path.
                if c.name("use").is_none() && facts.rules.fold == Fold::Lower {
                    facts.searched.insert(all.start());
                }
                facts.selected.push((all.start(), list));
            } else if snowflake {
                let list = list.filter(|l| l[0].len() > 1);
                facts.selected.push((all.start(), list));
            }
        }
        static ASSIGNED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)(\bset\s+(?:session\s+|local\s+)?)?\bsearch_path\s*(?:=|to\b)")
        });
        let assigned = ASSIGNED.captures_iter(&code).filter(|c| c.get(1).is_none());
        facts.doubtful = assigned.filter_map(|c| Some(c.get(0)?.start())).collect();
        facts.selected.sort_by_key(|(at, _)| *at);
        facts.moves = moves(src, &code, &facts.rules);
        facts.moves.retain(|m| !routines.hold(m.at));
        for m in UNDER.find_iter(&code) {
            let Some(own) = path_at(src, m.end(), &rules) else {
                continue;
            };
            let parent = code.after(&PARENT, own.end);
            if let Some(parent) = parent.and_then(|at| path_at(src, at, &rules)) {
                facts.under.push((own.parts, parent.parts));
            }
        }
        for c in SYNONYM.captures_iter(&code) {
            let Some(m) = c.get(0) else { continue };
            let Some(mut path) = path_at(src, m.end(), &facts.rules) else {
                continue;
            };
            let at = skip(src, path.end);
            if !src
                .get(at..at + 3)
                .is_some_and(|w| w.eq_ignore_ascii_case(b"for"))
            {
                continue;
            }
            let Some(mut target) = path_at(src, skip(src, at + 3), &facts.rules) else {
                continue;
            };
            // Db2: CREATE ALIAS a FOR TABLE b.
            let kind = ["table", "module", "sequence"];
            if target.parts.len() == 1 && kind.iter().any(|k| target.last().eq_ignore_ascii_case(k))
            {
                if let Some(named) = path_at(src, skip(src, target.end), &facts.rules) {
                    target = named;
                }
            }
            let public = c.name("public").is_some();
            let schema = facts.selected(m.start()).and_then(|list| list.first());
            if let Some(schema) = schema.filter(|_| !public && path.parts.len() == 1) {
                path.parts.splice(0..0, schema.iter().cloned());
            }
            if !facts.rules.remote(src, &target) {
                facts.synonyms.push(Synonym {
                    path: path.parts,
                    target: target.parts,
                    public,
                });
            }
        }
        facts
    }

    /// The database of a definition, if its name or a statement before it says so.
    fn holds<'s>(&'s self, full: &'s [Segment], member: bool, at: usize) -> Option<&'s Segment> {
        let temporary = full.last().is_some_and(|s| s.text.starts_with('#'));
        if !self.rules.databases || member || temporary {
            return None;
        }
        // USE can name the schema in an undetermined file.
        let current = || self.database(at).filter(|_| self.rules.fold != Fold::Mixed);
        let named = full.len().checked_sub(3).map(|i| &full[i]);
        named.filter(|s| !s.text.is_empty()).or_else(current)
    }

    fn selected(&self, at: usize) -> Option<&Vec<Vec<Segment>>> {
        let i = self.selected.partition_point(|(from, _)| *from <= at);
        self.selected[..i].last()?.1.as_ref()
    }

    /// Whether CALL stands before `at`. It runs a procedure, and the lists of what
    /// the system defines hold functions.
    fn runs(&self, at: usize) -> bool {
        let before = self.file.content.get(..at).unwrap_or_default();
        last_word(before).1.eq_ignore_ascii_case(b"call")
    }

    /// The database in force, if the text selects one.
    fn database(&self, at: usize) -> Option<&Segment> {
        let i = self.databases.partition_point(|(from, _)| *from <= at);
        self.databases[..i].last()?.1.as_ref()
    }

    /// Whether the text uses `name` as something else than a qualifier: as a
    /// variable, an alias, a column or a table.
    fn alone(&self, name: &str) -> bool {
        let words = self.words.get_or_init(|| {
            let code = self.rules.dialect.scan(&self.file.content, Mask::Calls);
            let role = [
                "authorization",
                "database",
                "login",
                "owner",
                "role",
                "schema",
                "to",
                "use",
                "user",
            ];
            let mut words = HashSet::new();
            let (mut at, mut before) = (0, String::new());
            while at < code.len() {
                let len = code[at..].iter().take_while(|&&c| word(c)).count();
                if len == 0 {
                    at += 1;
                    continue;
                }
                let text = String::from_utf8_lossy(&code[at..at + len]).to_lowercase();
                let quoted = matches!(code.get(at + len), Some(b'"' | b'`' | b']'));
                let dotted = code.get(skip(&code, at + len + usize::from(quoted))) == Some(&b'.')
                    || at > 0 && code[at - 1] == b'.';
                if !dotted && !role.contains(&before.as_str()) {
                    words.insert(text.clone());
                }
                before = text;
                at += len;
            }
            words
        });
        words.contains(&name.to_lowercase())
    }

    /// The search path in force, if the text sets one. An empty one says
    /// nothing about the routines: pg_dump sets it for its own statements.
    fn searched(&self, at: usize) -> Option<&Vec<Vec<Segment>>> {
        let i = self.selected.partition_point(|(from, _)| *from <= at);
        let (from, list) = self.selected[..i].last()?;
        list.as_ref()
            .filter(|l| !l.is_empty() && self.searched.contains(from))
    }

    fn path(&self, at: usize) -> Option<&Vec<Vec<Segment>>> {
        let i = self.paths.partition_point(|(from, _)| *from <= at);
        self.paths[..i].last()?.1.as_ref()
    }

    fn clause(&self, d: &Def<'_>) -> Option<&Vec<Vec<Segment>>> {
        let range = d.symbol.source_start_byte..d.symbol.source_end_byte;
        if d.symbol.kind != "function" {
            return None;
        }
        let full: Vec<_> = d.full.iter().collect();
        // ALTER runs after CREATE, and the last one counts.
        let altered = self.alters.iter().rev().find(|(name, _)| {
            (name.len() > 1 || d.bare) && self.rules.ends(&name.iter().collect::<Vec<_>>(), &full)
        });
        let written = || {
            let i = self.clauses.partition_point(|(at, _)| *at < range.start);
            self.clauses.get(i).filter(|(at, _)| range.contains(at))
        };
        altered
            .map(|(_, list)| list)
            .or_else(|| written().map(|(_, list)| list))
    }
}

/// Whether a dollar quote has no end. Strings, names and comments can hold
/// the same mark, and so can a body with another tag.
fn open_dollar(src: &[u8]) -> bool {
    if !src.contains(&b'$') {
        return false;
    }
    let mut at = 0;
    while at < src.len() {
        if let Some(end) = comment(&src[at..]) {
            at += end;
            continue;
        }
        match src[at] {
            quote @ (b'\'' | b'"') => {
                // Only E'...' has escapes.
                let escapes = at > 0
                    && src[at - 1].eq_ignore_ascii_case(&b'e')
                    && (at == 1 || !word(src[at - 2]));
                at += 1;
                while at < src.len() && src[at] != quote {
                    at += 1 + usize::from(escapes && src[at] == b'\\');
                }
                at += 1;
            }
            b'$' if at == 0 || !word(src[at - 1]) => {
                let tag = src[at + 1..]
                    .iter()
                    .take_while(|&&c| word(c) && c != b'$')
                    .count();
                let digit = src.get(at + 1).is_some_and(u8::is_ascii_digit);
                if digit || src.get(at + 1 + tag) != Some(&b'$') {
                    at += 1;
                    continue;
                }
                let mark = &src[at..at + tag + 2];
                let body = at + mark.len();
                let Some(len) = src[body..].windows(mark.len()).position(|w| w == mark) else {
                    return true;
                };
                at = body + len + mark.len();
            }
            _ => at += 1,
        }
    }
    false
}

fn moves(src: &[u8], code: &[u8], rules: &Rules) -> Vec<Move> {
    static MOVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)\balter\s+(?:
                (?P<routine>function|procedure|routine|aggregate)
                | (?P<table>(?:foreign\s+)?table|(?:materialized\s+)?view)
                | (?P<transfer>schema)
            )\s+(?:if\s+exists\s+)?(?:only\s+)?",
        )
    });
    static SET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*\*?\s*set\s+schema\s+"));
    static TRANSFER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\s*transfer\s+(?:object\s*::\s*)?"));
    MOVE.captures_iter(code)
        .filter_map(|c| {
            let all = c.get(0)?;
            let first = path_at(src, all.end(), rules)?;
            let transfer = c.name("transfer").is_some();
            let mut at = first.end;
            let next = skip(src, at);
            if !transfer && code.get(next) == Some(&b'(') {
                at = paren_end(code, next)?;
            }
            let verb = if transfer { &TRANSFER } else { &SET };
            let verb = verb.find(code.get(at..)?)?;
            let second = path_at(src, at + verb.end(), rules)?;
            // TRANSFER TYPE::t moves neither a table nor a routine.
            if first.broken || second.broken || code[second.end..].starts_with(b"::") {
                return None;
            }
            let (path, schema) = if transfer {
                (second.parts, first.parts)
            } else {
                (first.parts, second.parts)
            };
            Some(Move {
                at: all.start(),
                path,
                schema,
                routine: (!transfer).then(|| c.name("routine").is_some()),
            })
        })
        .collect()
}

/// Where the tables and views that CREATE SCHEMA holds end, if it has any.
/// `at` is the end of the schema's name.
fn schema_elements(code: &Text, at: usize, ahead: &mut Ahead<()>) -> Option<usize> {
    static ELEMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(?:\s+authorization\s+\S+)?\s+create\s+(?:table|view|index|unique|trigger|sequence)\b",
        )
    });
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?im);|^\s*go\s*$"));
    code.after(&ELEMENT, at)?;
    let end = ahead.from(at, |from| Some((code.find(&END, from)?.0, ())));
    Some(end.map_or(code.0.len(), |(end, ())| end))
}

/// The value of `set_config('search_path', value, ...)`, from after its
/// parenthesis.
fn configured(src: &[u8], at: usize, rules: &Rules) -> Option<Selected> {
    let setting = name_or_literal(src, skip(src, at), rules)?;
    if !setting.last().eq_ignore_ascii_case("search_path") {
        return None;
    }
    let comma = skip(src, setting.end);
    let start = skip(src, comma + 1);
    if src.get(comma) != Some(&b',') || src.get(start) != Some(&b'\'') {
        return None;
    }
    let end = start + 1 + src[start + 1..].iter().position(|&b| b == b'\'')?;
    Some(schemas(&src[..end], skip(&src[..end], start + 1), rules))
}

/// Whether only the session that creates this function has it.
fn temporary(s: &Symbol) -> bool {
    static CREATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^create\s+(?:or\s+replace\s+)?(?:temp|temporary)\s+(?:aggregate\s+)?function\b",
        )
    });
    s.kind == "function" && CREATE.is_match(s.signature.as_bytes())
}

/// The schemas in `SET PATH`. `current` stands for the words that mean the
/// schema in force. The system's own schemas hold nothing of the repository.
fn search_path(
    src: &[u8],
    at: usize,
    rules: &Rules,
    current: &[Vec<Segment>],
) -> Vec<Vec<Segment>> {
    let mut list = Vec::new();
    let mut at = skip(src, at);
    while let Some(path) = name_or_literal(src, at, rules) {
        at = skip(src, path.end);
        let word = path.parts.len() == 1 && path.parts[0].quote == 0;
        let name = path.last().to_ascii_lowercase();
        // These words begin with the system's own functions in Databricks.
        let system = matches!(name.as_str(), "default_path" | "path" | "system_path");
        if rules.dialect == SqlDialect::Databricks && word && system {
            list.push(vec![Segment {
                text: "builtin".to_owned(),
                quote: 0,
            }]);
        }
        match name.as_str() {
            "current_schema" | "current_database" | "default_path" | "path" if word => {
                list.extend_from_slice(current);
            }
            "system_path" | "user" | "session_user" | "system_user" | "current_user"
            | "current_path"
                if word => {}
            // Db2: SYSTEM PATH, CURRENT PATH, CURRENT PACKAGE PATH.
            "system" | "current" if word => {
                while let Some(more) = path_at(src, at, rules) {
                    at = skip(src, more.end);
                }
            }
            _ => list.push(path.parts),
        }
        if src.get(at) != Some(&b',') {
            break;
        }
        at = skip(src, at + 1);
    }
    list
}

/// The next place of one kind, for questions that go forward in a text. Without
/// this, each statement of a text that has none would read all of the rest.
#[derive(Default)]
struct Ahead<T> {
    /// The answer, and the place from which it was searched.
    known: Option<(usize, Option<(usize, T)>)>,
}

impl<T: Copy> Ahead<T> {
    fn from(
        &mut self,
        at: usize,
        find: impl FnOnce(usize) -> Option<(usize, T)>,
    ) -> Option<(usize, T)> {
        match self.known {
            Some((from, found)) if from <= at && found.is_none_or(|(found, _)| at <= found) => {
                found
            }
            _ => {
                let found = find(at);
                self.known = Some((at, found));
                found
            }
        }
    }
}

/// The parts of a text that some symbols cover.
struct Spans {
    /// By their start, each with the furthest end up to there.
    ends: Vec<(usize, usize)>,
}

impl Spans {
    fn of<'a>(symbols: impl Iterator<Item = &'a Symbol>) -> Self {
        let mut ends: Vec<_> = symbols
            .map(|s| (s.source_start_byte, s.source_end_byte))
            .collect();
        ends.sort_unstable();
        let mut last = 0;
        for (_, end) in &mut ends {
            last = last.max(*end);
            *end = last;
        }
        Self { ends }
    }

    fn hold(&self, at: usize) -> bool {
        let i = self.ends.partition_point(|(start, _)| *start <= at);
        i > 0 && at < self.ends[i - 1].1
    }
}

/// Where the line of a place starts, for places that go forward in a text. A
/// file can be one line with any number of statements.
#[derive(Default)]
struct Lines {
    read: usize,
    /// The first byte of the line that is not blank.
    first: Option<usize>,
}

impl Lines {
    /// Whether a statement can start at `at`.
    fn statement_start(&mut self, code: &Text, at: usize) -> bool {
        let end = code.trimmed(at);
        for (i, c) in (self.read..end).zip(code.part(self.read.min(end)..end)) {
            match c {
                b'\n' => self.first = None,
                c if !c.is_ascii_whitespace() => self.first = self.first.or(Some(i)),
                _ => {}
            }
        }
        self.read = self.read.max(end);
        let first = self.first.unwrap_or(end);
        matches!(code.back(end).next(), None | Some(b';' | b'/'))
            // A psql command ends with its line.
            || code.ahead(first).next().filter(|_| first < end) == Some(&b'\\')
            || end - first == 2 && code.part(first..end).eq_ignore_ascii_case(b"go")
    }
}

fn name_or_literal(src: &[u8], at: usize, rules: &Rules) -> Option<Path> {
    if src.get(at) != Some(&b'\'') {
        return path_at(src, at, rules);
    }
    let end = at + 1 + src[at + 1..].iter().position(|&b| b == b'\'')?;
    // DuckDB reads a path in the string.
    if rules.lists && rules.fold != Fold::Mixed {
        if let Some(path) = path_at(&src[..end], at + 1, rules).filter(|p| p.end == end) {
            return Some(Path {
                end: end + 1,
                ..path
            });
        }
    }
    Some(Path {
        parts: vec![Segment {
            text: String::from_utf8_lossy(&src[at + 1..end]).into_owned(),
            quote: b'"',
        }],
        spans: vec![at + 1..end],
        start: at,
        end: end + 1,
        broken: false,
    })
}

fn schemas(src: &[u8], mut at: usize, rules: &Rules) -> Selected {
    let mut list = Vec::new();
    if rules.lists && src.get(at) == Some(&b'\'') {
        let inner = &src[at + 1..];
        let inner = &inner[..inner.iter().position(|&b| b == b'\'').unwrap_or(0)];
        if inner.contains(&b',') {
            let end = at + 1 + inner.len();
            return schemas(&src[..end], skip(&src[..end], at + 1), rules);
        }
    }
    while let Some(path) = name_or_literal(src, at, rules) {
        let name = path.last();
        if path.parts.len() == 1 && path.parts[0].quote == 0 && name.eq_ignore_ascii_case("default")
        {
            return None;
        }
        // These hold no definitions of the repository. An extension can have
        // some in pg_catalog.
        if !matches!(name, "" | "$user" | "pg_temp") {
            list.push(path.parts);
        }
        at = skip(src, path.end);
        if src.get(at) != Some(&b',') {
            break;
        }
        at = skip(src, at + 1);
    }
    Some(list)
}

/// What other files can observe of `f` beyond its symbols. A cached
/// resolution of another file is stale once this changes.
pub(crate) fn stamp(f: &File) -> Vec<u8> {
    let facts = Facts::read(f, rules(f));
    let mut text = format!(
        "{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}",
        facts.rules,
        facts.selected,
        facts.databases,
        facts.under,
        facts.paths,
        facts.clauses,
        facts.alters,
        facts.moves
    );
    for s in &facts.synonyms {
        text.push_str(&format!("{:?}{:?}{}", s.path, s.target, s.public));
    }
    for s in &f.symbols {
        text.push_str(&format!("{:?}", read(f, s, &facts.rules, 0).0));
    }
    text.into_bytes()
}

/// The exact parts of a symbol's name, and where its source spells it.
fn read(f: &File, s: &Symbol, rules: &Rules, depth: usize) -> (Vec<Segment>, Option<usize>) {
    let (parts, at) = spelled(f, s, rules, depth);
    let text = || {
        let text = f.content.get(s.source_start_byte..s.source_end_byte)?;
        std::str::from_utf8(text).ok()
    };
    let own = (templates().declared_name)(&s.signature, &s.name)
        .or_else(|| rules.hooks.declared?(text()?, &s.qualified_name))
        .filter(|own| !own.is_empty());
    match own {
        Some(own) => (own.iter().map(|part| Segment::parse(part)).collect(), at),
        None => (parts, at),
    }
}

/// No keyword is needed: the name is the first one in the declaration that
/// reads like the symbol's.
fn spelled(f: &File, s: &Symbol, rules: &Rules, depth: usize) -> (Vec<Segment>, Option<usize>) {
    let end = s.source_end_byte.min(f.content.len());
    let src = &f.content[..end];
    let part = |text: &str| Segment {
        text: text.to_owned(),
        quote: 0,
    };
    // A template can write any part of a name.
    let authored = !s
        .qualified_name
        .contains(['{', '%', '&', '$', '@', ':', '<']);
    let mut supplied = None;
    for (path, whole) in paths(src, s.source_start_byte.min(end), rules).take(64) {
        let spelled = path
            .spans
            .iter()
            .map(|r| String::from_utf8_lossy(&src[r.clone()]))
            .collect::<Vec<_>>()
            .join(".");
        // The grammar drops the # of a temporary table, a digit in front and
        // every part after the third.
        let plain = spelled.trim_start_matches(|c: char| c == '#' || c.is_ascii_digit());
        // Around a dot or a word too many, the grammar makes up a name:
        // `hr.f` for `hr..f`, `f` for `VIEW .f`, `VIEW.f` for `VIEW hr.f`.
        let text = path.parts.iter().map(|p| p.text.as_str());
        let text = text.collect::<Vec<_>>().join(".");
        let ends = |a: &str, b: &str| {
            let at = a.len().checked_sub(b.len());
            at.and_then(|at| Some((a.get(..at)?, a.get(at..)?)))
                .is_some_and(|(rest, end)| {
                    end.eq_ignore_ascii_case(b) && (rest.is_empty() || rest.ends_with('.'))
                })
        };
        // `{db:Identifier}.t` only leaves the schema open.
        let before = src[..path.start].trim_ascii_end().strip_suffix(b".");
        let placeholder = before.is_some_and(|b| b.ends_with(b"}"));
        let verb = ["function", "procedure", "table", "view"];
        let headless = path.parts.len() > 1
            && path.parts[0].quote == 0
            && verb
                .iter()
                .any(|v| path.parts[0].text.eq_ignore_ascii_case(v));
        let other = [&spelled, &text]
            .iter()
            .all(|t| !ends(t, &s.qualified_name) && !ends(&s.qualified_name, t));
        if authored
            && (headless || !whole && !placeholder || other)
            && s.qualified_name.rsplit('.').next() == Some(path.last())
        {
            let parts = std::iter::once(part("")).chain(path.parts);
            return (parts.collect(), None);
        }
        if spelled == s.qualified_name
            || plain == s.qualified_name
            || text == s.qualified_name
            || path.parts.len() > 3
                && spelled
                    .strip_prefix(&s.qualified_name)
                    .is_some_and(|rest| rest.starts_with('.'))
        {
            return (path.parts, Some(path.start));
        }
        let prefix = s
            .qualified_name
            .strip_suffix(&spelled)
            .and_then(|p| p.strip_suffix('.'))
            .filter(|p| whole && depth < 8 && !p.is_empty() && !p.ends_with('.'));
        let Some(prefix) = prefix else {
            continue;
        };
        // A package names its members without repeating its own name.
        let Some(owner) = f.symbols.iter().find(|o| o.qualified_name == prefix) else {
            // CREATE SCHEMA supplies the schema of what it holds.
            supplied.get_or_insert_with(|| {
                let parts = prefix.split('.').map(part).chain(path.parts);
                (parts.collect(), Some(path.start))
            });
            continue;
        };
        let mut parts = read(f, owner, rules, depth + 1).0;
        parts.extend(path.parts);
        return (parts, Some(path.start));
    }
    supplied.unwrap_or_else(|| (s.qualified_name.split('.').map(part).collect(), None))
}

/// Whether a name that its source does not spell is what an edit left of one:
/// a part is missing, as in `hr.()`, or holds the word next to it, as in
/// `FUNCTION hr.f`. A template can put anything there.
fn torn(name: &[Segment]) -> bool {
    let odd = |c: char| c.is_whitespace() || matches!(c, '"' | '`' | '[' | ']');
    name.iter().all(|part| !part.text.contains(['{', '%']))
        && name
            .iter()
            .any(|part| part.text.is_empty() || part.quote == 0 && part.text.contains(odd))
}

/// What the signature of a routine can mean by the name of a type.
#[derive(Default)]
pub(crate) struct Types<'a> {
    /// The system of each file, if anything tells. Empty without the SQL family.
    families: HashMap<&'a str, Option<SqlDialect>>,
}

impl<'a> Types<'a> {
    pub fn new(inv: &'a Inventory) -> Self {
        let mut types = Self::default();
        if crate::next::use_family("SQL") {
            let files = inv.files.iter().filter(|f| f.language == "SQL");
            let of = |f: &'a File| (f.path.as_str(), f.sql().dialect.family());
            types.families = files.map(of).collect();
        }
        types
    }

    /// Whether `name` in the signature of `s` can be `to`: in the same system,
    /// and in the schema or package that is written in front of it.
    pub fn fits(&self, f: &File, s: &Symbol, name: &str, to: &Symbol) -> bool {
        let (Some(from), Some(other)) = (
            self.families.get(f.path.as_str()),
            self.families.get(to.file_path.as_str()),
        ) else {
            return true;
        };
        if from.is_some() && other.is_some() && from != other {
            return false;
        }
        let Some((owner, _)) = to.qualified_name.rsplit_once('.') else {
            return true;
        };
        let owner = owner.rsplit('.').next().unwrap_or(owner);
        let rules = Rules::of(f.sql().dialect);
        let mut written = paths(s.signature.as_bytes(), 0, &rules)
            .map(|(path, _)| path)
            .filter(|path| path.last().eq_ignore_ascii_case(name))
            .peekable();
        written.peek().is_none()
            || written.any(|path| {
                let schema = path.parts.len().checked_sub(2).map(|i| &path.parts[i]);
                schema.is_none_or(|q| {
                    q.text.is_empty() || q.open() || q.text.eq_ignore_ascii_case(owner)
                })
            })
    }
}

/// Whether more of a name follows the one that is declared at `at`, as in
/// `hr..f`, `hr.()`, `"hr"f()`, `hr hr.f()` and `FUNCTION FUNCTION f()`. No
/// dialect has a word with a dot behind it there. The declaration is at `from`.
fn cut(src: &[u8], from: usize, at: usize, rules: &Rules) -> bool {
    // A reader can make up a name, which then stands somewhere in the body.
    let head = src.get(from..at).unwrap_or_default();
    if head.iter().any(|c| matches!(c, b'\'' | b'(' | b';')) {
        return false;
    }
    let Some(path) = path_at(src, at, rules) else {
        return false;
    };
    let (Some(name), end) = (path.parts.last(), path.end) else {
        return false;
    };
    let dot = |at: Option<usize>| at.and_then(|i| src.get(i)) == Some(&b'.');
    // `hr. AS` has no name before the AS.
    let last = path.spans.last().map_or(0, |s| s.start);
    let spaced = last > at && src[last - 1].is_ascii_whitespace();
    if dot(end.checked_sub(1)) || spaced && name.text.eq_ignore_ascii_case("as") {
        return true;
    }
    let rest = &src[end..];
    let space = rest.iter().take_while(|c| c.is_ascii_whitespace()).count();
    let after = &rest[space..];
    let size = after.iter().take_while(|&&c| word(c)).count();
    if size == 0 {
        // Two dots can make a range, and `...` leaves something out.
        return dot(Some(end));
    }
    let before = src[..at].trim_ascii_end();
    let from = before.iter().rposition(|&c| !word(c)).map_or(0, |i| i + 1);
    let alone = path.parts.len() == 1 && name.quote == 0;
    let same = |w: &[u8]| alone && w.eq_ignore_ascii_case(name.text.as_bytes());
    if same(&after[..size]) {
        return true;
    }
    let twice = same(&before[from..]);
    let glued = space == 0 && name.quote != 0 && !after[..size].eq_ignore_ascii_case(b"as");
    match after.get(size) {
        Some(b'.') => true,
        Some(b'(') => twice || glued,
        _ => false,
    }
}

pub(crate) struct Def<'a> {
    pub symbol: &'a Symbol,
    pub skip: bool,
    /// Where its file spells the name.
    pub name_at: Option<usize>,
    /// Its own name is damaged, so nobody can say which object this is. It
    /// uses nothing for sure, and no name means it.
    pub torn: bool,
    /// The name as written, after the schema in force if it names none.
    full: Vec<Segment>,
    /// It names no schema, and nothing in its file selects one.
    bare: bool,
    /// It names no schema.
    relative: bool,
    /// It belongs to a package, to a type or to the routine around it.
    member: bool,
    /// How many of them are around it.
    depth: usize,
    /// The system of its file, if anything tells.
    family: Option<SqlDialect>,
    /// Something other than its file tells.
    guessed: bool,
    /// The database it is in, if its name or its file says so.
    database: Option<Segment>,
    /// Where the file moves the object to another schema.
    until: Option<(&'a str, usize)>,
    /// Where the file gives it this name instead of its first one.
    since: Option<(&'a str, usize)>,
}

/// Where a name is used.
#[derive(Clone, Copy)]
pub(crate) struct Use<'n> {
    pub file: &'n str,
    pub at: usize,
    pub owner: Option<&'n Symbol>,
}

/// How to look for a name.
#[derive(Clone, Copy, Default)]
struct Look {
    /// Only among the definitions in the file itself.
    only_here: bool,
    /// The name is called, so it means no table.
    call: bool,
    /// How many synonyms led here.
    depth: usize,
}

/// Definitions of one object: overloads, redefinitions, or a package's
/// specification and body.
#[derive(Default)]
pub(crate) struct Found<'n, 'a> {
    pub defs: Vec<&'n Def<'a>>,
    /// Whether the text decides it, without assuming a schema.
    pub sure: bool,
    /// The name has a schema, and the only definition names none at all.
    pub guess: bool,
}

/// The exact names of every SQL definition in the workspace.
#[derive(Default)]
pub(crate) struct Index<'a> {
    defs: Vec<Def<'a>>,
    named: Candidates,
    ids: HashMap<&'a str, usize>,
    files: HashMap<&'a str, Facts<'a>>,
    /// By the last part of their names.
    synonyms: HashMap<String, Vec<(&'a str, Synonym)>>,
    /// The types with the ones they are derived from, by the same.
    under: HashMap<String, Vec<(Vec<Segment>, Vec<Segment>)>>,
    /// What the dialects add to the linker for this repository.
    pub passes: Vec<Box<dyn passes::Pass + 'a>>,
}

impl<'a> Index<'a> {
    pub fn new(inv: &'a Inventory) -> Self {
        Self {
            passes: passes::start(inv),
            ..Self::with(inv, rules)
        }
    }

    fn with(inv: &'a Inventory, rules: impl Fn(&File) -> Rules) -> Self {
        let mut index = Self::default();
        if !crate::next::use_family("SQL") {
            return index;
        }
        let files = || inv.files.iter().filter(|f| f.language == "SQL");
        let key = |name: &[Segment]| {
            name.last()
                .map_or_else(String::new, |s| s.text.to_lowercase())
        };
        for f in files() {
            let mut facts = Facts::read(f, rules(f));
            facts.family = facts.rules.dialect.family();
            facts.guessed = f.sql().is_guess();
            let containers: HashMap<&str, &Symbol> = f
                .symbols
                .iter()
                .filter(|s| matches!(s.kind.as_str(), "module" | "type" | "function"))
                .map(|s| (s.id.as_str(), s))
                .collect();
            // What holds `s` and is part of its name.
            let holder = |s: &Symbol| {
                let c = *containers.get(s.container_id.as_str())?;
                let rest = s.qualified_name.strip_prefix(c.qualified_name.as_str());
                let named = s.kind == "function" && rest.is_some_and(|r| r.starts_with('.'));
                (c.kind == "module" || named).then_some(c)
            };
            let first = index.defs.len();
            for s in &f.symbols {
                let (mut full, name_at) = read(f, s, &facts.rules, 0);
                let depth = std::iter::successors(holder(s), |c| holder(c))
                    .take(8)
                    .count();
                let member = depth > 0;
                let relative = full.len() == 1 + depth;
                let schema = relative
                    .then(|| facts.selected(s.source_start_byte)?.first())
                    .flatten();
                if let Some(schema) = schema {
                    full.splice(0..0, schema.iter().cloned());
                }
                let d = Def {
                    symbol: s,
                    skip: f.skip,
                    name_at,
                    torn: match name_at {
                        Some(at) => cut(&f.content, s.source_start_byte, at, &facts.rules),
                        None => torn(&full),
                    },
                    bare: relative && schema.is_none(),
                    relative,
                    member,
                    depth,
                    family: facts.family,
                    guessed: facts.guessed,
                    database: facts.holds(&full, member, s.source_start_byte).cloned(),
                    full,
                    until: None,
                    since: None,
                };
                index.insert(d);
            }
            facts.defs = first..index.defs.len();
            for s in &facts.synonyms {
                let named = index.synonyms.entry(key(&s.path)).or_default();
                named.push((f.path.as_str(), s.clone()));
            }
            for pair in &facts.under {
                index
                    .under
                    .entry(key(&pair.0))
                    .or_default()
                    .push(pair.clone());
            }
            index.files.insert(&f.path, facts);
        }
        for f in &inv.files {
            let moves = index.files.get_mut(f.path.as_str());
            for m in moves
                .map(|f| std::mem::take(&mut f.moves))
                .into_iter()
                .flatten()
            {
                index.relocate(&f.path, m);
            }
        }
        index
    }

    fn insert(&mut self, d: Def<'a>) {
        let i = self.defs.len();
        self.named.add(i, &d);
        self.ids.insert(d.symbol.id.as_str(), i);
        self.defs.push(d);
    }

    /// Give a definition its new name. The symbol keeps its first one, which
    /// its ID contains.
    fn relocate(&mut self, file: &'a str, m: Move) {
        let rules = self.rules(file);
        let place = Use {
            file,
            at: m.at,
            owner: None,
        };
        let found = self.find(&m.path, place, &rules, &|d| match d.symbol.kind.as_str() {
            "function" => m.routine != Some(false) && !d.member,
            "table" | "view" => m.routine != Some(true),
            _ => false,
        });
        // One of several overloads is not worth a guess.
        let [only] = found.defs.as_slice() else {
            return;
        };
        let Some(&old) = self.ids.get(only.symbol.id.as_str()) else {
            return;
        };
        let was = &self.defs[old];
        let Some((last, schema)) = was.full.split_last() else {
            return;
        };
        let kept = schema.len().saturating_sub(m.schema.len());
        let mut full = schema[..kept].to_vec();
        full.extend(m.schema);
        full.push(last.clone());
        let now = Def {
            symbol: was.symbol,
            skip: was.skip,
            name_at: was.name_at,
            torn: was.torn,
            full,
            bare: false,
            relative: false,
            member: false,
            depth: 0,
            family: was.family,
            guessed: was.guessed,
            database: was.database.clone(),
            until: None,
            since: Some((file, m.at)),
        };
        let until = Some((file, m.at));
        self.named
            .change(old, &mut self.defs[old], |d| d.until = until);
        self.insert(now);
    }

    pub fn rules(&self, file: &str) -> Rules {
        self.files
            .get(file)
            .map_or_else(|| Rules::of(SqlDialect::Generic), |f| f.rules)
    }

    pub fn def(&self, s: &Symbol) -> Option<&Def<'a>> {
        self.ids.get(s.id.as_str()).map(|&i| &self.defs[i])
    }

    /// Whether `from` lies in what holds `to`, so that it can call a routine
    /// that is local to it.
    pub fn visible(&self, from: &Symbol, to: &Symbol) -> bool {
        let holder = self.ids.get(to.container_id.as_str());
        holder.is_some_and(|&i| {
            let c = self.defs[i].symbol;
            c.file_path == from.file_path
                && c.source_start_byte <= from.source_start_byte
                && from.source_end_byte <= c.source_end_byte
        })
    }

    /// The definitions of the same object and kind as `s`: all of them, or
    /// enough to see whether there are several.
    pub fn twins(&self, s: &Symbol, rules: &Rules, all: bool) -> Vec<&Def<'a>> {
        let Some(own) = self.def(s) else {
            return Vec::new();
        };
        let Some((last, rest)) = own.full.split_last() else {
            return Vec::new();
        };
        let schema = rest.last().map_or("", |s| &s.text);
        let like = |d: &Def<'_>| {
            d.symbol.kind == s.kind
                && same_object(own, d, rules)
                && self.kin(&s.file_path, d)
                && own
                    .database
                    .as_ref()
                    .zip(d.database.as_ref())
                    .is_none_or(|(a, b)| rules.same(a, b))
        };
        let qualifiers = rules.defaults.iter().copied().chain([schema, ""]);
        self.named.alike(&self.defs, last, qualifiers, all, &like)
    }

    /// Whether scripts of one system can hold both. A file whose system nobody
    /// knows can belong to any.
    fn kin(&self, file: &str, d: &Def<'_>) -> bool {
        let own = self.files.get(file).and_then(|f| f.family);
        d.symbol.file_path == file || own.zip(d.family).is_none_or(|(a, b)| a == b)
    }

    /// Whether `name` can reach the database of `d`: None if it is another one,
    /// and false if nothing says that it is the same.
    fn reach(&self, name: &[Segment], at: Use<'_>, d: &Def<'_>, rules: &Rules) -> Option<bool> {
        if !rules.databases || d.member {
            return Some(true);
        }
        let place = name.len().checked_sub(3).map(|i| &name[i]);
        let named = place.filter(|s| !s.text.is_empty());
        let current = self.files.get(at.file).and_then(|f| f.database(at.at));
        if named.into_iter().chain(&d.database).any(Segment::open) {
            return Some(named == d.database.as_ref() && d.symbol.file_path == at.file);
        }
        // SQL Server finds these from every database.
        let shared = |s: &Segment| s.text.eq_ignore_ascii_case("master");
        let system = rules.servers && d.symbol.name.to_ascii_lowercase().starts_with("sp_");
        if named.is_none() && system && d.database.as_ref().is_some_and(shared) {
            return Some(true);
        }
        match (named, current, &d.database) {
            (Some(a), _, Some(b)) | (Some(a), Some(b), None) => rules.same(a, b).then_some(true),
            (Some(_), None, None) => Some(false),
            (None, Some(a), Some(b)) if rules.fold != Fold::Mixed => {
                rules.same(a, b).then_some(true)
            }
            (None, _, Some(_)) => Some(d.full.len() < 3),
            (None, _, None) => Some(true),
        }
    }

    /// What `name` means where a table, a view or a statement uses it.
    pub fn find(
        &self,
        name: &[Segment],
        at: Use<'_>,
        rules: &Rules,
        accept: &dyn Fn(&Def<'a>) -> bool,
    ) -> Found<'_, 'a> {
        self.find_from(name, at, rules, accept, Look::default())
    }

    /// What `name` means where it is called.
    pub fn find_call(
        &self,
        name: &[Segment],
        at: Use<'_>,
        rules: &Rules,
        accept: &dyn Fn(&Def<'a>) -> bool,
    ) -> Found<'_, 'a> {
        let look = Look {
            call: true,
            ..Look::default()
        };
        self.find_from(name, at, rules, accept, look)
    }

    /// The same, but only among the definitions in the file itself.
    pub fn find_here(
        &self,
        name: &[Segment],
        at: Use<'_>,
        rules: &Rules,
        accept: &dyn Fn(&Def<'a>) -> bool,
    ) -> Found<'_, 'a> {
        let look = Look {
            only_here: true,
            ..Look::default()
        };
        self.find_from(name, at, rules, accept, look)
    }

    fn find_from<'n>(
        &'n self,
        name: &[Segment],
        at: Use<'_>,
        rules: &Rules,
        accept: &dyn Fn(&Def<'a>) -> bool,
        look: Look,
    ) -> Found<'n, 'a> {
        let Some((last, qualifier)) = name.split_last() else {
            return Found::default();
        };
        let facts = self.files.get(at.file);
        let owner = at.owner.and_then(|s| self.def(s));
        let scopes = owner.map(Def::scopes).unwrap_or_default();
        let start = at.owner.map_or(at.at, |s| s.source_start_byte);
        let clause = facts.zip(owner).and_then(|(f, d)| f.clause(d));
        let searched = facts.and_then(|f| f.searched(start));
        let path = facts.and_then(|f| f.path(start));
        let selected = facts.and_then(|f| f.selected(start));
        let accept_all = accept;
        let like = |d: &Def<'a>| {
            !d.torn
                && accept(d)
                && d.full.last().is_some_and(|s| rules.same(last, s))
                && d.named(at, !qualifier.is_empty())
                && self.kin(at.file, d)
        };
        let accept = |d: &Def<'a>| like(d) && self.reach(name, at, d, rules).is_some();
        // SELF is the object that a method belongs to. Nothing else has its
        // methods but its type and those that this one is derived from.
        let oracle = matches!(rules.dialect, SqlDialect::Oracle | SqlDialect::Generic);
        let object = qualifier
            .first()
            .filter(|s| oracle && s.quote == 0 && s.text.eq_ignore_ascii_case("self"));
        let types = object.and(at.owner).and_then(|s| self.types(s, rules));
        let own = owner.and_then(|d| d.full.last());
        let mut qualifiers: Vec<&str> = vec![""];
        qualifiers.extend(rules.defaults);
        if let Some(types) = &types {
            if qualifier.len() > 1 {
                return Found::default();
            }
            qualifiers.extend(types.iter().filter_map(|t| Some(t.last()?.text.as_str())));
        } else if let Some(q) = qualifier.last() {
            qualifiers.push(&q.text);
        } else {
            qualifiers.extend(rules.system);
            qualifiers.extend(own.map(|s| s.text.as_str()));
            let ends = scopes.iter().filter_map(|s| Some(s.last()?.text.as_str()));
            qualifiers.extend(ends);
            for list in [clause, searched, path, selected].into_iter().flatten() {
                qualifiers.extend(list.iter().filter_map(|s| Some(s.last()?.text.as_str())));
            }
        }
        let query = Query {
            last,
            qualifiers,
            relative: !qualifier.is_empty(),
            file: at.file,
            here: facts.map_or(0..0, |f| f.defs.clone()),
            count: !look.only_here,
            only_here: look.only_here,
        };
        let all = self.named.find(&self.defs, &query, rules, &accept);
        if all.is_empty() && self.synonyms.is_empty() {
            return Found::default();
        }
        // Of two systems, a name means the object in its own one. What says
        // nothing about its system or its database can be another object.
        let family = facts.and_then(|f| f.family);
        let guessed = facts.is_some_and(|f| f.guessed);
        // A guessed dialect says where to look. What it finds is certain only
        // if both sides write the same schema, and if the definition's file
        // tells its dialect or lies in the caller's folder.
        let agreed = |d: &Def<'_>| {
            let folder = |path: &str| path.rfind('/').map(|i| path[..i].to_owned());
            let near = || folder(&d.symbol.file_path) == folder(at.file);
            !(guessed || d.guessed) || !qualifier.is_empty() && !d.bare && (!d.guessed || near())
        };
        let done = |mut defs: Vec<&'n Def<'a>>, sure: bool| {
            if family.is_some() && defs.iter().any(|d| d.family == family) {
                defs.retain(|d| d.family == family);
            }
            let known = |d: &&Def<'_>| {
                (d.symbol.file_path == at.file || d.family == family && agreed(d))
                    && self.reach(name, at, d, rules) == Some(true)
            };
            let sure = sure && defs.iter().all(known);
            Found {
                defs,
                sure,
                guess: false,
            }
        };
        let synonym = || self.synonym(name, at, rules, accept_all, look);
        if !qualifier.is_empty() {
            if let Some(types) = types {
                let hits = types.iter().find_map(|name| {
                    let scope: Vec<_> = name.iter().collect();
                    let hits = all
                        .iter()
                        .copied()
                        .filter(|d| d.member && d.within(&scope, rules));
                    Some(narrow(hits.collect(), last, rules)).filter(|hits| !hits.is_empty())
                });
                return done(hits.unwrap_or_default(), true);
            }
            let (defs, sure) = Self::qualified(name, at.file, &all, &scopes, rules);
            if !defs.is_empty() {
                // `db.dbo.t` can also be one whose script leaves the database open.
                let open = |d: &Def<'a>| {
                    d.database.is_none()
                        && d.symbol.file_path != at.file
                        && self.reach(name, at, d, rules).is_none()
                        && rules.ends(
                            &name.iter().collect::<Vec<_>>(),
                            &d.full.iter().collect::<Vec<_>>(),
                        )
                        && like(d)
                };
                if qualifier.len() > 1 && self.named.any(&self.defs, last, &open) {
                    return Found::default();
                }
                return done(defs, sure);
            }
            let found = synonym();
            if !found.defs.is_empty() {
                return found;
            }
            let mut rest: Vec<_> = all.into_iter().filter(|d| d.bare && !d.member).collect();
            if rest.iter().any(|d| d.symbol.file_path == at.file) {
                rest.retain(|d| d.symbol.file_path == at.file);
            }
            if rest.is_empty()
                || !self.schema(qualifier, last, at.file, rules)
                || self.named.elsewhere(&self.defs, last, &accept)
            {
                return Found::default();
            }
            return Found {
                guess: true,
                ..done(narrow(rest, last, rules), false)
            };
        }
        if facts.is_some_and(|f| f.unclosed) {
            return Found::default();
        }
        let within = |schema: &[&Segment]| {
            let hits = all.iter().copied().filter(|d| d.within(schema, rules));
            narrow(hits.collect(), last, rules)
        };
        let first = |list: &[Vec<Segment>]| {
            let mut hits = list.iter().map(|s| within(&s.iter().collect::<Vec<_>>()));
            hits.find(|hits| !hits.is_empty())
        };
        let system = |list: &[Vec<Segment>]| {
            let name = rules.system.map(|s| Segment {
                text: s.to_owned(),
                quote: 0,
            });
            let listed = |name: &Segment| {
                list.iter()
                    .any(|s| matches!(&s[..], [s] if rules.same(s, name)))
            };
            name.filter(|name| !listed(name))
                .map(|name| within(&[&name]))
                .unwrap_or_default()
        };
        let hits = system(clause.or(searched).map_or(&[], |list| &list[..]));
        if !hits.is_empty() {
            return done(hits, true);
        }
        let home = Home::of(rules.dialect);
        let supplied = supplied(rules.dialect, &rules.fold(last), look.call);
        // PostgreSQL picks one of all functions of this name on the path by its
        // arguments, wherever the path has pg_catalog. Nothing here compares them.
        // Databricks has one function of a name, and looks for its own after the
        // temporary ones and before those of the current schema.
        let databricks = rules.dialect == SqlDialect::Databricks;
        let session = |d: &&Def<'_>| d.symbol.file_path == at.file && temporary(d.symbol);
        let plain = supplied == Supplied::No
            || databricks
                && (all.iter().copied().any(|d| session(&d))
                    || facts.is_some_and(|f| f.runs(at.at)));
        // It defines no procedure, so CALL means the first schema's own, if the
        // path lists pg_catalog behind that one.
        let ahead = |list: &[Vec<Segment>]| {
            let system = |s: &Vec<Segment>| match (&s[..], rules.system) {
                ([s], Some(system)) => s.text.eq_ignore_ascii_case(system),
                _ => false,
            };
            list.iter().skip(1).any(system)
                && first(&list[..1]).is_some()
                && facts.is_some_and(|f| f.runs(at.at))
        };
        if let Some(list) = clause {
            // The routine replaces the search path, so nothing else counts.
            return done(first(list).unwrap_or_default(), plain || ahead(list));
        }
        let inside = |s: &Symbol| {
            let range = s.source_start_byte..s.source_end_byte;
            facts.is_some_and(|f| {
                let i = f.doubtful.partition_point(|at| *at < range.start);
                f.doubtful.get(i).is_some_and(|at| range.contains(at))
            })
        };
        if at.owner.is_some_and(inside) {
            return Found::default();
        }
        if let Some(list) = searched {
            return match first(list) {
                Some(hits) => done(hits, plain || ahead(list)),
                None => {
                    // Another file can run with any of these schemas selected.
                    let other = |d: &&Def<'_>| d.bare && !d.member && d.symbol.file_path != at.file;
                    let rest = all.iter().copied().filter(other).collect();
                    done(narrow(rest, last, rules), false)
                }
            };
        }
        // A routine sees the ones declared in it before all others.
        if let Some(owner) = at.owner.filter(|s| s.kind == "function") {
            let inner = |d: &&Def<'_>| d.member && d.symbol.container_id == owner.id.as_str();
            let hits = narrow(all.iter().copied().filter(inner).collect(), last, rules);
            if !hits.is_empty() {
                return done(hits, true);
            }
        }
        // Several scripts can hold a package of this name. The caller's own
        // comes first, and another one only if nothing else has the name.
        let packages = owner.map_or(0, |d| d.depth + usize::from(d.symbol.kind == "module"));
        // Where no statement says which schemas are searched, a name is certain
        // only if everything that has it is one object.
        let free: Vec<_> = all.iter().copied().filter(|d| !d.member).collect();
        let only = free.windows(2).all(|d| same_object(d[0], d[1], rules));
        let certain = plain && (home == Home::First || only);
        // The last places to look are off the path, unless someone changed it.
        // A name that only they have can be the system's own just as well.
        let last_resort = certain && lists_all(rules.dialect);
        // BigQuery: a routine or a view has to write the dataset of a persistent
        // function. No page says so of procedures, and they are read the same.
        let reached = |hits: &[&Def<'_>]| {
            let near = |d: &&Def<'_>| scopes.iter().any(|s| d.within(s, rules));
            !rules.bigquery || scopes.is_empty() || hits.iter().all(near)
        };
        let here = |d: &&Def<'_>| d.symbol.file_path == at.file;
        // A temporary function has no dataset, so nobody can write one.
        if rules.bigquery {
            let own = |d: &&Def<'_>| here(d) && temporary(d.symbol);
            let hits = narrow(free.iter().copied().filter(own).collect(), last, rules);
            if !hits.is_empty() {
                return done(hits, true);
            }
        }
        let mut other = Vec::new();
        for (i, scope) in scopes.iter().enumerate() {
            let mut hits = within(scope);
            if i < packages && !hits.is_empty() {
                if !hits.iter().any(here) {
                    if other.is_empty() {
                        other = hits;
                    }
                    continue;
                }
                hits.retain(here);
            }
            // Elsewhere the caller's schema is a guess, and comes last.
            if i >= packages && home == Home::Path {
                break;
            }
            if !hits.is_empty() {
                return done(hits, other.is_empty() && (i < packages || certain));
            }
        }
        // SET PATH says where the system's own functions come.
        let mut ahead = databricks;
        for schema in path.into_iter().flatten() {
            ahead &= !matches!(&schema[..], [.., s] if s.text.eq_ignore_ascii_case("builtin"));
            let mut hits = within(&schema.iter().collect::<Vec<_>>());
            hits.retain(|d| rules.path_tables || d.symbol.kind == "function");
            if !hits.is_empty() {
                return done(hits, other.is_empty() && (plain || ahead));
            }
        }
        if let Some(hits) = selected.and_then(|list| first(list)) {
            let sure = other.is_empty() && plain && reached(&hits);
            return done(hits, sure);
        }
        let standard = |d: &&Def<'_>| {
            d.bare && !d.member
                || d.full.len() > 1 && !d.member && rules.default(&d.full[d.full.len() - 2])
        };
        let hits = narrow(all.iter().copied().filter(standard).collect(), last, rules);
        if !hits.is_empty() {
            let sure = other.is_empty() && certain && reached(&hits);
            return done(hits, sure);
        }
        // No place that is left is on the path, so the system's own is meant.
        if supplied == Supplied::Yes {
            return Found::default();
        }
        let found = synonym();
        if !found.defs.is_empty() {
            return found;
        }
        if !other.is_empty() {
            return done(other, false);
        }
        if home == Home::Path {
            let hits = scopes.iter().skip(packages).map(|scope| within(scope));
            if let Some(hits) = hits.into_iter().find(|hits| !hits.is_empty()) {
                let sure = certain && lists_most(rules.dialect, &rules.fold(last));
                return done(hits, sure);
            }
        }
        if rules.strict && !scopes.is_empty() || at.owner.is_none() && selected.is_some() {
            return found;
        }
        // MySQL has no path, so a name that it defines never means a routine of
        // another database.
        let mysql = matches!(rules.dialect, SqlDialect::MySql | SqlDialect::MariaDb);
        let runs = facts.is_some_and(|f| f.runs(at.at));
        if mysql && supplied != Supplied::No && !runs {
            return found;
        }
        // A role or database setting can put any schema on the search path.
        // A package member needs its package in every dialect.
        done(narrow(free, last, rules), last_resort)
    }

    /// The type that the method `s` belongs to, after it those that it is
    /// derived from, the nearest one first.
    fn types(&self, s: &Symbol, rules: &Rules) -> Option<Vec<Vec<Segment>>> {
        let holder = |d: &&Def<'a>| {
            self.ids
                .get(d.symbol.container_id.as_str())
                .map(|&i| &self.defs[i])
        };
        let holders = std::iter::successors(self.def(s), holder).skip(1).take(8);
        let mut name = holders
            .into_iter()
            .find(|d| d.symbol.kind == "type")?
            .full
            .clone();
        let mut types = vec![name.clone()];
        while types.len() < 16 {
            let scope: Vec<_> = name.iter().collect();
            let own = name
                .last()
                .and_then(|s| self.under.get(&s.text.to_lowercase()));
            let mut parents = own.into_iter().flatten().filter_map(|(own, parent)| {
                rules
                    .ends(&scope, &own.iter().collect::<Vec<_>>())
                    .then_some(parent)
            });
            let Some(parent) = parents.next() else {
                break;
            };
            if parents.any(|other| other != parent) {
                break;
            }
            // A bare name is in the schema of the derived type.
            let schema = if parent.len() == 1 {
                &name[..name.len() - 1]
            } else {
                &[]
            };
            name = schema.iter().chain(parent).cloned().collect();
            types.push(name.clone());
        }
        Some(types)
    }

    /// Whether the qualifier of `last` can be a schema that no script names.
    fn schema(&self, qualifier: &[Segment], last: &Segment, file: &str, rules: &Rules) -> bool {
        let Some(name) = qualifier.last() else {
            return false;
        };
        let text = name.text.to_lowercase();
        // These belong to the system, or to the row that a trigger sees.
        let system = [
            "pg_catalog",
            "pg_toast",
            "pg_temp",
            "information_schema",
            "sys",
            "system",
            "sysibm",
            "sysproc",
            "sysfun",
            "syscat",
            "mysql",
            "performance_schema",
            "msdb",
            "tempdb",
            "dbc",
            "standard",
            "htp",
            "htf",
            "self",
            "super",
            "new",
            "old",
            "inserted",
            "deleted",
            "excluded",
            "safe",
            "net",
            "keys",
            "aead",
            "hll_count",
            "snowflake",
        ];
        let prefixes = [
            "dbms_", "utl_", "apex_", "owa", "ctx_", "sdo_", "wwv_", "sqlite_",
        ];
        // Methods of collections in PL/SQL and of XML values in Transact-SQL.
        let methods = match rules.dialect {
            SqlDialect::Oracle | SqlDialect::Generic => &[
                "count", "extend", "delete", "exists", "first", "last", "next", "prior", "trim",
                "limit",
            ][..],
            SqlDialect::SqlServer => &["value", "nodes", "query", "exist", "modify", "write"],
            _ => &[],
        };
        let method = last.text.to_lowercase();
        let long = qualifier.len() > 1 && !rules.databases;
        let object = |d: &Def<'_>| {
            let kind = d.symbol.kind.as_str();
            !matches!(kind, "schema" | "database" | "namespace") && self.kin(file, d)
        };
        !text.is_empty()
            && !text.starts_with('@')
            && !long
            && !system.contains(&text.as_str())
            && !prefixes.iter().any(|p| text.starts_with(p))
            && !methods.contains(&method.as_str())
            && !self.named.any(&self.defs, name, &object)
            && !self.files.get(file).is_some_and(|f| f.alone(&text))
    }

    /// The definitions that a name with a qualifier means, and whether the text
    /// says so.
    fn qualified<'n>(
        name: &[Segment],
        file: &str,
        all: &[&'n Def<'a>],
        scopes: &[Vec<&Segment>],
        rules: &Rules,
    ) -> (Vec<&'n Def<'a>>, bool) {
        let wanted: Vec<_> = name.iter().collect();
        let qualifier = &name[name.len() - 2];
        let mut hits = Vec::new();
        let mut assumed = Vec::new();
        for &d in all {
            let full: Vec<_> = d.full.iter().collect();
            let standard = qualifier.text.is_empty() || rules.default(qualifier);
            if full.len() > 1 && rules.ends(&wanted, &full) {
                hits.push(d);
            } else if standard
                && !d.member
                && (d.bare
                    // USE may have named a database rather than a schema.
                    || d.relative
                        && rules.fold == Fold::Mixed
                        && qualifier.text.eq_ignore_ascii_case("dbo"))
            {
                assumed.push(d);
            }
        }
        // The file's own definition comes before one that spells the schema
        // in another file.
        let here = |d: &&Def<'_>| d.symbol.file_path == file;
        if !hits.iter().any(here) && assumed.iter().any(|d| d.bare && here(d)) {
            assumed.retain(|d| d.bare && here(d));
            hits.clear();
        }
        // A definition that names no schema is probably in the default one. Only
        // the script of an extension always runs with its own schema selected.
        // A placeholder can stand for another schema in every file.
        let known = !qualifier.open() || hits.iter().all(here);
        let sure = !hits.is_empty() && known || qualifier.text.eq_ignore_ascii_case("@extschema@");
        let mut defs = if hits.is_empty() { assumed } else { hits };
        if defs.iter().any(|d| d.full.len() == name.len()) {
            defs.retain(|d| d.full.len() == name.len());
        }
        // hr.a.f calls b.g: prefer hr.b.g to other.b.g.
        if !defs.windows(2).all(|d| same_object(d[0], d[1], rules)) {
            let near = scopes.iter().find_map(|scope| {
                let hits: Vec<_> = defs
                    .iter()
                    .copied()
                    .filter(|d| {
                        d.full.len() > scope.len()
                            && scope.iter().zip(&d.full).all(|(a, b)| rules.same(a, b))
                    })
                    .collect();
                (!hits.is_empty()).then_some(hits)
            });
            defs = near.unwrap_or(defs);
        }
        (narrow(defs, &name[name.len() - 1], rules), sure)
    }

    /// Follow a synonym for the name itself or for the package before it.
    fn synonym(
        &self,
        name: &[Segment],
        at: Use<'_>,
        rules: &Rules,
        accept: &dyn Fn(&Def<'a>) -> bool,
        look: Look,
    ) -> Found<'_, 'a> {
        if self.synonyms.is_empty() || look.depth == 4 {
            return Found::default();
        }
        let owner = at.owner.and_then(|s| self.def(s));
        let scopes = owner.map(Def::scopes).unwrap_or_default();
        let family = |file: &str| self.files.get(file).and_then(|f| f.family);
        let caller = family(at.file);
        for rest in 0..name.len().min(2) {
            let (head, tail) = name.split_at(name.len() - rest);
            let wanted: Vec<_> = head.iter().collect();
            let named = head
                .last()
                .and_then(|s| self.synonyms.get(&s.text.to_lowercase()));
            let found: Vec<_> = named
                .into_iter()
                .flatten()
                .filter(|(file, _)| caller.zip(family(file)).is_none_or(|(a, b)| a == b))
                .map(|(_, s)| s)
                .filter(|s| match (head, s.path.as_slice()) {
                    // A public synonym has no schema but "PUBLIC".
                    ([.., q, last], [own]) => {
                        rules.same(last, own)
                            && if s.public {
                                q.quote != 0 && q.text == "PUBLIC"
                            } else {
                                rules.default(q)
                            }
                    }
                    (_, path) => rules.ends(&wanted, &path.iter().collect::<Vec<_>>()),
                })
                .collect();
            // The caller's own schema comes first, then synonyms without one.
            let own = |s: &&Synonym| {
                let schema: Vec<_> = s.path[..s.path.len() - 1].iter().collect();
                !schema.is_empty() && scopes.iter().any(|scope| rules.ends(scope, &schema))
            };
            let plain = |s: &&Synonym| s.path.len() == 1;
            let near: [&dyn Fn(&&Synonym) -> bool; 3] = [&own, &plain, &|_| true];
            let Some(hits) = near
                .iter()
                .map(|ok| found.iter().copied().filter(|s| ok(s)).collect::<Vec<_>>())
                .find(|hits| !hits.is_empty())
            else {
                continue;
            };
            let target = &hits[0].target;
            if hits.iter().any(|s| s.target != *target) {
                return Found::default();
            }
            let mut full = target.clone();
            full.extend_from_slice(tail);
            let next = Look {
                depth: look.depth + 1,
                ..look
            };
            return self.find_from(&full, at, rules, accept, next);
        }
        Found::default()
    }
}

impl Def<'_> {
    /// Whether the definition has this name where it is used. Files have no
    /// order among them, so others can use the first name too, but only if
    /// they write its schema.
    fn named(&self, at: Use<'_>, qualified: bool) -> bool {
        let gone = self.until.is_some_and(|(file, from)| {
            if file == at.file {
                at.at >= from
            } else {
                !qualified
            }
        });
        let early = self
            .since
            .is_some_and(|(file, from)| file == at.file && at.at < from && !qualified);
        !gone && !early
    }

    /// Its package and schema, innermost first.
    fn scopes(&self) -> Vec<Vec<&Segment>> {
        let end = self.full.len() - usize::from(self.symbol.kind != "module");
        (1..=end)
            .rev()
            .map(|n| self.full[..n].iter().collect())
            .collect()
    }

    fn within(&self, schema: &[&Segment], rules: &Rules) -> bool {
        let own: Vec<_> = self.full[..self.full.len() - 1].iter().collect();
        if own.is_empty() {
            return schema.last().is_some_and(|s| rules.default(s));
        }
        rules.ends(schema, &own)
    }
}

/// Without the schema that a definition has by default.
fn object<'d>(d: &'d Def<'_>, rules: &Rules) -> &'d [Segment] {
    match d.full.as_slice() {
        [schema, rest @ ..] if rest.len() == 1 && rules.default(schema) => rest,
        full => full,
    }
}

fn same_object(a: &Def<'_>, b: &Def<'_>, rules: &Rules) -> bool {
    let (a, b) = (object(a, rules), object(b, rules));
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| rules.same(a, b))
}

/// Which symbol of a file a table use or a template's call belongs to: the
/// innermost one around it.
pub(crate) struct Owners<'f> {
    file: &'f File,
    owners: Vec<&'f Symbol>,
    /// The nearest earlier owner that ends after each one starts. Following
    /// these leads from an offset to the symbols around it, innermost first.
    around: Vec<Option<usize>>,
    /// Where the text of a routine really ends.
    ends: std::cell::RefCell<HashMap<usize, usize>>,
}

impl<'f> Owners<'f> {
    pub fn new(file: &'f File) -> Self {
        let all = crate::next::use_family("SQL");
        let owns = |s: &&Symbol| match s.kind.as_str() {
            "table" | "function" | "view" => true,
            // These only hold other symbols. What is between those belongs
            // to the file, like everything else that runs on its own.
            "module" | "schema" | "database" | "namespace" => false,
            _ => all,
        };
        let mut owners: Vec<_> = file.symbols.iter().filter(owns).collect();
        // Of two that start together, the longer one holds the other.
        owners.sort_by_key(|s| {
            let end = if all { s.source_end_byte } else { 0 };
            (s.source_start_byte, std::cmp::Reverse(end))
        });
        let mut around: Vec<Option<usize>> = Vec::new();
        for (i, s) in owners
            .iter()
            .enumerate()
            .take(if all { owners.len() } else { 0 })
        {
            let mut outer = i.checked_sub(1);
            while let Some(j) = outer.filter(|&j| owners[j].source_end_byte <= s.source_start_byte)
            {
                outer = around[j];
            }
            around.push(outer);
        }
        Self {
            file,
            owners,
            around,
            ends: Default::default(),
        }
    }

    pub fn at(&self, offset: usize) -> Option<&'f Symbol> {
        let i = self
            .owners
            .partition_point(|s| s.source_start_byte <= offset);
        let mut nearest = i.checked_sub(1);
        while let Some(j) = nearest.filter(|&j| self.end(self.owners[j]) <= offset) {
            nearest = self.around.get(j).copied().flatten();
        }
        nearest.map(|j| self.owners[j])
    }

    /// Another routine can follow a damaged one.
    fn end(&self, s: &Symbol) -> usize {
        let whole = s.source_end_byte;
        if s.kind != "function" || self.around.is_empty() {
            return whole;
        }
        let text = self.file.content.get(s.source_start_byte..whole);
        let own = || text.map_or(whole, |text| s.source_start_byte + own_end(text));
        *self
            .ends
            .borrow_mut()
            .entry(s.source_start_byte)
            .or_insert_with(own)
    }
}

/// Nothing if the candidates are different objects. Where case does not
/// matter, the spelling still decides between two that differ in it.
fn narrow<'n, 'a>(mut defs: Vec<&'n Def<'a>>, name: &Segment, rules: &Rules) -> Vec<&'n Def<'a>> {
    let spelled = |d: &&Def<'_>| d.full.last().is_some_and(|s| s.text == name.text);
    if rules.fold == Fold::Ignore && defs.iter().any(spelled) {
        defs.retain(|d| spelled(d));
    }
    if defs.windows(2).all(|d| same_object(d[0], d[1], rules)) {
        defs
    } else {
        Vec::new()
    }
}

#[cfg(test)]
#[path = "names_tests.rs"]
mod tests;
