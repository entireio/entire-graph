//! Keeps the work in proportion to the text. A mistake sends the reader back,
//! to the next semicolon or to another way of reading the same tokens. What it
//! found out before is kept here, so that it does not find it out again at
//! every level of a nested text.
use super::{Found, Reader, Step, Stops, Tok};
use std::collections::{HashMap, HashSet};

/// A way to read some tokens that has another one to fall back on.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Way {
    /// A sum before the unit of an interval.
    Amount,
    Expression,
    Type,
    List,
    Values,
    /// The name of a table as an argument.
    Table,
    Stream,
}

/// A way at a token, with all that can change what it reads.
#[derive(PartialEq, Eq, Hash)]
struct Attempt {
    way: Way,
    at: usize,
    clauses: bool,
    joins: bool,
    words: (usize, usize),
    slicing: bool,
    in_pipe: bool,
    routine: bool,
}

/// Where to go back to when a way fails.
pub(super) struct Place {
    at: usize,
    depth: usize,
    stops: Stops,
    slicing: bool,
    in_pipe: bool,
    scope: usize,
}

/// How many levels less there could be around the text being read without
/// reading more of it. Past the limit of depth that is none, and what came of it
/// does not hold where there are fewer levels.
#[derive(Clone, Copy)]
pub(super) struct Slack {
    statement: usize,
    /// In the blocks that the statement holds. If it fails, they are read again.
    blocks: usize,
    /// In those blocks up to the first semicolon. If the statement fails, the
    /// reader goes on behind it, and nothing before it is read again.
    heads: usize,
}

impl Default for Slack {
    fn default() -> Self {
        Self {
            statement: usize::MAX,
            blocks: usize::MAX,
            heads: usize::MAX,
        }
    }
}

impl Slack {
    pub(super) fn add(&mut self, other: Self) {
        self.statement = self.statement.min(other.statement);
        self.blocks = self.blocks.min(other.blocks);
        self.heads = self.heads.min(other.heads);
    }

    pub(super) fn all(self) -> usize {
        self.statement.min(self.blocks).min(self.heads)
    }
}

/// A statement of a block, with all that can change how it reads.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Start {
    at: usize,
    inside: bool,
    inline: bool,
    declaring: bool,
    package: bool,
    routine: bool,
    slicing: bool,
    in_pipe: bool,
}

/// What reading it came to. What it found is in `Out` already.
struct End {
    at: usize,
    step: Step,
    declaring: bool,
    package: bool,
    stops: Stops,
    names: usize,
    local: Vec<(String, usize)>,
    /// It holds at this depth and below.
    from: usize,
}

/// Where a block ends.
#[derive(Clone, Copy, Default)]
pub(super) struct Ended {
    /// `None` if it never does.
    pub(super) at: Option<usize>,
    /// The depth from which on nothing more is found on the way there.
    from: usize,
    /// The same for the way to the next semicolon.
    head: usize,
}

impl Ended {
    pub(super) fn here(at: usize) -> Self {
        Self {
            at: Some(at),
            ..Self::default()
        }
    }
}

/// A token inside a block, and how many blocks are open there besides those
/// around the block.
pub(super) type Level = (Start, i64);

#[derive(Default)]
pub(super) struct Work {
    /// With the depth from which on it fails.
    failed: HashMap<Attempt, usize>,
    steps: HashMap<Start, End>,
    /// Where a block ends, from any statement in it.
    ends: HashMap<Level, Ended>,
    /// The keys of `steps` and `ends` in the order they were read.
    steps_read: Vec<Start>,
    ends_read: Vec<Level>,
    scopes_read: Vec<(usize, String)>,
    pub(super) slack: Slack,
    /// The statements that were too deep somewhere.
    deep: HashSet<usize>,
}

impl Reader<'_, '_> {
    /// Offset in the file of the next token.
    fn here(&self) -> usize {
        self.base + self.toks.get(self.i).map_or(self.text.len(), |t| t.start)
    }

    /// From here on `name` is a table expression or a temporary table.
    pub(super) fn enter(&mut self, name: String) {
        self.local.push((name, self.here()));
    }

    /// The names after the first `scope` mean nothing from here on. They go to
    /// `Out` and have no influence on the reader, so that what it remembers
    /// holds in any scope.
    pub(super) fn leave(&mut self, scope: usize) {
        let end = self.here();
        for (name, at) in self.local.split_off(scope.min(self.local.len())) {
            self.scope_ends((at, name), end);
        }
    }

    // With more than one way through the text, the shortest scope counts.
    fn scope_ends(&mut self, scope: (usize, String), end: usize) {
        if let Some(known) = self.out.scopes.get_mut(&scope) {
            *known = end.min(*known);
            return;
        }
        self.work.scopes_read.push(scope.clone());
        self.out.scopes.insert(scope, end);
    }

    /// The statement at token `start` failed, and the reader goes on here. It
    /// reads again what follows, and finds the names there that it holds.
    pub(super) fn give_up(&mut self, scope: usize, start: usize) {
        let (start, end) = (self.base + self.toks[start].start, self.here());
        for (name, at) in self.local.split_off(scope.min(self.local.len())) {
            if at < end {
                self.scope_ends((at, name), end);
            }
        }
        let inside = (start, String::new())..(end, String::new());
        for (_, known) in self.out.scopes.range_mut(inside) {
            *known = end.min(*known);
        }
    }

    fn way(&self, way: Way) -> Attempt {
        let words = self.stops.words;
        Attempt {
            way,
            at: self.i,
            clauses: self.stops.clauses,
            joins: self.stops.joins,
            words: (words.as_ptr() as usize, words.len()),
            slicing: self.slicing,
            in_pipe: self.in_pipe,
            routine: self.routine,
        }
    }

    /// The limit of depth is reached.
    pub(super) fn limited(&mut self) {
        self.work.slack.statement = 0;
    }

    /// Whether the limit has changed how the statement at token `start` was
    /// read. In a block that goes for its next reading too, because there can be
    /// any number of them in blocks without an end, and a script has the last
    /// word on each.
    pub(super) fn too_deep(&mut self, start: usize, in_block: bool) -> bool {
        if self.work.slack.statement < usize::MAX {
            self.work.deep.insert(start);
            return true;
        }
        in_block && self.work.deep.contains(&start)
    }

    /// The statement failed, and the blocks in it are read again in the block
    /// around it, from the first semicolon on. So their limits are not its own.
    pub(super) fn reads_blocks_again(&mut self) {
        self.work.slack.blocks = usize::MAX;
    }

    /// The depth from which on all holds that was read from this depth.
    fn holds_from(&self) -> usize {
        self.depth.saturating_sub(self.work.slack.all())
    }

    /// Something is not read again that holds from this depth on.
    fn reuse(&mut self, from: usize) {
        if from > 0 {
            let slack = &mut self.work.slack.statement;
            *slack = (self.depth - from).min(*slack);
        }
    }

    /// Whether this way failed here before.
    pub(super) fn failed(&mut self, way: Way) -> bool {
        let from = self.work.failed.get(&self.way(way)).copied();
        let from = from.filter(|from| *from <= self.depth && !forgets());
        self.reuse(from.unwrap_or(0));
        from.is_some()
    }

    pub(super) fn place(&self) -> Place {
        Place {
            at: self.i,
            depth: self.depth,
            stops: self.stops,
            slicing: self.slicing,
            in_pipe: self.in_pipe,
            scope: self.local.len(),
        }
    }

    /// Return to `place`, where `way` led nowhere.
    pub(super) fn back(&mut self, way: Way, place: Place) {
        self.i = place.at;
        self.depth = place.depth;
        self.stops = place.stops;
        self.slicing = place.slicing;
        self.in_pipe = place.in_pipe;
        self.local.truncate(place.scope);
        self.work.failed.insert(self.way(way), self.holds_from());
    }

    /// Whether `read` works here. Otherwise nothing is read.
    pub(super) fn attempt(&mut self, way: Way, read: impl FnOnce(&mut Self) -> Option<()>) -> bool {
        if self.failed(way) {
            return false;
        }
        let (place, sites) = (self.place(), self.out.sites.len());
        let (steps, ends) = (self.work.steps_read.len(), self.work.ends_read.len());
        let scopes = self.work.scopes_read.len();
        let around = std::mem::take(&mut self.work.slack);
        let read = read(self).is_some();
        if !read {
            self.back(way, place);
        }
        self.work.slack.add(around);
        if read {
            return true;
        }
        self.out.sites.truncate(sites);
        // Their tables are gone, so these have to be read again. A literal keeps
        // its own, and only what stands for it here is gone.
        for start in self.work.steps_read.drain(steps..) {
            self.work.steps.remove(&start);
        }
        for level in self.work.ends_read.drain(ends..) {
            self.work.ends.remove(&level);
        }
        for scope in self.work.scopes_read.drain(scopes..) {
            self.out.scopes.remove(&scope);
        }
        false
    }

    /// Whether the tables in the literal `t` are known, which then are found.
    pub(super) fn knows_literal(&mut self, t: Tok) -> bool {
        let at = self.base + t.start;
        let from = self.out.literals.get(&at).map(|known| known.from);
        let Some(from) = from.filter(|from| *from <= self.depth && !forgets()) else {
            return false;
        };
        self.found_literal(t, from);
        true
    }

    /// The tables of the literal `t` belong here. They hold from the depth
    /// `from` on.
    pub(super) fn found_literal(&mut self, t: Tok, from: usize) {
        self.out.sites.push(Found {
            offset: self.base + t.start,
            table: Vec::new(),
            kind: "sql_read",
            alter: None,
            bare: None,
            literal: true,
        });
        self.reuse(from);
    }

    fn start(&self) -> Start {
        Start {
            at: self.i,
            inside: self.blocks > 0,
            inline: self.inline == Some(self.blocks),
            declaring: self.declaring,
            package: self.package,
            routine: self.routine,
            slicing: self.slicing,
            in_pipe: self.in_pipe,
        }
    }

    /// This token in a block that `outer` blocks hold.
    pub(super) fn level(&self, outer: usize) -> Level {
        (self.start(), self.blocks as i64 - outer as i64)
    }

    /// The end of the block, if it was read from here before.
    pub(super) fn known_end(&self, level: &Level) -> Option<Ended> {
        let end = self.work.ends.get(level).copied();
        end.filter(|end| end.from <= self.depth && !forgets())
    }

    /// Remember where a block ended that was read through `levels`, each with
    /// the depth from which on its statement holds. From the last one on, `end`
    /// is known.
    pub(super) fn keep_end(&mut self, levels: Vec<(Level, usize)>, mut end: Ended) {
        let mut next = self.i;
        for (level, holds) in levels.into_iter().rev() {
            // The head of an IF or a loop has no semicolon of its own.
            let last = self.toks[..next].last();
            let closed = last.is_some_and(|t| self.bytes(*t) == b";");
            next = level.0.at;
            end.head = if closed { holds } else { holds.max(end.head) };
            end.from = end.from.max(holds);
            self.work.ends_read.push(level.clone());
            self.work.ends.insert(level, end);
        }
        let slack = &mut self.work.slack;
        if end.at.is_some() && end.from > 0 {
            slack.blocks = (self.depth - end.from).min(slack.blocks);
        }
        if end.head > 0 {
            slack.heads = (self.depth - end.head).min(slack.heads);
        }
    }

    /// A statement of a block. When a statement around it fails, the reader
    /// returns to its first semicolon and comes here again. Returns the depth from
    /// which on the statement holds.
    pub(super) fn step_of_block(&mut self) -> usize {
        let start = self.start();
        let known = self.work.steps.get(&start);
        if let Some(end) = known.filter(|end| end.from <= self.depth && !forgets()) {
            self.i = end.at;
            self.declaring = end.declaring;
            self.package = end.package;
            self.stops = end.stops;
            self.names = end.names;
            self.local.extend(end.local.iter().cloned());
            match end.step {
                Step::Open => self.blocks += 1,
                Step::Close => self.blocks -= 1,
                Step::Same => {}
            }
            return end.from;
        }
        let scope = self.local.len();
        let around = std::mem::take(&mut self.work.slack);
        let step = self.step(true);
        let from = self.holds_from();
        self.work.slack = around;
        let end = End {
            at: self.i,
            step,
            declaring: self.declaring,
            package: self.package,
            stops: self.stops,
            names: self.names,
            local: self.local[scope.min(self.local.len())..].to_vec(),
            from,
        };
        self.work.steps_read.push(start.clone());
        self.work.steps.insert(start, end);
        from
    }
}

#[cfg(test)]
thread_local!(static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

/// Count visits to tokens, in tests only.
#[cfg(test)]
pub(super) fn visit(tokens: usize) {
    VISITED.set(VISITED.get() + tokens);
}

#[cfg(not(test))]
#[inline(always)]
pub(super) fn visit(_: usize) {}

#[cfg(test)]
thread_local!(static FORGETS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// Whether a test wants everything to be read again each time.
#[cfg(test)]
fn forgets() -> bool {
    FORGETS.get()
}

#[cfg(not(test))]
#[inline(always)]
fn forgets() -> bool {
    false
}

/// What `read` returns if nothing is remembered.
#[cfg(test)]
pub(super) fn without_memory<T>(read: impl FnOnce() -> T) -> T {
    FORGETS.set(true);
    let found = read();
    FORGETS.set(false);
    found
}

/// How many tokens `read` visits, each time anew.
#[cfg(test)]
pub(super) fn visits(read: impl FnOnce()) -> usize {
    VISITED.set(0);
    read();
    VISITED.get()
}
