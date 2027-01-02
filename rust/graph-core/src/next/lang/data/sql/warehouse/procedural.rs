//! Hive's procedural SQL (HPL/SQL) in files of its own. Its statements also
//! follow other databases: conditions without THEN, blocks after BEGIN, and a
//! line break where others need a semicolon.
use super::expressions::List;
use super::{Kind, Reader, Step, Stops, Way, CLAUSES, NONE};

const CLAUSES_OF_ROUTINE: Stops = Stops {
    words: &["AS", "IS", "BEGIN", "DECLARE", "RETURN", "RETURNS"],
    ..NONE
};

/// Statements that can end at the end of a line.
const LINES: &[&str] = &[
    "PRINT", "DECLARE", "EXEC", "EXECUTE", "OPEN", "FETCH", "CLOSE", "USE", "BREAK", "EXIT",
    "LEAVE", "INCLUDE", "IF", "END", "QUIT",
];
/// Words that start the statement after them.
pub(super) const HEADS: &[&str] = &[
    "PRINT",
    "DECLARE",
    "EXEC",
    "EXECUTE",
    "OPEN",
    "FETCH",
    "CLOSE",
    "USE",
    "BREAK",
    "EXIT",
    "LEAVE",
    "IF",
    "END",
    "SET",
    "WHILE",
    "FOR",
    "CALL",
    "BEGIN",
    "GO",
    "RETURN",
    "SELECT",
    "INSERT",
    "UPDATE",
    "DELETE",
    "MERGE",
    "CREATE",
    "DROP",
    "ELSE",
    "LOOP",
    "TRUNCATE",
    "QUIT",
    "ELSEIF",
    "ELSIF",
    "EXCEPTION",
];

impl Reader<'_, '_> {
    fn new_line(&self) -> bool {
        let Some(next) = self.tok(0) else {
            return true;
        };
        let end = self.i.checked_sub(1).map_or(0, |p| self.toks[p].end);
        self.i == 0 || self.text[end..next.start].contains(&b'\n')
    }

    /// Whether a statement that starts at `start` can end here without a
    /// semicolon.
    pub(super) fn line_ends(&self, start: usize) -> bool {
        // PRINT a END LOOP
        let closes = self.blocks > 0 && self.is(0, "END");
        self.spec.procedural
            && (closes || self.new_line())
            && (self.any(0, HEADS)
                || self.kind(0) == Some(Kind::Word) && (self.mark(1, b'=') || self.pair(1, b":=")))
            && self.toks.get(start).is_some_and(|t| {
                let text = self.bytes(*t);
                LINES
                    .iter()
                    .any(|w| text.eq_ignore_ascii_case(w.as_bytes()))
            })
    }

    /// A statement only this language has. `None` if this is another one.
    pub(super) fn procedural(&mut self) -> Option<Option<Step>> {
        if !self.spec.procedural {
            return None;
        }
        let start = self.i;
        let separator = [b'/', b'@', b'#'].iter().any(|m| self.mark(0, *m));
        if separator && self.new_line() || self.is(0, "GO") && self.new_line() {
            self.skip(1);
            return Some((self.done() || self.new_line()).then_some(Step::Same));
        }
        // Teradata's .IF a THEN .QUIT b
        let second = |word: &[u8]| {
            self.tok(1)
                .is_some_and(|t| self.bytes(t).eq_ignore_ascii_case(word))
        };
        if self.mark(0, b'.') && (second(b"IF") || second(b"QUIT")) {
            let condition = second(b"IF");
            self.skip(2);
            if !condition {
                self.i -= 1;
                let read = self.to_line();
                return Some(read.map(|()| Step::Same));
            }
            if condition {
                self.stops = NONE;
                let read = self.expr().and_then(|()| self.word("THEN"));
                self.stops = CLAUSES;
                return Some(read.and_then(|()| self.nested(Self::statement)));
            }
        }
        if self.is(0, "ELSE") && self.blocks == 0 && start > 0 {
            self.skip(1);
            return Some(Some(Step::Same));
        }
        if self.eat("IF") {
            return Some(self.condition());
        }
        let read = if self.is(0, "CMP") && self.any(1, &["ROW_COUNT", "SUM"]) {
            self.skip(2);
            self.source()
                .and_then(|()| self.punct(b','))
                .and_then(|()| self.source())
        } else if self.is(0, "SUMMARY") && self.any(1, &["TOP", "FOR"]) {
            self.skip(1);
            self.summary()
        } else if self.tuple_assignment() {
            self.assignments()
        } else if self.is(0, "COPY") {
            self.skip(1);
            self.copy_file()
        } else if self.is(0, "COLLECT") && self.any(1, &["STATISTICS", "STATS"]) {
            self.skip(2);
            self.statistics()
        } else if self.any(0, &["INCLUDE", "QUIT"])
            || self.is(0, "MAP") && self.is(1, "OBJECT")
            || self.any(0, &["ASSOCIATE", "ALLOCATE", "HOST"])
        {
            self.to_line()
        } else if self.eat("USE") {
            self.expr()
        } else if self.is(0, "VALUES") && self.values_into() {
            Some(())
        } else if self.is(0, "TYPE") && self.is(2, "IS") {
            self.skip(1);
            self.table_type()
        } else if self.any(0, &["SIGNAL", "RESIGNAL", "RAISE", "NULL"]) {
            self.skip(1);
            self.signal()
        } else {
            return None;
        };
        if read.is_none() || !self.ended() && !self.line_ends(start) {
            return Some(None);
        }
        self.punct(b';');
        Some(Some(Step::Same))
    }

    // (a, b) = (1, 2) and (a) := 1
    fn tuple_assignment(&self) -> bool {
        self.mark(0, b'(')
            && self.close(0).is_some_and(|k| {
                self.mark(k + 1, b'=') || self.mark(k + 1, b':') && self.mark(k + 2, b'=')
            })
    }

    // IF a THEN ... END IF, IF a PRINT b ELSE PRINT c and .IF a THEN b
    fn condition(&mut self) -> Option<Step> {
        self.stops = NONE;
        self.expr()?;
        self.stops = CLAUSES;
        if self.eat("THEN") {
            return Some(Step::Open);
        }
        self.any(0, HEADS).then_some(())?;
        let step = self.nested(Self::statement)?;
        if step == Step::Same && self.is(0, "ELSE") {
            self.skip(1);
            return self.nested(Self::statement);
        }
        Some(step)
    }

    // CREATE PROCEDURE a b INT, OUT c STRING IS
    /// The parameters of a routine, without parentheses.
    pub(super) fn bare_parameters(&mut self) -> Option<()> {
        const MODES: &[&str] = &["IN", "OUT", "INOUT"];
        const CLAUSES: &[&str] = &[
            "AS", "IS", "BEGIN", "DECLARE", "RETURN", "RETURNS", "LANGUAGE", "DYNAMIC", "RESULT",
            "SQL", "USING",
        ];
        if self.ended() || self.any(0, CLAUSES) || self.any(0, HEADS) {
            return Some(());
        }
        loop {
            self.eat_any(MODES);
            let name = self.tok(0)?;
            self.label()?;
            let name = String::from_utf8_lossy(self.bytes(name)).into_owned();
            self.inputs.push(name);
            self.eat_any(MODES);
            self.eat_any(MODES);
            self.kind_of_value()?;
            while self.any(0, &["NOT", "NULL", "CASESPECIFIC", "CS"]) {
                self.skip(1);
            }
            if self.pair(0, b":=") || self.mark(0, b'=') || self.is(0, "DEFAULT") {
                self.skip(if self.pair(0, b":=") { 2 } else { 1 });
                self.stops = CLAUSES_OF_ROUTINE;
                self.expr()?;
                self.stops = NONE;
            }
            if self.punct(b',').is_none() {
                return Some(());
            }
        }
    }

    // The path of a file is not quoted and ends with the line.
    fn to_line(&mut self) -> Option<()> {
        self.skip(1);
        while !self.done() && !(self.new_line() && self.any(0, HEADS)) {
            (self.kind(0) != Some(Kind::Broken)).then_some(())?;
            self.skip(1);
        }
        Some(())
    }

    // t WHERE a = 1 AT connection, or a query in parentheses
    fn source(&mut self) -> Option<()> {
        self.stops = CLAUSES;
        let sites = self.out.sites.len();
        if self.mark(0, b'(') {
            self.paren_query()?;
        } else {
            self.table("sql_read")?;
            if self.eat("WHERE") {
                self.expr()?;
            }
        }
        if self.eat("AT") {
            // A table of another database.
            self.out.sites.truncate(sites);
            self.name()?;
        }
        Some(())
    }

    // SUMMARY [TOP 5] FOR t WHERE a LIMIT 1, or FOR SELECT ...
    fn summary(&mut self) -> Option<()> {
        if self.eat("TOP") {
            self.expr()?;
        }
        self.word("FOR")?;
        if self.query_at(0) {
            return self.query();
        }
        self.table("sql_read")?;
        self.stops = CLAUSES;
        self.clauses()
    }

    // COPY t TO 'file', COPY (SELECT 1) TO u AT connection. The target may be
    // a file, so only the source is a table.
    fn copy_file(&mut self) -> Option<()> {
        if self.is(0, "FROM") {
            return self.to_line();
        }
        if self.mark(0, b'(') {
            self.paren_query()?;
        } else {
            self.source()?;
        }
        self.is(0, "TO").then_some(())?;
        self.skip(1);
        (!self.done()).then_some(())?;
        while !self.done() && !(self.new_line() && self.any(0, HEADS)) {
            self.skip(1);
        }
        (!self.after("AT") && !self.after("DELIMITER")).then_some(())
    }

    fn statistics(&mut self) -> Option<()> {
        self.word("ON")?;
        self.table("sql_read")?;
        if self.eat("COLUMN") {
            self.labels()?;
        }
        Some(())
    }

    // VALUES (1, 2) INTO a, b
    fn values_into(&mut self) -> bool {
        self.attempt(Way::Values, |r| {
            r.skip(1);
            r.list(List::Plain)?;
            r.word("INTO")?;
            r.list(List::Plain)
        })
    }

    /// `a IS TABLE OF b%ROWTYPE NOT NULL INDEX BY c`, after TYPE.
    pub(super) fn table_type(&mut self) -> Option<()> {
        self.label()?;
        self.word("IS")?;
        self.word("TABLE")?;
        self.word("OF")?;
        self.kind_of_value()?;
        if self.eat("NOT") {
            self.word("NULL")?;
        }
        if self.eat("INDEX") {
            self.word("BY")?;
            self.kind_of_value()?;
        }
        Some(())
    }

    // RAISE, SIGNAL a and RESIGNAL SQLSTATE '1' SET MESSAGE_TEXT = 'b'
    fn signal(&mut self) -> Option<()> {
        if self.eat("SQLSTATE") {
            self.eat("VALUE");
            self.expr()?;
            if self.eat("SET") {
                self.assignments()?;
            }
        } else if !self.done() && !self.new_line() {
            self.label()?;
        }
        Some(())
    }
}
