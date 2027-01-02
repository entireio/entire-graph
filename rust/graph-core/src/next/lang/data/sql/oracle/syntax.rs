//! Whether a statement or PL/SQL unit is complete and well formed.
//!
//! `GRAMMAR` is matched against the tokens of the reader, which has already
//! found the declarations, calls and tables. It only decides about the
//! diagnostic. The rules follow `PlSqlParser.g4` and the Oracle manuals, which
//! `notes/sql-oracle.md` cites. They are looser where that changes nothing:
//! operators have no precedence and no types are checked.
use super::is;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// A rule per line, continued by indentation. A word in capitals is a keyword
/// and one in small letters a rule. `{x}` is a list with commas, `[x]` is
/// optional, `!x` looks ahead. The first alternative that matches is taken.
///
/// `any` is a name of any spelling, `id` one that is not reserved, `n` a word
/// that starts with a digit, `lit` a literal and `token` anything. `loosely` is a
/// token of a clause that is not spelled out: it still rejects what no clause has.
const GRAMMAR: &str = include_str!("syntax.grammar");

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Class {
    Word,
    Quoted,
    Literal,
    /// A literal without an end.
    Open,
    Mark,
    /// A hyphen at the end of a line. It is a minus or, in SQL*Plus, joins the
    /// line to the next one.
    Joint,
}

#[derive(Debug)]
enum Node {
    Text(usize),
    Any,
    Id,
    Number,
    Literal,
    Token,
    Loosely,
    Rule(usize),
    All(Vec<Node>),
    First(Vec<Node>),
    Maybe(Box<Node>),
    Many(Box<Node>),
    List(Box<Node>),
    Not(Box<Node>),
}

#[derive(Default)]
struct Grammar {
    rules: HashMap<String, usize>,
    bodies: Vec<Option<Node>>,
    texts: HashMap<String, usize>,
    reserved: HashSet<usize>,
}

struct Lines<'a> {
    parts: Vec<&'a str>,
    at: usize,
}

impl Grammar {
    fn new(source: &str) -> Self {
        let mut found = Self::default();
        let mut rules: Vec<String> = Vec::new();
        for line in source.lines().filter(|l| !l.starts_with('#')) {
            match rules.last_mut().filter(|_| line.starts_with(' ')) {
                Some(rule) => {
                    rule.push(' ');
                    rule.push_str(line);
                }
                None => rules.push(line.to_owned()),
            }
        }
        for (name, body) in rules.iter().filter_map(|r| r.split_once(" = ")) {
            let mut parts = Lines {
                parts: split(body),
                at: 0,
            };
            let node = found.choice(&mut parts);
            if name == "reserved" {
                found.reserved = (0..found.texts.len()).collect();
            }
            let rule = found.rule(name);
            found.bodies[rule] = Some(node);
        }
        found
    }

    fn rule(&mut self, name: &str) -> usize {
        let next = self.rules.len();
        let rule = *self.rules.entry(name.to_owned()).or_insert(next);
        if rule == next {
            self.bodies.push(None);
        }
        rule
    }

    fn choice(&mut self, parts: &mut Lines) -> Node {
        let mut found = vec![self.sequence(parts)];
        while parts.parts.get(parts.at) == Some(&"|") {
            parts.at += 1;
            found.push(self.sequence(parts));
        }
        if found.len() > 1 {
            return Node::First(found);
        }
        found.swap_remove(0)
    }

    fn sequence(&mut self, parts: &mut Lines) -> Node {
        let mut found = Vec::new();
        while let Some(&part) = parts.parts.get(parts.at) {
            if matches!(part, "|" | ")" | "]" | "}") {
                break;
            }
            found.push(self.item(part, parts));
        }
        Node::All(found)
    }

    fn item(&mut self, part: &str, parts: &mut Lines) -> Node {
        parts.at += 1;
        let node = match part {
            "!" => {
                let Some(&next) = parts.parts.get(parts.at) else {
                    return Node::All(Vec::new());
                };
                return Node::Not(Box::new(self.item(next, parts)));
            }
            "(" | "[" | "{" => {
                let inner = self.choice(parts);
                parts.at += 1;
                match part {
                    "[" => Node::Maybe(Box::new(inner)),
                    "{" => Node::List(Box::new(inner)),
                    _ => inner,
                }
            }
            "any" => Node::Any,
            "id" => Node::Id,
            "n" => Node::Number,
            "lit" => Node::Literal,
            "token" => Node::Token,
            "loosely" => Node::Loosely,
            _ if part.starts_with(|c: char| c.is_ascii_lowercase()) => Node::Rule(self.rule(part)),
            _ => {
                let next = self.texts.len();
                let text = part.trim_matches('\'').to_owned();
                Node::Text(*self.texts.entry(text).or_insert(next))
            }
        };
        if parts.parts.get(parts.at) == Some(&"*") {
            parts.at += 1;
            return Node::Many(Box::new(node));
        }
        node
    }
}

fn split(body: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    for word in body.split_ascii_whitespace() {
        let mut rest = word;
        while !rest.is_empty() {
            let size = if let Some(quoted) = rest.strip_prefix('\'') {
                quoted.find('\'').map_or(rest.len(), |n| n + 2)
            } else {
                match rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                    Some(0) => 1,
                    Some(n) => n,
                    None => rest.len(),
                }
            };
            parts.push(&rest[..size]);
            rest = &rest[size..];
        }
    }
    parts
}

/// How deep the matcher recurses, which is about 100 levels of parentheses. It
/// must not exhaust the stack of a thread.
const MAX_DEPTH: usize = 1800;

#[derive(Clone, Copy)]
struct Token {
    class: Class,
    /// The text, if the grammar knows it.
    text: Option<usize>,
    /// Whether it starts with a digit.
    digit: bool,
    /// A substitution variable such as `&x`, which stands for any text.
    variable: bool,
    /// Whether the token before it is the same. Brackets may repeat.
    repeated: bool,
    /// A comma or `)`.
    closes: bool,
    /// Whether it needs something after it.
    dangling: bool,
}

/// Words that announce another one in every clause.
#[rustfmt::skip]
const DANGLING: &[&str] = &[
    "ADD", "AND", "AS", "AT", "ATTRIBUTES", "BINDING", "BY", "CREATION", "FOR", "FROM", "IN", "INTO",
    "LESS", "MODIFY", "OF", "OR", "THAN", "TO", "USING", "WHERE", "WITH", "=", ".", ":",
];

struct Matcher<'a> {
    grammar: &'a Grammar,
    /// The class of each token and its text, if the grammar knows that text.
    tokens: Vec<Token>,
    known: HashMap<(usize, usize, bool), Option<usize>>,
    depth: usize,
    far: usize,
    /// Inside a look-ahead, a variable is only what it can be as a name.
    ahead: bool,
    /// Whether `loosely` and `token` match nothing, except to look ahead.
    exact: bool,
}

impl Matcher<'_> {
    // Each level of a statement takes several calls, so keep this frame small.
    fn run(&mut self, node: &Node, at: usize) -> Option<usize> {
        if self.depth == MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let end = match node {
            Node::Rule(rule) => {
                let key = (*rule, at, self.ahead);
                if let Some(&end) = self.known.get(&key) {
                    end
                } else {
                    let body = self.grammar.bodies[*rule].as_ref();
                    let end = body.and_then(|body| self.run(body, at));
                    self.known.insert(key, end);
                    end
                }
            }
            Node::All(nodes) => nodes.iter().try_fold(at, |at, node| self.run(node, at)),
            Node::First(nodes) => nodes.iter().find_map(|node| self.run(node, at)),
            Node::Maybe(node) => Some(self.run(node, at).unwrap_or(at)),
            Node::Many(node) => {
                let mut end = at;
                while let Some(next) = self.run(node, end).filter(|&next| next > end) {
                    end = next;
                }
                Some(end)
            }
            Node::List(node) => {
                let mut end = self.run(node, at);
                while let Some(comma) = end.and_then(|end| self.comma(end)) {
                    let Some(next) = self.run(node, comma + 1) else {
                        break;
                    };
                    end = Some(next);
                }
                end
            }
            Node::Not(node) => {
                let (ahead, far) = (std::mem::replace(&mut self.ahead, true), self.far);
                let found = self.run(node, at);
                (self.ahead, self.far) = (ahead, far);
                found.is_none().then_some(at)
            }
            _ => self.leaf(node, at),
        };
        self.depth -= 1;
        end
    }

    /// Match a node for one token.
    fn leaf(&mut self, node: &Node, at: usize) -> Option<usize> {
        let token = self.tokens.get(at).copied();
        if token.is_some_and(|t| t.class == Class::Joint) {
            let minus = self.grammar.texts.get("-");
            return match node {
                Node::Text(text) if minus == Some(text) => Some(at + 1),
                _ => self.run(node, at + 1),
            };
        }
        match node {
            Node::Text(text) => {
                let token = token?;
                if token.class != Class::Quoted && token.text == Some(*text) {
                    self.far = self.far.max(at + 1);
                    return Some(at + 1);
                }
                (token.variable && !self.ahead)
                    .then(|| self.run(node, at + 1))
                    .flatten()
            }
            Node::Loosely | Node::Token if self.exact && !self.ahead => None,
            Node::Loosely => {
                let token = token?;
                let last = self.tokens.get(at + 1).is_none_or(|t| t.closes);
                let yes = token.class != Class::Open
                    && !token.repeated
                    && !(last && (token.dangling || token.closes));
                self.far = self.far.max(at + usize::from(yes));
                yes.then_some(at + 1)
            }
            Node::Any | Node::Id | Node::Number | Node::Literal | Node::Token => {
                let token = token?;
                let name = matches!(token.class, Class::Word | Class::Quoted) && !token.digit;
                let yes = match node {
                    Node::Token => token.class != Class::Open,
                    Node::Literal => token.class == Class::Literal || token.variable,
                    Node::Number => token.digit || token.variable,
                    Node::Any => name,
                    _ => {
                        let reserved = |t| self.grammar.reserved.contains(&t);
                        name && (token.class == Class::Quoted || !token.text.is_some_and(reserved))
                    }
                };
                self.far = self.far.max(at + usize::from(yes));
                yes.then_some(at + 1)
            }
            _ => None,
        }
    }

    /// The index of a comma at `at` or after the variable there.
    fn comma(&self, mut at: usize) -> Option<usize> {
        let comma = self.grammar.texts.get(",")?;
        loop {
            let token = self.tokens.get(at)?;
            if token.text == Some(*comma) {
                return Some(at);
            }
            if token.class != Class::Joint && (!token.variable || self.ahead) {
                return None;
            }
            at += 1;
        }
    }
}

static RULES: LazyLock<Grammar> = LazyLock::new(|| Grammar::new(GRAMMAR));

/// Match the rule from the first token on. Returns where the match ends, if
/// there is one, and how far any attempt came.
pub(super) fn matches<'a>(
    rule: &str,
    tokens: impl Iterator<Item = (Class, &'a [u8])>,
    exact: bool,
) -> (Option<usize>, usize) {
    let grammar = &*RULES;
    let mut before: &[u8] = &[];
    let tokens = tokens
        .map(|(class, text)| {
            let repeated = text.eq_ignore_ascii_case(before) && !is(text, &["(", ")", "null"]);
            before = text;
            let upper = if class == Class::Literal || text.len() > 40 {
                String::new()
            } else {
                String::from_utf8_lossy(text).to_ascii_uppercase()
            };
            Token {
                class,
                text: grammar.texts.get(&upper).copied(),
                digit: class == Class::Word && text[0].is_ascii_digit(),
                variable: class == Class::Word && text[0] == b'&',
                repeated,
                closes: matches!(text, b"," | b")"),
                dangling: class != Class::Quoted && DANGLING.contains(&upper.as_str()),
            }
        })
        .collect();
    let mut matcher = Matcher {
        grammar,
        tokens,
        known: HashMap::new(),
        depth: 0,
        far: 0,
        ahead: false,
        exact,
    };
    let Some(&rule) = grammar.rules.get(rule) else {
        return (None, 0);
    };
    (matcher.run(&Node::Rule(rule), 0), matcher.far)
}

/// Whether swapping two letters turns the word into a keyword, unless the word is
/// one that people use. Short words are too often names.
pub(super) fn swapped(word: &[u8]) -> bool {
    #[rustfmt::skip]
    const WORDS: &[&str] = &[
        "arise", "boyd", "form", "joni", "later", "marco", "minuet", "paris", "potion", "slat",
        "suing",
    ];
    if word.len() < 4 || !word.iter().all(u8::is_ascii_alphabetic) || is(word, WORDS) {
        return false;
    }
    let mut word = word.to_ascii_uppercase();
    let known =
        |word: &[u8]| std::str::from_utf8(word).is_ok_and(|word| RULES.texts.contains_key(word));
    !known(&word)
        && (1..word.len()).any(|i| {
            word.swap(i - 1, i);
            let found = known(&word);
            word.swap(i - 1, i);
            found
        })
}

#[test]
fn every_rule_is_defined_and_used() {
    let grammar = &*RULES;
    for (name, &rule) in &grammar.rules {
        assert!(grammar.bodies[rule].is_some(), "{name} has no definition");
    }
}
