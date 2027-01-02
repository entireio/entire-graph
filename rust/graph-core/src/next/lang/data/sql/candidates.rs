//! The definitions that share a last name, grouped so that a lookup reads a few
//! of them. Thousands of scripts can each create a table `t`, and the binder
//! treats all but the caller's own alike.
use super::{derived, same_object, Def, Rules, Segment, SqlDialect};
use std::collections::HashMap;

/// Two definitions of one class differ only in their file and place. Everything
/// that the binder asks of a definition in another file is in here.
#[derive(PartialEq, Eq, Hash)]
struct Key {
    full: Vec<(String, u8)>,
    kind: String,
    database: Option<(String, u8)>,
    family: Option<SqlDialect>,
    flags: [bool; 12],
}

impl Key {
    fn of(d: &Def<'_>) -> Self {
        let part = |s: &Segment| (s.text.clone(), s.quote);
        Self {
            full: d.full.iter().map(part).collect(),
            kind: d.symbol.kind.to_string(),
            database: d.database.as_ref().map(part),
            family: d.family,
            flags: [
                d.skip,
                d.tests,
                d.torn,
                d.bare,
                d.guessed,
                d.relative,
                d.member,
                d.until.is_some(),
                d.since.is_some(),
                d.symbol.local,
                d.symbol.bodyless,
                derived(&d.symbol.file_path),
            ],
        }
    }
}

/// Whether a lookup reads every definition. A test compares the two.
#[cfg(test)]
pub(crate) static EVERY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Held by the tests that set it or depend on it.
#[cfg(test)]
pub(crate) static READS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// How many definitions of one class stand for all of them. Two show that a name
/// has several. With three, a specification and its body leave one to show that
/// there are more.
const ENOUGH: usize = 3;

#[derive(Default)]
struct Bucket {
    keys: HashMap<Key, usize>,
    /// The definitions of each class, in order.
    classes: Vec<Vec<usize>>,
    /// The classes by the part before the last one, or "" without one.
    qualified: HashMap<String, Vec<usize>>,
    /// Those that belong to no package: all of them, those that take their schema
    /// from a statement, and all by the exact text of the last part.
    free: Vec<usize>,
    relative: Vec<usize>,
    spelled: HashMap<String, Vec<usize>>,
}

#[derive(Default)]
pub(super) struct Candidates {
    buckets: HashMap<String, Bucket>,
}

/// What to look for.
pub(super) struct Query<'q> {
    pub last: &'q Segment,
    /// The parts that can stand before the last one.
    pub qualifiers: Vec<&'q str>,
    /// Whether any schema will do that a statement selects.
    pub relative: bool,
    pub file: &'q str,
    /// The definitions of the caller's file, but for those it moves.
    pub here: std::ops::Range<usize>,
    /// Whether the caller counts those of its own file.
    pub count: bool,
    /// Nothing but the caller's file.
    pub only_here: bool,
}

fn lower(d: &[Segment]) -> String {
    let qualifier = d.len().checked_sub(2).map(|i| &d[i]);
    qualifier.map_or_else(String::new, |s| s.text.to_lowercase())
}

impl Candidates {
    pub fn add(&mut self, i: usize, d: &Def<'_>) {
        let Some(last) = d.full.last() else { return };
        let bucket = self.buckets.entry(last.text.to_lowercase()).or_default();
        let next = bucket.classes.len();
        let class = *bucket.keys.entry(Key::of(d)).or_insert(next);
        if class == next {
            bucket.classes.push(Vec::new());
            let qualifier = lower(&d.full);
            bucket.qualified.entry(qualifier).or_default().push(class);
            if !d.member {
                bucket.free.push(class);
                let text = last.text.clone();
                bucket.spelled.entry(text).or_default().push(class);
                if d.relative && !d.bare {
                    bucket.relative.push(class);
                }
            }
        }
        bucket.classes[class].push(i);
    }

    /// Change a definition, and with it the class that it is in.
    pub fn change<'a>(&mut self, i: usize, d: &mut Def<'a>, edit: impl FnOnce(&mut Def<'a>)) {
        let last = d.full.last().map(|s| s.text.to_lowercase());
        if let Some(bucket) = last.and_then(|last| self.buckets.get_mut(&last)) {
            if let Some(&class) = bucket.keys.get(&Key::of(d)) {
                bucket.classes[class].retain(|&other| other != i);
            }
        }
        edit(d);
        self.add(i, d);
    }

    /// The first of each class with this last name.
    fn firsts<'d, 'a>(
        &'d self,
        defs: &'d [Def<'a>],
        last: &Segment,
    ) -> impl Iterator<Item = &'d Def<'a>> {
        let bucket = self.buckets.get(&last.text.to_lowercase());
        let classes = bucket.into_iter().flat_map(|b| &b.classes);
        classes.filter_map(|class| class.first().map(|&i| &defs[i]))
    }

    /// Whether the name has a definition like this.
    pub fn any<'a>(
        &self,
        defs: &[Def<'a>],
        last: &Segment,
        like: &dyn Fn(&Def<'a>) -> bool,
    ) -> bool {
        self.firsts(defs, last).any(like)
    }

    /// Whether an accepted definition of this last name has a qualifier.
    pub fn elsewhere<'a>(
        &self,
        defs: &[Def<'a>],
        last: &Segment,
        accept: &dyn Fn(&Def<'a>) -> bool,
    ) -> bool {
        self.firsts(defs, last)
            .any(|d| !d.bare && accept(d) || d.member && accept(d))
    }

    /// The definitions like this with one of the qualifiers, in order: all of
    /// them, or enough to see whether there are several.
    pub fn alike<'d, 'a, 'q>(
        &self,
        defs: &'d [Def<'a>],
        last: &Segment,
        qualifiers: impl Iterator<Item = &'q str>,
        all: bool,
        like: &dyn Fn(&Def<'a>) -> bool,
    ) -> Vec<&'d Def<'a>> {
        let Some(bucket) = self.buckets.get(&last.text.to_lowercase()) else {
            return Vec::new();
        };
        let mut qualifiers: Vec<_> = qualifiers.map(str::to_lowercase).collect();
        qualifiers.sort_unstable();
        qualifiers.dedup();
        let classes = qualifiers
            .iter()
            .filter_map(|q| bucket.qualified.get(q))
            .flatten();
        let mut out: Vec<usize> = classes
            .map(|&class| &bucket.classes[class])
            // Only the caller's own file can differ from the others.
            .filter(|class| class.first().is_some_and(|&i| like(&defs[i])) || class.len() > 1)
            .flat_map(|class| {
                let found = class.iter().copied().filter(|&i| like(&defs[i]));
                found.take(if all { usize::MAX } else { ENOUGH })
            })
            .collect();
        out.sort_unstable();
        out.into_iter().map(|i| &defs[i]).collect()
    }

    /// Enough definitions to decide what the name means, in order: those with
    /// one of the qualifiers, and then only as many others as show that the
    /// rest of the repository defines several objects of this name.
    pub fn find<'d, 'a>(
        &self,
        defs: &'d [Def<'a>],
        q: &Query<'_>,
        rules: &Rules,
        accept: &dyn Fn(&Def<'a>) -> bool,
    ) -> Vec<&'d Def<'a>> {
        let Some(bucket) = self.buckets.get(&q.last.text.to_lowercase()) else {
            return Vec::new();
        };
        let ok = |i: &&usize| {
            let d = &defs[**i];
            (!q.only_here || d.symbol.file_path == q.file) && accept(d)
        };
        #[cfg(test)]
        if EVERY.load(std::sync::atomic::Ordering::Relaxed) {
            let mut all: Vec<usize> = bucket.classes.iter().flatten().copied().collect();
            all.sort_unstable();
            return all.iter().filter(ok).map(|&i| &defs[i]).collect();
        }
        let mut out = Vec::new();
        let mut take = |class: usize| -> Option<&'d Def<'a>> {
            let members = &bucket.classes[class];
            let start = out.len();
            // A file that moves an object reads its names by their place.
            if members
                .first()
                .is_some_and(|&i| defs[i].since.or(defs[i].until).is_some())
            {
                out.extend(members.iter().filter(ok));
                return out.get(start).map(|&i: &usize| &defs[i]);
            }
            let from = members.partition_point(|&i| i < q.here.start);
            let to = members.partition_point(|&i| i < q.here.end);
            let limit = if q.count { usize::MAX } else { ENOUGH };
            out.extend(members[from..to].iter().filter(ok).take(limit));
            // One that does not count speaks for its class.
            let mut others = members[..from].iter().chain(&members[to..]).peekable();
            if others.peek().is_some_and(ok) {
                out.extend(others.take(ENOUGH));
            }
            out.get(start).map(|&i: &usize| &defs[i])
        };
        let mut seen = Vec::new();
        let mut qualifiers: Vec<_> = q.qualifiers.iter().map(|s| s.to_lowercase()).collect();
        qualifiers.sort_unstable();
        qualifiers.dedup();
        for qualifier in &qualifiers {
            for &class in bucket.qualified.get(qualifier).into_iter().flatten() {
                take(class);
                seen.push(class);
            }
        }
        seen.sort_unstable();
        // Where the spelling decides, several objects of the same spelling make a
        // name ambiguous, and so do several in all if none has this spelling.
        let exact = bucket.spelled.get(&q.last.text);
        let relative = q.relative.then_some(&bucket.relative);
        for classes in [relative, exact, Some(&bucket.free)].into_iter().flatten() {
            let mut first: Option<&Def<'a>> = None;
            for &class in classes.iter().filter(|c| seen.binary_search(c).is_err()) {
                let Some(d) = take(class) else {
                    continue;
                };
                match first {
                    Some(other) if !same_object(other, d, rules) => break,
                    Some(_) => {}
                    None => first = Some(d),
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out.into_iter().map(|i| &defs[i]).collect()
    }
}
