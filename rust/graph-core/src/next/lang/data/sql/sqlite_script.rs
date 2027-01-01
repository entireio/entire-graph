//! The statements of a SQLite script, after parse.y and the sqlite3 shell.
use super::blank;
use super::grammar::Grammar;
use super::statements::{
    collect, declare, mismatch, read, statement_end, tables, terminals, unless_exists, Declared,
    Flavor, Lexeme, Reference, Script, TableUse, Use,
};
use std::ops::Range;
use std::sync::LazyLock;

const FLAVOR: Flavor = Flavor::Sqlite;

static GRAMMAR: LazyLock<Grammar> = LazyLock::new(|| Grammar::new(include_str!("sqlite.grammar")));

/// Where a statement is not SQLite, if it is not.
pub(super) fn fault(s: &Script, range: Range<usize>) -> Option<usize> {
    let tokens = terminals(s, &GRAMMAR, range);
    mismatch(s, &GRAMMAR, "statement", tokens)
}

/// What one statement declares.
pub(super) fn declared(s: &Script, range: Range<usize>, out: &mut Vec<Declared>) {
    if !s.is(range.start, "create") {
        return;
    }
    let mut at = range.start + 1;
    while s.any(at, &["temp", "temporary", "unique", "virtual"]) {
        at += 1;
    }
    let name = unless_exists(s, at + 1);
    if s.is(at, "table") {
        declare(s, "table", name, range, out);
    } else if s.is(at, "view") {
        declare(s, "view", name, range, out);
    } else if s.is(at, "index") {
        declare(s, "index", name, range, out);
    } else if s.is(at, "trigger") {
        // The schema only says which database holds the trigger.
        let parts = s.name(name, range.end).map(|n| n.0);
        if let Some(last) = parts.and_then(|p| p.last().copied()) {
            out.push(Declared {
                kind: "trigger",
                name: s.part(last),
                range: s.tokens[range.start].start..statement_end(s, &range),
                header: None,
            });
        }
    }
}

/// Every table or view that the script names as a dependency, by offset.
/// `src` is the file as written.
pub(super) fn references(src: &[u8]) -> Vec<Reference> {
    let s = read(src, FLAVOR, Some(fault));
    let mut out = Vec::new();
    for range in s.statements.iter().map(|s| &s.range) {
        let mut uses = Vec::new();
        if s.leads(range.clone(), &["create", "trigger"]) {
            add_after(&s, range.clone(), "on", Use::Trigger, &mut uses);
        }
        if s.leads(range.clone(), &["create", "virtual", "table"]) {
            module(&s, range.clone(), &mut uses);
        }
        if s.leads(range.clone(), &["create", "index"]) {
            add_after(&s, range.clone(), "on", Use::Read, &mut uses);
        }
        tables(&s, range.clone(), &mut uses);
        collect(&s, uses, 0, &mut out);
    }
    out.sort_by_key(|r| r.offset);
    out
}

// The table that the first `word` of a statement introduces.
fn add_after(s: &Script, range: Range<usize>, word: &str, how: Use, uses: &mut Vec<TableUse>) {
    let at = range.clone().find(|i| s.is(*i, word));
    if let Some((name, _)) = at.and_then(|at| s.name(at + 1, range.end)) {
        uses.push(TableUse {
            how,
            name,
            alter: None,
        });
    }
}

// The full-text modules take the table that holds the text as `content=` and
// the one whose vocabulary they list as an argument.
fn module(s: &Script, range: Range<usize>, uses: &mut Vec<TableUse>) {
    let Some(module) = range.clone().find(|i| s.is(*i, "using")).map(|i| i + 1) else {
        return;
    };
    let commas = range
        .clone()
        .filter(|i| s.kind(*i) == Some(Lexeme::Comma))
        .count();
    let name = if s.any(module, &["fts3", "fts4", "fts5"]) {
        range
            .clone()
            .find(|i| s.is(*i, "content") && s.text(i + 1) == b"=")
            .map(|i| vec![i + 2])
    } else if s.is(module, "fts5vocab") && commas == 2 || s.is(module, "fts4aux") && commas == 1 {
        // The schema comes first.
        Some(vec![module + 2, module + 4])
    } else if s.any(module, &["fts5vocab", "fts4aux"]) {
        Some(vec![module + 2])
    } else {
        None
    };
    // An empty name means that the text is stored nowhere.
    let named = |i: &usize| *i < range.end && !s.part(*i).is_empty();
    if let Some(name) = name.filter(|n| n.iter().all(named)) {
        uses.push(TableUse {
            how: Use::Read,
            name,
            alter: None,
        });
    }
}

/// SQL cannot define a function in SQLite, so no call has a declaration.
pub(super) fn calls(src: &str) -> String {
    let mut out = src.as_bytes().to_vec();
    blank(&mut out);
    String::from_utf8(out).unwrap_or_default()
}
