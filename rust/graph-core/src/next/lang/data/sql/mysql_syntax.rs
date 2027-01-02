//! Reads the tokens of a statement by the rules in `mysql.rules`. The result
//! is the list of names that matter to the graph, or the token at which the
//! statement breaks the rules. Nothing is skipped in silence.
use super::{Flavor, Kind, Lexer};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::LazyLock;

const MYSQL: u8 = 1;
const MARIADB: u8 = 2;
const ORACLE: u8 = 4;
/// MariaDB reserves the word just before a parenthesis.
const FUNCTION: u8 = 8;
/// A built-in function.
const NATIVE: u8 = 16;
/// MariaDB without its Oracle mode.
const DEFAULT: u8 = 32;
/// The file is known to be for MariaDB.
const STATED: u8 = 64;

// A worker has a stack of 2 MB, and a debug build overflows it at 900. What
// nests deeper gets a stack of its own. The servers stop long before that.
const DEPTH: usize = 600;
const DEEP: usize = 30_000;
const DEEP_STACK: usize = 128 << 20;

/// What a rule records with `<k x>`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Mark {
    /// A query with the names of its WITH.
    Scope,
    Recursive,
    Cte,
    Read,
    Write,
    /// The table of a foreign key.
    Foreign,
    /// The table of a trigger.
    Subject,
    As,
    /// A table or an alias from which a DELETE of several tables deletes.
    Target,
    Call,
    Alter,
    Name,
    /// The body of a routine.
    Body,
    Table,
    Index,
    View,
    Function,
    Trigger,
    Event,
    Module,
    Member,
}

impl Mark {
    /// Whether it stands for the name of a table or a declaration.
    fn names(self) -> bool {
        !matches!(
            self,
            Self::Scope | Self::Recursive | Self::Call | Self::Alter | Self::Member | Self::Body
        )
    }
}

const MARKS: [(&str, Mark); 21] = [
    ("scope", Mark::Scope),
    ("recursive", Mark::Recursive),
    ("cte", Mark::Cte),
    ("read", Mark::Read),
    ("write", Mark::Write),
    ("foreign", Mark::Foreign),
    ("subject", Mark::Subject),
    ("as", Mark::As),
    ("target", Mark::Target),
    ("call", Mark::Call),
    ("alter", Mark::Alter),
    ("name", Mark::Name),
    ("body", Mark::Body),
    ("table", Mark::Table),
    ("index", Mark::Index),
    ("view", Mark::View),
    ("function", Mark::Function),
    ("trigger", Mark::Trigger),
    ("event", Mark::Event),
    ("module", Mark::Module),
    ("member", Mark::Member),
];

/// A recorded range of tokens.
#[derive(Clone, Copy, Debug)]
pub(super) struct Event {
    pub mark: Mark,
    pub start: usize,
    /// `usize::MAX` while the rule is open.
    pub end: usize,
}

#[derive(Clone, Copy, Debug)]
enum Class {
    /// A name, which an unquoted reserved word is not.
    Ident,
    Word,
    Native,
    Text,
    Number,
    Variable,
    /// The part of an account after its user, and an `@` on its own.
    Host,
    At,
    /// `_utf8` before a string.
    Introducer,
    Any,
    /// The end of a statement, which takes no token.
    End,
}

#[derive(Debug)]
enum Rule {
    All(Vec<u32>),
    Either(Vec<u32>),
    Maybe(u32),
    Many(u32),
    List(u32),
    Unless(u32),
    Ahead(u32),
    Word(u16),
    Class(Class),
    Call(u16),
    Mark(Mark, u32),
    /// Holds under any of the flags and none of the excluded ones.
    When(u8, u8),
    Commit,
}

struct Grammar {
    rules: Vec<Rule>,
    /// The rule of each name, and whether its results are kept.
    named: Vec<(u32, bool)>,
    names: HashMap<&'static str, u16>,
    words: HashMap<&'static str, Word>,
    /// Parts that this reader of the rules did not understand.
    unknown: Vec<String>,
}

#[derive(Clone, Copy, Default)]
struct Word {
    id: u16,
    reserved: u8,
}

static GRAMMAR: LazyLock<Grammar> = LazyLock::new(|| compile(include_str!("mysql.rules")));

fn compile(text: &'static str) -> Grammar {
    let mut g = Grammar {
        rules: Vec::new(),
        named: Vec::new(),
        names: HashMap::new(),
        words: HashMap::new(),
        unknown: Vec::new(),
    };
    let (mut bodies, mut tokens) = (Vec::<Vec<&str>>::new(), Vec::new());
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        if let Some(list) = line.strip_prefix('@') {
            let mut list = list.split_whitespace();
            let flags = match list.next() {
                Some("reserved") => MYSQL | MARIADB,
                Some("mysql") => MYSQL,
                Some("mariadb") => MARIADB,
                Some("oracle") => ORACLE,
                Some("default") => DEFAULT,
                Some("native") => NATIVE,
                Some("function") => FUNCTION,
                _ => 0,
            };
            let mut first = None;
            for name in list {
                let id = g.word(name);
                let first = *first.get_or_insert(id);
                let word = g.words.entry(name).or_default();
                word.reserved |= flags;
                if flags == 0 {
                    word.id = first;
                }
            }
            continue;
        }
        let mut rest = line;
        if !line.starts_with(' ') {
            let Some((name, body)) = line.split_once(" = ") else {
                continue;
            };
            let plain = name.trim_start_matches('*');
            if g.names.insert(plain, bodies.len() as u16).is_some() {
                g.unknown.push(plain.into());
            }
            g.named.push((0, plain != name));
            bodies.push(std::mem::take(&mut tokens));
            rest = body;
        }
        while let Some(c) = rest.trim_start().chars().next() {
            rest = rest.trim_start();
            let size = match c {
                '\'' => rest[1..].find('\'').map_or(rest.len(), |i| i + 2),
                '?' | '<' => rest.find([' ', ')']).unwrap_or(rest.len()),
                _ => rest
                    .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .unwrap_or(rest.len())
                    .max(1),
            };
            tokens.push(&rest[..size]);
            rest = &rest[size..];
        }
    }
    bodies.push(tokens);
    for (i, body) in bodies.iter().skip(1).enumerate() {
        let mut at = 0;
        g.named[i].0 = g.either(body, &mut at);
        if at < body.len() {
            g.unknown.push(body[at..].join(" "));
        }
    }
    g
}

impl Grammar {
    fn word(&mut self, text: &'static str) -> u16 {
        let next = self.words.len() as u16 + 1;
        let word = self.words.entry(text).or_default();
        if word.id == 0 {
            word.id = next;
        }
        word.id
    }

    fn add(&mut self, rule: Rule) -> u32 {
        self.rules.push(rule);
        self.rules.len() as u32 - 1
    }

    fn either(&mut self, t: &[&'static str], at: &mut usize) -> u32 {
        let mut choices = vec![self.all(t, at)];
        while t.get(*at) == Some(&"|") {
            *at += 1;
            choices.push(self.all(t, at));
        }
        match choices[..] {
            [one] => one,
            _ => self.add(Rule::Either(choices)),
        }
    }

    fn all(&mut self, t: &[&'static str], at: &mut usize) -> u32 {
        let mut parts = Vec::new();
        while t
            .get(*at)
            .is_some_and(|t| !matches!(*t, "|" | ")" | "]" | "}" | ">"))
        {
            let mut part = self.part(t, at);
            if t.get(*at) == Some(&"%") {
                *at += 1;
                part = self.add(Rule::List(part));
            }
            parts.push(part);
        }
        match parts[..] {
            [one] => one,
            _ => self.add(Rule::All(parts)),
        }
    }

    fn part(&mut self, t: &[&'static str], at: &mut usize) -> u32 {
        let token = t[*at];
        *at += 1;
        let rule = match token {
            "(" | "[" | "{" => {
                let inner = self.either(t, at);
                *at += 1;
                match token {
                    "(" => return inner,
                    "[" => Rule::Maybe(inner),
                    _ => Rule::Many(inner),
                }
            }
            "!" | "&" => {
                let inner = if *at < t.len() { self.part(t, at) } else { 0 };
                if token == "!" {
                    Rule::Unless(inner)
                } else {
                    Rule::Ahead(inner)
                }
            }
            "^" => Rule::Commit,
            "?y" => Rule::When(MYSQL, 0),
            "?m" => Rule::When(MARIADB, 0),
            "?o" => Rule::When(ORACLE, 0),
            "?s" => Rule::When(STATED, 0),
            "?d" => Rule::When(MYSQL | MARIADB, ORACLE),
            "ident" => Rule::Class(Class::Ident),
            "word" => Rule::Class(Class::Word),
            "native" => Rule::Class(Class::Native),
            "string" => Rule::Class(Class::Text),
            "number" => Rule::Class(Class::Number),
            "variable" => Rule::Class(Class::Variable),
            "host" => Rule::Class(Class::Host),
            "at" => Rule::Class(Class::At),
            "introducer" => Rule::Class(Class::Introducer),
            "any" => Rule::Class(Class::Any),
            "end" => Rule::Class(Class::End),
            _ if token.starts_with('<') => {
                let inner = self.either(t, at);
                *at += 1;
                match MARKS.iter().find(|(name, _)| *name == &token[1..]) {
                    Some((_, mark)) => Rule::Mark(*mark, inner),
                    None => {
                        self.unknown.push(token.into());
                        return inner;
                    }
                }
            }
            _ if token.starts_with('\'') => Rule::Word(self.word(token.trim_matches('\''))),
            _ if token.starts_with(|c: char| c.is_ascii_uppercase()) => {
                Rule::Word(self.word(token))
            }
            _ => match self.names.get(token) {
                Some(rule) => Rule::Call(*rule),
                None => {
                    self.unknown.push(token.into());
                    Rule::Commit
                }
            },
        };
        self.add(rule)
    }
}

/// The number of a word or symbol in the rules, and whether the word is
/// reserved. Zero stands for what the rules do not mention.
pub(super) fn lookup(text: &[u8], called: bool, lexer: &Lexer) -> (u16, bool) {
    let word = known(text);
    // MariaDB left MySQL at 5.5. What it does not reserve was still a name in
    // the older versions of MySQL.
    let flags = if lexer.older {
        MARIADB | DEFAULT
    } else {
        flags(lexer)
    };
    let reserved = word.reserved & flags != 0;
    let older = lexer.older && word.reserved & (MYSQL | DEFAULT) == 0;
    let name = flags & MARIADB != 0 && !called && word.reserved & FUNCTION != 0;
    (word.id, reserved && !older && !name)
}

fn known(text: &[u8]) -> Word {
    let mut upper = [0; 32];
    let Some(upper) = upper.get_mut(..text.len()) else {
        return Word::default();
    };
    upper.copy_from_slice(text);
    upper.make_ascii_uppercase();
    let word = std::str::from_utf8(upper).ok();
    word.and_then(|t| GRAMMAR.words.get(t))
        .copied()
        .unwrap_or_default()
}

fn flags(lexer: &Lexer) -> u8 {
    match lexer.flavor {
        Flavor::MySql => MYSQL | DEFAULT,
        Flavor::MariaDb if lexer.guessed => MARIADB | DEFAULT,
        Flavor::MariaDb if lexer.oracle => MARIADB | STATED | ORACLE,
        Flavor::MariaDb => MARIADB | STATED | DEFAULT,
    }
}

/// Why a rule did not match.
#[derive(Clone, Copy, PartialEq)]
enum Stop {
    /// Another choice can still match.
    Here,
    /// The statement is broken.
    All,
}

struct Matcher<'l, 'a> {
    grammar: &'static Grammar,
    lexer: &'l mut Lexer<'a>,
    flags: u8,
    events: Vec<Event>,
    /// The last token that any rule looked at in vain.
    furthest: usize,
    /// The second pass stops there, with what was read until then.
    target: Option<usize>,
    kept: HashMap<(u16, usize), Result<(usize, Vec<Event>), Stop>>,
    steps: usize,
    depth: usize,
    /// How deep the rules may nest, and whether they tried to go on.
    limit: usize,
    deeper: bool,
    quiet: bool,
}

/// The tokens that a rule took, or the one at which it failed, with the names
/// up to there.
pub(super) struct Read {
    pub end: Result<usize, usize>,
    pub events: Vec<Event>,
}

/// Match a named rule from the token at `start`.
pub(super) fn read(lexer: &mut Lexer, rule: &str, start: usize) -> Read {
    let (read, deeper) = read_within(lexer, rule, start, DEPTH);
    if !deeper {
        return read;
    }
    let again = std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(DEEP_STACK);
        let run = || read_within(lexer, rule, start, DEEP).0;
        thread.spawn_scoped(scope, run).ok()?.join().ok()
    });
    again.unwrap_or(read)
}

fn read_within(lexer: &mut Lexer, rule: &str, start: usize, limit: usize) -> (Read, bool) {
    let flags = flags(lexer);
    let grammar: &Grammar = &GRAMMAR;
    let Some(rule) = grammar.names.get(rule) else {
        let events = Vec::new();
        let end = Err(start);
        return (Read { end, events }, false);
    };
    let mut m = Matcher {
        grammar,
        lexer,
        flags,
        events: Vec::new(),
        furthest: start,
        target: None,
        kept: HashMap::new(),
        steps: 0,
        depth: 0,
        limit,
        deeper: false,
        quiet: false,
    };
    if let Ok(end) = m.named(*rule, start) {
        let read = Read {
            end: Ok(end),
            events: m.events,
        };
        return (read, false);
    }
    let deeper = m.deeper;
    let furthest = m.furthest;
    m.events.clear();
    m.kept.clear();
    m.steps = 0;
    m.target = Some(furthest);
    let _ = m.named(*rule, start);
    // A name that could go on with a dot is complete before the error.
    if furthest > start && m.lexer.text(furthest - 1) != b"." {
        for event in &mut m.events {
            let open = event.end == usize::MAX && event.start < furthest;
            if open && event.mark.names() {
                event.end = furthest;
            }
        }
    }
    let read = Read {
        end: Err(furthest),
        events: m.events,
    };
    (read, deeper)
}

impl Matcher<'_, '_> {
    fn fail(&mut self, i: usize) -> Stop {
        if self.quiet {
            return Stop::Here;
        }
        self.furthest = self.furthest.max(i);
        if self.target == Some(i) {
            Stop::All
        } else {
            Stop::Here
        }
    }

    fn named(&mut self, rule: u16, i: usize) -> Result<usize, Stop> {
        let (body, keep) = self.grammar.named[rule as usize];
        let key = (rule, i);
        if keep && !self.quiet {
            if let Some(known) = self.kept.get(&key) {
                return known.as_ref().map_err(|e| *e).map(|(end, events)| {
                    self.events.extend(events);
                    *end
                });
            }
        }
        // Each rule can try a few choices for each token. A statement that
        // needs far more is no statement that a person wrote.
        self.steps += 1;
        self.deeper |= self.depth >= self.limit;
        if self.depth >= self.limit || self.steps > 20_000 + 400 * self.lexer.tokens.len() {
            self.fail(i);
            return Err(Stop::All);
        }
        self.depth += 1;
        let first = self.events.len();
        let result = self.run(body, i);
        self.depth -= 1;
        if keep && !self.quiet {
            let known = result.map(|end| (end, self.events[first..].to_vec()));
            self.kept.insert(key, known);
        }
        result
    }

    /// Try a rule, and forget what it recorded unless it matches.
    fn attempt(&mut self, rule: u32, i: usize) -> Result<usize, Stop> {
        let first = self.events.len();
        let result = self.run(rule, i);
        if result == Err(Stop::Here) {
            self.events.truncate(first);
        }
        result
    }

    fn ahead(&mut self, rule: u32, i: usize) -> bool {
        let (quiet, first) = (std::mem::replace(&mut self.quiet, true), self.events.len());
        let found = self.run(rule, i).is_ok();
        self.events.truncate(first);
        self.quiet = quiet;
        found
    }

    fn run(&mut self, rule: u32, mut i: usize) -> Result<usize, Stop> {
        let grammar = self.grammar;
        match &grammar.rules[rule as usize] {
            Rule::Word(id) => match self.lexer.peek(i) {
                Some(t) if t.id == *id => Ok(i + 1),
                _ => Err(self.fail(i)),
            },
            Rule::Class(class) => self.class(*class, i),
            Rule::Call(rule) => self.named(*rule, i),
            Rule::All(parts) => {
                let mut committed = false;
                for part in parts {
                    if matches!(grammar.rules[*part as usize], Rule::Commit) {
                        committed = true;
                        continue;
                    }
                    i = self.run(*part, i).map_err(
                        |stop| {
                            if committed {
                                Stop::All
                            } else {
                                stop
                            }
                        },
                    )?;
                }
                Ok(i)
            }
            Rule::Either(choices) => {
                for choice in choices {
                    match self.attempt(*choice, i) {
                        Err(Stop::Here) => {}
                        done => return done,
                    }
                }
                Err(Stop::Here)
            }
            Rule::Maybe(part) => match self.attempt(*part, i) {
                Err(Stop::Here) => Ok(i),
                done => done,
            },
            Rule::Many(part) => loop {
                match self.attempt(*part, i) {
                    Ok(next) if next > i => i = next,
                    Err(Stop::All) => return Err(Stop::All),
                    _ => return Ok(i),
                }
            },
            Rule::List(part) => {
                i = self.run(*part, i)?;
                while self.lexer.peek(i).is_some() && self.lexer.text(i) == b"," {
                    match self.attempt(*part, i + 1) {
                        Ok(next) => i = next,
                        Err(Stop::All) => return Err(Stop::All),
                        Err(Stop::Here) => return Ok(i),
                    }
                }
                self.fail_or(i)
            }
            Rule::Unless(part) => {
                if self.ahead(*part, i) {
                    return Err(self.fail(i));
                }
                Ok(i)
            }
            Rule::Ahead(part) => {
                if self.ahead(*part, i) {
                    return Ok(i);
                }
                Err(self.fail(i))
            }
            Rule::Mark(mark, part) => {
                let at = self.events.len();
                self.events.push(Event {
                    mark: *mark,
                    start: i,
                    end: usize::MAX,
                });
                let end = self.run(*part, i)?;
                if let Some(event) = self.events.get_mut(at) {
                    event.end = end;
                }
                Ok(end)
            }
            Rule::When(any, none) => {
                if self.flags & any != 0 && self.flags & none == 0 {
                    return Ok(i);
                }
                Err(Stop::Here)
            }
            Rule::Commit => Ok(i),
        }
    }

    /// A list ended without a comma.
    fn fail_or(&mut self, i: usize) -> Result<usize, Stop> {
        match self.fail(i) {
            Stop::All => Err(Stop::All),
            Stop::Here => Ok(i),
        }
    }

    fn class(&mut self, class: Class, i: usize) -> Result<usize, Stop> {
        let token = self.lexer.peek(i);
        if let Class::End = class {
            return match token {
                Some(_) if self.lexer.text(i) != b";" => Err(self.fail(i)),
                _ => Ok(i),
            };
        }
        let Some(t) = token else {
            return Err(self.fail(i));
        };
        let size = t.end - t.start;
        let fits = match class {
            Class::Ident => t.kind == Kind::Quoted || t.kind == Kind::Word && !t.reserved,
            Class::Word => t.kind == Kind::Word,
            Class::Native => {
                t.kind == Kind::Word && known(self.lexer.text(i)).reserved & NATIVE != 0
            }
            Class::Text => t.kind == Kind::Text,
            Class::Number => t.kind == Kind::Number,
            Class::Variable => t.kind == Kind::Variable && size > 1,
            Class::Host => t.kind == Kind::Variable && size > 1,
            Class::At => t.kind == Kind::Variable && size == 1,
            Class::Introducer => t.kind == Kind::Word && self.lexer.text(i).starts_with(b"_"),
            Class::Any => true,
            Class::End => false,
        };
        if fits {
            Ok(i + 1)
        } else {
            Err(self.fail(i))
        }
    }
}

/// Words that open and close blocks, for the end of a broken statement.
pub(super) fn nesting(lexer: &Lexer, tokens: Range<usize>) -> isize {
    let mut depth = 0;
    for i in tokens {
        let word = |i: usize, words: &[&str]| words.iter().any(|w| lexer.is(i, w));
        if i > 0 && word(i - 1, &["END"]) {
            depth += isize::from(word(i, &["IF", "LOOP", "WHILE", "REPEAT", "FOR"]));
        } else {
            depth += isize::from(word(i, &["BEGIN", "CASE"])) - isize::from(word(i, &["END"]));
        }
    }
    depth
}

#[cfg(test)]
pub(super) fn unknown() -> &'static [String] {
    &GRAMMAR.unknown
}
