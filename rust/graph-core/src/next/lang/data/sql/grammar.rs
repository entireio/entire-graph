//! A recogniser for the statements of one dialect. Each dialect writes its
//! grammar in a text file beside this one, and every sentence of it is found,
//! so the order of alternatives does not matter.
//!
//! A rule is `name: body`, and its body may go on in indented lines.
//! `WORD` is a keyword, `'x'` punctuation or an operator, `name` a rule or a
//! class of tokens. `x?`, `x*` and `x+` repeat, `x#` is a list with commas,
//! `( )` groups and `|` separates alternatives. `!WORD` takes no token, and
//! fails before that keyword.
//! A line `%class word ...` puts keywords into a class of words.
use std::collections::HashMap;

/// What a token can stand for, besides its own text.
pub(super) mod class {
    pub const IDENT: u32 = 1;
    /// The keywords of PostgreSQL's kwlist.h, by where they can be names.
    pub const UNRESERVED: u32 = 2;
    pub const COLUMN: u32 = 4;
    pub const TYPE: u32 = 8;
    pub const RESERVED: u32 = 16;
    /// A label that needs no AS.
    pub const BARE: u32 = 32;
    pub const TEXT: u32 = 64;
    pub const INT: u32 = 128;
    pub const NUMBER: u32 = 256;
    pub const PARAM: u32 = 512;
    /// An operator of more than one byte, or one that is not arithmetic.
    pub const OP: u32 = 1024;
    /// Any token at all, for arguments that are not SQL.
    pub const ANY: u32 = 2048;
    pub const WORDS: u32 = IDENT | UNRESERVED | COLUMN | TYPE | RESERVED;
}

fn named_class(name: &str) -> Option<u32> {
    use class::*;
    Some(match name {
        "ident" => IDENT,
        "colid" => IDENT | UNRESERVED | COLUMN,
        "typefn" => IDENT | UNRESERVED | TYPE,
        "nonreserved" => IDENT | UNRESERVED | COLUMN | TYPE,
        "label" => WORDS,
        "barelabel" => BARE,
        "text" => TEXT,
        "int" => INT,
        "number" => NUMBER,
        "param" => PARAM,
        "op" => OP,
        "any" => ANY,
        _ => return None,
    })
}

enum Node {
    Word(u16),
    Not(u16),
    Class(u32),
    Rule(u16),
    Seq(Vec<Node>),
    Choice(Vec<(First, Node)>),
    Optional(Box<(First, Node)>),
    /// One or more, with a comma between them for a list.
    Repeat(Box<(First, Node)>, bool),
}

/// The tokens that can start a node.
#[derive(Clone, Default, PartialEq)]
struct First {
    words: Vec<u64>,
    class: u32,
    empty: bool,
}

impl First {
    fn add(&mut self, other: &First) {
        if self.words.len() < other.words.len() {
            self.words.resize(other.words.len(), 0);
        }
        for (a, b) in self.words.iter_mut().zip(&other.words) {
            *a |= b;
        }
        self.class |= other.class;
    }

    fn admits(&self, t: Option<&Terminal>) -> bool {
        self.empty
            || t.is_some_and(|t| {
                self.class & t.class != 0
                    || self
                        .words
                        .get(usize::from(t.word) / 64)
                        .is_some_and(|w| w >> (t.word % 64) & 1 == 1)
            })
    }
}

/// A token as the grammar sees it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Terminal {
    /// Zero when the grammar has no such word.
    pub word: u16,
    pub class: u32,
}

pub(super) struct Grammar {
    words: HashMap<&'static str, u16>,
    classes: Vec<u32>,
    names: HashMap<&'static str, u16>,
    rules: Vec<Node>,
}

/// Rules nest about five deep for each parenthesis in the text.
const DEPTH: usize = 1200;

struct Parser<'a> {
    source: Vec<&'static str>,
    at: usize,
    grammar: &'a mut Grammar,
}

impl Parser<'_> {
    fn peek(&self) -> &'static str {
        self.source.get(self.at).copied().unwrap_or("")
    }

    fn choice(&mut self) -> Node {
        let mut all = vec![self.sequence()];
        while self.peek() == "|" {
            self.at += 1;
            all.push(self.sequence());
        }
        match all.pop() {
            Some(one) if all.is_empty() => one,
            last => Node::Choice(
                all.into_iter()
                    .chain(last)
                    .map(|n| (First::default(), n))
                    .collect(),
            ),
        }
    }

    fn sequence(&mut self) -> Node {
        let mut all = Vec::new();
        while !matches!(self.peek(), "" | "|" | ")") {
            let word = self.peek();
            self.at += 1;
            let mut node = if word == "!" {
                self.at += 1;
                Node::Not(self.grammar.word(self.source[self.at - 1]))
            } else if word == "(" {
                let inner = self.choice();
                self.at += 1;
                inner
            } else if let Some(mark) = word.strip_prefix('\'') {
                Node::Word(self.grammar.word(mark.trim_end_matches('\'')))
            } else if word.starts_with(|c: char| c.is_ascii_uppercase()) {
                Node::Word(self.grammar.word(word))
            } else if let Some(class) = named_class(word) {
                Node::Class(class)
            } else {
                Node::Rule(self.grammar.names.get(word).copied().unwrap_or(u16::MAX))
            };
            loop {
                let first = First::default();
                node = match self.peek() {
                    "?" => Node::Optional(Box::new((first, node))),
                    "#" => Node::Repeat(Box::new((first, node)), true),
                    "+" => Node::Repeat(Box::new((first, node)), false),
                    "*" => Node::Optional(Box::new((
                        first.clone(),
                        Node::Repeat(Box::new((first, node)), false),
                    ))),
                    _ => break,
                };
                self.at += 1;
            }
            all.push(node);
        }
        Node::Seq(all)
    }
}

// Rule names, quoted marks, words and single signs.
fn split(line: &'static str) -> Vec<&'static str> {
    let mut out = Vec::new();
    let mut rest = line.trim_start();
    while let Some(c) = rest.chars().next() {
        let size = match c {
            '\'' => rest[1..].find('\'').map_or(rest.len(), |i| i + 2),
            'a'..='z' | 'A'..='Z' | '_' => rest
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(rest.len()),
            _ => 1,
        };
        out.push(&rest[..size]);
        rest = rest[size..].trim_start();
    }
    out
}

impl Grammar {
    pub fn new(text: &'static str) -> Self {
        let mut g = Self {
            words: HashMap::new(),
            classes: vec![0],
            names: HashMap::new(),
            rules: Vec::new(),
        };
        let mut bodies: Vec<Vec<&'static str>> = Vec::new();
        for line in text.lines() {
            let line = line.split(" -- ").next().unwrap_or("");
            if line.starts_with("--") || line.trim().is_empty() {
                continue;
            }
            if let Some(list) = line.strip_prefix('%') {
                let mut words = list.split_whitespace();
                let class = match words.next() {
                    Some("unreserved") => class::UNRESERVED | class::BARE,
                    Some("column") => class::COLUMN | class::BARE,
                    Some("type") => class::TYPE | class::BARE,
                    Some("reserved") => class::RESERVED | class::BARE,
                    _ => 0,
                };
                for word in words {
                    let id = usize::from(g.word(word));
                    // The last class takes BARE away from words listed before.
                    g.classes[id] = if class == 0 {
                        g.classes[id] & !class::BARE
                    } else {
                        class
                    };
                }
                continue;
            }
            if line.starts_with(' ') {
                if let Some(body) = bodies.last_mut() {
                    body.extend(split(line));
                }
            } else if let Some((name, body)) = line.split_once(':') {
                g.names.insert(name, bodies.len() as u16);
                bodies.push(split(body));
            }
        }
        for source in bodies {
            let rule = Parser {
                source,
                at: 0,
                grammar: &mut g,
            }
            .choice();
            g.rules.push(rule);
        }
        let mut firsts = vec![First::default(); g.rules.len()];
        loop {
            let mut changed = false;
            for i in 0..g.rules.len() {
                let first = first(&mut g.rules[i], &firsts);
                changed |= firsts[i] != first;
                firsts[i] = first;
            }
            if !changed {
                break;
            }
        }
        g
    }

    fn word(&mut self, word: &'static str) -> u16 {
        let next = self.classes.len() as u16;
        let id = *self.words.entry(word).or_insert(next);
        if id == next {
            // A word that only the grammar knows can also be a name.
            self.classes
                .push(if word.as_bytes()[0].is_ascii_alphabetic() {
                    class::IDENT | class::BARE
                } else {
                    0
                });
        }
        id
    }

    /// The terminal for a bare word in any case.
    pub fn bare(&self, text: &[u8]) -> Terminal {
        let mut buffer = [0u8; 32];
        let word = buffer
            .get_mut(..text.len())
            .and_then(|b| {
                b.copy_from_slice(text);
                b.make_ascii_uppercase();
                self.words.get(std::str::from_utf8(b).ok()?).copied()
            })
            .unwrap_or(0);
        Terminal {
            word,
            class: class::ANY
                | match word {
                    0 => class::IDENT | class::BARE,
                    word => self.classes[usize::from(word)],
                },
        }
    }

    pub fn mark(&self, text: &[u8], class: u32) -> Terminal {
        Terminal {
            word: std::str::from_utf8(text)
                .ok()
                .and_then(|t| self.words.get(t).copied())
                .unwrap_or(0),
            class: match text {
                b"(" | b")" => class,
                _ => class | class::ANY,
            },
        }
    }

    /// Whether `tokens` are one sentence of `rule`. If not, the number of
    /// tokens that can start one.
    pub fn accepts(&self, rule: &str, tokens: &[Terminal]) -> Result<(), usize> {
        let mut run = Run {
            grammar: self,
            tokens,
            far: 0,
            depth: 0,
            seen: vec![Vec::new(); tokens.len() + 1],
        };
        let mut ends = Vec::new();
        let rule = self.names.get(rule).copied().unwrap_or(u16::MAX);
        run.node(&Node::Rule(rule), 0, &mut ends);
        if ends.contains(&tokens.len()) {
            Ok(())
        } else {
            Err(run.far)
        }
    }
}

// Also stores the sets of the inner nodes, for the match.
fn first(node: &mut Node, rules: &[First]) -> First {
    let mut out = First::default();
    match node {
        Node::Word(w) => {
            out.words = vec![0; usize::from(*w) / 64 + 1];
            out.words[usize::from(*w) / 64] = 1 << (*w % 64);
        }
        Node::Not(_) => out.empty = true,
        Node::Class(c) => out.class = *c,
        Node::Rule(r) => {
            if let Some(known) = rules.get(usize::from(*r)) {
                out = known.clone();
            }
        }
        Node::Seq(all) => {
            out.empty = true;
            for node in all {
                // Every node needs its own sets, past the first one too.
                let next = first(node, rules);
                if out.empty {
                    out.add(&next);
                    out.empty = next.empty;
                }
            }
        }
        Node::Choice(all) => {
            for (known, node) in all {
                *known = first(node, rules);
                out.add(known);
                out.empty |= known.empty;
            }
        }
        Node::Optional(one) => {
            one.0 = first(&mut one.1, rules);
            out = one.0.clone();
            out.empty = true;
        }
        Node::Repeat(one, _) => {
            one.0 = first(&mut one.1, rules);
            out = one.0.clone();
        }
    }
    out
}

struct Run<'a> {
    grammar: &'a Grammar,
    tokens: &'a [Terminal],
    far: usize,
    depth: usize,
    /// By position, where each rule can end.
    seen: Vec<Vec<(u16, Vec<usize>)>>,
}

fn push(ends: &mut Vec<usize>, end: usize) {
    if ends.last().is_none_or(|last| *last < end) || !ends.contains(&end) {
        ends.push(end);
    }
}

impl Run<'_> {
    fn admits(&mut self, first: &First, at: usize) -> bool {
        let yes = first.admits(self.tokens.get(at));
        if !yes {
            self.far = self.far.max(at);
        }
        yes
    }

    fn node(&mut self, node: &Node, at: usize, ends: &mut Vec<usize>) {
        match node {
            Node::Word(w) => self.take(at, |t| t.word == *w, ends),
            Node::Not(w) => {
                if self.tokens.get(at).is_none_or(|t| t.word != *w) {
                    push(ends, at);
                }
            }
            Node::Class(c) => self.take(at, |t| t.class & c != 0, ends),
            Node::Rule(r) => {
                if let Some((_, known)) = self.seen[at].iter().find(|(rule, _)| rule == r) {
                    known.iter().for_each(|e| push(ends, *e));
                    return;
                }
                let grammar = self.grammar;
                let Some(body) = grammar.rules.get(usize::from(*r)) else {
                    return;
                };
                if self.depth == DEPTH {
                    self.far = self.far.max(at);
                    return;
                }
                let mut found = Vec::new();
                self.depth += 1;
                self.node(body, at, &mut found);
                self.depth -= 1;
                found.iter().for_each(|e| push(ends, *e));
                self.seen[at].push((*r, found));
            }
            Node::Seq(all) => self.sequence(all, at, ends),
            Node::Choice(all) => {
                for (first, node) in all {
                    if self.admits(first, at) {
                        self.node(node, at, ends);
                    }
                }
            }
            Node::Optional(one) => {
                push(ends, at);
                if self.admits(&one.0, at) {
                    self.node(&one.1, at, ends);
                }
            }
            Node::Repeat(one, list) => {
                let comma = self.grammar.words.get(",").copied();
                let mut found = Vec::new();
                self.node(&one.1, at, &mut found);
                let mut i = 0;
                while i < found.len() {
                    let mut next = found[i];
                    i += 1;
                    if *list {
                        if self.tokens.get(next).map(|t| t.word) != comma {
                            self.far = self.far.max(next);
                            continue;
                        }
                        next += 1;
                    }
                    if self.admits(&one.0, next) {
                        self.node(&one.1, next, &mut found);
                    }
                }
                found.iter().for_each(|e| push(ends, *e));
            }
        }
    }

    fn take(&mut self, at: usize, fits: impl Fn(&Terminal) -> bool, ends: &mut Vec<usize>) {
        if self.tokens.get(at).is_some_and(fits) {
            self.far = self.far.max(at + 1);
            push(ends, at + 1);
        } else {
            self.far = self.far.max(at);
        }
    }

    fn sequence(&mut self, all: &[Node], at: usize, ends: &mut Vec<usize>) {
        let [first, rest @ ..] = all else {
            push(ends, at);
            return;
        };
        if rest.is_empty() {
            self.node(first, at, ends);
            return;
        }
        let mut middle = Vec::new();
        self.node(first, at, &mut middle);
        for at in middle {
            self.sequence(rest, at, ends);
        }
    }
}

#[test]
fn every_name_has_a_rule() {
    for text in [
        include_str!("postgresql.grammar"),
        include_str!("sqlite.grammar"),
    ] {
        for line in text.lines().filter(|l| !l.starts_with(['%', '-'])) {
            let line = line.split(" -- ").next().unwrap_or("");
            let body = line.split_once(':').filter(|_| !line.starts_with(' '));
            for word in split(body.map_or(line, |b| b.1)) {
                let rule = word.starts_with(|c: char| c.is_ascii_lowercase());
                assert!(
                    !rule || named_class(word).is_some() || text.contains(&format!("\n{word}:")),
                    "{word}"
                );
            }
        }
    }
}
