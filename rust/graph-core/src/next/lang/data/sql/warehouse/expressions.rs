//! Expressions, types and the lists they occur in. Each function reads what
//! may stand at the current token and stops where nothing can continue it, so
//! a missing, doubled or misspelled token ends the statement too early.
use super::{Fold, Kind, Reader, Way, RESERVED};

/// What may follow an expression in a list.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum List {
    /// `a, b`
    Plain,
    /// `a AS b, c d`
    Named,
    /// The same after SELECT, where a comma can end it.
    Select,
    /// `a DESC NULLS LAST, b`
    Order,
}

const UNITS: &[&str] = &[
    "MIN",
    "YEAR",
    "YEARS",
    "QUARTER",
    "QUARTERS",
    "MONTH",
    "MONTHS",
    "WEEK",
    "WEEKS",
    "DAY",
    "DAYS",
    "HOUR",
    "HOURS",
    "MINUTE",
    "MINUTES",
    "SECOND",
    "SECONDS",
    "MILLISECOND",
    "MILLISECONDS",
    "MICROSECOND",
    "MICROSECONDS",
    "NANOSECOND",
    "NANOSECONDS",
];
// Words that a literal can follow, as in DATE '2020-01-01'.
const TYPED: &[&str] = &[
    "DATE",
    "TIME",
    "TIMETZ",
    "TIMESTAMP",
    "TIMESTAMPTZ",
    "TIMESTAMP_NTZ",
    "TIMESTAMP_LTZ",
    "TIMESTAMP_TZ",
    "TIMESTAMP_NS",
    "DATETIME",
    "NUMERIC",
    "DECIMAL",
    "BIGNUMERIC",
    "BIGDECIMAL",
    "JSON",
    "BYTES",
    "CHAR",
    "VARCHAR",
    "VARBINARY",
    "BINARY",
    "BIGINT",
    "INT",
    "INTEGER",
    "SMALLINT",
    "TINYINT",
    "DOUBLE",
    "REAL",
    "FLOAT",
    "BOOLEAN",
    "IPADDRESS",
    "IPPREFIX",
    "UUID",
    "HYPERLOGLOG",
    "TDIGEST",
    "QDIGEST",
    "GEOMETRY",
    "GEOGRAPHY",
    "SUPER",
    "X",
    "B",
    "N",
    "E",
    "U",
    "TIMESTAMPLOCALTZ",
    "NUMBER",
];
/// Type names that no option or constraint of a column spells.
pub(super) const TYPES: &[&str] = &[
    "INT",
    "INT64",
    "INTEGER",
    "BIGINT",
    "SMALLINT",
    "TINYINT",
    "STRING",
    "VARCHAR",
    "CHAR",
    "TEXT",
    "DATE",
    "TIMESTAMP",
    "DATETIME",
    "DOUBLE",
    "FLOAT",
    "REAL",
    "DECIMAL",
    "NUMERIC",
    "BOOLEAN",
    "BOOL",
    "LONG",
    "NUMBER",
    "VARIANT",
    "FLOAT64",
];
const OPERATORS: &[&str] = &[
    "<=>", "->>", ">>>", "!~*", "!~", "~*", "==", "!=", "<>", "<=", ">=", "||", "<<", ">>", "->",
    "#>", "@>", "<@", "&&", "=", "<", ">", "+", "-", "*", "/", "%", "^", "|", "&", "~", "#",
];
// Words that can neither be a value nor name one without an AS.
const NO_VALUE: &[&str] = &["BETWEEN", "LIKE", "ILIKE", "RLIKE", "IN", "IS", "BY"];

fn among(words: &[&str], text: &[u8]) -> bool {
    words
        .iter()
        .any(|w| text.eq_ignore_ascii_case(w.as_bytes()))
}

impl Reader<'_, '_> {
    /// One expression.
    pub(super) fn expr(&mut self) -> Option<()> {
        self.chain(true)
    }

    // `and` is off between BETWEEN and its AND.
    fn chain(&mut self, and: bool) -> Option<()> {
        self.deeper()?;
        loop {
            // Nothing applies to a star.
            if self.operand()? || !self.operator(and)? {
                break;
            }
        }
        self.depth -= 1;
        Some(())
    }

    pub(super) fn list(&mut self, kind: List) -> Option<()> {
        loop {
            self.entry(kind)?;
            // f(TABLE a PARTITION BY b, c => 1)
            let argument = kind == List::Order && self.mark(0, b',') && self.pair(2, b"=>");
            if argument || self.punct(b',').is_none() {
                return Some(());
            }
            // Some dialects accept a comma before the next clause.
            let end = || {
                self.clause() && !(self.is(0, "OFFSET") && self.is(1, "FROM"))
                    || self.pipes() > 0
                    || self.done()
                    || self.mark(0, b')')
            };
            if kind == List::Select && self.spec.trailing_commas && end() {
                return Some(());
            }
        }
    }

    fn entry(&mut self, kind: List) -> Option<()> {
        let star = self.i;
        self.expr()?;
        let end = self.i;
        match kind {
            List::Plain => {}
            List::Named | List::Select => {
                let star = self.toks[star..self.i]
                    .last()
                    .is_some_and(|t| self.bytes(*t) == b"*");
                // a.* AS (b, c)
                if !star
                    || self.is(0, "AS")
                        && (self.mark(1, b'(') || self.spec.quoted_paths || self.spec.transform)
                {
                    let bare = !self.is(0, "AS");
                    self.alias()?;
                    // SELECT a b WHERE c lacks its FROM.
                    self.doubt = bare && self.i > end;
                }
            }
            List::Order => {
                if self.in_pipe && self.eat("AS") {
                    self.label()?;
                }
                self.eat_any(&["ASC", "DESC"]);
                if self.eat("NULLS") {
                    self.eat_any(&["FIRST", "LAST"]).then_some(())?;
                }
            }
        }
        Some(())
    }

    // a AS b, a b, a AS (b, c) or a AS 'b'
    pub(super) fn alias(&mut self) -> Option<()> {
        if self.spec.procedural && self.mark(0, b'(') && self.is(1, "TITLE") {
            return self.raw();
        }
        let explicit = self.eat("AS");
        if explicit && self.mark(0, b'(') {
            return self.raw();
        }
        if self.kind(0) == Some(Kind::Literal) {
            let allowed = explicit || self.spec.literal_aliases;
            self.skip(1);
            return allowed.then_some(());
        }
        if explicit {
            // Q1 AS 1 in a pivot
            if self.kind(0) == Some(Kind::Number) && self.spec.quoted_paths {
                self.skip(1);
                return Some(());
            }
            return self.label();
        }
        let exclude = self.spec.select_into && self.is(0, "EXCLUDE");
        if exclude || self.boundary() || self.any(0, NO_VALUE) {
            return Some(());
        }
        self.label()
    }

    // Spark and Hive: ! in place of NOT, but not !=
    fn bang(&self, k: usize) -> usize {
        usize::from(self.spec.transform && self.mark(k, b'!') && !self.pair(k, b"!="))
    }

    // Snowflake reserves JOIN only in FROM.
    fn join_name(&self) -> bool {
        self.spec.fold == Fold::Upper && self.is(0, "JOIN")
    }

    // One word or quoted name.
    pub(super) fn label(&mut self) -> Option<()> {
        let named = matches!(self.kind(0), Some(Kind::Word | Kind::Name)) || self.quoted_name();
        let digits = self.kind(0) == Some(Kind::Number) && self.spec.digit_names;
        // Spark: a AS IDENTIFIER('b')
        if self.spec.live_schema
            && self.is(0, "IDENTIFIER")
            && self.mark(1, b'(')
            && self.kind(2) == Some(Kind::Literal)
            && self.mark(3, b')')
        {
            self.skip(4);
            return Some(());
        }
        // (a INT, join INT)
        let listed = self
            .before(1)
            .is_some_and(|t| matches!(self.bytes(t), b"(" | b","));
        let column = listed && self.join_name();
        if !(named || digits) || self.any(0, RESERVED) && !column {
            return None;
        }
        self.skip(1);
        Some(())
    }

    // "a" where the dialect reads it as a name here.
    pub(super) fn quoted_name(&self) -> bool {
        self.spec.literal_names
            && self
                .tok(0)
                .is_some_and(|t| t.kind == Kind::Literal && self.text[t.start] == b'"')
    }

    // Operators

    fn operator(&mut self, and: bool) -> Option<bool> {
        loop {
            if self.any(0, &["AND"]) {
                self.skip(usize::from(and));
                return Some(and);
            }
            if self.spec.procedural && self.eat("CONCAT") {
                return Some(true);
            }
            if self.eat_any(&["OR", "XOR", "DIV", "OVERLAPS"]) {
                return Some(true);
            }
            if self.is(0, "MOD") && !self.mark(1, b'(') && !self.boundary_at(1) {
                self.skip(1);
                return Some(true);
            }
            if self.eat_any(&["ISNULL", "NOTNULL"]) {
                continue;
            }
            // COMMENT ON TABLE t COLUMN (a IS 'text')
            if self.is(0, "IS") && self.kind(1) == Some(Kind::Literal) {
                return Some(false);
            }
            if self.eat("IS") {
                let bang = self.bang(0);
                self.skip(bang);
                self.eat("NOT");
                if self.eat("DISTINCT") {
                    self.word("FROM")?;
                    return Some(true);
                }
                if self.eat("JSON") {
                    self.eat_any(&["VALUE", "ARRAY", "OBJECT", "SCALAR"]);
                    continue;
                }
                const STATES: &[&str] = &[
                    "NULL",
                    "TRUE",
                    "FALSE",
                    "UNKNOWN",
                    "NORMALIZED",
                    "NAN",
                    "MISSING",
                    "DIRECTED",
                ];
                self.eat_any(STATES).then_some(())?;
                continue;
            }
            let not = self.bang(0).max(usize::from(self.is(0, "NOT")));
            if self.is(not, "BETWEEN") {
                self.skip(not + 1);
                self.eat_any(&["SYMMETRIC", "ASYMMETRIC"]);
                self.chain(false)?;
                self.word("AND")?;
                self.chain(false)?;
                continue;
            }
            const MATCHES: &[&str] = &[
                "LIKE", "ILIKE", "RLIKE", "REGEXP", "IREGEXP", "IN", "SIMILAR",
            ];
            if self.any(not, MATCHES) {
                let similar = self.is(not, "SIMILAR");
                self.skip(not + 1);
                if similar {
                    self.word("TO")?;
                }
                // IN UNNEST(a), LIKE ANY UNNEST(a) and LIKE ANY ('a', 'b')
                if self.any(0, &["ANY", "ALL", "SOME"]) {
                    self.skip(1);
                }
                return Some(true);
            }
            // DEFAULT 1 NOT NULL
            if self.is(0, "NOT") {
                return Some(false);
            }
            // Trino: ROW (a, b) MATCH (VALUES (1, 2))
            if self.is(0, "MATCH") && self.mark(1, b'(') {
                self.skip(1);
                return Some(true);
            }
            if self.eat_any(&["ESCAPE", "UESCAPE"]) {
                return Some(true);
            }
            // HPL/SQL: c%FOUND
            const STATES: &[&str] = &["FOUND", "NOTFOUND", "ISOPEN", "ROWCOUNT"];
            if self.spec.procedural && self.mark(0, b'%') && self.any(1, STATES) {
                self.skip(2);
                continue;
            }
            break;
        }
        if self.flows() || self.pipes() > 0 || self.arrow() {
            return Some(false);
        }
        let Some(first) = self.tok(0).filter(|t| t.kind == Kind::Mark) else {
            return Some(false);
        };
        let run = self.toks[self.i..]
            .iter()
            .enumerate()
            .take(3)
            .take_while(|(n, t)| t.kind == Kind::Mark && t.start == first.start + n)
            .count();
        let text = &self.text[first.start..first.start + run];
        // FOR i IN 1..9 LOOP
        if text.starts_with(b"..") && self.stops.words.contains(&"LOOP") {
            self.skip(2);
            return Some(true);
        }
        let found = OPERATORS.iter().find(|o| text.starts_with(o.as_bytes()));
        self.skip(found.map_or(0, |o| o.len()));
        // a = ANY UNNEST(b)
        if self.any(0, &["ANY", "ALL", "SOME"]) && self.is(1, "UNNEST") {
            self.skip(1);
        }
        Some(found.is_some())
    }

    // f(a => 1) and f(a := 1)
    fn arrow(&self) -> bool {
        self.pair(0, b"=>") || self.pair(0, b":=") || self.mark(0, b':') && self.mark(1, b'=')
    }

    // Values. The result says whether it was a star.

    fn operand(&mut self) -> Option<bool> {
        loop {
            let sign = [b'+', b'-', b'~', b'!'].iter().any(|m| self.mark(0, *m));
            if sign && !self.flows() {
                self.skip(1);
            } else if self.any(0, &["NOT", "PRIOR", "CONNECT_BY_ROOT"]) && !self.boundary_at(1) {
                self.skip(1);
            } else {
                break;
            }
        }
        let t = self.tok(0)?;
        match t.kind {
            Kind::Literal | Kind::Dollar => {
                self.skip(1);
                // Adjacent literals are one.
                let mut end = t.end;
                while let Some(next) = self.tok(0).filter(|n| n.kind == Kind::Literal) {
                    // Redshift needs a line break between them.
                    let line = self.spec.select_into && self.text[end..next.start].contains(&b'\n');
                    if !(self.spec.joined_literals || line) {
                        break;
                    }
                    end = next.end;
                    self.skip(1);
                }
            }
            Kind::Number => {
                self.skip(1);
                let digits = self.spec.digit_names
                    && self.bytes(t).ends_with(b".")
                    && !self.boundary()
                    && !self.any(0, &["AND", "OR", "AS"]);
                if digits && matches!(self.kind(0), Some(Kind::Word | Kind::Name)) {
                    self.skip(1);
                }
            }
            Kind::Name => self.skip(1),
            Kind::Word => return self.value(),
            Kind::Mark => match self.text[t.start] {
                b'(' => self.grouped()?,
                b'[' => self.bracket()?,
                b'{' => self.braces()?,
                // GoogleSQL: a list of columns, **cols
                b'*' if self.spec.quoted_paths && self.pair(0, b"**") => {
                    self.skip(2);
                    if self.mark(0, b'(') {
                        self.raw()?;
                    } else {
                        self.label()?;
                    }
                }
                b'*' => {
                    let start = self.i == self.starts
                        || self.i.checked_sub(1).is_none_or(|p| {
                            let text = self.bytes(self.toks[p]);
                            // SELECT (*) lacks the name of its function.
                            let bare = p > 0
                                && self.bytes(self.toks[p - 1]).eq_ignore_ascii_case(b"SELECT");
                            text == b"(" && !bare
                                || text == b","
                                || [
                                    "SELECT", "DISTINCT", "ALL", "EXTEND", "STRUCT", "VALUE",
                                    "MAP", "REDUCE", "INSERT", "SET", "THEN",
                                ]
                                .iter()
                                .any(|w| text.eq_ignore_ascii_case(w.as_bytes()))
                        });
                    start.then_some(())?;
                    self.skip(1);
                    self.star()?;
                    return Some(true);
                }
                b'?' => {
                    self.skip(1);
                }
                b'.' if self.kind(1) == Some(Kind::Number) => self.skip(2),
                b'@' => {
                    self.skip(if self.mark(1, b'@') { 2 } else { 1 });
                    matches!(self.kind(0), Some(Kind::Word | Kind::Name | Kind::Number))
                        .then_some(())?;
                    self.skip(1);
                }
                b':' => {
                    self.skip(1);
                    matches!(self.kind(0), Some(Kind::Word | Kind::Name | Kind::Number))
                        .then_some(())?;
                    self.skip(1);
                }
                // A variable of Snowflake's client.
                b'&' if self.spec.flow => {
                    while self.punct(b'&').is_some() {}
                    self.label()?;
                }
                _ => return None,
            },
            _ => return None,
        }
        self.postfix()
    }

    fn value(&mut self) -> Option<bool> {
        if self.is(0, "CASE") {
            self.case()?;
            return self.postfix();
        }
        let interval = self.is(0, "INTERVAL")
            && match self.kind(1) {
                Some(Kind::Mark) => {
                    self.mark(1, b'(')
                        || self.mark(1, b'-')
                        || self.mark(1, b'+')
                        || self.mark(1, b'?')
                        || self.mark(1, b'@')
                        || self.mark(1, b':')
                }
                Some(Kind::Word) => !self.boundary_at(1) && !self.is(1, "AS"),
                kind => kind.is_some(),
            };
        if interval {
            self.skip(1);
            (!self.is(0, "INTERVAL")).then_some(())?;
            self.nested(Self::operand)?;
            self.amount();
            while self.eat_any(UNITS) {
                if self.mark(0, b'(') {
                    self.raw()?;
                }
                if self.eat("TO") {
                    self.eat_any(UNITS).then_some(())?;
                    if self.mark(0, b'(') {
                        self.raw()?;
                    }
                } else if self.kind(0) == Some(Kind::Number)
                    || self.mark(0, b'-')
                        && matches!(self.kind(1), Some(Kind::Number | Kind::Word))
                        && self.any(2, UNITS)
                    || self.kind(0) == Some(Kind::Literal) && self.any(1, UNITS)
                {
                    // INTERVAL 1 DAY 2 HOURS
                    self.nested(Self::operand)?;
                }
            }
            return self.postfix();
        }
        if self.any(0, TYPED) && self.kind(1) == Some(Kind::Literal) {
            self.skip(1);
            self.skip(1);
            return self.postfix();
        }
        // DOUBLE PRECISION '1' and TIMESTAMP WITH TIME ZONE '...'
        let timed = self.any(0, &["TIME", "TIMESTAMP"]) && self.any(1, &["WITH", "WITHOUT"]);
        if timed || self.is(0, "DOUBLE") && self.is(1, "PRECISION") {
            self.kind_of_value()?;
            (self.kind(0) == Some(Kind::Literal)).then_some(())?;
            self.skip(1);
            return self.postfix();
        }
        if self.any(0, &["ARRAY", "STRUCT", "MAP", "RANGE", "TABLE"]) && self.mark(1, b'<') {
            self.kind_of_value()?;
            if self.kind(0) == Some(Kind::Literal) {
                self.skip(1);
            } else {
                // The type may have read [1] as its size.
                let filled = self.after("]") || [b'(', b'[', b'{'].iter().any(|m| self.mark(0, *m));
                filled.then_some(())?;
            }
            return self.postfix();
        }
        if self.is(0, "WITH") && self.mark(1, b'(') && self.spec.quoted_paths {
            // WITH (a AS 1, a + 1)
            self.skip(2);
            while matches!(self.kind(0), Some(Kind::Word | Kind::Name)) && self.is(1, "AS") {
                self.skip(2);
                self.expr()?;
                self.punct(b',')?;
            }
            self.expr()?;
            self.punct(b')')?;
            return self.postfix();
        }
        let called = self.mark(1, b'(') && self.any(0, &["LIKE", "ILIKE", "RLIKE"]);
        // SELECT join, a
        let column = self.join_name() && self.mark(1, b',');
        if self.any(0, RESERVED) && !column || self.any(0, NO_VALUE) && !called {
            return None;
        }
        let call = self.mark(1, b'(');
        if self.any(0, &["VALUES", "EXISTS"]) && call == self.is(0, "VALUES")
            || self.any(0, &["CAST", "TRY_CAST", "SAFE_CAST"]) && !call
        {
            return None;
        }
        // APPROXIMATE COUNT(DISTINCT a) and RUNNING LAST(a)
        if self.any(0, &["APPROXIMATE", "RUNNING", "FINAL"]) && self.mark(2, b'(') {
            self.skip(1);
        }
        // NEW a.b(1), NEXT VALUE FOR s and ROW (1, 2)
        if self.is(0, "NEW") && matches!(self.kind(1), Some(Kind::Word | Kind::Name)) {
            self.skip(1);
        }
        // IDENTIFIER('f')(1)
        if self.is(0, "IDENTIFIER") && call {
            self.skip(1);
            self.arguments()?;
            if self.mark(0, b'(') {
                self.arguments()?;
            }
            return self.postfix();
        }
        if self.spec.procedural
            && self.is(0, "CURRENT")
            && self.any(1, &["DATE", "TIMESTAMP", "USER"])
        {
            self.skip(1);
        }
        if self.is(0, "NEXT") && self.is(1, "VALUE") {
            self.skip(2);
            self.word("FOR")?;
            self.name()?;
            return Some(false);
        }
        self.skip(1);
        self.postfix()
    }

    // INTERVAL a + 1 DAY. In INTERVAL '1 day' + INTERVAL '2 hours' no unit
    // follows, and the sum is not part of the interval.
    fn amount(&mut self) {
        if self.failed(Way::Amount) {
            return;
        }
        let mut places = vec![self.place()];
        let unit = loop {
            if self.operator(false) != Some(true) {
                break self.any(0, UNITS);
            }
            // Another interval has a unit of its own, and no number of units is a
            // sum with an interval. Here `interval` can also be a column.
            let interval = self.is(0, "INTERVAL")
                && !self.any(1, UNITS)
                && (self.kind(1).is_some_and(|k| k != Kind::Mark) || self.mark(1, b'('));
            let read = !interval && self.nested(Self::operand).is_some();
            // The rest of this sum may be known to have no unit.
            if !read || self.failed(Way::Amount) {
                break false;
            }
            places.push(self.place());
        };
        if !unit {
            // The sum has the same end from each of its parts.
            for place in places.into_iter().rev() {
                self.back(Way::Amount, place);
            }
        }
    }

    // What binds to the value before it: fields, calls, casts and windows.
    // Whether the last tokens are the end of a call, which a window follows.
    fn called(&self) -> bool {
        if !self.after(")") {
            return self.after("NULLS") || self.after("?");
        }
        let mut depth = 0;
        let open = self.toks[..self.i].iter().rposition(|t| {
            depth += match self.bytes(*t) {
                b")" => 1,
                b"(" => -1,
                _ => 0,
            };
            depth == 0
        });
        let Some(before) = open.and_then(|p| p.checked_sub(1)).map(|p| self.toks[p]) else {
            return false;
        };
        let reserved = |w: &&str| self.bytes(before).eq_ignore_ascii_case(w.as_bytes());
        match before.kind {
            // WITHIN GROUP (ORDER BY a) OVER ()
            Kind::Word => !RESERVED.iter().any(|w| reserved(w)) || reserved(&"GROUP"),
            Kind::Mark => matches!(self.bytes(before), b">" | b")" | b"}"),
            _ => true,
        }
    }

    fn postfix(&mut self) -> Option<bool> {
        loop {
            let previous = self.i.checked_sub(1).map(|p| self.toks[p])?;
            let touches = self.tok(0).is_some_and(|t| t.start == previous.end);
            if self.mark(0, b'.') && !self.mark(1, b'.') {
                // .1 .2 lacks a comma.
                let number = self.kind(1) == Some(Kind::Number);
                (touches || !number).then_some(())?;
                self.skip(1);
                if self.punct(b'*').is_some() {
                    self.star()?;
                    return Some(true);
                }
                match self.kind(0)? {
                    // a.IDENTIFIER('f')(1)
                    Kind::Word
                        if self.mark(1, b'(')
                            && self.tok(0).is_some_and(|t| {
                                self.bytes(t).eq_ignore_ascii_case(b"IDENTIFIER")
                            }) =>
                    {
                        self.skip(1);
                        self.arguments()?;
                        if self.mark(0, b'(') {
                            self.arguments()?;
                        }
                    }
                    Kind::Word | Kind::Name | Kind::Number => self.skip(1),
                    Kind::Literal if self.spec.literal_names => self.skip(1),
                    Kind::Mark if self.mark(0, b'(') => {
                        // GoogleSQL: a.(b.c) is an extension of a message.
                        self.spec.quoted_paths.then_some(())?;
                        self.skip(1);
                        self.name()?;
                        self.punct(b')')?;
                    }
                    _ => return None,
                }
            } else if self.mark(0, b'.') && self.spec.flow {
                // db..f(1)
                self.skip(2);
                self.label()?;
            } else if self.mark(0, b'[') {
                self.subscript()?;
            } else if self.mark(0, b'(') {
                if self.mark(1, b'+') && self.mark(2, b')') {
                    self.skip(3);
                    continue;
                }
                let called = matches!(previous.kind, Kind::Word | Kind::Name)
                    || self.bytes(previous) == b">"
                    || previous.kind == Kind::Number
                        && self.spec.digit_names
                        && self.bytes(previous).iter().any(u8::is_ascii_alphabetic);
                if !called {
                    return Some(false);
                }
                self.arguments()?;
            } else if self.spec.quoted_paths
                && self.mark(0, b'{')
                && (previous.kind != Kind::Mark || self.bytes(previous) == b">")
            {
                self.message()?;
            } else if self.pair(0, b"::") {
                // Trino: ROW::fields(...) is a static method.
                self.skip(2);
                if !self.attempt(Way::Type, Self::kind_of_value) {
                    self.label()?;
                }
            } else if self.mark(0, b':') && self.spec.identifier_clause && !self.pair(0, b":=") {
                // a:b.c is a path into semi-structured data.
                let path = matches!(
                    self.kind(1),
                    Some(Kind::Word | Kind::Name | Kind::Number | Kind::Literal)
                ) || self.mark(1, b'[');
                if !path || self.slicing {
                    return Some(false);
                }
                self.skip(1);
                if !self.mark(0, b'[') {
                    self.skip(1);
                }
            } else if self.mark(0, b'!') && self.spec.flow && touches && !self.pair(0, b"!=") {
                // model!PREDICT(...)
                self.skip(1);
                self.label()?;
            } else if self.is(0, "OVER") {
                self.called().then_some(())?;
                self.skip(1);
                if self.mark(0, b'(') {
                    self.window()?;
                } else {
                    self.label()?;
                }
            } else if self.is(0, "WITHIN") && self.is(1, "GROUP") {
                self.skip(2);
                self.window()?;
            } else if self.is(0, "FILTER") && self.mark(1, b'(') {
                self.called().then_some(())?;
                self.skip(2);
                self.word("WHERE")?;
                self.expr()?;
                self.punct(b')')?;
            } else if self.any(0, &["IGNORE", "RESPECT"]) && self.is(1, "NULLS") {
                self.skip(2);
            } else if self.is(0, "FROM")
                && self.any(1, &["FIRST", "LAST"])
                && self.any(2, &["OVER", "IGNORE", "RESPECT"])
            {
                self.skip(2);
            } else if self.is(0, "AT") && self.is(1, "TIME") {
                self.skip(2);
                self.word("ZONE")?;
                self.nested(Self::operand)?;
            } else if self.is(0, "AT") && self.is(1, "LOCAL") {
                self.skip(2);
            } else if self.mark(0, b'?')
                && self.spec.live_schema
                && (touches || self.pair(1, b"::"))
            {
                // Databricks: a? and a ?:: INT
                self.skip(1);
            } else if self.spec.transform
                && self.any(0, UNITS)
                && (self.spec.procedural
                    && previous.kind == Kind::Word
                    && (self.mark(1, b'+') || self.mark(1, b'-'))
                    || matches!(previous.kind, Kind::Literal | Kind::Number)
                    || self.bytes(previous) == b")")
            {
                // '1-2' YEAR TO MONTH and -2 HOUR '3' MINUTE
                self.skip(1);
                let amount = matches!(self.kind(0), Some(Kind::Literal | Kind::Number));
                self.skip(usize::from(amount && self.any(1, UNITS)));
                if self.eat("TO") {
                    self.eat_any(UNITS).then_some(())?;
                }
            } else if self.is(0, "COLLATE") {
                self.skip(1);
                if self.mark(0, b'@') {
                    self.nested(Self::operand)?;
                } else if self.kind(0) == Some(Kind::Literal) {
                    self.skip(1);
                } else {
                    self.name()?;
                }
            } else {
                return Some(false);
            }
        }
    }

    // * EXCEPT (a), * EXCLUDE a, * REPLACE (1 AS b) and * RENAME (a AS b)
    pub(super) fn star(&mut self) -> Option<()> {
        loop {
            let except = self.is(0, "EXCEPT") && self.mark(1, b'(') && !self.paren_query_at(1);
            if except || self.any(0, &["EXCLUDE", "REPLACE", "RENAME"]) {
                self.skip(1);
                if self.mark(0, b'(') {
                    self.raw()?;
                } else {
                    self.name()?;
                    if self.eat("AS") {
                        self.label()?;
                    }
                }
            } else if self.is(0, "ILIKE") && self.kind(1) == Some(Kind::Literal) {
                self.skip(2);
            } else if self.is(0, "CLAMPED") && self.is(1, "BETWEEN") {
                self.skip(2);
                self.chain(false)?;
                self.word("AND")?;
                self.chain(false)?;
            } else {
                return Some(());
            }
        }
    }

    // CASE a WHEN 1, 2 THEN b ELSE c END. Trino also has WHEN > 1.
    fn case(&mut self) -> Option<()> {
        self.skip(1);
        if !self.is(0, "WHEN") {
            self.expr()?;
        }
        self.is(0, "WHEN").then_some(())?;
        while self.eat("WHEN") {
            const TESTS: &[&str] = &["IS", "IN", "LIKE", "BETWEEN"];
            let marks = [b'<', b'>', b'=', b'!'].iter().any(|m| self.mark(0, *m));
            let not = self.is(0, "NOT") && self.any(1, TESTS);
            let open = !(marks || not || self.any(0, TESTS)) || self.operator(true)?;
            if open {
                self.list(List::Plain)?;
            }
            self.word("THEN")?;
            self.expr()?;
        }
        if self.eat("ELSE") {
            self.expr()?;
        }
        self.word("END")
    }

    // ( opens a query, a value or a tuple.
    pub(super) fn grouped(&mut self) -> Option<()> {
        if self.paren_query_at(0) {
            return self.paren_query();
        }
        // (a INT, b TEXT) -> a
        if self.close(0).is_some_and(|k| self.pair(k + 1, b"->")) && !self.mark(1, b')') {
            return self.parameters();
        }
        self.deeper()?;
        let stops = std::mem::replace(&mut self.stops, super::NONE);
        let slicing = std::mem::replace(&mut self.slicing, false);
        // FOR a IN (1 AS b)
        // and Spark's (1 AS a)
        let free = self.after("IN") || self.after("VALUES") || self.in_pipe;
        let kind = if free || self.spec.transform || self.spec.select_into {
            List::Named
        } else {
            List::Plain
        };
        self.punct(b'(')?;
        if self.mark(0, b')') {
            // () -> 1 and GROUPING SETS ((a), ())
            let set = self.i.checked_sub(2).is_some_and(|p| {
                let text = self.bytes(self.toks[p]);
                matches!(text, b"(" | b",")
                    || text.eq_ignore_ascii_case(b"BY")
                    || text.eq_ignore_ascii_case(b"DISTINCT")
            });
            (set || self.pair(1, b"->")).then_some(())?;
        } else {
            let (start, doubt) = (self.i, std::mem::take(&mut self.doubt));
            self.list(kind)?;
            // Only a row names its parts without AS: (a b, c) but not (a b).
            let aliased = std::mem::replace(&mut self.doubt, doubt);
            // Two names can stand for the parts of a template.
            let parts = self.spec.identifier_clause && self.i == start + 2;
            (!aliased || free || parts || self.listed(start)).then_some(())?;
            // IN (ANY ORDER BY a)
            if self.is(0, "ORDER") && self.after("ANY") {
                self.partitioning()?;
            }
        }
        self.stops = stops;
        self.slicing = slicing;
        self.depth -= 1;
        self.punct(b')')
    }

    // Whether a comma divides the tokens from `start` on.
    fn listed(&self, start: usize) -> bool {
        let mut depth = 0;
        self.toks[start..self.i].iter().any(|t| {
            match self.bytes(*t) {
                b"(" | b"[" | b"{" => depth += 1,
                b")" | b"]" | b"}" => depth -= 1,
                _ => {}
            }
            depth == 0 && self.bytes(*t) == b","
        })
    }

    // Whether the parenthesis at `k` holds a query rather than a value.
    pub(super) fn paren_query_at(&self, k: usize) -> bool {
        let mut at = k + 1;
        while self.mark(at, b'(') {
            let Some(close) = self.close(at) else {
                return false;
            };
            const AFTER: &[&str] = &[
                "UNION",
                "INTERSECT",
                "EXCEPT",
                "MINUS",
                "ORDER",
                "LIMIT",
                "OFFSET",
                "FETCH",
                "SORT",
                "CLUSTER",
                "DISTRIBUTE",
                "FULL",
                "LEFT",
                "INNER",
            ];
            let after = self.mark(close + 1, b')')
                || self.any(close + 1, AFTER)
                || self.pair(close + 1, b"|>");
            if !after {
                return false;
            }
            at += 1;
        }
        self.query_at(at)
            || self.is(at, "FROM")
            || self.is(at, "VALUES")
            || self.is(at, "TABLE")
                && matches!(
                    self.kind(at + 1),
                    Some(Kind::Word | Kind::Name | Kind::Literal)
                )
                && !self.any(at + 1, super::RESERVED)
            || self.transform_at(at)
    }

    // The closing parenthesis of the one at `k`.
    pub(super) fn close(&self, k: usize) -> Option<usize> {
        let at = self.closes.get(self.i + k).copied()?;
        (at > 0).then(|| at - self.i)
    }

    fn bracket(&mut self) -> Option<()> {
        self.deeper()?;
        let slicing = std::mem::replace(&mut self.slicing, false);
        self.punct(b'[')?;
        if !self.mark(0, b']') {
            self.list(List::Plain)?;
        }
        self.slicing = slicing;
        self.depth -= 1;
        self.punct(b']')
    }

    // a[1], a[1:2], a[:2] and a[offset(1)]
    pub(super) fn subscript(&mut self) -> Option<()> {
        self.deeper()?;
        self.punct(b'[')?;
        let slicing = std::mem::replace(&mut self.slicing, true);
        // ARRAY[], but a('b')[] lacks an index.
        let array = |t: super::Tok| t.kind == Kind::Word;
        if self.mark(0, b']') {
            self.before(2).is_some_and(array).then_some(())?;
        } else if self.mark(0, b'*') {
            self.skip(1);
        } else if !self.mark(0, b':') || self.kind(1) == Some(Kind::Word) {
            self.list(List::Plain)?;
        }
        while self.punct(b':').is_some() {
            if !self.mark(0, b']') && !self.mark(0, b':') {
                self.expr()?;
            }
        }
        self.slicing = slicing;
        self.depth -= 1;
        self.punct(b']')
    }

    // {'a': 1, 'b': c}, {*} and MAP {'a': 1}
    fn braces(&mut self) -> Option<()> {
        self.deeper()?;
        let slicing = std::mem::replace(&mut self.slicing, true);
        self.punct(b'{')?;
        // {d '2020-01-01'} and {fn now()}
        if self.any(0, &["D", "T", "TS", "FN"]) && !self.mark(1, b':') {
            self.skip(1);
        }
        while !self.mark(0, b'}') {
            if self.punct(b'*').is_some() {
                self.star()?;
            } else {
                self.expr()?;
                if self.punct(b':').is_some() {
                    self.expr()?;
                }
            }
            if self.punct(b',').is_none() {
                break;
            }
        }
        self.slicing = slicing;
        self.depth -= 1;
        self.punct(b'}')
    }

    // p.Message { a: 1 b { c: 2 } (d.e): 3, ? }
    fn message(&mut self) -> Option<()> {
        self.deeper()?;
        self.punct(b'{')?;
        while !self.mark(0, b'}') {
            if self.mark(0, b'(') {
                self.raw()?;
            } else {
                self.label()?;
                while self.punct(b'.').is_some() {
                    self.label()?;
                }
            }
            if self.mark(0, b'{') {
                self.message()?;
            } else {
                self.punct(b':')?;
                if self.mark(0, b'{') {
                    self.message()?;
                } else {
                    self.expr()?;
                }
            }
            self.punct(b',');
        }
        self.depth -= 1;
        self.punct(b'}')
    }

    // The arguments of a call.
    pub(super) fn arguments(&mut self) -> Option<()> {
        let function = self.i.checked_sub(1).map(|p| self.toks[p]);
        let function = function.map_or(String::new(), |t| {
            String::from_utf8_lossy(self.bytes(t)).to_ascii_uppercase()
        });
        // EXISTS (SHOW TABLES) in an alert
        if function == "EXISTS" && self.any(1, &["SHOW", "CALL", "DESCRIBE"]) {
            self.skip(2);
            while !self.mark(0, b')') {
                self.option()?;
            }
            return self.punct(b')');
        }
        // f(SELECT 1) needs a second pair of parentheses.
        const QUERIES: &[&str] = &[
            "EXISTS", "ARRAY", "ANY", "ALL", "SOME", "IN", "TABLE", "LATERAL", "VALUES", "MULTISET",
        ];
        // INSERT INTO t REPLACE ON t.a = s.a (SELECT 1) ends the condition there.
        let condition = self.stops.words.contains(&"REDUCE");
        let member = self.before(2).is_some_and(|t| self.bytes(t) == b".");
        let takes = self.spec.flow || condition || !member && QUERIES.contains(&function.as_str());
        (takes || !self.query_at(1)).then_some(())?;
        if function == "IDENTIFIER" || self.is(1, "TABLE") || !self.paren_query_at(0) {
            self.deeper()?;
            let stops = std::mem::replace(&mut self.stops, super::NONE);
            let slicing = std::mem::replace(&mut self.slicing, false);
            self.punct(b'(')?;
            if !self.mark(0, b')') {
                if matches!(self.kind(0), Some(Kind::Word)) && !self.mark(1, b',') {
                    self.eat_any(&["DISTINCT", "ALL"]);
                }
                // GoogleSQL: COUNT(DISTINCT)
                while !(self.spec.quoted_paths && self.mark(0, b')') && self.after("DISTINCT")) {
                    self.argument(&function)?;
                    if self.punct(b',').is_none() {
                        break;
                    }
                }
            }
            self.stops = stops;
            self.slicing = slicing;
            self.depth -= 1;
            return self.punct(b')');
        }
        self.paren_query()
    }

    fn argument(&mut self, function: &str) -> Option<()> {
        // GROUPING SETS (GROUPING SETS (a), b)
        if function == "SETS" && self.is(0, "GROUPING") && self.is(1, "SETS") {
            self.skip(1);
        }
        // Trino: ROW(1 AS a)
        if function == "ROW" {
            self.expr()?;
            return if self.eat("AS") {
                self.label()
            } else {
                Some(())
            };
        }
        let word = matches!(self.kind(0), Some(Kind::Word | Kind::Name));
        if word && (self.pair(1, b"=>") || self.pair(1, b":=")) {
            self.skip(3);
        }
        if self.query_at(0) {
            return self.query();
        }
        if self.is(0, "INPUT") && self.is(1, "TABLE") {
            self.skip(2);
            return Some(());
        }
        if self.is(0, "TABLE") && !self.mark(1, b'<') {
            let start = self.i;
            self.table_argument()?;
            let literal = self.spec.quoted_paths && self.kind(0) == Some(Kind::Literal);
            if self.i == start + 1
                && !self.mark(0, b'(')
                && (literal || self.attempt(Way::Expression, Self::expr))
            {
                // TABLE a.f(TABLE b) and TABLE 'a.csv'
                self.skip(usize::from(literal));
                return Some(());
            }
            if self.i == start + 1 && self.mark(0, b'(') {
                self.arguments()?;
            } else if self.i == start + 1 && !self.mark(0, b',') && !self.mark(0, b')') {
                return None;
            }
            self.eat("AS");
            while self.any(
                0,
                &["PARTITION", "ORDER", "WITH", "DISTRIBUTE", "PRUNE", "KEEP"],
            ) || self.any(0, &["CLUSTER", "SORT", "COPARTITION"])
            {
                self.partitioning()?;
            }
            if !self.mark(0, b',') && !self.mark(0, b')') {
                self.label()?;
                while self.any(0, &["PARTITION", "ORDER", "PRUNE", "KEEP"]) {
                    self.partitioning()?;
                }
            }
            return Some(());
        }
        let model = self.any(
            0,
            &[
                "MODEL",
                "CONNECTION",
                "KEY",
                "GRAPH",
                "FUNCTION",
                "SEQUENCE",
            ],
        ) && matches!(self.kind(1), Some(Kind::Word | Kind::Name | Kind::Literal))
            && !self.any(1, &["IGNORE", "RESPECT"])
            && !self.boundary_at(1)
            && !self.any(1, NO_VALUE);
        self.skip(usize::from(model));
        // (a INT, b TEXT) -> a and a INT -> a + 1
        if word && !self.pair(1, b"->") && self.lambda_type() {
            self.skip(1);
            self.kind_of_value()?;
            self.skip(2);
            return self.expr();
        }
        if function == "TRIM" && self.any(0, &["BOTH", "LEADING", "TRAILING"]) {
            self.skip(1);
        }
        if !(function == "TRIM" && self.is(0, "FROM")) {
            self.expr()?;
        }
        let json = function.starts_with("JSON_") || function == "JSON";
        // A field has a name, so f('a' INT) is none.
        let fields = matches!(
            function,
            "STRUCT" | "ROW" | "WITH" | "NAMED_STRUCT" | "OBJECT"
        ) && self.before(1).is_some_and(|t| t.kind != Kind::Literal)
            && self.kind(0) != Some(Kind::Number);
        loop {
            if self.mark(0, b',') || self.mark(0, b')') {
                return Some(());
            }
            if json {
                self.json_clause()?;
            } else if self.eat("AS") {
                self.kind_of_value()?;
                if self.eat("COLLATE") {
                    self.name()?;
                }
            } else if self.is(0, "FOR")
                && !matches!(function, "SUBSTRING" | "SUBSTR" | "OVERLAY" | "POSITION")
            {
                return None;
            } else if self.eat_any(&["FROM", "FOR", "PLACING", "FORMAT", "SEPARATOR", "USING"]) {
                self.expr()?;
            } else if self.is(0, "AT") && self.is(1, "TIME") {
                self.skip(2);
                self.word("ZONE")?;
                self.expr()?;
            } else if self.any(0, &["IGNORE", "RESPECT"]) {
                self.skip(1);
                self.word("NULLS")?;
            } else if self.is(0, "TO") && matches!(function.as_ref(), "FLOOR" | "CEIL" | "CEILING")
            {
                self.skip(1);
                self.eat_any(UNITS).then_some(())?;
            } else if self.any(0, &["ORDER", "PARTITION", "SORT", "DISTRIBUTE", "CLUSTER"]) {
                self.partitioning()?;
            } else if self.eat_any(&["LIMIT", "WHERE"]) {
                self.expr()?;
            } else if self.is(0, "GROUP") && self.is(1, "BY") {
                self.skip(2);
                self.list(List::Plain)?;
            } else if self.eat("HAVING") {
                self.eat_any(&["MAX", "MIN"]);
                self.expr()?;
            } else if self.is(0, "ON") && self.is(1, "OVERFLOW") {
                self.skip(2);
                self.eat_any(&["ERROR", "TRUNCATE"]).then_some(())?;
                if self.kind(0) == Some(Kind::Literal) {
                    self.skip(1);
                }
                if self.eat_any(&["WITH", "WITHOUT"]) {
                    self.word("COUNT")?;
                }
            } else if fields {
                self.label()?;
            } else if self.is(0, "DEFAULT") {
                // CAST(a AS b DEFAULT c ON CONVERSION ERROR)
                self.skip(1);
                self.expr()?;
                self.word("ON")?;
                self.eat("CONVERSION");
                self.word("ERROR")?;
            } else if self.is(0, "RENAME") || self.is(0, "ADD") {
                // CAST(a AS OBJECT(...) RENAME FIELDS)
                self.skip(1);
                self.word("FIELDS")?;
            } else {
                return None;
            }
        }
    }

    fn lambda_type(&self) -> bool {
        let close = if self.mark(2, b'(') {
            self.close(2)
        } else {
            Some(1)
        };
        matches!(self.kind(1), Some(Kind::Word)) && close.is_some_and(|k| self.pair(k + 1, b"->"))
    }

    // KEY a VALUE b, a : b, NULL ON EMPTY, WITH WRAPPER and so on.
    fn json_clause(&mut self) -> Option<()> {
        const WORDS: &[&str] = &[
            "NULL",
            "ABSENT",
            "ERROR",
            "EMPTY",
            "DEFAULT",
            "ON",
            "RETURNING",
            "FORMAT",
            "JSON",
            "ENCODING",
            "UTF8",
            "UTF16",
            "UTF32",
            "WITH",
            "WITHOUT",
            "CONDITIONAL",
            "UNCONDITIONAL",
            "ARRAY",
            "OBJECT",
            "WRAPPER",
            "UNIQUE",
            "KEYS",
            "KEEP",
            "OMIT",
            "QUOTES",
            "SCALAR",
            "STRING",
            "TRUE",
            "FALSE",
            "UNKNOWN",
            "STRICT",
            "LAX",
        ];
        if self.eat("RETURNING") {
            return self.kind_of_value();
        }
        if self.eat("VALUE") || self.punct(b':').is_some() {
            return self.expr();
        }
        if self.eat("PASSING") || self.eat("DEFAULT") {
            self.expr()?;
            if self.eat("AS") {
                self.label()?;
            }
            return Some(());
        }
        if self.is(0, "ORDER") {
            return self.partitioning();
        }
        if self.eat("COLUMNS") {
            return self.balanced();
        }
        if self.eat("PLAN") {
            self.eat("DEFAULT");
            return self.balanced();
        }
        if self.eat("AS") {
            return self.label();
        }
        let repeated = self.i.checked_sub(1).is_some_and(|p| {
            self.tok(0)
                .is_some_and(|t| self.bytes(self.toks[p]).eq_ignore_ascii_case(self.bytes(t)))
        });
        let repeated = repeated && !self.is(0, "NULL");
        (!repeated && self.eat_any(WORDS)).then_some(())
    }

    // PARTITION BY a, ORDER BY b and similar.
    pub(super) fn partitioning(&mut self) -> Option<()> {
        if self.is(0, "COPARTITION") {
            self.skip(1);
            return self.raw();
        }
        if self.any(0, &["PRUNE", "KEEP"]) {
            self.skip(1);
            self.word("WHEN")?;
            return self.word("EMPTY");
        }
        if self.eat("WITH") {
            self.eat_any(&["SINGLE", "UNORDERED"]);
            return self.eat_any(&["PARTITION", "ORDINALITY"]).then_some(());
        }
        self.skip(1);
        self.word("BY")?;
        // Snowflake: PARTITION BY EXCLUDING a
        if self.spec.flow {
            self.eat("EXCLUDING");
        }
        self.list(List::Order)
    }

    // (w PARTITION BY a ORDER BY b ROWS BETWEEN 1 PRECEDING AND CURRENT ROW)
    pub(super) fn window(&mut self) -> Option<()> {
        const PARTS: &[&str] = &["PARTITION", "ORDER", "SORT", "DISTRIBUTE", "CLUSTER"];
        const FRAMES: &[&str] = &["ROWS", "RANGE", "GROUPS"];
        let close = self.i + self.close(0)?;
        const ROWS: &[&str] = &[
            "PATTERN", "MEASURES", "INITIAL", "SEEK", "SUBSET", "AFTER", "DEFINE",
        ];
        let pattern = self.toks[self.i..close]
            .iter()
            .any(|t| t.kind == Kind::Word && among(ROWS, self.bytes(*t)));
        if pattern {
            return self.balanced();
        }
        self.deeper()?;
        self.skip(1);
        let stops = std::mem::replace(&mut self.stops, super::NONE);
        let slicing = std::mem::replace(&mut self.slicing, false);
        if !self.mark(0, b')') && !self.any(0, PARTS) && !self.any(0, FRAMES) {
            self.label()?;
        }
        while self.any(0, PARTS) {
            self.partitioning()?;
        }
        if self.eat_any(FRAMES) {
            if self.eat("BETWEEN") {
                self.bound()?;
                self.word("AND")?;
            }
            self.bound()?;
            if self.eat("EXCLUDE") {
                const OUT: &[&str] = &["CURRENT", "ROW", "GROUP", "TIES", "NO", "OTHERS"];
                self.eat_any(OUT).then_some(())?;
                self.eat_any(OUT);
            }
        }
        self.stops = stops;
        self.slicing = slicing;
        self.depth -= 1;
        self.punct(b')')
    }

    fn bound(&mut self) -> Option<()> {
        if self.eat("CURRENT") {
            return self.word("ROW");
        }
        if !self.eat("UNBOUNDED") {
            self.chain(false)?;
        }
        self.eat_any(&["PRECEDING", "FOLLOWING"]).then_some(())
    }

    // Types

    /// A type, or the alias or field name that can stand in its place.
    pub(super) fn kind_of_value(&mut self) -> Option<()> {
        self.deeper()?;
        let first = self.tok(0)?;
        let named = match first.kind {
            Kind::Word => !self.any(0, RESERVED),
            Kind::Name => true,
            // CAST(a AS 'int') does not exist, STRUCT(a AS 'b') does.
            Kind::Literal => self.spec.double_quoted_literals,
            _ => false,
        };
        named.then_some(())?;
        self.skip(1);
        while self.mark(0, b'.') {
            self.skip(1);
            self.label()?;
        }
        const TWO: &[(&str, &str)] = &[
            ("DOUBLE", "PRECISION"),
            ("CHARACTER", "VARYING"),
            ("CHAR", "VARYING"),
            ("NCHAR", "VARYING"),
            ("BINARY", "VARYING"),
            ("BINARY", "LARGE"),
            ("NATIONAL", "CHARACTER"),
            ("NATIONAL", "CHAR"),
            ("ANY", "TYPE"),
            ("ANY", "TABLE"),
            ("LONG", "VARCHAR"),
            ("SETOF", "RECORD"),
        ];
        for (a, b) in TWO {
            if self.bytes(first).eq_ignore_ascii_case(a.as_bytes()) && self.eat(b) {
                self.eat_any(&["OBJECT", "VARYING"]);
                break;
            }
        }
        if self.bytes(first).eq_ignore_ascii_case(b"INTERVAL") && self.eat_any(UNITS) {
            if self.mark(0, b'(') {
                self.fields()?;
            }
            if self.eat("TO") {
                self.eat_any(UNITS).then_some(())?;
            }
        }
        if self.mark(0, b'(') {
            self.fields()?;
        }
        const NESTED: &[&str] = &[
            "ARRAY",
            "STRUCT",
            "MAP",
            "RANGE",
            "TABLE",
            "UNIONTYPE",
            "FUNCTION",
            "OBJECT",
        ];
        if self.mark(0, b'<') && among(NESTED, self.bytes(first)) {
            self.fields()?;
        }
        let time = self.bytes(first).to_ascii_uppercase().starts_with(b"TIME");
        if time && self.any(0, &["WITH", "WITHOUT"]) && self.any(1, &["TIME", "LOCAL"]) {
            self.skip(1);
            self.eat("LOCAL");
            self.word("TIME")?;
            self.word("ZONE")?;
        }
        loop {
            let size = usize::from(self.kind(1) == Some(Kind::Number));
            if self.mark(0, b'[') && self.mark(1 + size, b']') {
                self.skip(2 + size);
            } else if self.mark(0, b'%') {
                self.skip(1);
                self.eat_any(&["TYPE", "ROWTYPE"]).then_some(())?;
            } else if !(self.is(0, "ARRAY") && among(TYPED, self.bytes(first)))
                || self.mark(1, b'<')
            {
                break;
            } else {
                self.skip(1);
            }
        }
        self.depth -= 1;
        Some(())
    }

    // (10, 2), (MAX), (a INT, b TEXT), <INT64> and <a: INT NOT NULL>
    fn fields(&mut self) -> Option<()> {
        self.deeper()?;
        let close = if self.mark(0, b'(') { b')' } else { b'>' };
        self.skip(1);
        while !self.mark(0, close) {
            if matches!(self.kind(0), Some(Kind::Number | Kind::Literal)) {
                self.skip(1);
                // VARCHAR(10 BYTE)
                self.eat_any(&["BYTE", "CHAR"]);
            } else {
                self.kind_of_value()?;
                let typed = self.punct(b':').is_some()
                    || matches!(self.kind(0), Some(Kind::Word | Kind::Name))
                        && !self.any(0, &["NOT", "NULL", "COMMENT", "OPTIONS", "COLLATE"]);
                if typed {
                    self.kind_of_value()?;
                }
                loop {
                    if self.eat("NOT") {
                        self.word("NULL")?;
                    } else if self.any(0, &["COMMENT", "COLLATE"]) {
                        self.skip(2);
                    } else if self.eat("OPTIONS") {
                        self.raw()?;
                    } else if !self.eat("NULL") {
                        break;
                    }
                }
            }
            if self.punct(b',').is_none() {
                break;
            }
            (!self.mark(0, close)).then_some(())?;
        }
        self.depth -= 1;
        self.punct(close)
    }
}
