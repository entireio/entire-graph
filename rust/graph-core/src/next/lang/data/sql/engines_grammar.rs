//! Checks a statement against the grammar of its dialect. The shared grammar
//! cannot: it never sees the clauses that a dialect's rules hide from it.
//!
//! The grammars are the `.grammar` files beside this one. A line `name: body`
//! defines a rule and may continue on indented lines. `+name: body` puts
//! another choice before a rule that an earlier text defined. In a body,
//!
//! - `SELECT` is a keyword, `'::'` a sign and `select` a rule;
//! - `a b` is a sequence and `a | b` a choice: the first that matches wins;
//! - `[a]` is optional, `a*` and `a+` repeat, `<a>` is `a` in parentheses;
//! - `{a}` is a list with commas, and `{a,}` one that can end with a comma,
//!   as every list can where a text has the line `lists: trailing`;
//! - `!a` and `&a` look ahead without consuming anything;
//! - `id` is a quoted name or a word that is not reserved, `fn` can also be one
//!   of the words in `functions`, and `word` is any word or quoted name;
//! - `str`, `num` and `op` are a literal, a number and one of the `operators`;
//! - `size` is a number with a unit such as `4K`, and `any` is any one token.
use super::{visited, Kind, Token};
use std::collections::HashMap;

enum Node {
    Seq(Vec<Node>),
    Any(Vec<Node>),
    Optional(Box<Node>),
    Repeat(Box<Node>, bool),
    List(Box<Node>, bool),
    Ahead(Box<Node>, bool),
    Rule(usize),
    /// A keyword or sign, by its number in `Grammar::words`.
    Text(u32),
    Id,
    Function,
    Word,
    Literal,
    Number,
    Operator,
    Size,
    Token,
}

pub(in super::super) struct Grammar {
    rules: Vec<Node>,
    words: HashMap<String, u32>,
    reserved: Vec<bool>,
    functions: Vec<bool>,
    operators: Vec<String>,
}

const COMMA: u32 = 0;
const OPEN: u32 = 1;
const CLOSE: u32 = 2;
/// Nested rules. Deeper input counts as unread.
const DEPTH: usize = 700;
/// Rules tried per token, far beyond what any real statement takes. A long
/// statement gets less, because it is a list of values.
const EFFORT: usize = 20_000;
/// Tokens whose results are kept, a power of two. Few rules go back further.
const WINDOW: usize = 4096;
const LISTS: &[&str] = &["reserved", "functions", "operators", "lists"];

impl Grammar {
    /// Rules that a later text defines again replace the earlier ones.
    pub fn new(texts: &[&str]) -> Self {
        let mut lines: Vec<(&str, String)> = Vec::new();
        for text in texts {
            for line in text.lines().filter(|l| !l.starts_with('#')) {
                if line.starts_with(' ') {
                    if let Some(last) = lines.last_mut() {
                        last.1.push_str(line);
                    }
                } else if let Some((name, body)) = line.split_once(':') {
                    lines.push((name, body.to_owned()));
                }
            }
        }
        let mut bodies: Vec<(&str, String)> = Vec::new();
        let mut index = HashMap::new();
        for (name, body) in lines {
            let (name, more) = name.strip_prefix('+').map_or((name, false), |n| (n, true));
            let at = *index.entry(name).or_insert_with(|| {
                bodies.push((name, String::new()));
                bodies.len() - 1
            });
            bodies[at].1 = match more {
                true if LISTS.contains(&name) => format!("{} {body}", bodies[at].1),
                true => format!("{body} | {}", bodies[at].1),
                false => body,
            };
        }
        let list = |name: &str| -> Vec<String> {
            index.get(name).map_or(Vec::new(), |i| {
                let words = bodies[*i].1.split_whitespace();
                words.map(str::to_ascii_lowercase).collect()
            })
        };
        let trailing = list("lists").contains(&"trailing".to_owned());
        let mut words = HashMap::new();
        for sign in [",", "(", ")"] {
            words.insert(sign.to_owned(), words.len() as u32);
        }
        let rules: Vec<_> = bodies
            .iter()
            .map(|(name, body)| {
                let body = if LISTS.contains(name) { "" } else { body };
                let mut reader = Reader {
                    rest: body,
                    index: &index,
                    words: &mut words,
                    trailing,
                };
                reader.choice()
            })
            .collect();
        let mut flags = |name: &str| {
            let mut flags = Vec::new();
            for word in list(name) {
                let next = words.len() as u32;
                let at = *words.entry(word).or_insert(next) as usize;
                flags.resize(flags.len().max(at + 1), false);
                flags[at] = true;
            }
            flags
        };
        let reserved = flags("reserved");
        let functions = flags("functions");
        Self {
            rules,
            words,
            reserved,
            functions,
            operators: list("operators"),
        }
    }

    /// The number of each token's text in this grammar, for `check`.
    pub(super) fn words(&self, src: &[u8], toks: &[Token]) -> Vec<u32> {
        visited(toks.len());
        toks.iter()
            .map(|t| match t.kind {
                Kind::Word | Kind::Mark => {
                    let text = String::from_utf8_lossy(&src[t.start..t.end]);
                    let found = self.words.get(&text.to_ascii_lowercase());
                    found.copied().unwrap_or(u32::MAX)
                }
                _ => u32::MAX,
            })
            .collect()
    }

    /// Match all tokens against the first rule. The error is the token that no
    /// rule could read, or the number of tokens if more had to follow. Otherwise
    /// returns whether the rules read every token, and did not pass over one
    /// with `any`.
    pub(super) fn check(&self, src: &[u8], toks: &[Token], words: &[u32]) -> Result<bool, usize> {
        let rows = WINDOW.min((toks.len() + 1).next_power_of_two());
        let run = |exact: bool| Run {
            grammar: self,
            src,
            toks,
            words,
            memo: vec![0; self.rules.len() * rows * (1 + usize::from(exact))],
            rows: vec![0; rows],
            exact,
            ahead: false,
            skipped: false,
            effort: EFFORT * toks.len().clamp(1, WINDOW) + EFFORT / 20 * toks.len(),
            depth: 0,
            far: 0,
        };
        let mut loose = run(false);
        if loose.rule(0, 0) != Some(toks.len()) {
            return Err(loose.far);
        }
        Ok(!loose.skipped || run(true).rule(0, 0) == Some(toks.len()))
    }
}

struct Reader<'a, 'b> {
    rest: &'b str,
    index: &'a HashMap<&'a str, usize>,
    words: &'a mut HashMap<String, u32>,
    trailing: bool,
}

impl Reader<'_, '_> {
    fn next(&mut self, sign: char) -> bool {
        self.rest = self.rest.trim_start();
        let rest = self.rest.strip_prefix(sign);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    fn choice(&mut self) -> Node {
        let mut all = vec![self.sequence()];
        while self.next('|') {
            all.push(self.sequence());
        }
        match all.len() {
            1 => all.remove(0),
            _ => Node::Any(all),
        }
    }

    fn sequence(&mut self) -> Node {
        let mut all = Vec::new();
        loop {
            self.rest = self.rest.trim_start();
            if self.rest.is_empty() || self.rest.starts_with(['|', ')', ']', '}', '>', ',']) {
                break;
            }
            let mut node = self.item();
            while let Some(sign) = self.rest.chars().next().filter(|c| "*+".contains(*c)) {
                self.rest = &self.rest[1..];
                node = Node::Repeat(Box::new(node), sign == '+');
            }
            all.push(node);
        }
        match all.len() {
            1 => all.remove(0),
            _ => Node::Seq(all),
        }
    }

    fn item(&mut self) -> Node {
        for (sign, positive) in [('!', false), ('&', true)] {
            if self.next(sign) {
                return Node::Ahead(Box::new(self.item()), positive);
            }
        }
        for (open, close) in [('(', ')'), ('[', ']'), ('<', '>'), ('{', '}')] {
            if self.next(open) {
                let inner = self.choice();
                let trailing = self.next(',') || self.trailing;
                self.next(close);
                return match open {
                    '(' => inner,
                    '[' => Node::Optional(Box::new(inner)),
                    '<' => Node::Seq(vec![Node::Text(OPEN), inner, Node::Text(CLOSE)]),
                    _ => Node::List(Box::new(inner), trailing),
                };
            }
        }
        if self.next('\'') {
            let end = self.rest.find('\'').unwrap_or(self.rest.len());
            let sign = &self.rest[..end];
            self.rest = self.rest.get(end + 1..).unwrap_or_default();
            return self.text(sign);
        }
        let end = self
            .rest
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(self.rest.len())
            .max(1);
        let word = &self.rest[..end];
        self.rest = &self.rest[end..];
        match word {
            "id" => Node::Id,
            "fn" => Node::Function,
            "word" => Node::Word,
            "str" => Node::Literal,
            "num" => Node::Number,
            "op" => Node::Operator,
            "size" => Node::Size,
            "any" => Node::Token,
            _ => match self.index.get(word) {
                Some(rule) => Node::Rule(*rule),
                // A test makes sure that every rule exists.
                None => self.text(word),
            },
        }
    }

    fn text(&mut self, text: &str) -> Node {
        let next = self.words.len() as u32;
        let word = self.words.entry(text.to_ascii_lowercase()).or_insert(next);
        Node::Text(*word)
    }
}

struct Run<'a> {
    grammar: &'a Grammar,
    src: &'a [u8],
    toks: &'a [Token],
    words: &'a [u32],
    /// For each rule and token, two more than where the rule ends, 1 if it does
    /// not match and 0 if it has not been tried.
    memo: Vec<u32>,
    /// The token that each row of `memo` is about.
    rows: Vec<usize>,
    /// Whether `any` matches nothing, except to look ahead.
    exact: bool,
    ahead: bool,
    /// Whether `any` matched a token, even if another choice won.
    skipped: bool,
    effort: usize,
    depth: usize,
    far: usize,
}

impl Run<'_> {
    fn rule(&mut self, rule: usize, at: usize) -> Option<usize> {
        let grammar = self.grammar;
        let row = at & (self.rows.len() - 1);
        // What a rule takes ahead differs if `any` is exact.
        let rules = self.memo.len() / self.rows.len();
        let rule_ahead = usize::from(self.exact && self.ahead) * grammar.rules.len();
        if self.rows[row] != at {
            self.rows[row] = at;
            self.memo[row * rules..][..rules].fill(0);
        }
        let slot = row * rules + rule + rule_ahead;
        if self.memo[slot] > 0 {
            return self.memo[slot].checked_sub(2).map(|end| end as usize);
        }
        if self.depth == DEPTH || self.effort == 0 {
            return None;
        }
        self.effort -= 1;
        self.depth += 1;
        let end = self.node(&grammar.rules[rule], at);
        self.depth -= 1;
        if self.rows[row] == at {
            self.memo[slot] = end.map_or(1, |e| e as u32 + 2);
        }
        end
    }

    /// Only what nests is here, in plain loops: this frame is on the stack
    /// several times for each of the `DEPTH` nested rules.
    fn node(&mut self, node: &Node, at: usize) -> Option<usize> {
        match node {
            Node::Seq(all) => {
                let mut end = at;
                for n in all {
                    end = self.node(n, end)?;
                }
                Some(end)
            }
            Node::Any(all) => {
                for n in all {
                    let end = self.node(n, at);
                    if end.is_some() {
                        return end;
                    }
                }
                None
            }
            Node::Optional(n) => self.node(n, at).or(Some(at)),
            Node::Repeat(n, once) => self.repeat(n, *once, at),
            Node::List(n, trailing) => self.list(n, *trailing, at),
            Node::Ahead(n, positive) => {
                let (far, ahead) = (self.far, std::mem::replace(&mut self.ahead, true));
                let found = self.node(n, at).is_some();
                (self.far, self.ahead) = (far, ahead);
                (found == *positive).then_some(at)
            }
            Node::Rule(rule) => self.rule(*rule, at),
            _ => self.leaf(node, at),
        }
    }

    fn repeat(&mut self, node: &Node, once: bool, at: usize) -> Option<usize> {
        let mut end = if once { self.node(node, at)? } else { at };
        while let Some(next) = self.node(node, end).filter(|next| *next > end) {
            end = next;
        }
        Some(end)
    }

    fn list(&mut self, node: &Node, trailing: bool, at: usize) -> Option<usize> {
        let mut end = self.node(node, at)?;
        while let Some(comma) = self.text(COMMA, end) {
            match self.node(node, comma) {
                Some(next) => end = next,
                None if trailing => return Some(comma),
                None => break,
            }
        }
        Some(end)
    }

    /// Match what has no other node in it.
    #[inline(never)]
    fn leaf(&mut self, node: &Node, at: usize) -> Option<usize> {
        match node {
            Node::Text(text) => self.text(*text, at),
            Node::Id => self.token(at, |run, kind| {
                let plain = kind == Kind::Word && !run.flag(&run.grammar.functions, at);
                kind == Kind::Quoted || plain && !run.flag(&run.grammar.reserved, at)
            }),
            Node::Function => self.token(at, |run, kind| {
                let plain = kind == Kind::Word;
                kind == Kind::Quoted || plain && !run.flag(&run.grammar.reserved, at)
            }),
            Node::Word => self.token(at, |_, kind| matches!(kind, Kind::Word | Kind::Quoted)),
            Node::Literal => {
                let mut end = self.token(at, |_, kind| kind == Kind::Literal)?;
                // A literal goes on in another one on a later line.
                while self.toks.get(end).is_some_and(|t| {
                    let gap = &self.src[self.toks[end - 1].end..t.start];
                    t.kind == Kind::Literal && gap.contains(&b'\n')
                }) {
                    end += 1;
                }
                Some(end)
            }
            Node::Number => self.token(at, |run, kind| {
                let t = &run.toks[at];
                kind == Kind::Number && number(&run.src[t.start..t.end])
            }),
            Node::Size => self.token(at, |run, kind| {
                let t = &run.toks[at];
                let text = &run.src[t.start..t.end];
                kind == Kind::Number
                    && text.split_last().is_some_and(|(unit, size)| {
                        b"KMGT".contains(&unit.to_ascii_uppercase()) && number(size)
                    })
            }),
            Node::Token if self.exact && !self.ahead => None,
            Node::Token => {
                self.skipped |= !self.ahead;
                self.token(at, |_, _| true)
            }
            Node::Operator => self.operator(at),
            // `node` keeps these to itself.
            Node::Seq(_) | Node::Any(_) | Node::Optional(_) | Node::Repeat(..) => None,
            Node::List(..) | Node::Ahead(..) | Node::Rule(_) => None,
        }
    }

    fn flag(&self, flags: &[bool], at: usize) -> bool {
        flags.get(self.words[at] as usize) == Some(&true)
    }

    fn token(&mut self, at: usize, matches: impl Fn(&Self, Kind) -> bool) -> Option<usize> {
        self.far = self.far.max(at);
        let kind = self.toks.get(at)?.kind;
        matches(self, kind).then_some(at + 1)
    }

    fn text(&mut self, text: u32, at: usize) -> Option<usize> {
        self.far = self.far.max(at);
        (self.words.get(at) == Some(&text)).then_some(at + 1)
    }

    // The longest operator. Its signs have no space between them.
    fn operator(&mut self, at: usize) -> Option<usize> {
        self.far = self.far.max(at);
        let start = self.toks.get(at).filter(|t| t.kind == Kind::Mark)?.start;
        let mut found = None;
        for (i, t) in self.toks.iter().enumerate().skip(at).take(5) {
            if t.kind != Kind::Mark || i > at && t.start != self.toks[i - 1].end {
                break;
            }
            let text = &self.src[start..t.end];
            if self.grammar.operators.iter().any(|o| o.as_bytes() == text) {
                found = Some(i + 1);
            }
        }
        found
    }
}

/// `12`, `1_000`, `1.5e-3`, `0xFF`, `0x1.8p-3` and `0b01`.
fn number(text: &[u8]) -> bool {
    let digits = |t: &[u8]| t.iter().all(|b| b.is_ascii_digit() || *b == b'_');
    let radix = |t: &[u8], hex: bool| {
        t.iter()
            .all(|b| *b == b'_' || b.is_ascii_hexdigit() && (hex || *b < b'2'))
    };
    match text {
        [b'0', b'x' | b'X', rest @ ..] => {
            // 0x1.8p-3
            let mut parts = rest.splitn(2, |b| matches!(b, b'p' | b'P'));
            let base = parts.next().unwrap_or_default();
            let exponent = parts.next().unwrap_or(b"0");
            let power = exponent
                .strip_prefix(b"-")
                .or(exponent.strip_prefix(b"+"))
                .unwrap_or(exponent);
            base.iter().filter(|b| **b == b'.').count() < 2
                && base.split(|b| *b == b'.').all(|t| radix(t, true))
                && !power.is_empty()
                && digits(power)
        }
        [b'0', b'b' | b'B', rest @ ..] => radix(rest, false),
        _ => {
            let mut parts = text.splitn(2, |b| matches!(b, b'e' | b'E'));
            let base = parts.next().unwrap_or_default();
            let exponent = parts.next().map_or(&b"0"[..], |e| {
                e.strip_prefix(b"-").or(e.strip_prefix(b"+")).unwrap_or(e)
            });
            let dots = base.iter().filter(|b| **b == b'.').count();
            dots < 2
                && !exponent.is_empty()
                && digits(exponent)
                && base.split(|b| *b == b'.').all(digits)
        }
    }
}

/// The names in a grammar that are in lower case but no rule.
#[cfg(test)]
pub(super) fn undefined(texts: &[&str]) -> Vec<String> {
    const BUILT_IN: &[&str] = &["id", "fn", "word", "str", "num", "op", "size", "any"];
    let rules: Vec<_> = texts
        .iter()
        .flat_map(|t| t.lines())
        .filter(|l| !l.starts_with([' ', '#']))
        .filter_map(|l| l.split_once(':'))
        .map(|(name, _)| name.trim_start_matches('+'))
        .collect();
    let mut missing = Vec::new();
    for line in texts.iter().flat_map(|t| t.lines()) {
        let body = match line.split_once(':') {
            _ if line.starts_with('#') => continue,
            Some((name, _)) if LISTS.contains(&name.trim_start_matches('+')) => continue,
            Some((name, body)) if !name.starts_with(' ') => body,
            _ => line,
        };
        // Every second part is a sign in quotes.
        for plain in body.split('\'').step_by(2) {
            let words = plain.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            missing.extend(
                words
                    .filter(|w| w.starts_with(|c: char| c.is_ascii_lowercase()))
                    .filter(|w| !BUILT_IN.contains(w) && !rules.contains(w))
                    .map(str::to_owned),
            );
        }
    }
    missing
}
