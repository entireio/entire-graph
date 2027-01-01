//! Matches T-SQL tokens against the rules in `sqlserver.peg`.
//!
//! The rules compile to instructions for a small matcher. Its stack is on the
//! heap, so deep nesting in a script cannot overflow the thread's stack.
use std::collections::HashMap;
use std::ops::Range;
use std::sync::LazyLock;

/// What the matcher needs to know of a token.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Symbol {
    /// A word without quotes and its number in `Grammar::words`, 0 if unknown.
    Word(u16),
    Bracketed,
    DoubleQuoted,
    Var,
    Str,
    Num,
    Punct(u8),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Item {
    pub symbol: Symbol,
    /// Whether no space precedes the token.
    pub tight: bool,
    /// Whether the token opens a parenthesized query.
    pub query: bool,
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Word(u16),
    Punct(u8),
    Class(Class),
    /// Remember the position. On failure, go on at the address from there.
    Choice(usize),
    Commit(usize),
    /// As `Commit`, but keep the choice for the next round of a loop.
    Again(usize),
    /// Leave a successful look-ahead and restore the position.
    Back(usize),
    /// Leave a look-ahead that must not match.
    Refuse,
    Fail,
    Call(usize),
    Return,
    /// Whether the last expression was a condition.
    Mark(bool),
    Expect(bool),
}

#[derive(Clone, Copy, Debug)]
enum Class {
    /// A word that is not reserved, or any quoted name.
    Name,
    /// Any word without quotes.
    Any,
    /// A word of the vocabulary.
    Known,
    Var,
    Str,
    Num,
    Query,
    Tight,
}

enum Frame {
    Choice {
        to: usize,
        at: usize,
        condition: bool,
    },
    Return(usize),
}

pub(super) struct Grammar {
    words: HashMap<&'static str, u16>,
    reserved: Vec<bool>,
    program: Vec<Op>,
    rules: HashMap<&'static str, usize>,
}

pub(super) static GRAMMAR: LazyLock<Grammar> = LazyLock::new(|| {
    Grammar::new(
        include_str!("sqlserver.peg"),
        include_str!("sqlserver_words.txt"),
    )
});

impl Grammar {
    fn new(rules: &'static str, words: &'static str) -> Self {
        let mut grammar = Grammar {
            words: HashMap::new(),
            reserved: vec![false],
            program: vec![Op::Fail],
            rules: HashMap::new(),
        };
        for line in words.lines() {
            let (reserved, word) = match line.strip_prefix('!') {
                Some(word) => (true, word),
                None => (false, line),
            };
            grammar.words.insert(word, grammar.reserved.len() as u16);
            grammar.reserved.push(reserved);
        }
        let mut compiler = Compiler {
            grammar,
            tokens: Vec::new(),
            at: 0,
            calls: Vec::new(),
        };
        compiler.file(rules);
        compiler.grammar
    }

    pub fn word(&self, text: &[u8]) -> u16 {
        let lower = text.to_ascii_lowercase();
        std::str::from_utf8(&lower)
            .ok()
            .and_then(|w| self.words.get(w))
            .copied()
            .unwrap_or(0)
    }

    pub fn reserved(&self, word: u16) -> bool {
        self.reserved.get(usize::from(word)).copied() == Some(true)
    }

    /// The end of the match of `rule` from `range.start`, if any, and the
    /// furthest token that an attempt reached. With `exact`, `any` and `known`
    /// match nothing.
    pub fn matches(
        &self,
        rule: &str,
        items: &[Item],
        range: Range<usize>,
        exact: bool,
    ) -> (Option<usize>, usize) {
        let mut pc = self.rules.get(rule).copied().unwrap_or(0);
        let mut at = range.start;
        let mut reached = at;
        let mut condition = false;
        let mut stack = vec![Frame::Return(usize::MAX)];
        // The rules look ahead by a few tokens only. This guards against one
        // that would not.
        let mut budget = 100_000 + 2_000 * range.len();
        loop {
            let item = items.get(at).filter(|_| at < range.end);
            let symbol = item.map(|i| i.symbol);
            let ok = match self.program[pc] {
                Op::Word(w) => symbol == Some(Symbol::Word(w)),
                Op::Punct(c) => symbol == Some(Symbol::Punct(c)),
                Op::Class(Class::Any | Class::Known) if exact => false,
                Op::Class(class) => match (class, symbol) {
                    (Class::Name, Some(Symbol::Word(w))) => !self.reserved(w),
                    (Class::Name, Some(Symbol::Bracketed | Symbol::DoubleQuoted))
                    | (Class::Any, Some(Symbol::Word(_)))
                    | (Class::Var, Some(Symbol::Var))
                    | (Class::Str, Some(Symbol::Str | Symbol::DoubleQuoted))
                    | (Class::Num, Some(Symbol::Num)) => true,
                    // No list of options repeats a word.
                    (Class::Known, Some(Symbol::Word(w))) => {
                        w != 0 && !(at > range.start && items[at - 1].symbol == Symbol::Word(w))
                    }
                    (Class::Query, _) => item.is_some_and(|i| i.query),
                    (Class::Tight, _) => item.is_some_and(|i| i.tight),
                    _ => false,
                },
                Op::Mark(value) => {
                    condition = value;
                    true
                }
                Op::Expect(value) => condition == value,
                Op::Choice(to) => {
                    stack.push(Frame::Choice { to, at, condition });
                    true
                }
                Op::Commit(to) => {
                    stack.pop();
                    pc = to;
                    continue;
                }
                Op::Again(to) => {
                    if let Some(Frame::Choice {
                        at: from,
                        condition: was,
                        ..
                    }) = stack.last_mut()
                    {
                        if *from != at {
                            *from = at;
                            *was = condition;
                            pc = to;
                            continue;
                        }
                    }
                    stack.pop();
                    true
                }
                Op::Back(to) => {
                    if let Some(Frame::Choice {
                        at: from,
                        condition: was,
                        ..
                    }) = stack.pop()
                    {
                        at = from;
                        condition = was;
                    }
                    pc = to;
                    continue;
                }
                Op::Refuse => {
                    stack.pop();
                    false
                }
                Op::Fail => false,
                Op::Call(to) => {
                    stack.push(Frame::Return(pc + 1));
                    pc = to;
                    continue;
                }
                Op::Return => match stack.pop() {
                    Some(Frame::Return(usize::MAX)) | None => return (Some(at), reached.max(at)),
                    Some(Frame::Return(to)) => {
                        pc = to;
                        continue;
                    }
                    Some(Frame::Choice { .. }) => false,
                },
            };
            budget -= 1;
            if ok && budget > 0 {
                let class = matches!(self.program[pc], Op::Class(c) if !matches!(c, Class::Query | Class::Tight));
                at += usize::from(class || matches!(self.program[pc], Op::Word(_) | Op::Punct(_)));
                pc += 1;
                continue;
            }
            reached = reached.max(at);
            loop {
                match stack.pop() {
                    Some(Frame::Choice {
                        to,
                        at: from,
                        condition: was,
                    }) if budget > 0 => {
                        (pc, at, condition) = (to, from, was);
                        break;
                    }
                    Some(_) => {}
                    None => return (None, reached),
                }
            }
        }
    }
}

/// Reads the notation that `sqlserver.peg` describes.
struct Compiler {
    grammar: Grammar,
    tokens: Vec<&'static str>,
    at: usize,
    calls: Vec<(usize, &'static str)>,
}

impl Compiler {
    fn file(&mut self, text: &'static str) {
        let mut rules: Vec<(&'static str, Vec<&'static str>)> = Vec::new();
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            let body = match line.split_once(" = ") {
                Some((name, body)) if !line.starts_with(' ') => {
                    rules.push((name.trim(), Vec::new()));
                    body
                }
                _ => line,
            };
            if let Some((_, tokens)) = rules.last_mut() {
                tokens.extend(split(body));
            }
        }
        for (name, tokens) in rules {
            self.grammar.rules.insert(name, self.grammar.program.len());
            (self.tokens, self.at) = (tokens, 0);
            self.choice();
            self.grammar.program.push(Op::Return);
        }
        for (at, name) in std::mem::take(&mut self.calls) {
            // An unknown rule keeps its `Fail`. A test checks that none is.
            if let Some(&to) = self.grammar.rules.get(name) {
                self.grammar.program[at] = Op::Call(to);
            }
        }
    }

    fn push(&mut self, op: Op) -> usize {
        self.grammar.program.push(op);
        self.grammar.program.len() - 1
    }

    fn here(&self) -> usize {
        self.grammar.program.len()
    }

    fn eat(&mut self, token: &str) -> bool {
        let found = self.tokens.get(self.at) == Some(&token);
        self.at += usize::from(found);
        found
    }

    /// Whether another alternative follows at this level.
    fn more(&self) -> bool {
        let mut depth = 0;
        for token in &self.tokens[self.at..] {
            match *token {
                "(" => depth += 1,
                ")" if depth == 0 => return false,
                ")" => depth -= 1,
                "/" if depth == 0 => return true,
                _ => {}
            }
        }
        false
    }

    fn choice(&mut self) {
        let mut ends = Vec::new();
        loop {
            let choice = self.more().then(|| self.push(Op::Fail));
            while !matches!(self.tokens.get(self.at), None | Some(&("/" | ")"))) {
                self.postfix();
            }
            let Some(choice) = choice else { break };
            self.eat("/");
            ends.push(self.push(Op::Fail));
            self.grammar.program[choice] = Op::Choice(self.here());
        }
        for end in ends {
            self.grammar.program[end] = Op::Commit(self.here());
        }
    }

    /// The token after the item at `at`.
    fn after(&self, mut at: usize) -> usize {
        let mut depth = 0;
        while let Some(&token) = self.tokens.get(at) {
            at += 1;
            match token {
                "!" | "&" => continue,
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
        }
        at
    }

    fn postfix(&mut self) {
        let start = self.at;
        let end = self.after(start);
        let suffix = match self.tokens.get(end) {
            Some(&t @ ("?" | "*" | "+" | "%")) => t,
            _ => return self.item(),
        };
        if matches!(suffix, "+" | "%") {
            self.item();
        }
        let choice = self.push(Op::Fail);
        if suffix == "%" {
            self.push(Op::Punct(b','));
        }
        self.at = start;
        self.item();
        if suffix == "?" {
            let end = self.here() + 1;
            self.push(Op::Commit(end));
        } else {
            self.push(Op::Again(choice + 1));
        }
        self.grammar.program[choice] = Op::Choice(self.here());
        self.at = end + 1;
    }

    fn item(&mut self) {
        let Some(&token) = self.tokens.get(self.at) else {
            return;
        };
        self.at += 1;
        let op = match token {
            "(" => {
                self.choice();
                self.eat(")");
                return;
            }
            "!" | "&" => {
                let choice = self.push(Op::Fail);
                self.item();
                let end = self.push(Op::Refuse);
                self.push(Op::Fail);
                let here = self.here();
                if token == "!" {
                    self.grammar.program[choice] = Op::Choice(here);
                } else {
                    self.grammar.program[choice] = Op::Choice(end + 1);
                    self.grammar.program[end] = Op::Back(here);
                }
                return;
            }
            "name" => Op::Class(Class::Name),
            "any" => Op::Class(Class::Any),
            "known" => Op::Class(Class::Known),
            "var" => Op::Class(Class::Var),
            "str" => Op::Class(Class::Str),
            "num" => Op::Class(Class::Num),
            "query" => Op::Class(Class::Query),
            "tight" => Op::Class(Class::Tight),
            "{B}" => Op::Expect(true),
            "{S}" => Op::Expect(false),
            "[B]" => Op::Mark(true),
            "[S]" => Op::Mark(false),
            _ if token.starts_with('\'') => Op::Punct(token.as_bytes()[1]),
            _ if token.starts_with(|c: char| c.is_ascii_uppercase()) => {
                Op::Word(self.grammar.word(token.as_bytes()))
            }
            rule => {
                let at = self.push(Op::Fail);
                self.calls.push((at, rule));
                return;
            }
        };
        self.push(op);
    }
}

fn split(body: &'static str) -> Vec<&'static str> {
    let mut tokens = Vec::new();
    for mut word in body.split_ascii_whitespace() {
        while !word.is_empty() {
            let length = match word.as_bytes()[0] {
                b'\'' | b'{' | b'[' => 3,
                b'(' | b')' | b'/' | b'?' | b'*' | b'+' | b'%' | b'!' | b'&' => 1,
                _ => word
                    .find(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '$')
                    .unwrap_or(word.len())
                    .max(1),
            };
            let (token, rest) = word.split_at(length.min(word.len()));
            tokens.push(token);
            word = rest;
        }
    }
    tokens
}

#[test]
fn rules_use_known_words_and_rules() {
    for line in include_str!("sqlserver.peg").lines() {
        if line.starts_with('#') {
            continue;
        }
        for token in split(line.split_once(" = ").map_or(line, |(_, body)| body)) {
            if token.starts_with(|c: char| c.is_ascii_uppercase()) {
                assert_ne!(GRAMMAR.word(token.as_bytes()), 0, "{token}");
            } else if token.starts_with(|c: char| c.is_ascii_lowercase())
                && ![
                    "name", "any", "known", "var", "str", "num", "query", "tight",
                ]
                .contains(&token)
            {
                assert!(GRAMMAR.rules.contains_key(token), "{token}");
            }
        }
    }
}
