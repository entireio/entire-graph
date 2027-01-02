//! What a file is read as when its own path and text do not say.
//!
//! First its neighbours. The nearest directory above it whose SQL files have
//! evidence of their own decides: its own files where at least `DIRECT` of
//! them have some, otherwise everything below it where at least `BELOW` have.
//! Nine in ten must agree, and where they do not, no directory further out is
//! asked. So one dialect never spreads to a folder that holds several.
//!
//! Then a trial, only for a file that the generic rules reject. Every dialect
//! that the file leaves open reads it. If those that accept it without a
//! diagnostic, one of `STRICT` among them, all see the same declarations, calls
//! and tables, it does not matter which of them it is, and one of them reads
//! the file. If they differ, nothing is chosen and the diagnostic stays. So it
//! does where the text has the marks of a broken edit.
//!
//! A guess never contradicts what the file says itself. If the guessed reader
//! rejects the file, the generic rules read it and the record says so.
use super::damage::damaged;
use super::detect::{named_directories, set, Set};
use super::*;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// What decided the dialect of a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Basis {
    #[default]
    Own,
    Neighbours,
    Trial,
    /// The neighbours' dialect does not read this file.
    Rejected,
}

const DIRECT: u32 = 2;
const BELOW: u32 = 3;
/// Readers that reject a statement they do not know. Most others pass over
/// some, and Hive's also takes HPL/SQL, where a line can be nearly anything.
/// That they alone accept a file says little.
const STRICT: [SqlDialect; 3] = [
    SqlDialect::Trino,
    SqlDialect::DuckDb,
    SqlDialect::Databricks,
];
/// Longer files are not read once for every dialect.
const TRIAL_BYTES: usize = 512 << 10;

/// What a cache has to keep of a decision that rests on more than the file:
/// the neighbours' dialect at that time, and what came of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Decision {
    guess: u8,
    dialect: u8,
    basis: u8,
    possible: u32,
}

fn code(dialect: Option<SqlDialect>) -> u8 {
    dialect.map_or(u8::MAX, |d| d as u8)
}

fn from_code(code: u8) -> Option<SqlDialect> {
    std::iter::once(SqlDialect::Generic)
        .chain(SqlDialect::ALL)
        .find(|d| *d as u8 == code)
}

/// What a part of a repository does not show about one of its files: the
/// dialect of the neighbours, empty if they have none, and whether it is in a
/// dbt project.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Surroundings {
    #[serde(default)]
    pub dialect: String,
    #[serde(default)]
    pub dbt: bool,
}

impl Surroundings {
    fn guess(&self, own: &Detected) -> Option<SqlDialect> {
        SqlDialect::ALL
            .into_iter()
            .find(|d| d.names().is_some_and(|n| n.0 == self.dialect))
            .filter(|d| own.open() && own.text().possible.has(*d) && *d != own.dialect)
    }
}

impl Decision {
    pub(crate) fn of(f: &File) -> Option<Self> {
        let d = (f.language == "SQL").then(|| f.sql.get())?.copied()?;
        d.open().then(|| Self {
            guess: code(d.guess),
            dialect: code(Some(d.dialect)),
            basis: d.basis as u8,
            possible: d.possible.0,
        })
    }

    /// The decision again, for a file that says `own` about itself.
    fn restore(self, own: Detected) -> Option<Detected> {
        let basis = [Basis::Own, Basis::Neighbours, Basis::Trial, Basis::Rejected];
        Some(Detected {
            dialect: from_code(self.dialect)?,
            basis: *basis.get(usize::from(self.basis))?,
            possible: Set(self.possible),
            guess: from_code(self.guess),
            ..own
        })
    }
}

impl Detected {
    /// Whether something other than the file can still have a say. Other files
    /// can show that the name of a directory says nothing.
    fn open(&self) -> bool {
        self.foreign.is_none()
            && (self.basis != Basis::Own || !self.settled() || self.said.is_some())
    }

    /// Whether the dialect is that of the neighbours or of a trial. Both are
    /// guesses, which a file that says nothing cannot confirm.
    pub(super) fn is_guess(&self) -> bool {
        matches!(self.basis, Basis::Neighbours | Basis::Trial)
    }

    fn settled(&self) -> bool {
        self.possible.0 == 0 || self.possible.0.count_ones() == 1
    }

    /// Whether the file says anything about its dialect.
    fn evident(&self) -> bool {
        self.foreign.is_some() || (self.possible != Set::ALL && self.possible.0 != 0)
    }

    /// The value to record: the dialect, and after a colon what decided it
    /// where that was not the file itself. Where several readers agree, all
    /// of them.
    pub(super) fn recorded(&self) -> Option<Cow<'static, str>> {
        if let Some(name) = self.foreign {
            return Some(name.into());
        }
        let name = |d: SqlDialect| d.names().map(|n| n.0);
        Some(match self.basis {
            Basis::Own => name(self.dialect)?.into(),
            Basis::Neighbours => format!("{}:neighbors", name(self.dialect)?).into(),
            Basis::Trial => {
                let all = SqlDialect::ALL
                    .into_iter()
                    .filter(|d| self.possible.has(*d));
                let all: Vec<_> = all.filter_map(name).collect();
                format!("{}:trial", all.join("|")).into()
            }
            Basis::Rejected => format!("generic:rejected-{}", name(self.guess?)?).into(),
        })
    }
}

/// How many files with evidence a directory holds, and for what.
#[derive(Clone, Default)]
struct Tally {
    files: u32,
    /// By dialect: files that are this one and no other, that are read as it,
    /// and that it could be.
    only: [u32; 18],
    read: [u32; 18],
    possible: [u32; 18],
}

impl Tally {
    fn count(&mut self, d: &Detected, by: impl Fn(&mut u32)) {
        by(&mut self.files);
        if d.foreign.is_some() {
            return;
        }
        if d.dialect != SqlDialect::Generic {
            by(&mut self.read[d.dialect as usize]);
            if d.settled() {
                by(&mut self.only[d.dialect as usize]);
            }
        }
        for dialect in SqlDialect::ALL {
            if d.possible.has(dialect) {
                by(&mut self.possible[dialect as usize]);
            }
        }
    }

    /// The dialect that nine in ten of the files can be. One that files name
    /// alone precedes one that only stands for its family, if it is more than
    /// an exception among them.
    fn winner(&self) -> Option<SqlDialect> {
        let agree = |n: u32| n * 10 >= self.files * 9;
        let named: u32 = self.only.iter().sum();
        let fits = |d: &SqlDialect| agree(self.possible[*d as usize]);
        let most = |counts: &[u32; 18]| {
            SqlDialect::ALL
                .into_iter()
                .filter(fits)
                .max_by_key(|d| (counts[*d as usize], std::cmp::Reverse(*d as u8)))
        };
        most(&self.only)
            .filter(|d| {
                let own = self.only[*d as usize];
                own >= 2 && own * 10 >= self.files && (named - own) * 10 <= self.files
            })
            .or_else(|| {
                most(&self.read).filter(|d| {
                    let others = named - self.only[*d as usize];
                    self.read[*d as usize] >= 2 && others * 10 <= self.files
                })
            })
    }
}

/// The directories above a file, from the nearest. The root is empty.
fn above(path: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(path);
    std::iter::from_fn(move || {
        let path = rest?;
        let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        rest = (!parent.is_empty()).then_some(parent);
        Some(parent)
    })
}

#[derive(Default)]
struct Neighbours<'a> {
    direct: HashMap<&'a str, Tally>,
    below: HashMap<&'a str, Tally>,
}

impl<'a> Neighbours<'a> {
    fn add(&mut self, path: &'a str, d: &Detected) {
        for (i, directory) in above(path).enumerate() {
            if i == 0 {
                self.direct
                    .entry(directory)
                    .or_default()
                    .count(d, |n| *n += 1);
            }
            self.below
                .entry(directory)
                .or_default()
                .count(d, |n| *n += 1);
        }
    }

    /// The neighbours' dialect, for a file that says `own` about itself.
    fn guess(&self, path: &str, own: &Detected) -> Option<SqlDialect> {
        let mut nearer: Vec<Tally> = Vec::new();
        for directory in above(path) {
            for (tallies, least) in [(&self.direct, DIRECT), (&self.below, BELOW)] {
                let Some(tally) = tallies.get(directory) else {
                    continue;
                };
                let mut tally = tally.clone();
                if own.evident() && (least == BELOW || nearer.is_empty()) {
                    tally.count(own, |n| *n -= 1);
                }
                if tally.files < least {
                    nearer.push(tally);
                    continue;
                }
                let winner = tally.winner()?;
                // Too few to decide, but enough to object.
                let objects = |t: &Tally| t.possible[winner as usize] < t.files;
                let fits = own.possible.has(winner) && !nearer.iter().any(objects);
                return fits.then_some(winner);
            }
        }
        None
    }
}

/// Decide the dialect of every SQL file, before any is read. A cached file
/// keeps what was read from it if its neighbours still say the same. If not it
/// is read again.
pub(crate) fn settle(files: &mut [File], workers: usize) {
    if !crate::next::use_family("SQL") {
        return;
    }
    let mut sql: Vec<&mut File> = files
        .iter_mut()
        .filter(|f| f.language == "SQL" && !f.skip)
        .collect();
    if sql.is_empty() {
        return;
    }
    let share = sql.len().div_ceil(workers.max(1));
    let own: Vec<Detected> = std::thread::scope(|scope| {
        let workers: Vec<_> = sql
            .chunks(share)
            .map(|files| {
                scope.spawn(move || {
                    let detect = |f: &&mut File| detect(&f.path, &f.content);
                    files.iter().map(detect).collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    });
    let guesses = guesses(sql.iter().map(|f| f.path.as_str()).zip(&own));
    for ((f, own), guess) in sql.iter_mut().zip(own).zip(guesses) {
        let guess = f.surroundings.as_ref().map_or(guess, |s| s.guess(&own));
        if f.cached && own.open() {
            let decision = f.decision.take().filter(|d| d.guess == code(guess));
            if let Some(kept) = decision.and_then(|d| d.restore(own)) {
                f.sql = kept.into();
                continue;
            }
            f.cached = false;
            f.reread = true;
            f.symbols.clear();
            f.facts = None;
            f.import_sites = None;
            f.module_sites = None;
            f.call_exclusions = Default::default();
            f.resolution = None;
        }
        f.sql = own.guessed(guess).into();
    }
}

/// The neighbours of files that are read one at a time, as change analysis
/// does. Keeps what each file says, not its text.
#[derive(Default)]
pub(crate) struct Context(Vec<(String, Detected)>);

impl Context {
    /// Whether the neighbours can have a say in this file.
    pub(crate) fn add(&mut self, path: String, src: &[u8]) -> bool {
        let own = detect(&path, src);
        self.0.push((path, own));
        own.open()
    }

    /// The dialect of the neighbours, for each of the first files.
    pub(crate) fn guesses(&self, count: usize) -> BTreeMap<&str, &'static str> {
        let all = guesses(self.0.iter().map(|(path, own)| (path.as_str(), own)));
        let named = self.0.iter().zip(all).take(count);
        named
            .filter_map(|((path, _), guess)| Some((path.as_str(), guess?.names()?.0)))
            .collect()
    }
}

/// Set what `Context` or the host found out about a file that is read alone.
pub(crate) fn decide(f: &mut File, around: &Surroundings) {
    let own = detect(&f.path, &f.content);
    f.sql = own.guessed(around.guess(&own)).into();
}

/// The directories whose name does not say what is in them, as `postgreSQL/`
/// for tests that Spark took from there, and `Oracle/` for the company. Nine in
/// ten of the files below that say something have syntax the system lacks.
fn misnamed<'a>(files: impl Iterator<Item = (&'a str, &'a Detected)>) -> HashSet<&'a str> {
    let mut names: HashMap<&str, [u32; 2]> = HashMap::new();
    for (path, own) in files {
        let Some((dialect, possible)) = own.said.filter(|s| s.1 .0 != 0) else {
            continue;
        };
        for (directory, name) in named_directories(path) {
            let kin = |d: SqlDialect| d.family() == name.family();
            let [against, all] = names.entry(directory).or_default();
            let lacks = !SqlDialect::ALL.iter().any(|d| kin(*d) && possible.has(*d));
            *against += u32::from(lacks);
            *all += u32::from(lacks || kin(dialect));
        }
    }
    names.retain(|_, [against, all]| *against >= BELOW && *against * 10 >= *all * 9);
    names.into_keys().collect()
}

fn guesses<'a>(
    files: impl Iterator<Item = (&'a str, &'a Detected)> + Clone,
) -> Vec<Option<SqlDialect>> {
    let misnamed = misnamed(files.clone());
    let files: Vec<(&str, SqlDialect, Detected)> = files
        .map(|(path, own)| {
            let mut names = named_directories(path).filter(|n| n.1 == own.dialect);
            let mut by_name = names.by_ref().peekable();
            let wrong = by_name.peek().is_some() && by_name.all(|n| misnamed.contains(n.0));
            let said = own.said.filter(|_| wrong);
            let text = Detected {
                said: None,
                ..if said.is_some() { own.text() } else { *own }
            };
            (path, own.dialect, text)
        })
        .collect();
    let mut neighbours = Neighbours::default();
    for (path, _, own) in files.iter().filter(|f| f.2.evident()) {
        neighbours.add(path, own);
    }
    files
        .iter()
        .map(|(path, before, own)| {
            let decided = own.dialect != *before && own.dialect != SqlDialect::Generic;
            let guess = match decided {
                true => Some(own.dialect),
                false => own.open().then(|| neighbours.guess(path, own)).flatten(),
            };
            guess.filter(|d| d != before)
        })
        .collect()
}

impl Detected {
    pub(super) fn guessed(self, guess: Option<SqlDialect>) -> Self {
        let Some(dialect) = guess else { return self };
        let text = self.text();
        Self {
            dialect,
            // The text decides where the name of the directory does not.
            basis: if text.dialect == dialect {
                Basis::Own
            } else {
                Basis::Neighbours
            },
            guess,
            said: self.said,
            ..text
        }
    }
}

fn rejected(parsed: &Parsed) -> bool {
    parsed.failures.iter().any(|f| f.code == "E_PARSE_ERROR")
}

/// Read a file as the dialect that was decided for it, and if that fails as
/// the module's documentation says. `parse` reads the text as one dialect. Its
/// tree is kept only from the calls that ask for it, and from the last one.
pub(crate) fn read(f: &File, mut parse: impl FnMut(Detected, bool) -> Parsed) -> Parsed {
    let first = f.sql();
    let parsed = parse(first, true);
    let own_route = crate::next::use_family("SQL");
    if !own_route || first.foreign.is_some() || !rejected(&parsed) {
        return parsed;
    }
    if first.basis == Basis::Neighbours {
        let basis = if first.own == SqlDialect::Generic {
            Basis::Rejected
        } else {
            Basis::Own
        };
        return parse(
            Detected {
                dialect: first.own,
                basis,
                ..first
            },
            true,
        );
    }
    // A construct that one dialect defines points to it. That another reader
    // takes the text does not outweigh it.
    let led =
        first.dialect != SqlDialect::Generic && first.possible.dialect() == SqlDialect::Generic;
    if first.settled() || led || f.content.len() > TRIAL_BYTES {
        return parsed;
    }
    match trial(f, first, &mut parse) {
        Some(chosen) => parse(chosen, true),
        None => parsed,
    }
}

/// What a reader saw: its symbols, tables and calls. Not the fingerprints of
/// bodies, which depend on how a reader divides the text.
#[derive(PartialEq)]
struct Seen {
    entities: Vec<(String, String, String, usize, usize, bool)>,
    tables: Vec<(usize, &'static str, Vec<String>, Option<Vec<String>>)>,
    calls: BTreeSet<(usize, String)>,
    /// What `USE` and its like say about names, without the dialect's rules.
    names: Vec<u8>,
}

fn trial(
    f: &File,
    own: Detected,
    parse: &mut impl FnMut(Detected, bool) -> Parsed,
) -> Option<Detected> {
    if damaged(&f.content) {
        return None;
    }
    let mut agreed: Option<Seen> = None;
    let mut accepted = Vec::new();
    for dialect in SqlDialect::ALL {
        if !own.possible.has(dialect) || dialect == own.dialect {
            continue;
        }
        let detected = Detected {
            dialect,
            basis: Basis::Trial,
            ..own
        };
        let parsed = parse(detected, false);
        if !parsed.failures.is_empty() || !parsed.warnings.is_empty() {
            continue;
        }
        let Some(seen) = seen(f, detected, parsed) else {
            continue;
        };
        if agreed.as_ref().is_some_and(|before| *before != seen) {
            return None;
        }
        agreed = Some(seen);
        accepted.push(dialect);
    }
    // One that passed over a part of a statement has not read it.
    let whole = |d: &&SqlDialect| {
        let read = prepare_file(&f.path, &f.content, (**d).into());
        read.skipped.is_empty()
    };
    let read: Vec<_> = accepted.iter().filter(whole).copied().collect();
    if !read.iter().any(|d| STRICT.contains(d)) {
        return None;
    }
    // The one that takes the fewest spellings for the same name, so that no
    // reference joins two names that another of them would tell apart. For some
    // `"a.b"` is a literal first, and a name of two parts if it must be one.
    let quotes = f.content.contains(&b'"');
    let literal = |d: &SqlDialect| {
        use SqlDialect::*;
        quotes && matches!(d, MySql | MariaDb | BigQuery | Databricks | Hive)
    };
    let loose = |d: &SqlDialect| !matches!(d, SqlDialect::BigQuery | SqlDialect::ClickHouse);
    let dialect = *read.iter().min_by_key(|d| (literal(d), loose(d)))?;
    // They can still differ in what a quoted name with capitals refers to.
    let exact = dialect == SqlDialect::PostgreSql;
    if accepted.len() > 1 && capitals_in_quotes(&f.content, exact) {
        return None;
    }
    Some(Detected {
        dialect,
        basis: Basis::Trial,
        possible: set(&accepted),
        ..own
    })
}

fn seen(f: &File, detected: Detected, parsed: Parsed) -> Option<Seen> {
    let src = std::str::from_utf8(&f.content).ok()?;
    let entities: Vec<_> = parsed
        .entities
        .iter()
        .map(|e| {
            let (start, end) = (e.source_start_byte, e.source_end_byte);
            let text = src.get(start..end).unwrap_or_default();
            let end = start + text.trim_end_matches([';', ' ', '\r', '\n']).len();
            let (kind, name) = (e.kind.clone(), e.name.clone());
            (kind, name, e.signature.clone(), start, end, e.local)
        })
        .collect();
    let mut probe = File {
        path: f.path.clone(),
        language: f.language.clone(),
        content: f.content.clone(),
        sql: detected.into(),
        ..Default::default()
    };
    probe.symbols = crate::symbols::records("", &probe, parsed.entities);
    let mut tables = Vec::new();
    tables::references(&probe, |s| {
        tables.push((s.offset, s.kind, s.table, s.alter));
    })
    .ok()?;
    tables.sort();
    let mut calls = called(&calls(&probe, src));
    // Some readers leave the name that a statement declares among the calls.
    let written = called(src);
    for (_, name, _, start, end, _) in &entities {
        let name = name.rsplit('.').next().unwrap_or(name);
        let declared = written
            .range((*start, String::new())..(*end, String::new()))
            .find(|(_, called)| called == name);
        declared.map(|call| calls.remove(call));
    }
    Some(Seen {
        entities,
        tables,
        calls,
        names: {
            let rules = format!("{:?}", names::rules(&probe)).len();
            names::stamp(&probe).split_off(rules)
        },
    })
}

/// The names before a parenthesis, with their places.
fn called(code: &str) -> BTreeSet<(usize, String)> {
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '#');
    const WORDS: [&str; 20] = [
        "",
        "as",
        "in",
        "on",
        "and",
        "or",
        "not",
        "from",
        "select",
        "where",
        "using",
        "values",
        "exists",
        "over",
        "return",
        "returns",
        "function",
        "procedure",
        "macro",
        "table",
    ];
    code.match_indices('(')
        .filter_map(|(at, _)| {
            let before = code[..at].trim_end();
            let start = before
                .char_indices()
                .rev()
                .take_while(|(_, c)| word(*c))
                .last()?
                .0;
            let name = &before[start..];
            let calls = !WORDS.iter().any(|w| w.eq_ignore_ascii_case(name));
            calls.then(|| (start, name.to_owned()))
        })
        .collect()
}

/// Whether a quoted name has capitals, so that the systems could differ in
/// which other spellings refer to it. With `exact` the reader that was chosen
/// takes no other spelling than this one in quotes. Then only a name that could
/// also be written without quotes counts, as `"Ab"` but not `"A.b"`.
fn capitals_in_quotes(src: &[u8], exact: bool) -> bool {
    let plain = |name: &[u8]| name.iter().all(|c| super::keyword_char(*c));
    [(b'"', b'"'), (b'`', b'`'), (b'[', b']')]
        .iter()
        .any(|(open, close)| {
            let mut rest = src;
            while let Some(at) = rest.iter().position(|c| c == open) {
                rest = &rest[at + 1..];
                let end = rest.iter().position(|c| c == close || *c == b'\n');
                let (name, after) = rest.split_at(end.unwrap_or(rest.len()));
                if name.iter().any(u8::is_ascii_uppercase) && !(exact && !plain(name)) {
                    return true;
                }
                rest = after.get(1..).unwrap_or_default();
            }
            false
        })
}

#[cfg(test)]
#[path = "fallback_tests.rs"]
mod tests;
