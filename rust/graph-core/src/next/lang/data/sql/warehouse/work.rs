//! Keeps the work in proportion to the text. A mistake sends the reader back,
//! to the next semicolon or to another way of reading the same tokens. What it
//! found out before is kept here, so that it does not find it out again at
//! every level of a nested text.
use super::{Found, Reader, Step, Stops, Tok};
use std::collections::{HashMap, HashSet};

/// The names of table expressions and temporary tables, the innermost last.
#[derive(Default)]
pub(super) struct Scope {
    names: Vec<String>,
    counts: HashMap<String, usize>,
}

impl Scope {
    pub(super) fn len(&self) -> usize {
        self.names.len()
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.counts.contains_key(name)
    }

    pub(super) fn push(&mut self, name: String) {
        *self.counts.entry(name.clone()).or_default() += 1;
        self.names.push(name);
    }

    pub(super) fn truncate(&mut self, len: usize) {
        for name in self.names.drain(len.min(self.names.len())..) {
            if let Some(count) = self.counts.get_mut(&name) {
                *count -= 1;
                if *count == 0 {
                    self.counts.remove(&name);
                }
            }
        }
    }
}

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
    local: Vec<String>,
}

/// A token inside a block, and how many blocks are open there besides those
/// around the block.
pub(super) type Level = (Start, i64);

/// The tables in a literal, and whether they are in `Out`.
struct Body {
    sites: Vec<Found>,
    there: bool,
}

#[derive(Default)]
pub(super) struct Work {
    failed: HashSet<Attempt>,
    steps: HashMap<Start, End>,
    bodies: HashMap<usize, Body>,
    /// Where a block ends, from any statement in it. `None` if it never does.
    ends: HashMap<Level, Option<usize>>,
    /// The keys of `steps`, `ends` and `bodies` in the order they were read.
    steps_read: Vec<Start>,
    ends_read: Vec<Level>,
    bodies_read: Vec<usize>,
    /// How many attempts are under way. One that fails takes back its tables.
    attempts: usize,
    /// The statement being read went past the limit of depth. It may read well
    /// where less is around it, so its failure is not remembered.
    pub(super) limited: bool,
}

impl Reader<'_, '_> {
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

    /// Whether this way failed here before.
    pub(super) fn failed(&self, way: Way) -> bool {
        self.work.failed.contains(&self.way(way))
    }

    pub(super) fn place(&self) -> Place {
        Place {
            at: self.i,
            depth: self.depth,
            stops: self.stops,
            slicing: self.slicing,
            in_pipe: self.in_pipe,
        }
    }

    /// Return to `place`, where `way` led nowhere.
    pub(super) fn back(&mut self, way: Way, place: Place) {
        self.i = place.at;
        self.depth = place.depth;
        self.stops = place.stops;
        self.slicing = place.slicing;
        self.in_pipe = place.in_pipe;
        self.work.failed.insert(self.way(way));
    }

    /// Whether `read` works here. Otherwise nothing is read.
    pub(super) fn attempt(&mut self, way: Way, read: impl FnOnce(&mut Self) -> Option<()>) -> bool {
        if self.failed(way) {
            return false;
        }
        let (place, sites) = (self.place(), self.out.sites.len());
        let (steps, ends) = (self.work.steps_read.len(), self.work.ends_read.len());
        let bodies = self.work.bodies_read.len();
        self.work.attempts += 1;
        let read = read(self).is_some();
        self.work.attempts -= 1;
        if read {
            return true;
        }
        self.back(way, place);
        self.out.sites.truncate(sites);
        // Their tables are gone, so these have to be read again.
        for start in self.work.steps_read.drain(steps..) {
            self.work.steps.remove(&start);
        }
        for level in self.work.ends_read.drain(ends..) {
            self.work.ends.remove(&level);
        }
        for at in self.work.bodies_read.drain(bodies..) {
            if let Some(body) = self.work.bodies.get_mut(&at) {
                body.there = false;
            }
        }
        false
    }

    /// Whether the tables in the literal `t` are known, which then are found.
    pub(super) fn knows_body(&mut self, t: Tok) -> bool {
        let Some(body) = self.work.bodies.get_mut(&t.start) else {
            return false;
        };
        if !body.there {
            body.there = true;
            self.out.sites.extend(body.sites.iter().cloned());
            self.work.bodies_read.push(t.start);
        }
        true
    }

    /// Remember that the literal `t` gave the tables from `sites` on.
    pub(super) fn keep_body(&mut self, t: Tok, sites: usize) {
        let kept = if self.work.attempts > 0 {
            self.out.sites[sites..].to_vec()
        } else {
            Vec::new()
        };
        let body = Body {
            sites: kept,
            there: true,
        };
        self.work.bodies.insert(t.start, body);
        self.work.bodies_read.push(t.start);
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
    pub(super) fn known_end(&self, level: &Level) -> Option<Option<usize>> {
        self.work.ends.get(level).copied()
    }

    /// Remember where a block ended that was read through `levels`.
    pub(super) fn keep_end(&mut self, levels: Vec<Level>, end: Option<usize>) {
        for level in levels {
            self.work.ends_read.push(level.clone());
            self.work.ends.insert(level, end);
        }
    }

    /// A statement of a block. When a statement around it fails, the reader
    /// returns to its first semicolon and comes here again. Whether the limit of
    /// depth cut it short.
    pub(super) fn step_of_block(&mut self) -> bool {
        let start = self.start();
        if let Some(end) = self.work.steps.get(&start) {
            self.i = end.at;
            self.declaring = end.declaring;
            self.package = end.package;
            self.stops = end.stops;
            self.names = end.names;
            for name in &end.local {
                self.local.push(name.clone());
            }
            match end.step {
                Step::Open => self.blocks += 1,
                Step::Close => self.blocks -= 1,
                Step::Same => {}
            }
            return false;
        }
        let scope = self.local.len();
        let around = std::mem::take(&mut self.work.limited);
        let step = self.step();
        if std::mem::replace(&mut self.work.limited, around) {
            return true;
        }
        let end = End {
            at: self.i,
            step,
            declaring: self.declaring,
            package: self.package,
            stops: self.stops,
            names: self.names,
            local: self.local.names[scope.min(self.local.len())..].to_vec(),
        };
        self.work.steps_read.push(start.clone());
        self.work.steps.insert(start, end);
        false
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

/// How many tokens `read` visits, each time anew.
#[cfg(test)]
pub(super) fn visits(read: impl FnOnce()) -> usize {
    VISITED.set(0);
    read();
    VISITED.get()
}
