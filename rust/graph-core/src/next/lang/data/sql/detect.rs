//! Decide the dialect of one SQL file from its own path and text.
//!
//! The extension decides first. Then the directories that are named after a
//! dialect and the text say which dialects remain. Of several directories the
//! text picks one, and where it fits more than one, the outermost: what is
//! below `mysql/` belongs to MySQL, also in `mysql/compat/oracle/`. Two
//! constructs that no such directory's dialect has overrule them all. So can the
//! other files of the directory, see `misnamed` in `fallback.rs`.
//!
//! Text is evidence only where a vendor's documentation or grammar has the
//! construct. `detect_cues.rs` lists the constructs with their dialects.
use super::fallback::Basis;
use super::{keyword_char, visited, SqlDialect};
use cues::{BRACKETS, FOREIGN, LED, PHRASES, PLSQL, TERADATA, WEAK};
use std::collections::HashMap;
use std::sync::LazyLock;

#[path = "detect_cues.rs"]
mod cues;

/// What one file says about itself. Never depends on another file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Detected {
    pub dialect: SqlDialect,
    /// The text has template tags, as in dbt. The dialect says what it renders
    /// to; the tags themselves are not SQL in any dialect.
    pub templated: bool,
    /// Every dialect that what was found leaves open. Empty where it
    /// contradicts itself.
    pub possible: Set,
    /// A dialect without a reader, by name. Its files get the generic rules.
    pub foreign: Option<&'static str>,
    /// What decided, and what the file's neighbours are if they were asked.
    pub basis: Basis,
    pub guess: Option<SqlDialect>,
    /// What the file is without them.
    pub own: SqlDialect,
    /// What the text alone says, if a directory is named after a dialect.
    pub said: Option<(SqlDialect, Set)>,
}

impl From<SqlDialect> for Detected {
    fn from(dialect: SqlDialect) -> Self {
        Self {
            dialect,
            templated: false,
            possible: if dialect == SqlDialect::Generic {
                Set::ALL
            } else {
                set(&[dialect])
            },
            foreign: None,
            basis: Basis::Own,
            guess: None,
            own: dialect,
            said: None,
        }
    }
}

impl Detected {
    /// The same without the names of the directories.
    pub(super) fn text(self) -> Self {
        let (dialect, possible) = self.said.unwrap_or((self.dialect, self.possible));
        Self {
            dialect,
            possible,
            own: dialect,
            said: None,
            ..self
        }
    }
}

pub(crate) fn detect(path: &str, src: &[u8]) -> Detected {
    let directories = directories(path);
    let mut reader = Reader::new(src);
    reader.named = directories
        .iter()
        .fold(Set(0), |all, d| Set(all.0 | set(&[*d]).0));
    reader.read();
    let templated = reader.templated;
    let sure = |dialect: SqlDialect| Detected {
        templated,
        ..dialect.into()
    };
    if let Some(dialect) = by_extension(path) {
        return sure(dialect);
    }
    let foreign = reader.foreign.or_else(|| foreign_path(path));
    let (dialect, possible) = reader.dialect();
    let alone = SqlDialect::ALL.iter().any(|d| reader.found == set(&[*d]));
    if let Some(name) = foreign.filter(|_| !alone && possible.0 != 0) {
        return Detected {
            foreign: Some(name),
            possible: Set(0),
            ..sure(SqlDialect::Generic)
        };
    }
    let said = (!directories.is_empty()).then_some((dialect, possible));
    if let Some(outermost) = directories.first() {
        if reader.against < 2 || possible == Set(0) {
            let fits = directories.iter().copied().find(|d| possible.has(*d));
            return Detected {
                said,
                ..sure(fits.unwrap_or(*outermost))
            };
        }
    }
    Detected {
        possible,
        said,
        ..sure(dialect)
    }
}

/// The rule the production core has for its only dialect: two spellings of a
/// path. Languages that the new core does not own keep it.
pub(crate) fn production(path: &str) -> SqlDialect {
    if path.ends_with(".sqlite.sql") || path.split('/').any(|p| p == "sqlite") {
        SqlDialect::Sqlite
    } else {
        SqlDialect::Generic
    }
}

/// The part of a file's name before its extension that can name a dialect:
/// `schema.mysql.sql`, and Spring Boot's `schema-mysql.sql`.
fn qualifier(stem: &str) -> Option<&str> {
    stem.rsplit_once('.').map(|(_, q)| q).or_else(|| {
        stem.split_once(['-', '_'])
            .filter(|(kind, _)| matches!(*kind, "schema" | "data"))
            .map(|(_, q)| q)
    })
}

fn by_extension(path: &str) -> Option<SqlDialect> {
    let name = path.rsplit('/').next()?.to_ascii_lowercase();
    let (stem, extension) = name.rsplit_once('.')?;
    match extension {
        "pkb" | "pks" | "pls" | "plsql" | "prc" | "fnc" | "trg" | "tps" | "tpb" | "pck" | "pkg"
        | "plb" => return Some(SqlDialect::Oracle),
        // Not SQL by default. An extension alias can route them here.
        "pgsql" | "psql" => return Some(SqlDialect::PostgreSql),
        "mysql" => return Some(SqlDialect::MySql),
        "tsql" => return Some(SqlDialect::SqlServer),
        "hql" => return Some(SqlDialect::Hive),
        "db2" => return Some(SqlDialect::Db2),
        _ => {}
    }
    named(qualifier(stem)?)
}

/// The directories that are named after a dialect and nothing else, from the
/// outermost.
fn directories(path: &str) -> Vec<SqlDialect> {
    named_directories(path)
        .map(|(_, dialect)| dialect)
        .collect()
}

/// The same with their paths.
pub(super) fn named_directories(path: &str) -> impl Iterator<Item = (&str, SqlDialect)> {
    path.match_indices('/').filter_map(|(end, _)| {
        let directory = &path[..end];
        let name = directory.rsplit_once('/').map_or(directory, |(_, n)| n);
        Some((directory, named(name)?))
    })
}

/// A dialect that has no reader, from a directory or the file's name.
fn foreign_path(path: &str) -> Option<&'static str> {
    let (directories, name) = path.rsplit_once('/').unwrap_or(("", path));
    let name = name.to_ascii_lowercase();
    let stem = name.rsplit_once('.').map_or("", |(stem, _)| stem);
    qualifier(stem)
        .into_iter()
        .chain(directories.rsplit('/'))
        .find_map(|part| {
            let part = plain(part);
            cues::FOREIGN_NAMES
                .iter()
                .find(|(spelling, _)| *spelling == part)
                .map(|(_, name)| *name)
        })
}

fn plain(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '-' | '_' | ' '))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn named(name: &str) -> Option<SqlDialect> {
    use SqlDialect::*;
    let name = plain(name);
    Some(match name.as_str() {
        "postgres" | "postgresql" | "pgsql" => PostgreSql,
        "sqlite" | "sqlite3" => Sqlite,
        "mssql" | "sqlserver" | "tsql" => SqlServer,
        "mysql" => MySql,
        "mariadb" => MariaDb,
        "oracle" | "plsql" => Oracle,
        "bigquery" => BigQuery,
        "snowflake" => Snowflake,
        "redshift" => Redshift,
        "databricks" | "spark" | "sparksql" => Databricks,
        "hive" | "hplsql" => Hive,
        "trino" | "presto" => Trino,
        "clickhouse" => ClickHouse,
        "duckdb" => DuckDb,
        "db2" => Db2,
        "teradata" => Teradata,
        "cockroachdb" | "cockroach" => CockroachDb,
        _ => return None,
    })
}

/// A set of dialects. Each construct found in a file names every dialect that
/// accepts it, so that one shared by several never decides between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Set(pub u32);

pub(super) const fn set(dialects: &[SqlDialect]) -> Set {
    let (mut bits, mut i) = (0, 0);
    while i < dialects.len() {
        bits |= 1 << dialects[i] as u32;
        i += 1;
    }
    Set(bits)
}

impl Set {
    pub const ALL: Self = Self(u32::MAX);

    pub fn has(self, dialect: SqlDialect) -> bool {
        self.0 & set(&[dialect]).0 != 0
    }

    /// The one dialect that accepts everything found. Where a family remains,
    /// the system whose syntax the others implement stands for it. Nothing
    /// found, a contradiction and any other tie are all undetermined.
    pub(super) fn dialect(self) -> SqlDialect {
        use SqlDialect::*;
        const FAMILIES: [&[SqlDialect]; 4] = [
            &[PostgreSql, Redshift, CockroachDb],
            &[MySql, MariaDb],
            &[Hive, Databricks],
            // HPL/SQL, which comes with Hive, runs T-SQL.
            &[SqlServer, Hive],
        ];
        if self.0 == 0 {
            return Generic;
        }
        SqlDialect::ALL
            .iter()
            .copied()
            .find(|&d| self == set(&[d]))
            .or_else(|| {
                FAMILIES
                    .iter()
                    .find(|f| self.0 & !set(f).0 == 0 && self.0 & set(&[f[0]]).0 != 0)
                    .map(|f| f[0])
            })
            .unwrap_or(Generic)
    }
}

/// A cast in most of these. SQL Server and Trino call static methods with it.
const DOUBLE_COLON: Set = {
    use SqlDialect::*;
    set(&[
        PostgreSql,
        Redshift,
        CockroachDb,
        DuckDb,
        Snowflake,
        Databricks,
        ClickHouse,
        SqlServer,
        Trino,
        Db2,
    ])
};

/// Words that start a batch after `GO`. An alias named `go` is not a batch.
const BATCH: &[&str] = &[
    "alter",
    "begin",
    "create",
    "dbcc",
    "declare",
    "delete",
    "deny",
    "drop",
    "exec",
    "execute",
    "grant",
    "if",
    "insert",
    "merge",
    "print",
    "raiserror",
    "revoke",
    "select",
    "set",
    "truncate",
    "update",
    "use",
    "while",
    "with",
    "go",
];

/// What a phrase says when it matches.
#[derive(Clone, Copy)]
enum Cue {
    Strong,
    Weak,
    Led(SqlDialect),
    Foreign(&'static str),
}

struct Phrase {
    set: Set,
    cue: Cue,
    start: bool,
    /// What the statement must create or alter.
    head: u8,
    select: bool,
    tokens: Vec<&'static str>,
    /// How many tokens follow the one that the index has.
    after: usize,
}

// What a statement creates or alters, and what it says about its files.
const TABLE: u8 = 1;
const EXTERNAL: u8 = 2;
const MACRO: u8 = 4;
const FUNCTION: u8 = 8;
const STORED: u8 = 16;
const S3: u8 = 32;

#[derive(Default)]
struct Index {
    /// Phrases by their last plain word, the only ones worth a comparison.
    words: HashMap<&'static str, Vec<Phrase>>,
    /// Those without a plain word, by their last punctuation.
    punctuation: HashMap<&'static str, Vec<Phrase>>,
}

static INDEX: LazyLock<Index> = LazyLock::new(|| {
    let mut index = Index::default();
    let strong = PHRASES.iter().map(|(s, p)| (*s, *p, Cue::Strong));
    let weak = WEAK.iter().map(|(s, p)| (*s, *p, Cue::Weak));
    let led = LED.iter().map(|(l, s, p)| (*s, *p, Cue::Led(*l)));
    let foreign = FOREIGN
        .iter()
        .map(|(name, p)| (Set::ALL, *p, Cue::Foreign(*name)));
    for (set, phrases, cue) in strong.chain(weak).chain(led).chain(foreign) {
        for phrase in phrases {
            let mut text = *phrase;
            let mut prefix = |p: &str| {
                let rest = text.strip_prefix(p);
                text = rest.unwrap_or(text);
                rest.is_some()
            };
            let mut head = 0;
            for (name, bit) in [
                ("table: ", TABLE),
                ("external: ", EXTERNAL),
                ("macro: ", MACRO),
                ("function: ", FUNCTION),
            ] {
                head |= if prefix(name) { bit } else { 0 };
            }
            let select = prefix("select: ");
            let start = prefix("^ ");
            let tokens: Vec<_> = text.split(' ').collect();
            let plain = |t: &&str| t.as_bytes()[0].is_ascii_alphabetic();
            let mark =
                |t: &&str| !matches!(*t, "*" | "`*`" | "#" | "$$" | "\\*") && !t.starts_with('\'');
            let (entries, at) = match tokens.iter().rposition(plain) {
                Some(at) => (&mut index.words, at),
                None => match tokens.iter().rposition(mark) {
                    Some(at) => (&mut index.punctuation, at),
                    None => continue,
                },
            };
            let keys = tokens[at];
            let keys: Vec<_> = if plain(&keys) {
                keys.split('|').collect()
            } else {
                vec![keys]
            };
            for key in keys {
                entries.entry(key).or_default().push(Phrase {
                    set,
                    cue,
                    start,
                    head,
                    select,
                    tokens: tokens.clone(),
                    after: tokens.len() - at - 1,
                });
            }
        }
    }
    index
});

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Word,
    /// A quoted name, or a template expression in the place of one.
    Name,
    Number,
    Literal,
    Dollar,
    Punctuation,
}

#[derive(Clone, Copy)]
struct Token<'a> {
    kind: Kind,
    text: &'a [u8],
    /// Its position in the statement.
    nth: usize,
    phrases: &'static [Phrase],
}

impl Token<'_> {
    fn is(&self, pattern: &str) -> bool {
        match pattern.as_bytes() {
            b"*" => matches!(self.kind, Kind::Word | Kind::Name),
            b"`*`" => self.kind == Kind::Name && !self.text.starts_with(b"{{"),
            b"#" => self.kind == Kind::Number,
            b"'*'" => self.kind == Kind::Literal,
            b"$$" => self.kind == Kind::Dollar,
            b"\\*" => self.kind == Kind::Punctuation && self.text == b"*",
            [b'\'', text @ .., b'\''] => {
                self.kind == Kind::Literal && self.text.eq_ignore_ascii_case(text)
            }
            [b'\'', text @ ..] => {
                let start = self.text.get(..text.len());
                self.kind == Kind::Literal && start.is_some_and(|t| t.eq_ignore_ascii_case(text))
            }
            [first, ..] if first.is_ascii_alphabetic() => {
                self.kind == Kind::Word
                    && pattern
                        .split('|')
                        .any(|p| self.text.eq_ignore_ascii_case(p.as_bytes()))
            }
            punctuation => self.kind == Kind::Punctuation && self.text == punctuation,
        }
    }
}

/// The longest phrase. A test holds the table to it.
const WINDOW: usize = 12;

/// The longest delimiter that a script can set. Each token is compared with it.
const DELIMITER: usize = 64;

/// One pass over the text. What looks ahead stops at the first byte that
/// decides, or reads what the pass then skips, so the work grows with the text
/// and not with its square. It reads the union of the dialects' literals,
/// comments and client commands.
struct Reader<'a> {
    src: &'a [u8],
    at: usize,
    /// What every strong cue agrees on, and what every weak one does.
    found: Set,
    weak: Set,
    /// What the cues agree on that are nobody's in particular.
    own: Set,
    /// The dialects that define syntax found here which others copy.
    leaders: Set,
    foreign: Option<&'static str>,
    /// Dialects that the path names, and how many constructs none of them has.
    named: Set,
    against: u8,
    last_against: *const u8,
    /// Names in backticks with the form of a BigQuery table, and those of them
    /// that a `WITH` defines.
    paths: Vec<&'a [u8]>,
    defined: Vec<&'a [u8]>,
    templated: bool,
    recent: [Token<'a>; WINDOW],
    /// Tokens so far, and those of the current statement.
    count: usize,
    nth: usize,
    /// What the statement creates or alters.
    head: u8,
    creates: bool,
    selects: bool,
    /// From a `DELIMITER` command of the MySQL client.
    delimiter: Option<&'a [u8]>,
    /// A line held only `GO`.
    batch: bool,
    /// Searches for the end of something that the text does not close.
    unclosed: u8,
}

impl<'a> Reader<'a> {
    fn new(src: &'a [u8]) -> Self {
        Self {
            src,
            at: 0,
            found: Set::ALL,
            weak: Set::ALL,
            own: Set::ALL,
            leaders: Set(0),
            foreign: None,
            named: Set(0),
            against: 0,
            last_against: std::ptr::null(),
            paths: Vec::new(),
            defined: Vec::new(),
            templated: false,
            recent: [Token {
                kind: Kind::Punctuation,
                text: b"",
                nth: 0,
                phrases: &[],
            }; WINDOW],
            count: 0,
            nth: 0,
            head: 0,
            creates: false,
            selects: false,
            delimiter: None,
            batch: false,
            unclosed: 0,
        }
    }

    /// The dialect, and every one that is still possible.
    fn dialect(&self) -> (SqlDialect, Set) {
        let both = Set(self.found.0 & self.weak.0);
        let set = if both.0 == 0 { self.found } else { both };
        // Which of those who define a syntax are left. Two never stand.
        let leader = SqlDialect::ALL
            .iter()
            .copied()
            .find(|d| self.leaders.has(*d) && set.has(*d));
        let dialect = match set.dialect() {
            SqlDialect::Generic => leader.unwrap_or(SqlDialect::Generic),
            // Left over among those who copy, with nothing of its own.
            d if self.leaders.0 != 0
                && !self.leaders.has(d)
                && leader.is_none()
                && self.own == Set::ALL =>
            {
                SqlDialect::Generic
            }
            d => d,
        };
        (dialect, set)
    }

    fn saw(&mut self, dialects: &[SqlDialect]) {
        self.cue(Cue::Strong, set(dialects), self.rest().as_ptr());
    }

    fn cue(&mut self, cue: Cue, set: Set, from: *const u8) {
        match cue {
            Cue::Weak => {
                self.weak.0 &= set.0;
                self.own.0 &= set.0;
                return;
            }
            Cue::Foreign(name) => {
                self.foreign = self.foreign.or(Some(name));
                return;
            }
            Cue::Strong => self.own.0 &= set.0,
            Cue::Led(leader) => self.leaders.0 |= super::detect::set(&[leader]).0,
        }
        self.found.0 &= set.0;
        if self.named.0 & set.0 == 0 && from != self.last_against {
            self.against = self.against.saturating_add(1);
            self.last_against = from;
        }
    }

    fn rest(&self) -> &'a [u8] {
        &self.src[self.at..]
    }

    fn line(&self) -> &'a [u8] {
        let rest = self.rest();
        &rest[..find(rest, b"\n").unwrap_or(rest.len())]
    }

    /// Whether only blanks precede this position on its line.
    fn first_on_line(&self) -> bool {
        self.src[..self.at]
            .iter()
            .rev()
            .inspect(|_| visited(1))
            .take_while(|b| **b != b'\n')
            .all(|b| b.is_ascii_whitespace())
    }

    fn end_statement(&mut self) {
        // Redshift has this for a table on S3, which it must name.
        if self.head & STORED != 0 && self.head & (EXTERNAL | S3) != EXTERNAL | S3 {
            self.cue(
                Cue::Weak,
                set(&[SqlDialect::Hive, SqlDialect::Databricks]),
                std::ptr::null(),
            );
        }
        self.nth = 0;
        self.head = 0;
        self.creates = false;
        self.selects = false;
    }

    fn previous(&self, back: usize) -> Option<Token<'a>> {
        (back < self.count.min(WINDOW)).then(|| self.recent[(self.count - 1 - back) % WINDOW])
    }

    fn push(&mut self, kind: Kind, text: &'a [u8]) {
        if std::mem::take(&mut self.batch)
            && kind == Kind::Word
            && BATCH
                .iter()
                .any(|w| text.eq_ignore_ascii_case(w.as_bytes()))
        {
            self.saw(&[SqlDialect::SqlServer]);
        }
        let mut phrases: &'static [Phrase] = &[];
        if kind == Kind::Word {
            let mut lower = [0; 32];
            if let Some(lower) = lower.get_mut(..text.len()) {
                lower.copy_from_slice(text);
                lower.make_ascii_lowercase();
                if let Ok(word) = std::str::from_utf8(lower) {
                    phrases = INDEX.words.get(word).map_or(&[], Vec::as_slice);
                    self.word(word, text);
                }
            }
        } else if kind == Kind::Punctuation {
            if let Ok(mark) = std::str::from_utf8(text) {
                phrases = INDEX.punctuation.get(mark).map_or(&[], Vec::as_slice);
            }
            self.mark(text);
        } else if kind == Kind::Literal
            && self.previous(0).is_some_and(|t| t.is("location"))
            && text.get(..2).is_some_and(|t| t.eq_ignore_ascii_case(b"s3"))
        {
            self.head |= S3;
        }
        self.recent[self.count % WINDOW] = Token {
            kind,
            text,
            nth: self.nth,
            phrases,
        };
        self.count += 1;
        self.nth += 1;
        for after in 0..WINDOW {
            let Some(token) = self.previous(after) else {
                break;
            };
            for phrase in token.phrases.iter().filter(|p| p.after == after) {
                let matches = (phrase.head & !self.head == 0)
                    && (!phrase.select || self.selects)
                    && phrase
                        .tokens
                        .iter()
                        .rev()
                        .enumerate()
                        .all(|(back, p)| self.previous(back).is_some_and(|t| t.is(p)))
                    && (!phrase.start
                        || self
                            .previous(phrase.tokens.len() - 1)
                            .is_some_and(|t| t.nth == 0));
                if matches && !(phrase.set == BRACKETS && self.placeholder()) {
                    self.cue(phrase.cue, phrase.set, phrase.tokens[0].as_ptr());
                }
            }
        }
    }

    /// Whether the brackets that end here hold a name for a script to fill in,
    /// as in `[DATA_DB].t`: capitals with underscores, and no brackets around
    /// the name after it. Any system's scripts can have that.
    fn placeholder(&self) -> bool {
        let Some(name) = self
            .previous(1)
            .filter(|_| self.previous(0).is_some_and(|t| t.is("]")))
        else {
            return false;
        };
        let capital = |c: &u8| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_';
        let end = name.text.as_ptr_range().end as usize - self.src.as_ptr() as usize;
        let after = self.src.get(end..).unwrap_or_default();
        name.text.contains(&b'_')
            && name.text.iter().all(capital)
            && matches!(after, [b']', b'.', c, ..] if keyword_char(*c))
    }

    /// What a word says on its own. `word` is `text` in lower case.
    fn word(&mut self, word: &str, text: &[u8]) {
        if self.nth == 0 {
            self.creates = matches!(word, "create" | "alter");
            self.selects = word == "select";
        } else {
            if self.creates && self.nth < 6 {
                self.head |= match word {
                    "table" => TABLE,
                    "external" => EXTERNAL,
                    "macro" => MACRO,
                    "function" => FUNCTION,
                    _ => 0,
                };
            }
            match word {
                // The header of the routine ends here. Behind it `) AS (` can
                // be the columns of a table expression.
                "begin" | "return" | "with" => self.head &= !FUNCTION,
                "format" if self.creates && self.previous(0).is_some_and(|t| t.is("row")) => {
                    self.head |= STORED
                }
                // Without a semicolon, the next statement began.
                "insert" | "merge" | "output" | "copy" | "delete" | "update" | "exec" => {
                    self.selects = false
                }
                "as" if self.previous(0).is_some_and(|t| t.is("stored")) => self.head |= STORED,
                "as" => {
                    // WITH `a.b.c` AS
                    let name = self.previous(0).filter(|t| t.kind == Kind::Name);
                    let defines = self
                        .previous(1)
                        .is_some_and(|t| t.is("with|recursive") || t.is(","));
                    if let Some(name) = name.filter(|t| defines && project_path(t.text)) {
                        self.defined.push(name.text);
                    }
                }
                _ => {}
            }
        }
        if let Some((_, weak, dialects)) = cues::PREFIXES
            .iter()
            .filter(|_| word.contains(['_', '$']))
            .find(|(prefix, ..)| word.starts_with(prefix))
        {
            let cue = if *weak { Cue::Weak } else { Cue::Strong };
            self.cue(cue, *dialects, std::ptr::null());
        }
        // ClickHouse alone tells the case of a type apart.
        if cues::CLICKHOUSE_TYPES.iter().any(|t| t.as_bytes() == text) {
            self.saw(&[SqlDialect::ClickHouse]);
        }
    }

    /// What punctuation says about the word before it.
    fn mark(&mut self, text: &[u8]) {
        let Some(last) = self.previous(0) else { return };
        match text {
            b":" if self.src[..self.at].ends_with(b"::") => self.weak.0 &= DOUBLE_COLON.0,
            // The default schema of SQL Server. After a catalog's name it can be
            // that server's as another system sees it.
            b"." if last.is("dbo") && !self.previous(1).is_some_and(|t| t.is(".")) => {
                self.cue(Cue::Weak, set(&[SqlDialect::SqlServer]), std::ptr::null())
            }
            // Oracle's supplied packages.
            b"." if last.kind == Kind::Word
                && [b"dbms_".as_slice(), b"utl_"].iter().any(|p| {
                    last.text
                        .get(..p.len())
                        .is_some_and(|t| t.eq_ignore_ascii_case(p))
                }) =>
            {
                self.cue(Cue::Led(SqlDialect::Oracle), PLSQL, std::ptr::null())
            }
            // ClickHouse alone tells the case of these functions apart.
            b"(" if last.kind == Kind::Word
                && !self.previous(1).is_some_and(|t| t.is("."))
                && cues::CLICKHOUSE_FUNCTIONS.iter().any(|f| {
                    last.text.strip_prefix(f.as_bytes()).is_some_and(|rest| {
                        rest.is_empty() || matches!(*f, "toStartOf" | "toIntervalM")
                    })
                }) =>
            {
                self.saw(&[SqlDialect::ClickHouse])
            }
            // `[a].[b]`
            b"[" if last.is(".")
                && self.previous(1).is_some_and(|t| t.is("]"))
                && self.previous(3).is_some_and(|t| t.is("[")) =>
            {
                self.cue(Cue::Strong, BRACKETS, std::ptr::null())
            }
            _ => {}
        }
    }

    fn read(&mut self) {
        self.tokens();
        self.end_statement();
        if self.paths.iter().any(|p| !self.defined.contains(p)) {
            self.cue(Cue::Weak, set(&[SqlDialect::BigQuery]), std::ptr::null());
        }
    }

    fn tokens(&mut self) {
        if self.src.starts_with(b"\xEF\xBB\xBF") {
            self.at = 3;
        }
        while let Some(&c) = self.src.get(self.at) {
            let rest = self.rest();
            visited(1 + self.delimiter.map_or(0, <[u8]>::len));
            if let Some(delimiter) = self.delimiter.filter(|d| rest.starts_with(d)) {
                self.at += delimiter.len();
                self.end_statement();
            } else if c.is_ascii_whitespace() {
                self.at += 1;
            } else if rest.starts_with(b"--") {
                self.line_comment();
            } else if rest.starts_with(b"/*") {
                self.block_comment();
            } else if rest.starts_with(b"{{") || rest.starts_with(b"{%") || rest.starts_with(b"{#")
            {
                self.template();
            } else if c == b'#' && matches!(rest.get(1), None | Some(b' ' | b'#' | b'\r' | b'\n')) {
                // A comment in MySQL and BigQuery. Written together with a
                // word it can be a temporary table or an operator.
                self.at += self.line().len();
            } else if c == b'\\' && self.sends() {
                // The rest of the line belongs to psql.
                self.saw(&[
                    SqlDialect::PostgreSql,
                    SqlDialect::Redshift,
                    SqlDialect::CockroachDb,
                ]);
                self.at += self.line().len();
                self.end_statement();
            } else if self.command() {
                self.at += self.line().len();
                self.end_statement();
            } else if c == b'\'' {
                self.at += 1;
                let text = self.quoted(c);
                self.templated |= spaced_tag(text);
                self.push(Kind::Literal, text);
            } else if matches!(c, b'"' | b'`') {
                self.at += 1;
                let text = self.quoted(c);
                self.templated |= spaced_tag(text);
                if c == b'`'
                    && self.paths.len() < 8
                    && project_path(text)
                    && self.previous(0).is_some_and(|t| {
                        t.is(
                            "from|join|into|table|update|view|function|procedure|call|exists|merge",
                        )
                    })
                {
                    self.paths.push(text);
                }
                self.push(Kind::Name, text);
            } else if c == b'$' && self.dollar() {
                // Read as a whole.
            } else if c.is_ascii_digit() {
                let len = rest
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric())
                    .count();
                self.at += len;
                self.push(Kind::Number, &rest[..len]);
            } else if word(c) {
                let len = rest
                    .iter()
                    .take_while(|b| word(**b) || b.is_ascii_digit() || matches!(b, b'$' | b'#'))
                    .count();
                self.at += len;
                self.push(Kind::Word, &rest[..len]);
            } else if c == b'@' && self.terminates() {
                self.cue(Cue::Weak, set(&[SqlDialect::Db2]), std::ptr::null());
                self.at += 1;
                self.end_statement();
            } else {
                self.at += 1;
                self.push(Kind::Punctuation, &rest[..1]);
                if c == b';' {
                    self.data();
                    self.end_statement();
                }
            }
        }
        if self.batch {
            self.saw(&[SqlDialect::SqlServer]);
        }
    }

    /// Whether this `@` ends a statement, as Db2's scripts have it so that a
    /// routine can hold semicolons.
    fn terminates(&self) -> bool {
        self.delimiter.is_none()
            && (self.nth > 1 || self.previous(0).is_some_and(|t| t.is("end")))
            && self.rest()[1..]
                .iter()
                .inspect(|_| visited(1))
                .take_while(|b| **b != b'\n')
                .all(u8::is_ascii_whitespace)
            && !self.previous(0).is_some_and(|t| t.kind == Kind::Literal)
    }

    fn line_comment(&mut self) {
        let line = self.line().trim_ascii_end();
        if line.starts_with(b"--#SET TERMINATOR") {
            self.saw(&[SqlDialect::Db2]);
        } else if line == b"-- Databricks notebook source" || line == b"-- COMMAND ----------" {
            self.saw(&[SqlDialect::Databricks]);
        } else if self.count == 0 && tests_trino(line) {
            self.saw(&[SqlDialect::Trino]);
            // It names the system, as a directory does, and is nearer.
            self.against = self.against.max(2);
        }
        self.at += self.line().len();
    }

    fn block_comment(&mut self) {
        let rest = self.rest();
        // MySQL runs the text of a comment that names a version.
        let (dialects, prefix): (&[SqlDialect], _) = if rest.starts_with(b"/*M!") {
            (&[SqlDialect::MariaDb], 4)
        } else if rest.starts_with(b"/*!") && rest.get(3).is_some_and(u8::is_ascii_digit) {
            (&[SqlDialect::MySql, SqlDialect::MariaDb], 3)
        } else {
            self.at += 2;
            self.at += find(self.rest(), b"*/").map_or(self.rest().len(), |i| i + 2);
            return;
        };
        self.saw(dialects);
        self.at += prefix;
        self.at += self
            .rest()
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
    }

    fn template(&mut self) {
        let rest = self.rest();
        let close: &[u8] = match rest[1] {
            b'{' => b"}}",
            b'%' => b"%}",
            _ => b"#}",
        };
        match self.closing(&rest[2..], close) {
            Some(end) => {
                self.templated |= rest[1] != b'#';
                self.at += end + 4;
                if rest[1] == b'{' {
                    self.push(Kind::Name, &rest[..end + 4]);
                }
            }
            None => {
                self.at += 1;
                self.push(Kind::Punctuation, &rest[..1]);
            }
        }
    }

    /// Where `close` is. Gives up on a text that leaves too much open, which
    /// would otherwise be searched to its end every time.
    fn closing(&mut self, text: &[u8], close: &[u8]) -> Option<usize> {
        if self.unclosed == 8 {
            return None;
        }
        let end = find(text, close);
        self.unclosed += u8::from(end.is_none());
        end
    }

    /// The text up to the closing quote. Some dialects escape a quote with a
    /// backslash, others end a literal such as `'C:\'` with one, so only what
    /// follows tells them apart.
    fn quoted(&mut self, quote: u8) -> &'a [u8] {
        let start = self.at;
        while let Some(&c) = self.src.get(self.at) {
            self.at += 1;
            if c == b'\\' && self.src.get(self.at) == Some(&b'\\') {
                self.at += 1;
            } else if c == b'\\' && self.src.get(self.at) == Some(&quote) {
                let next = self.src.get(self.at + 1);
                if next.is_some_and(|&n| word(n) || n.is_ascii_digit() || n == quote || n == b'\\')
                {
                    self.at += 1;
                }
            } else if c == quote {
                if self.src.get(self.at) != Some(&quote) {
                    return &self.src[start..self.at - 1];
                }
                self.at += 1;
            }
        }
        &self.src[start..]
    }

    /// A dollar-quoted body. Its text is another language's or repeats what
    /// the statement around it says. `$$` can also be a client's delimiter.
    fn dollar(&mut self) -> bool {
        let rest = self.rest();
        let tag = rest[1..]
            .iter()
            .take_while(|b| word(**b) || b.is_ascii_digit())
            .count();
        if rest.get(tag + 1) != Some(&b'$') || self.delimiter.is_some() {
            return false;
        }
        let delimiter = &rest[..tag + 2];
        let Some(end) = self.closing(&rest[tag + 2..], delimiter) else {
            return false;
        };
        self.at += end + 2 * delimiter.len();
        self.push(Kind::Dollar, delimiter);
        true
    }

    /// The rows that psql reads after `COPY ... FROM STDIN;`.
    fn data(&mut self) {
        let copies = self.previous(self.nth - 1).is_none_or(|t| t.is("copy"));
        let stdin =
            (1..WINDOW).any(|i| i < self.nth && self.previous(i).is_some_and(|t| t.is("stdin")));
        if copies && stdin {
            let rest = self.rest();
            if let Some(end) = self.closing(rest, b"\n\\.") {
                self.at += end + 3;
            }
        }
    }

    /// A psql command that ends the query before it on the same line.
    fn sends(&self) -> bool {
        let rest = self.rest();
        [
            b"\\gset".as_slice(),
            b"\\gexec",
            b"\\gdesc",
            b"\\gx",
            b"\\crosstabview",
            b"\\bind",
        ]
        .iter()
        .any(|c| rest.starts_with(c) && rest.get(c.len()).is_none_or(u8::is_ascii_whitespace))
    }

    /// A line that a vendor's client reads and never sends to the server.
    fn command(&mut self) -> bool {
        use SqlDialect::*;
        let rest = self.rest();
        let c = rest[0];
        let starts = self.nth == 0;
        let first = b"\\/.:@abcdgprstvw".contains(&c.to_ascii_lowercase());
        if !first || !self.first_on_line() {
            return false;
        }
        let line = self.line().trim_ascii_end();
        let mut words = line
            .split(|b| b.is_ascii_whitespace())
            .filter(|w| !w.is_empty())
            .map(|w| w.to_ascii_lowercase());
        let first = words.next().unwrap_or_default();
        let second = words.next();
        let third = words.next();
        let third_is = |known: &[&str]| {
            let third = third.as_deref().unwrap_or_default();
            known.iter().any(|k| third.starts_with(k.as_bytes()))
        };
        let dialects: &[SqlDialect] = match first.as_slice() {
            b"\\connect"
            | b"\\copy"
            | b"\\echo"
            | b"\\i"
            | b"\\ir"
            | b"\\set"
            | b"\\unset"
            | b"\\if"
            | b"\\else"
            | b"\\elif"
            | b"\\endif"
            | b"\\gexec"
            | b"\\gset"
            | b"\\pset"
            | b"\\timing"
            | b"\\restrict"
            | b"\\unrestrict"
            | b"\\encoding"
            | b"\\qecho"
            | b"\\warn"
            | b"\\cd"
            | b"\\conninfo"
            | b"\\prompt"
            | b"\\password"
            | b"\\include"
            | b"\\include_relative"
            | b"\\setenv"
            | b"\\getenv"
            | b"\\watch" => &[PostgreSql, Redshift, CockroachDb],
            // MySQL's client has a `\c` of its own, without an argument.
            b"\\c" if second.is_some() => &[PostgreSql, Redshift, CockroachDb],
            b"\\d+" | b"\\dt" | b"\\di" | b"\\ds" | b"\\dn" | b"\\dv" | b"\\df" | b"\\du" => {
                &[PostgreSql, Redshift, CockroachDb]
            }
            b"go"
                if second
                    .as_ref()
                    .is_none_or(|n| n.iter().all(u8::is_ascii_digit)) =>
            {
                // Decided by what follows.
                self.batch = true;
                return true;
            }
            b"/" if second.is_none() && self.previous(0).is_some_and(|t| t.text == b";") => {
                self.cue(Cue::Led(Oracle), PLSQL, std::ptr::null());
                return true;
            }
            _ if !starts => return false,
            b"delimiter" => {
                let Some(second) = second.filter(|s| s.len() <= DELIMITER) else {
                    return false;
                };
                // From here on `$$` is a delimiter too, never a quote.
                let text = line[first.len()..].trim_ascii_start();
                self.delimiter = Some(&text[..second.len()]);
                &[MySql, MariaDb]
            }
            // MySQL's client. Its other short commands are also psql's.
            b"source" if third.is_none() && second.as_ref().is_some_and(|s| !s.contains(&b'%')) => {
                &[MySql, MariaDb, Hive]
            }
            b"\\." if second.is_some() => &[MySql, MariaDb],
            b"set"
                if !third_is(&["=", ":=", "to"])
                    && second.as_deref().is_some_and(|s| {
                        [
                            "echo",
                            "feedback",
                            "define",
                            "verify",
                            "termout",
                            "linesize",
                            "pagesize",
                            "heading",
                            "sqlblanklines",
                            "trimspool",
                            "scan",
                            "timing",
                            "serverout",
                            "pages",
                            "lines",
                            "trims",
                            "trimout",
                            "tab",
                            "autotrace",
                            "numwidth",
                            "numformat",
                            "long",
                            "longchunksize",
                            "sqlprompt",
                            "sqlterminator",
                            "colsep",
                            "arraysize",
                            "newpage",
                        ]
                        .iter()
                        .any(|name| s == name.as_bytes())
                    }) =>
            {
                &[Oracle]
            }
            b"set" if second.as_deref() == Some(b"serveroutput") => {
                self.cue(Cue::Led(Oracle), PLSQL, std::ptr::null());
                return true;
            }
            b"whenever" if matches!(second.as_deref(), Some(b"sqlerror" | b"oserror")) => &[Oracle],
            b"prompt" | b"rem" | b"remark" | b"spool" | b"ttitle" | b"btitle" => &[Oracle],
            b"column" | b"col"
                if third_is(&["format", "for", "heading", "hea", "new_v", "noprint"]) =>
            {
                &[Oracle]
            }
            b"accept" if third_is(&["prompt", "char", "number", "default", "date", "hide"]) => {
                &[Oracle]
            }
            b"variable" | b"var"
                if third_is(&["number", "varchar2", "refcursor", "clob", "char"]) =>
            {
                &[Oracle]
            }
            b"define" if second.as_ref().is_some_and(|s| s.contains(&b'=')) || third_is(&["="]) => {
                &[Oracle]
            }
            // A script. `@@ERROR` is a variable elsewhere.
            [b'@', b'@', name @ ..] if name.iter().any(|b| matches!(b, b'.' | b'/' | b'&')) => {
                &[Oracle]
            }
            [b'@', b, ..] if word(*b) || matches!(b, b'.' | b'/' | b'&') => &[Oracle],
            b":setvar" | b":r" | b":connect" | b":on" | b":out" | b":error" | b":listvar"
            | b":perftrace" | b":xml" | b":quit" | b":exit" | b":reset" | b":!!" => &[SqlServer],
            b".import" if matches!(second.as_deref(), Some(b"data" | b"vartext" | b"report")) => {
                &[Teradata]
            }
            b".mode" | b".headers" | b".header" | b".import" | b".read" | b".tables"
            | b".schema" | b".bail" | b".echo" | b".timer" | b".open" | b".separator"
            | b".output" | b".print" | b".once" | b".nullvalue" | b".load" => &[Sqlite, DuckDb],
            b".if"
                if second.as_deref().is_some_and(|s| {
                    s.starts_with(b"errorcode") || s.starts_with(b"activitycount")
                }) =>
            {
                self.cue(Cue::Led(Teradata), TERADATA, std::ptr::null());
                return true;
            }
            b".logon" | b".logoff" | b".goto" | b".label" | b".remark" | b".compile" | b".set"
            | b".run" | b".sessions" | b".repeat" | b".tdp" | b".layout" | b".begin" => &[Teradata],
            _ => return false,
        };
        self.saw(dialects);
        true
    }
}

fn find(text: &[u8], needle: &[u8]) -> Option<usize> {
    let mut from = 0;
    loop {
        let next = text[from..].iter().position(|b| *b == needle[0]);
        visited(next.unwrap_or(text.len() - from));
        from += next?;
        if text[from..].starts_with(needle) {
            return Some(from);
        }
        from += 1;
    }
}

fn word(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || !c.is_ascii()
}

/// The first line of a test for Tempto, `-- database: presto; groups: x`. It
/// names the connection that runs the query, whatever system the tables are in.
/// Presto's own tests have `presto_tpcds` too. A dump's `-- Database: presto`
/// names a database, and has neither the small letter nor the semicolon.
fn tests_trino(line: &[u8]) -> bool {
    let name = line
        .strip_prefix(b"-- database:")
        .and_then(|rest| rest.split_at_checked(find(rest, b";")?))
        .map(|(name, _)| name.trim_ascii());
    name.and_then(|n| n.split(|b| *b == b'_').next())
        .is_some_and(|n| matches!(n, b"presto" | b"trino"))
}

/// `'{{ x }}'` is a template expression. `'{{1,2},{3,4}}'` is an array.
fn spaced_tag(text: &[u8]) -> bool {
    [b"{{ ".as_slice(), b"{{-", b"{% ", b"{%-"]
        .iter()
        .any(|tag| find(text, tag).is_some())
}

/// BigQuery quotes `project.dataset.table` as a whole. Elsewhere a quoted
/// name is one identifier.
fn project_path(text: &[u8]) -> bool {
    let parts: Vec<_> = text.split(|b| *b == b'.').collect();
    parts.len() == 3
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'*' | b'$'))
        })
}

#[cfg(test)]
#[path = "detect_tests.rs"]
mod tests;
