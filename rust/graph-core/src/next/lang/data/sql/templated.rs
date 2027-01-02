//! Jinja templates in SQL, as dbt writes them. A template is a property in
//! addition to a dialect: `project` runs before any dialect's rules and leaves
//! plain SQL of the same length and lines. The names that the template held
//! come back as `Site`s, and a file's models, snapshots and macros as entities.
//! See `next/notes/sql-templated.md` for the constructs and the rules.
//!
//! `RULES` is the mask that runs before the rules of any dialect, and
//! `declare_models`, `start_models` and `project_stamp` are the linker's pass.
use super::dialects::MARK;
use super::names::{self, Segment, Use};
use super::passes::Pass;
use super::*;
use crate::next::pattern::bytes::Regex;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

#[path = "templated/jinja.rs"]
mod jinja;
use jinja::{string_end, word, word_byte, work, Block, Tag, TagKind};

pub(super) const RULES: TemplateRules = TemplateRules {
    project: |path, src, dialect| {
        let p = project(path, src, false, dialect)?;
        Some(Template {
            masked: p.masked,
            entities: p.entities,
            generated: p.generated,
            problems: p.problems,
        })
    },
    calls: text_of_calls,
    generated_name,
    block: template_block,
    declared_name: relation_name,
};

/// Blocks nested deeper than this are read as if their tags were absent.
const DEPTH: usize = 32;
/// The arguments of a call inside more calls than this are not read. The call
/// itself still counts, and `wrong_calls` reports it if they matter.
const CALLS: usize = 64;
/// How often one file is read to see each of its branches.
const READINGS: usize = 12;

fn read(src: &str) -> jinja::Template {
    if !crate::next::use_family("SQL") {
        return jinja::Template::default();
    }
    let mut found = jinja::read(src);
    let broken: HashSet<usize> = found.damage.iter().map(|d| d.0).collect();
    if broken.is_empty() || found.tags.iter().any(|t| !broken.contains(&t.span.start)) {
        return found;
    }
    // No tag is whole, so this may be no template. What looks like a broken
    // tag in a comment or a literal is text, as `-- {#}` or `'[{{"a": 1}}]'`.
    // One pass answers for all of them.
    let mut places: Vec<_> = broken.into_iter().collect();
    places.sort_unstable();
    let mut lexer = Lexer::default();
    places.retain(|at| {
        lexer.run(src.as_bytes(), lexer.cursor, *at, |_| {});
        matches!(
            lexer.state,
            State::Line | State::Block | State::Quote(b'\'')
        )
    });
    let text = |at: usize| places.binary_search(&at).is_ok();
    found.tags.retain(|t| !text(t.span.start));
    found.damage.retain(|d| !text(d.0));
    found
}

fn tags(src: &str) -> Vec<Tag> {
    read(src).tags
}

/// Whether the text holds Jinja tags.
fn has_tags(src: &str) -> bool {
    !tags(src).is_empty()
}

/// The text in which the binder looks for SQL calls. It holds no tags, as
/// `{{ cents(x) }}` and `cents(x)` call different things.
fn text_of_calls(src: &str, dialect: SqlDialect) -> String {
    let mut out = without_tags(src).into_bytes();
    // The first word of a T-SQL batch is the name of a procedure, but not if
    // it is a part of the broken tag before it.
    if dialect == SqlDialect::SqlServer {
        for (at, _) in read(src).damage {
            out[at] = MARK;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_owned())
}

/// The text with every tag blanked.
fn without_tags(src: &str) -> String {
    let mut out = src.as_bytes().to_vec();
    for tag in tags(src) {
        blank(&mut out[tag.span]);
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_owned())
}

// ---------------------------------------------------------------- sites

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Target {
    Ref {
        package: Option<String>,
        name: String,
        version: Option<String>,
    },
    Source {
        source: String,
        table: String,
    },
    /// `function`, a user-defined function that dbt builds.
    Function {
        package: Option<String>,
        name: String,
    },
    /// The relation that the enclosing model builds.
    This,
    Macro {
        package: Option<String>,
        name: String,
    },
    /// `adapter.dispatch`: the implementations `<adapter>__<name>`.
    Dispatch {
        package: Option<String>,
        name: String,
    },
}

#[derive(Clone, Debug)]
pub(super) struct Site {
    pub offset: usize,
    pub line: usize,
    pub target: Target,
}

struct Argument<'a> {
    key: Option<&'a str>,
    text: &'a str,
    /// The value when it is a single string or number.
    literal: Option<&'a str>,
}

/// The arguments of a call whose parenthesis opens at `open`, and its end.
fn arguments(src: &str, open: usize) -> Option<(Vec<Argument<'_>>, usize)> {
    let bytes = src.as_bytes();
    let (mut i, mut depth, mut start) = (open + 1, 0usize, open + 1);
    let mut parts = Vec::new();
    let end = loop {
        match *bytes.get(i)? {
            b'\'' | b'"' => {
                i = string_end(bytes, i)?;
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b'}' if depth == 0 => {
                parts.push(&src[start..i]);
                break i + 1;
            }
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                parts.push(&src[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    };
    let parse = |part: &'_ str| {
        let part = part.trim();
        let size = word(part.as_bytes()).len();
        let rest = part[size..].trim_start();
        let keyed = size > 0 && rest.starts_with('=') && !rest.starts_with("==");
        (keyed.then_some(size), part.len() - rest.len())
    };
    let parts = parts
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|part| {
            let (key, equals) = parse(part);
            let value = if key.is_some() {
                part[equals + 1..].trim()
            } else {
                part
            };
            Argument {
                key: key.map(|n| &part[..n]),
                text: value,
                literal: literal(value).or_else(|| {
                    let number = value.bytes().all(|c| c.is_ascii_digit() || c == b'.');
                    (number && !value.is_empty()).then_some(value)
                }),
            }
        })
        .collect();
    Some((parts, end))
}

/// A string value of a dictionary, `{"materialized": "table"}`.
fn entry<'a>(dictionary: &'a str, key: &str) -> Option<&'a str> {
    // The arguments of a call and the items of a dictionary split alike.
    let (items, _) = arguments(dictionary, 0)?;
    items.iter().find_map(|item| {
        let end = string_end(item.text.as_bytes(), 0)?;
        let value = item.text[end..].trim_start().strip_prefix(':')?;
        (literal(&item.text[..end]) == Some(key)).then(|| literal(value.trim()))?
    })
}

/// The content of a string that is the whole of `text`.
fn literal(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    (matches!(bytes.first(), Some(b'\'' | b'"')) && string_end(bytes, 0) == Some(bytes.len()))
        .then(|| &text[1..text.len() - 1])
}

struct Call<'a> {
    at: usize,
    /// The dotted path, such as `dbt_utils.star`.
    path: &'a str,
    arguments: Vec<Argument<'a>>,
    end: usize,
    /// Whether the arguments were left out for their depth.
    unread: bool,
}

/// Calls by name in the content of a tag. Filters and tests are not calls.
fn calls_in(src: &str) -> Vec<Call<'_>> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let (mut i, mut before) = (0, b"".as_slice());
    // Where the calls around a place end. Each reads its own arguments, so
    // their number bounds how often a byte is read.
    let mut around: Vec<usize> = Vec::new();
    while i < bytes.len() {
        let c = bytes[i];
        if matches!(c, b'\'' | b'"') {
            before = b"'";
            match string_end(bytes, i) {
                Some(end) => i = end,
                None => break,
            }
        } else if word_byte(c) {
            let start = i;
            while bytes.get(i).is_some_and(|c| word_byte(*c))
                || bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(|c| word_byte(*c))
            {
                i += 1;
            }
            let path = &src[start..i];
            let gap = src[i..].len() - src[i..].trim_start().len();
            let filter = matches!(before, b"|" | b"." | b"is");
            before = path.as_bytes();
            if !filter && !c.is_ascii_digit() && bytes.get(i + gap) == Some(&b'(') {
                while around.last().is_some_and(|end| *end <= start) {
                    around.pop();
                }
                let unread = around.len() >= CALLS;
                let read = (!unread).then(|| arguments(src, i + gap)).flatten();
                let (arguments, end) = read.unwrap_or((Vec::new(), src.len()));
                if !unread {
                    around.push(end);
                }
                out.push(Call {
                    at: start,
                    path,
                    arguments,
                    end,
                    unread,
                });
            }
        } else {
            if !c.is_ascii_whitespace() {
                before = &bytes[i..=i];
            }
            i += 1;
        }
    }
    out
}

impl Call<'_> {
    fn positional(&self) -> Vec<Option<&str>> {
        let plain = self.arguments.iter().filter(|a| a.key.is_none());
        plain.map(|a| a.literal).collect()
    }

    fn keyword(&self, keys: &[&str]) -> Option<&str> {
        let mut keyed = self.arguments.iter();
        keyed
            .find(|a| a.key.is_some_and(|k| keys.contains(&k)))
            .and_then(|a| a.literal)
    }

    /// A setting in the only argument, a dictionary.
    fn entry(&self, key: &str) -> Option<&str> {
        match &self.arguments[..] {
            [one] if one.key.is_none() && one.text.starts_with('{') => entry(one.text, key),
            _ => None,
        }
    }

    /// What the call names. None when a name is computed, or a built-in.
    fn target(&self) -> Option<Target> {
        match self.path.strip_prefix("builtins.").unwrap_or(self.path) {
            "ref" => {
                let versioned = |a: &Argument| matches!(a.key, Some("v" | "version"));
                // A computed version names an unknown model, not the latest.
                if self
                    .arguments
                    .iter()
                    .any(|a| versioned(a) && a.literal.is_none())
                {
                    return None;
                }
                let version = self.keyword(&["v", "version"]).map(Into::into);
                let (package, name) = match self.positional()[..] {
                    [Some(name)] => (None, name),
                    [Some(package), Some(name)] => (Some(package.into()), name),
                    _ => return None,
                };
                Some(Target::Ref {
                    package,
                    name: name.into(),
                    version,
                })
            }
            "source" => match self.positional()[..] {
                [Some(source), Some(table)] => Some(Target::Source {
                    source: source.into(),
                    table: table.into(),
                }),
                _ => None,
            },
            "function" => {
                let (package, name) = match self.positional()[..] {
                    [Some(name)] => (None, name),
                    [Some(package), Some(name)] => (Some(package.into()), name),
                    _ => return None,
                };
                Some(Target::Function {
                    package,
                    name: name.into(),
                })
            }
            "adapter.dispatch" => {
                let positional = self.positional();
                let package = positional.get(1).copied().flatten();
                let name = positional.first().copied().flatten();
                Some(Target::Dispatch {
                    package: package
                        .or_else(|| self.keyword(&["macro_namespace"]))
                        .map(Into::into),
                    name: name.or_else(|| self.keyword(&["macro_name"]))?.into(),
                })
            }
            "config" | "caller" | "return" => None,
            path => {
                let (package, name) = match path.split_once('.') {
                    Some((package, name)) => (Some(package.to_owned()), name),
                    None => (None, path),
                };
                // `a.b.c()` is a method of a value.
                (!name.contains('.')).then(|| Target::Macro {
                    package,
                    name: name.into(),
                })
            }
        }
    }
}

/// Every name that a template refers to, in order. dbt renders a file before
/// SQL sees it, so this includes tags in SQL comments (`-- depends_on:`) and
/// in branches that the projection leaves out.
pub(super) fn sites(src: &str) -> Vec<Site> {
    sites_of(src, &tags(src))
}

fn sites_of(src: &str, tags: &[Tag]) -> Vec<Site> {
    let mut out = Vec::new();
    let (mut line, mut cursor) = (1, 0);
    let mut add = |offset: usize, target| {
        let skipped = &src.as_bytes()[cursor..offset];
        line += skipped.iter().filter(|c| **c == b'\n').count();
        cursor = offset;
        out.push(Site {
            offset,
            line,
            target,
        });
    };
    for tag in tags {
        let Some(text) = src.get(tag.inner.clone()) else {
            continue;
        };
        let header = match tag.kind {
            TagKind::Expression => false,
            TagKind::Statement => definition(text).is_some(),
            _ => continue,
        };
        if header {
            continue;
        }
        if tag.kind == TagKind::Expression && word(text.trim().as_bytes()) == b"this" {
            add(
                tag.inner.start + text.len() - text.trim_start().len(),
                Target::This,
            );
        }
        for call in calls_in(text) {
            if let Some(target) = call.target() {
                add(tag.inner.start + call.at, target);
            }
        }
    }
    out
}

// --------------------------------------------------------- declarations

/// What dbt calls the object that a block defines. A generic test and a
/// materialization are macros with a prefixed name in its manifest.
fn definition(statement: &str) -> Option<(&'static str, String)> {
    let text = statement.trim();
    let keyword = word(text.as_bytes());
    let rest = text[keyword.len()..].trim_start();
    let name = std::str::from_utf8(word(rest.as_bytes())).ok()?;
    if name.is_empty() {
        return None;
    }
    Some(match keyword {
        b"macro" => ("function", name.to_owned()),
        b"test" | b"data_test" => ("function", format!("test_{name}")),
        b"materialization" => {
            let after = &rest[name.len()..];
            let adapter = after.find("adapter").and_then(|at| {
                let value = after[at + 7..].trim_start().strip_prefix('=')?.trim_start();
                let end = string_end(value.as_bytes(), 0)?;
                literal(&value[..end])
            });
            let adapter = adapter.unwrap_or("default");
            ("function", format!("materialization_{name}_{adapter}"))
        }
        b"snapshot" => ("table", name.to_owned()),
        _ => return None,
    })
}

/// The literal settings of a model's `config(...)`.
#[derive(Debug, Default, PartialEq, Eq)]
struct Config {
    materialized: Option<String>,
    alias: Option<String>,
    schema: Option<String>,
}

fn config(src: &str, tags: &[Tag]) -> Config {
    let mut out = Config::default();
    for tag in tags.iter().filter(|t| t.kind == TagKind::Expression) {
        let Some(text) = src.get(tag.inner.clone()) else {
            continue;
        };
        for call in calls_in(text).iter().filter(|c| c.path == "config") {
            for (slot, key) in [
                (&mut out.materialized, "materialized"),
                (&mut out.alias, "alias"),
                (&mut out.schema, "schema"),
            ] {
                // dbt merges several calls. The last one wins.
                if let Some(value) = call.keyword(&[key]).or_else(|| call.entry(key)) {
                    *slot = Some(value.to_owned());
                }
            }
        }
    }
    out
}

const MODEL: &str = "dbt model ";

/// What starts the signature of a file in the function folder.
const FUNCTION: &str = "dbt function ";

#[derive(Clone, Copy, PartialEq)]
enum Folder {
    Models,
    Functions,
    /// Another folder that dbt reads, or Airflow's.
    Other,
    Unknown,
}

/// The default folders of a dbt project. The last one in the path decides, as
/// in `models/tests/a.sql`.
fn folder(path: &str) -> Folder {
    let directory = path.rsplit_once('/').map_or("", |p| p.0);
    directory
        .rsplit('/')
        .find_map(|part| match part {
            "models" => Some(Folder::Models),
            "functions" => Some(Folder::Functions),
            "macros" | "tests" | "analyses" | "analysis" | "snapshots" | "seeds" | "dags" => {
                Some(Folder::Other)
            }
            _ => None,
        })
        .unwrap_or(Folder::Unknown)
}

/// Whether the file is one of Go's `text/template`. Jinja allows white space
/// before an attribute, so `{{ target .name }}` is valid in both languages and
/// proves nothing. Only a tag that is no Jinja can, and each of those gives a
/// diagnostic. A whole `{% %}` proves the opposite.
fn go_template(src: &str, tags: &[Tag]) -> bool {
    let broken = |tag: &Tag| {
        let text = src.get(tag.inner.clone()).unwrap_or_default();
        jinja::check(text, tag.kind).is_some()
    };
    let mut expressions = tags.iter().filter(|t| t.kind == TagKind::Expression);
    expressions.any(|t| go_action(src.get(t.inner.clone()).unwrap_or_default()) && broken(t))
        && !tags
            .iter()
            .any(|t| t.kind == TagKind::Statement && !broken(t))
}

/// Whether a tag without its braces looks like one of Go: an argument such as
/// `.Schema`, `$id` or the `.A` of `if eq .A "b"`, a comment, or the name of a
/// template. Only for a tag that is no Jinja.
fn go_action(text: &str) -> bool {
    let text = text.trim();
    let bytes = text.as_bytes();
    let name = word(bytes);
    let named = matches!(name, b"define" | b"template" | b"block")
        && text[name.len()..].trim_start().starts_with(['"', '`']);
    if named || text.starts_with("/*") {
        return true;
    }
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' => match string_end(bytes, i) {
                Some(end) => {
                    i = end;
                    continue;
                }
                None => return false,
            },
            c @ (b'.' | b'$') => {
                let starts = i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b'(';
                let fits = bytes.get(i + 1).is_none_or(|n| {
                    n.is_ascii_whitespace()
                        || *n == b')'
                        || word_byte(*n) && !n.is_ascii_digit()
                        || c == b'$' && *n == b'.'
                });
                if starts && fits {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// The model or function that a file defines, named by the file: a query
/// without a CREATE, or a function's body. `dbt_project` says that a directory
/// above holds a `dbt_project.yml`. Without that knowledge a file needs a
/// template to count.
fn file_entity(path: &str, src: &str, tags: &[Tag], dbt_project: bool) -> Option<Entity> {
    let stem = path.rsplit('/').next()?.strip_suffix(".sql")?;
    let defines = tags.iter().any(|t| {
        t.kind == TagKind::Statement
            && src
                .get(t.inner.clone())
                .is_some_and(|s| definition(s).is_some())
    });
    if stem.is_empty() || defines {
        return None;
    }
    let calls_dbt = || {
        let expressions = tags.iter().filter(|t| t.kind == TagKind::Expression);
        expressions
            .filter_map(|tag| src.get(tag.inner.clone()))
            .flat_map(calls_in)
            .any(|c| {
                c.path == "config"
                    || matches!(
                        c.target(),
                        Some(Target::Ref { .. } | Target::Source { .. } | Target::Function { .. })
                    )
            })
    };
    let (kind, prefix) = match folder(path) {
        Folder::Models if dbt_project || calls_dbt() => ("table", MODEL),
        Folder::Models if !tags.is_empty() && !go_template(src, tags) => ("table", MODEL),
        Folder::Functions if dbt_project || calls_dbt() => ("function", FUNCTION),
        Folder::Unknown if calls_dbt() => ("table", MODEL),
        _ => return None,
    };
    if kind == "table" {
        let mut blanked = src.as_bytes().to_vec();
        for tag in tags {
            blank(&mut blanked[tag.span.clone()]);
        }
        let (first, _) = significant(&blanked);
        // Empty when a macro call writes the whole model.
        if !matches!(first.as_str(), "" | "select" | "with" | "(" | "from" | ",") {
            return None;
        }
    }
    let config = config(src, tags);
    let mut e = entity(src.as_bytes(), 0, src.len(), kind, stem.to_owned());
    e.signature = format!("{prefix}{stem}");
    for (key, value) in [
        ("materialized", &config.materialized),
        ("alias", &config.alias),
        ("schema", &config.schema),
    ] {
        if let Some(value) = value {
            e.signature.push_str(&format!(" {key}={value}"));
        }
    }
    e.fingerprint = fingerprint(&e, src);
    Some(e)
}

/// The name under which plain SQL finds a model, snapshot or dbt function in
/// the database. None for what a file declares in SQL. The schema is left out:
/// dbt derives it from the target at run time. Only a tag can call a macro, so
/// its name is one that no SQL can write: `split_part(a)` is the database's.
pub(super) fn relation_name(signature: &str, name: &str) -> Option<Vec<String>> {
    if let Some(rest) = signature.strip_prefix(MODEL) {
        let alias = rest.split(' ').find_map(|p| p.strip_prefix("alias="));
        return Some(vec![alias.unwrap_or(name).to_owned()]);
    }
    let block = signature.strip_prefix("{%");
    let sql = signature.starts_with(FUNCTION)
        || block.is_some_and(|b| {
            word(b.trim_start_matches(['-', '+']).trim_start().as_bytes()) == b"snapshot"
        });
    template_block(signature).then(|| {
        vec![if sql {
            name.to_owned()
        } else {
            format!("{{{{ {name} }}}}")
        }]
    })
}

/// Whether a symbol is a template block or a dbt function, whose text is not
/// a routine with a header.
pub(super) fn template_block(signature: &str) -> bool {
    signature.starts_with("{%") || signature.starts_with(FUNCTION)
}

// ----------------------------------------------------------- projection

pub(super) struct Projection {
    /// Plain SQL with the offsets and lines of the source.
    pub masked: Vec<u8>,
    /// The same for what `masked` leaves out: other branches, text that the
    /// template stores, and text that no reader accepts.
    others: Vec<Other>,
    #[cfg(test)]
    pub sites: Vec<Site>,
    /// Includes what only another branch declares.
    pub entities: Vec<Entity>,
    /// Damaged template syntax, and text that could not be read. `masked` has
    /// a mark for each that no grammar reads, so the file reports it.
    problems: Vec<jinja::Damage>,
    /// Text that the template produces. A name that overlaps one is not the
    /// author's.
    generated: Vec<Range<usize>>,
}

struct Other {
    text: Vec<u8>,
    /// How much was put before the text. Offsets in it are that much higher.
    lead: usize,
    /// Where the text starts in the source.
    start: usize,
    /// A part of a query, which may use a name that the rest of the file
    /// defines in WITH.
    fragment: bool,
}

/// Words that start a statement of their own.
fn starts_statement(word: &str) -> bool {
    matches!(
        word,
        "select"
            | "with"
            | "insert"
            | "update"
            | "delete"
            | "merge"
            | "create"
            | "alter"
            | "drop"
            | "truncate"
            | "grant"
            | "revoke"
            | "set"
            | "begin"
            | "commit"
            | "comment"
            | "copy"
            | "analyze"
            | "vacuum"
            | "refresh"
            | "call"
            | "explain"
    )
}

/// Words after which a name or a value must follow.
fn expects_operand(word: &str) -> bool {
    matches!(
        word,
        "select"
            | "distinct"
            | "all"
            | "from"
            | "join"
            | "where"
            | "and"
            | "or"
            | "not"
            | "on"
            | "by"
            | "having"
            | "qualify"
            | "when"
            | "then"
            | "else"
            | "as"
            | "like"
            | "ilike"
            | "rlike"
            | "between"
            | "is"
            | "table"
            | "view"
            | "into"
            | "update"
            | "index"
            | "exists"
            | "using"
            | "set"
            | "over"
            | "returning"
            | "column"
            | "schema"
            | "call"
            | "procedure"
            | "function"
            | "to"
            | "add"
            | "database"
            | "warehouse"
            | "role"
    )
}

/// Words that continue or end a clause, so they cannot be an operand.
fn continues(word: &str) -> bool {
    matches!(
        word,
        "left"
            | "right"
            | "inner"
            | "outer"
            | "full"
            | "cross"
            | "lateral"
            | "natural"
            | "group"
            | "order"
            | "limit"
            | "offset"
            | "union"
            | "except"
            | "intersect"
            | "minus"
            | "window"
            | "end"
            | "in"
            | "asc"
            | "desc"
            | "nulls"
            | "with"
            | "over"
            | "filter"
            | "within"
            | "ignore"
            | "respect"
            | "rows"
            | "range"
    ) || expects_operand(word)
}

/// The first token of a text in lower case, and its last byte. Comments do not
/// count and a string is one token.
fn significant(text: &[u8]) -> (String, u8) {
    let mut lexer = Lexer::default();
    let mut first = String::new();
    lexer.run(text, 0, text.len(), |token| {
        if first.is_empty() {
            first = token.to_owned();
        }
    });
    (first, lexer.last.bytes().last().unwrap_or(0))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum State {
    #[default]
    Code,
    Line,
    Block,
    Quote(u8),
}

#[derive(Clone, Copy, PartialEq)]
enum Paren {
    /// Where only a query can stand.
    Query,
    /// The columns of CREATE TABLE.
    Columns,
    /// The size of a type.
    Size,
    Other,
}

/// Just enough SQL to know what may stand at a position.
#[derive(Default)]
struct Lexer {
    state: State,
    cursor: usize,
    before: String,
    last: String,
    /// The third token from the end, for `table name (`.
    earlier: String,
    /// With what the enclosing level had in `with`.
    parens: Vec<(Paren, bool)>,
    /// The common table expressions at this level still need their query.
    with: bool,
    /// The last keyword that an operand follows.
    clause: String,
    /// The first token of the statement.
    statement: String,
    /// In CREATE TABLE or CREATE VIEW, before its AS.
    creates: bool,
}

impl Lexer {
    fn token(&mut self, token: &str) {
        match token {
            "with" => self.with = true,
            "select" | "insert" | "update" | "delete" | "merge" | ";" => self.with = false,
            _ => {}
        }
        if matches!(self.last.as_str(), "" | ";") {
            self.statement = token.to_owned();
            self.creates = false;
        }
        if matches!(token, "table" | "view") && self.statement == "create" {
            self.creates = true;
        } else if matches!(token, "select" | "with") {
            self.creates = false;
        }
        if expects_operand(token) || starts_statement(token) {
            self.clause = token.to_owned();
        }
        let last = std::mem::replace(&mut self.last, token.to_owned());
        self.earlier = std::mem::replace(&mut self.before, last);
    }

    fn open(&mut self) {
        let paren = match self.last.as_str() {
            "from" | "join" | "as" | "exists" | "union" | "except" | "intersect" | "lateral"
            | "materialized" => Paren::Query,
            "varchar" | "char" | "character" | "numeric" | "decimal" | "nvarchar" | "string"
            | "timestamp" | "number" | "varbinary" | "float" | "time" | "datetime" => Paren::Size,
            _ if matches!(self.before.as_str(), "table" | "exists") => Paren::Columns,
            _ => Paren::Other,
        };
        self.parens.push((paren, std::mem::take(&mut self.with)));
    }

    fn run(&mut self, text: &[u8], from: usize, to: usize, mut visit: impl FnMut(&str)) {
        work(to.saturating_sub(from));
        let mut i = from;
        while i < to {
            let c = text[i];
            let next = text.get(i + 1).copied();
            match self.state {
                State::Line => {
                    if c == b'\n' {
                        self.state = State::Code;
                    }
                }
                State::Block => {
                    if c == b'*' && next == Some(b'/') {
                        self.state = State::Code;
                        i += 1;
                    }
                }
                State::Quote(quote) => {
                    // BigQuery and others escape a quote with a backslash. In
                    // standard SQL the same text ends a string, and a
                    // delimiter follows.
                    let escapes = c == b'\\'
                        && next == Some(quote)
                        && text.get(i + 2).is_some_and(|c| {
                            !c.is_ascii_whitespace()
                                && !matches!(c, b',' | b')' | b';' | b':' | b'|')
                        });
                    if escapes || c == quote && next == Some(quote) {
                        i += 1;
                    } else if c == quote {
                        self.state = State::Code;
                    }
                }
                State::Code => match c {
                    b'-' if next == Some(b'-') => self.state = State::Line,
                    b'/' if next == Some(b'*') => {
                        self.state = State::Block;
                        i += 1;
                    }
                    b'\'' | b'"' | b'`' => {
                        self.state = State::Quote(c);
                        self.token("'");
                        visit("'");
                    }
                    c if word_byte(c) => {
                        let size = word(&text[i..to]).len();
                        let token =
                            String::from_utf8_lossy(&text[i..i + size]).to_ascii_lowercase();
                        self.token(&token);
                        visit(&token);
                        i += size;
                        continue;
                    }
                    c if !c.is_ascii_whitespace() => {
                        if c == b'(' {
                            self.open();
                        } else if c == b')' {
                            self.with = self.parens.pop().is_some_and(|p| p.1);
                        }
                        let token = char::from(c).to_string();
                        self.token(&token);
                        visit(&token);
                    }
                    _ => {}
                },
            }
            i += 1;
        }
        self.cursor = self.cursor.max(i);
    }
}

/// Write tokens with a space between them, each on one line. Returns false and
/// leaves the span blank when they do not fit.
fn put(out: &mut [u8], span: Range<usize>, tokens: &[&str]) -> bool {
    let left = span.start > 0 && word_byte(out[span.start - 1]);
    let right = out.get(span.end).is_some_and(|c| word_byte(*c));
    blank(&mut out[span.clone()]);
    let end = span.end - usize::from(right);
    let mut at = span.start + usize::from(left);
    let mut places = Vec::new();
    for token in tokens {
        loop {
            if at + token.len() > end {
                return false;
            }
            let Some(line) = out[at..at + token.len()]
                .iter()
                .rposition(|c| matches!(c, b'\n' | b'\r'))
            else {
                break;
            };
            at += line + 1;
        }
        places.push(at);
        at += token.len() + 1;
    }
    for (at, token) in places.into_iter().zip(tokens) {
        out[at..at + token.len()].copy_from_slice(token.as_bytes());
    }
    true
}

/// A name the grammar reads as one identifier.
fn identifier(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let lower = out.to_ascii_lowercase();
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.replace_range(..1, "_");
    } else if starts_statement(&lower)
        || continues(&lower)
        || matches!(
            lower.as_str(),
            "user"
                | "values"
                | "case"
                | "date"
                | "time"
                | "timestamp"
                | "interval"
                | "row"
                | "rows"
                | "default"
                | "type"
                | "language"
                | "cast"
                | "null"
                | "true"
                | "false"
                | "primary"
                | "references"
                | "replace"
                | "range"
                | "groups"
        )
    {
        // `{{ ref('x') }}` is much wider than x.
        out.push('_');
    }
    out
}

/// Whether a single pass through a loop, the first and the last one, makes
/// this condition false.
fn separates(condition: &str) -> bool {
    static BETWEEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\bnot\s+loop\s*\.\s*(?:first|last)\b|\bloop\s*\.\s*(?:rev)?index0?\s*(?:<|>|!=)\s*[^=\s]",
        )
    });
    BETWEEN.is_match(condition.as_bytes())
}

/// Whether a word is one edit away from a keyword that an expression follows,
/// as `fom {{ ref('a') }}`. As an alias it would hide the mistake.
fn near_keyword(word: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "select", "from", "where", "join", "group", "order", "having", "limit", "into", "values",
        "update", "delete", "insert", "union", "between", "then", "when", "else",
    ];
    if KEYWORDS.contains(&word) || starts_statement(word) || continues(word) {
        return false;
    }
    let near = |a: &[u8], b: &[u8]| {
        let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
        let same = short.iter().zip(long).take_while(|(a, b)| a == b).count();
        match long.len() - short.len() {
            0 => {
                short[same..].get(1..) == long[same..].get(1..)
                    || short.len() > same + 1
                        && short[same] == long[same + 1]
                        && short[same + 1] == long[same]
                        && short[same + 2..] == long[same + 2..]
            }
            1 => short[same..] == long[same + 1..],
            _ => false,
        }
    };
    KEYWORDS.iter().any(|k| near(word.as_bytes(), k.as_bytes()))
}

/// Calls whose output is no SQL: settings, logging and returned values.
fn silent(text: &str) -> bool {
    let text = text.trim();
    let path = text.split(['(', ' ']).next().unwrap_or_default();
    matches!(
        path,
        "config" | "return" | "log" | "print" | "debug" | "set_sql_header"
    ) || path.starts_with("exceptions.")
        || literal(text).is_some_and(|s| s.trim().is_empty())
}

/// What makes a whole statement of a part that a macro writes.
fn completion(content: &[u8]) -> &'static [&'static str] {
    let rest = &content[leading(content)..];
    let name = word(rest);
    let after = next_token(&rest[name.len()..]);
    let first = after_expressions(content);
    // `slect {{ x }}` is a damaged statement, not the start of an expression.
    if !name.is_empty() && near_keyword(&first) && after != "(" && after != "." {
        return &[];
    }
    match first.as_str() {
        "*" => &[],
        // `{{ query }} where a`
        "{" if matches!(
            clause_after(content).as_str(),
            "where" | "group" | "order" | "having" | "qualify" | "limit"
        ) =>
        {
            &["select", "1", "from"]
        }
        "" => &[],
        w if starts_statement(w) => &[],
        "where" | "join" | "left" | "right" | "inner" | "full" | "cross" | "group" | "order"
        | "having" | "qualify" | "limit" => &["select", "1", "from", "a"],
        "from" | "and" | "or" | "," | "union" | "except" | "intersect" => &["select", "1"],
        _ => &["select"],
    }
}

/// End a statement in the place of a tag.
fn terminate(out: &mut [u8], content: &Range<usize>, tag: Range<usize>) {
    let mut lexer = Lexer::default();
    lexer.run(out, content.start, content.end, |_| {});
    let combines = matches!(
        lexer.last.as_str(),
        "union" | "except" | "intersect" | "minus"
    ) || lexer.last == "all" && lexer.before == "union";
    let tokens: &[&str] = match lexer.last.as_str() {
        "" | ";" => return,
        // A macro may write no more than `INTERSECT`, or a list of
        // common table expressions.
        last if combines || lexer.with && last == ")" => &["select", "1", ";"],
        // At the end of the tag, which leaves room for what needs more.
        _ => {
            out[tag.end - 1] = b';';
            return;
        }
    };
    put(out, tag, tokens);
}

/// Which branches one reading of a file takes.
#[derive(Default)]
struct Plan {
    /// The branch to take in a block, by the tags that open them.
    forced: HashMap<usize, usize>,
    conditions: Conditions,
    /// Branches that an earlier reading took.
    seen: HashSet<usize>,
    /// Whether branches may follow each other in one reading.
    join: bool,
}

/// What a reading assumes about the conditions of the template.
#[derive(Default)]
struct Conditions {
    known: HashMap<String, bool>,
    /// `a == 'x'` makes `a == 'y'` false.
    values: HashMap<String, String>,
    /// What each assumption replaced. A macro forgets its own at its end, and
    /// a file can hold many of both, so they are taken back one by one.
    replaced: Vec<Replaced>,
}

enum Replaced {
    Known(String, Option<bool>),
    Value(String, Option<String>),
}

/// A condition without its negation, and whether it had one.
fn condition(statement: &str) -> Option<(String, bool)> {
    let text = statement.trim();
    let keyword = word(text.as_bytes());
    if !matches!(keyword, b"if" | b"elif") {
        return None;
    }
    let words: Vec<_> = text[keyword.len()..].split_whitespace().collect();
    // What holds for one item of a loop says nothing about the next block.
    if words.iter().any(|w| w.contains("loop.")) {
        return None;
    }
    let text = words.join(" ").replace('"', "'");
    if text.contains(" and ") || text.contains(" or ") {
        return Some((text, false));
    }
    let (mut text, mut negated) = (text.as_str(), false);
    while let Some(rest) = text.strip_prefix("not ") {
        (text, negated) = (rest, !negated);
    }
    for (inverse, plain) in [("!=", "=="), (" is not ", " is "), (" not in ", " in ")] {
        if let Some((left, right)) = text.split_once(inverse) {
            let text = format!("{}{plain}{}", left.trim_end(), right.trim_start());
            return Some((text, !negated));
        }
    }
    let equal = text.split_once("==");
    let text = equal.map_or_else(
        || text.to_owned(),
        |(a, b)| format!("{}=={}", a.trim(), b.trim()),
    );
    Some((text, negated))
}

// Only to make the steps of a copy count: one for each macro is quadratic.
#[cfg(test)]
impl Clone for Conditions {
    fn clone(&self) -> Self {
        work(self.known.len() + self.values.len());
        Self {
            known: self.known.clone(),
            values: self.values.clone(),
            replaced: Vec::new(),
        }
    }
}

impl Conditions {
    fn holds(&self, statement: &str) -> Option<bool> {
        let (text, negated) = condition(statement)?;
        let known = self.known.get(&text).copied().or_else(|| {
            let (left, right) = text.split_once("==")?;
            let value = self.values.get(left)?;
            (literal(right).is_some() && literal(value).is_some()).then(|| value == right)
        })?;
        Some(known != negated)
    }

    fn assume(&mut self, statement: &str, holds: bool) {
        let Some((text, negated)) = condition(statement) else {
            return;
        };
        let holds = holds != negated;
        if let Some((left, right)) = text.split_once("==").filter(|_| holds) {
            let old = self.values.insert(left.to_owned(), right.to_owned());
            self.replaced.push(Replaced::Value(left.to_owned(), old));
        }
        let old = self.known.insert(text.clone(), holds);
        self.replaced.push(Replaced::Known(text, old));
    }

    /// Forget all but the first `count` assumptions.
    fn forget(&mut self, count: usize) {
        work(self.replaced.len() - count);
        for replaced in self.replaced.drain(count..).rev() {
            match replaced {
                Replaced::Known(key, Some(old)) => {
                    self.known.insert(key, old);
                }
                Replaced::Known(key, None) => {
                    self.known.remove(&key);
                }
                Replaced::Value(key, Some(old)) => {
                    self.values.insert(key, old);
                }
                Replaced::Value(key, None) => {
                    self.values.remove(&key);
                }
            }
        }
    }
}

/// What a branch holds that a loop takes between two items.
#[derive(PartialEq)]
enum Separator {
    Fits,
    /// `, ,`
    Damaged,
    Text,
}

struct Projector<'a> {
    src: &'a str,
    tags: &'a [Tag],
    blocks: &'a HashMap<usize, Block>,
    plan: Plan,
    out: Vec<u8>,
    lexer: Lexer,
    /// Where the text ends that the current tag is in: a macro or the file.
    region: usize,
    /// Macros and tests, with the words that had no room in front of them.
    macros: Vec<(Range<usize>, &'static [&'static str])>,
    /// Parts of statements that the template stores for later.
    stored: Vec<(Range<usize>, Vec<u8>)>,
    entities: Vec<Entity>,
    /// `{{ }}` tags on which a decision was made before the last pass.
    settled: Vec<bool>,
    /// The tags of branches that this reading leaves out, and whether the
    /// text holds more than what separates the items of a loop.
    left: HashMap<usize, bool>,
    /// Whether branches follow each other in this reading.
    joined: bool,
    /// Separators that are wrong in themselves.
    damaged: Vec<usize>,
    deep: bool,
}

impl Projector<'_> {
    fn text(&self, i: usize) -> &str {
        self.src.get(self.tags[i].inner.clone()).unwrap_or_default()
    }

    fn keyword(&self, i: usize) -> &str {
        let text = self.text(i).trim_start();
        &text[..word(text.as_bytes()).len()]
    }

    /// Whether a statement can start at this offset.
    fn at_statement(&mut self, offset: usize) -> bool {
        let cursor = self.lexer.cursor.min(offset);
        self.lexer.run(&self.out, cursor, offset, |_| {});
        matches!(self.lexer.last.as_str(), "" | ";")
    }

    fn close(&self, i: usize) -> usize {
        self.tags.get(i).map_or(self.out.len(), |t| t.span.start)
    }

    /// Read the blocks among these tags.
    fn body(&mut self, tags: Range<usize>, depth: usize) {
        let mut i = tags.start;
        while i < tags.end {
            let blocks = self.blocks;
            let Some(block) = blocks.get(&i) else {
                i += 1;
                continue;
            };
            if depth >= DEPTH {
                self.deep = true;
                i += 1;
                continue;
            }
            match self.keyword(i) {
                "if" | "for" => self.branches(i, block, depth),
                "macro" | "test" | "data_test" | "materialization" | "snapshot" => {
                    self.definition(i, block, depth)
                }
                "call" | "set" => self.captured(i, block, depth),
                "docs" => self.erase(self.tags[i].span.end..self.close(block.end)),
                _ => self.body(i + 1..block.end, depth + 1),
            }
            i = block.end + usize::from(block.closed);
        }
    }

    /// Blank SQL. The template's own names keep their sites.
    fn erase(&mut self, span: Range<usize>) {
        blank(&mut self.out[span.clone()]);
        let from = self.tags.partition_point(|t| t.span.start < span.start);
        for (tag, settled) in self.tags.iter().zip(&mut self.settled).skip(from) {
            if tag.span.start >= span.end {
                break;
            }
            *settled = true;
        }
    }

    /// `{% set x %}` and `{% call f() %}` hand their text to a variable or a
    /// macro. A whole statement stays one. A part is read on its own.
    fn captured(&mut self, open: usize, block: &Block, depth: usize) {
        let free = self.at_statement(self.tags[open].span.start);
        self.body(open + 1..block.end, depth + 1);
        let content = self.tags[open].span.end..self.close(block.end);
        let (first, _) = significant(&self.out[content.clone()]);
        if free && starts_statement(&first) {
            if block.closed {
                terminate(&mut self.out, &content, self.tags[block.end].span.clone());
            }
        } else if !first.is_empty() {
            self.stored
                .push((content.clone(), self.out[content.clone()].to_vec()));
            self.erase(content);
        }
    }

    /// A loop body is read once. Branches that continue one list, or that are
    /// statements of their own, are read together. Otherwise this reading
    /// takes one of them and another reading the next.
    fn branches(&mut self, open: usize, block: &Block, depth: usize) {
        let ends: Vec<_> = block
            .branches
            .iter()
            .skip(1)
            .copied()
            .chain([block.end])
            .collect();
        let spans: Vec<_> = block.branches.iter().copied().zip(ends).collect();
        // Text that only separates the items of a loop has no place in a
        // single pass. Anything more is worth a reading of its own.
        let forced = self.plan.forced.get(&open).copied();
        let text = |p: &Self, (at, end): (usize, usize)| p.tags[at].span.end..p.close(end);
        let separator = |p: &Self, branch: (usize, usize)| {
            if !separates(p.text(branch.0)) {
                return Separator::Text;
            }
            let (mut words, mut lexer) = (Vec::new(), Lexer::default());
            let span = text(p, branch);
            lexer.run(&p.out, span.start, span.end, |w| words.push(w.to_owned()));
            let words = words.join(" ");
            match words.as_str() {
                "," | ";" | "and" | "or" | "union" | "union all" | "union distinct"
                | "intersect" | "except" | "| |" | "+" | "-" | "*" | "|" | "." | "/" => {
                    Separator::Fits
                }
                w if w.split(' ').all(|w| {
                    matches!(w, "," | ";" | "and" | "or" | "union" | "all" | "distinct")
                }) =>
                {
                    Separator::Damaged
                }
                // `|| '|' ||`
                w if w.split(' ').all(|w| {
                    w.len() == 1
                        && w.bytes()
                            .all(|c| c.is_ascii_punctuation() && !b"(){}".contains(&c))
                }) =>
                {
                    Separator::Fits
                }
                _ => Separator::Text,
            }
        };
        if block.branches.len() > 1 && forced.is_none() && self.plan.join {
            if let Some(tokens) = self.together(open, &spans) {
                for (branch, token) in spans.iter().zip(tokens) {
                    let (at, end) = *branch;
                    if let Some(token) = token {
                        put(&mut self.out, self.tags[at].span.clone(), &[token]);
                    }
                    self.body(at + 1..end, depth + 1);
                }
                self.joined = true;
                return;
            }
        }
        let holds = |p: &Self, at: usize| p.plan.conditions.holds(p.text(at));
        let pending = |p: &Self, (at, end): (usize, usize)| {
            let of = |i: usize| !p.plan.seen.contains(&i);
            of(at)
                || (at + 1..end)
                    .filter_map(|i| p.blocks.get(&i))
                    .any(|b| b.branches.iter().any(|i| of(*i)))
        };
        let mut candidates = Vec::new();
        for branch in &spans {
            match holds(self, branch.0) {
                Some(true) => {
                    candidates.push(*branch);
                    break;
                }
                Some(false) => {}
                None if separates(self.text(branch.0)) => {}
                None => candidates.push(*branch),
            }
        }
        let has_text = |p: &Self, branch| !next_token(&p.out[text(p, branch)]).is_empty();
        let chosen = match forced {
            Some(at) => spans.iter().find(|b| b.0 == at),
            None => candidates
                .iter()
                .find(|b| has_text(self, **b) && pending(self, **b))
                .or_else(|| candidates.iter().find(|b| has_text(self, **b)))
                .or(candidates.first()),
        }
        .copied();
        for branch in spans {
            if Some(branch) == chosen {
                let text = self.text(branch.0).to_owned();
                self.plan.conditions.assume(&text, true);
                self.body(branch.0 + 1..branch.1, depth + 1);
                continue;
            }
            if has_text(self, branch) {
                let separator = separator(self, branch);
                if separator == Separator::Damaged {
                    self.damaged.push(text(self, branch).start);
                }
                let more = separator == Separator::Text;
                self.left.insert(branch.0, more);
                for i in branch.0 + 1..branch.1 {
                    for inner in self.blocks.get(&i).into_iter().flat_map(|b| &b.branches) {
                        self.left.insert(*inner, more);
                    }
                }
            }
            if chosen.is_none_or(|c| branch.0 < c.0) {
                let text = self.text(branch.0).to_owned();
                self.plan.conditions.assume(&text, false);
            }
            self.erase(text(self, branch));
        }
    }

    /// What to put in the place of each branch's tag when all of them can
    /// follow each other.
    fn together(
        &mut self,
        open: usize,
        spans: &[(usize, usize)],
    ) -> Option<Vec<Option<&'static str>>> {
        let free = self.at_statement(self.tags[open].span.start);
        let mut out = Vec::new();
        let mut kept: Option<(String, u8)> = None;
        // Whether the text after the block can follow a whole statement.
        let mut ends = None;
        for (at, end) in spans {
            if separates(self.text(*at)) {
                return None;
            }
            let content = self.tags[*at].span.end..self.close(*end);
            let token = significant(&self.out[content]);
            if token.0.is_empty() {
                out.push(None);
                continue;
            }
            let Some((start, stop)) = &kept else {
                kept = Some(token);
                out.push(None);
                continue;
            };
            let (first, last) = &token;
            let conjunction = |w: &str| {
                matches!(
                    w,
                    "and" | "or" | "join" | "left" | "right" | "inner" | "full" | "cross" | "when"
                )
            };
            let statements = free && starts_statement(first) && starts_statement(start);
            let list = first == "," && start == "," && *last != b','
                || *last == b',' && *stop == b',' && first != ","
                || conjunction(first)
                    && conjunction(start)
                    && (first == "when") == (start == "when");
            out.push(match stop {
                b';' if statements => None,
                _ if statements => Some(";"),
                _ if list => None,
                _ => return None,
            });
            if statements {
                // Nothing may continue the last one.
                let last = spans.last()?.1;
                let ends = *ends.get_or_insert_with(|| {
                    let after = self.tags.get(last).map_or(0, |t| t.span.end);
                    let rest = self.out.get(after..self.region).unwrap_or_default();
                    let next = next_token(rest);
                    after == 0 || matches!(next.as_str(), "" | ";") || starts_statement(&next)
                });
                if !ends {
                    return None;
                }
            }
            kept = Some((start.clone(), token.1));
        }
        Some(out)
    }

    fn definition(&mut self, open: usize, block: &Block, depth: usize) {
        let keyword = self.keyword(open).to_owned();
        self.lexer.last.clear();
        let close = self.close(block.end);
        let outer = std::mem::replace(&mut self.region, close);
        let assumed = self.plan.conditions.replaced.len();
        self.body(open + 1..block.end, depth + 1);
        self.plan.conditions.forget(assumed);
        self.region = outer;
        let content = self.tags[open].span.end..self.close(block.end);
        let end = match self.tags.get(block.end) {
            Some(tag) if block.closed => tag.span.end,
            _ => content.end,
        };
        let span = self.tags[open].span.start..end;
        if let Some((kind, name)) = definition(self.text(open)) {
            self.entities.push(entity(
                self.src.as_bytes(),
                span.start,
                span.end,
                kind,
                name,
            ));
        }
        if keyword != "snapshot" {
            // A test is a whole query, unless a macro writes all of it.
            let whole = keyword != "macro" && keyword != "materialization" && {
                let mut text = self.out[content.clone()].to_vec();
                for tag in &self.tags[open..block.end.min(self.tags.len())] {
                    if tag.span.start >= content.start {
                        blank(
                            &mut text[tag.span.start - content.start..tag.span.end - content.start],
                        );
                    }
                }
                !next_token(&text).is_empty()
            };
            let prefix = if whole {
                &[]
            } else {
                completion(&self.out[content.clone()])
            };
            let fits =
                prefix.is_empty() || put(&mut self.out, self.tags[open].span.clone(), prefix);
            self.macros.push((span, if fits { &[] } else { prefix }));
        }
        if block.closed {
            terminate(&mut self.out, &content, self.tags[block.end].span.clone());
        }
        self.lexer.last.clear();
    }

    /// Fill the tags that are still to be read.
    fn finish(&mut self) {
        self.lexer = Lexer::default();
        for i in 0..self.tags.len() {
            if !self.settled[i] {
                self.fill(i);
            }
        }
    }

    // ------------------------------------------------------ expressions

    /// Put something in the place of `{{ }}` that the grammar accepts there.
    fn fill(&mut self, i: usize) {
        let tag = &self.tags[i];
        let span = tag.span.clone();
        let cursor = self.lexer.cursor.min(span.start);
        self.lexer.run(&self.out, cursor, span.start, |_| {});
        match self.lexer.state {
            State::Code => {}
            State::Quote(_) => {
                for c in &mut self.out[span.clone()] {
                    if !matches!(c, b'\n' | b'\r') {
                        *c = b'_';
                    }
                }
                self.lexer.cursor = span.end;
                return;
            }
            _ => {
                blank(&mut self.out[span]);
                return;
            }
        }
        let text = self.src.get(tag.inner.clone()).unwrap_or_default().trim();
        let left = span.start > 0 && word_byte(self.out[span.start - 1]);
        let after = self.out.get(span.end).copied().unwrap_or(0);
        let adjacent = self.out[span.end..].starts_with(b"{{");
        if left || word_byte(after) || adjacent {
            return self.part_of_name(span, left);
        }
        if tag.kind == TagKind::Expression {
            if let Some(names) = relation(text) {
                let names: Vec<_> = names.iter().map(|n| identifier(n)).collect();
                let whole = names.join(".");
                if put(&mut self.out, span.clone(), &[&whole])
                    || put(
                        &mut self.out,
                        span.clone(),
                        &[names.last().map_or("_", |n| n)],
                    )
                {
                    return;
                }
            }
            if let Some(content) = constant(text) {
                let content = content.trim();
                // `> {{ "=" if inclusive }}` leaves `>`.
                let compares = matches!(self.lexer.last.as_str(), "<" | ">" | "!");
                if content.is_empty() || content == "=" && compares {
                    blank(&mut self.out[span]);
                    return;
                }
                if put(&mut self.out, span.clone(), &[content]) {
                    return;
                }
            }
        }
        let tokens = self.stand_in(span.end);
        // `as {{ x }}` is too short for a query, but blanks may follow.
        let free = self.out[span.end..]
            .iter()
            .take_while(|c| c.is_ascii_whitespace())
            .count();
        let wide = span.start..span.end + free.saturating_sub(1).min(16);
        if tokens == ["_"] {
            let listed = matches!(self.lexer.last.as_str(), "select" | "distinct" | ",")
                && self.lexer.clause != "from";
            let rest = &self.out[span.end..];
            let next = next_token(rest);
            let called = || {
                let rest = &rest[leading(rest)..];
                let name = word(rest).len();
                name > 0 && next_token(&rest[name..]) == "(" && !continues(&next)
            };
            let another = next.starts_with(|c: char| c.is_ascii_digit()) || called();
            self.part_of_name(span.clone(), true);
            // `select {{ star() }} 1 as n`: the macro writes the comma.
            if listed && another {
                self.out[span.end - 1] = b',';
            }
            return;
        }
        if !put(&mut self.out, span.clone(), tokens) && !put(&mut self.out, wide, tokens) {
            if tokens.first() == Some(&"select") {
                put(&mut self.out, span, &["_"]);
            } else if self.lexer.with && self.lexer.last == "," {
                // No room for a common table expression. Drop its comma.
                let before = self.out[..span.start].trim_ascii_end().len();
                if let Some(comma) = self.out[..before].last_mut().filter(|c| **c == b',') {
                    *comma = b' ';
                }
            }
        }
    }

    /// Fill the whole line, so the text before or after joins the same name.
    fn part_of_name(&mut self, span: Range<usize>, left: bool) {
        let text = &mut self.out[span];
        let line = |c: &u8| matches!(c, b'\n' | b'\r');
        let (first, last) = (
            text.iter().position(line).unwrap_or(text.len()),
            text.iter().rposition(line).map_or(0, |n| n + 1),
        );
        blank(text);
        let side = if left {
            &mut text[..first]
        } else {
            &mut text[last..]
        };
        side.fill(b'_');
    }

    /// How many tags follow each other from here, up to two.
    fn following(&self, end: usize) -> usize {
        let start = end + leading(&self.out[end..]);
        if self.out.get(start) != Some(&b'{') {
            return 0;
        }
        let i = self.tags.partition_point(|t| t.span.start < start);
        let tag = self.tags.get(i).filter(|t| t.span.start == start);
        1 + usize::from(tag.is_some_and(|t| next_token(&self.out[t.span.end..]) == "{"))
    }

    fn stand_in(&self, end: usize) -> &'static [&'static str] {
        const QUERY: &[&str] = &["select", "1"];
        const NAME: &[&str] = &["_"];
        let next = next_token(&self.out[end..]);
        let next = next.as_str();
        let last = self.lexer.last.as_str();
        let paren = self.lexer.parens.last().map(|p| p.0);
        let combines = |w: &str| matches!(w, "union" | "except" | "intersect" | "minus");
        // `select * fom {{ x }}`, `insert ito {{ x }}`. Leave the grammar an
        // operand, so that it sees what is wrong.
        let plain = last.bytes().all(word_byte) && !last.is_empty() && !continues(last);
        if plain
            && (near_keyword(last)
                || self.lexer.before == "insert" && !matches!(last, "overwrite" | "into" | "or"))
        {
            return NAME;
        }
        let object = [
            "table",
            "view",
            "temporary",
            "temp",
            "transient",
            "index",
            "schema",
            "or",
        ];
        match last {
            // `drop {{ relation.type }} if exists`, `alter {{ type }} {{ name }}`.
            "alter" if !matches!(self.lexer.before.as_str(), "" | ";") => NAME,
            // `select a {{ f() }} as b` lacks a comma.
            _ if plain && next == "as" && self.lexer.clause == "select" && last != "end" => NAME,
            // `create view {{ x }} as {{ sql }}`
            "as" if self.lexer.creates && self.lexer.parens.is_empty() && next != "(" => QUERY,
            "on" if self.lexer.before == "comment" => &["table"],
            "is" if self.lexer.statement == "comment" => &["'1'"],
            "drop" | "alter" if !object.contains(&next) => match self.following(end) {
                0 if next != "if" => NAME,
                0 | 1 => &["table"],
                _ => &[],
            },
            "create" | "replace" | "drop" | "alter" => &[],
            ")" if self.lexer.with => match next {
                "," | "{" => &[],
                w if starts_statement(w) => &[],
                _ => QUERY,
            },
            "," if self.lexer.with && matches!(next, "," | "select") => {
                &["_", "as", "(", "select", "1", ")"]
            }
            "" | ";" => match next {
                "," => &["with", "_", "as", "(", "select", "1", ")"],
                ";" => QUERY,
                w if combines(w) => QUERY,
                _ => &[],
            },
            "with" if next != "as" => &["_", "as", "(", "select", "1", ")"],
            "(" if paren == Some(Paren::Query) && (matches!(next, ")" | "{") || combines(next)) => {
                QUERY
            }
            // `over ({{ partition }} order by a)`
            "(" if self.lexer.before == "over" => &[],
            w if combines(w) => QUERY,
            "all" | "distinct" if combines(&self.lexer.before) => QUERY,
            "(" | "," if paren == Some(Paren::Size) => &["1"],
            "limit" | "offset" | "top" | "fetch" => &["1"],
            "interval" => &["'1'"],
            "in" | "values" => &["(", "1", ")"],
            "case" if matches!(next, "end" | "else") => &["when", "1", "then", "1"],
            "(" | "," | "=" | "<" | ">" | "+" | "-" | "*" | "/" | "%" | "|" | "." | ":" | "["
                if last != "*" || !matches!(next, "from" | ",") =>
            {
                NAME
            }
            w if expects_operand(w) => NAME,
            _ if paren == Some(Paren::Columns) && matches!(next, "," | ")") => &["int"],
            _ if next == "select" && last != ")" => &["union"],
            _ if (matches!(
                self.lexer.clause.as_str(),
                "where" | "and" | "or" | "on" | "having" | "when" | "not" | "qualify"
            ) || self.lexer.clause == "select" && paren == Some(Paren::Other))
                && (next == "'" || word_byte(next.bytes().next().unwrap_or(0)))
                && !continues(next)
                && !starts_statement(next) =>
            {
                &["="]
            }
            _ => &[],
        }
    }
}

/// The first token, or the first after `{{ }}` tags when it is the start of a
/// statement. Such tags hold a header or settings.
fn after_expressions(text: &[u8]) -> String {
    let after = clause_after(text);
    if starts_statement(&after) {
        return after;
    }
    next_token(text)
}

/// The first statement that follows `{{ }}` tags at the start, or else what
/// follows the last of them.
fn clause_after(text: &[u8]) -> String {
    let (mut from, mut first) = (0, next_token(text));
    let mut endings = jinja::Endings::new(text);
    while next_token(&text[from..]) == "{" {
        let Some(at) = text[from..].windows(2).position(|w| w == b"{{") else {
            break;
        };
        let Some(tag) = endings.tag(from + at + 2, b"}}") else {
            break;
        };
        from = tag.end;
        first = next_token(&text[from..]);
        if starts_statement(&first) {
            break;
        }
    }
    first
}

/// The length of the white space and comments at the start.
fn leading(text: &[u8]) -> usize {
    let mut i = 0;
    while i < text.len() {
        if text[i].is_ascii_whitespace() {
            i += 1;
        } else if text[i..].starts_with(b"--") {
            i += text[i..]
                .iter()
                .position(|c| *c == b'\n')
                .unwrap_or(text.len() - i);
        } else if text[i..].starts_with(b"/*") {
            let end = text[i..].windows(2).position(|w| w == b"*/");
            i = end.map_or(text.len(), |n| i + n + 2);
        } else {
            break;
        }
    }
    work(i);
    i.min(text.len())
}

fn next_token(text: &[u8]) -> String {
    let i = leading(text);
    match text.get(i) {
        Some(c) if word_byte(*c) => String::from_utf8_lossy(word(&text[i..])).to_ascii_lowercase(),
        Some(b'"' | b'\'' | b'`') => "'".into(),
        Some(c) => char::from(*c).to_string(),
        None => String::new(),
    }
}

/// The parts of the name when the whole expression is a relation.
fn relation(text: &str) -> Option<Vec<String>> {
    if text == "this" {
        return Some(vec!["this".into()]);
    }
    let call = calls_in(text).into_iter().next().filter(|c| c.at == 0)?;
    let rest = text[call.end..].trim_start();
    if !rest.is_empty() && !rest.starts_with(".include(") && !rest.starts_with('|') {
        return None;
    }
    match call.target()? {
        Target::Ref { name, .. } | Target::Function { name, .. } => Some(vec![name]),
        Target::Source { source, table } => Some(vec![source, table]),
        _ => None,
    }
}

/// What a string expression writes, as in `{{ "," if not loop.last }}`.
fn constant(text: &str) -> Option<&str> {
    if let Some(all) = literal(text) {
        return Some(all);
    }
    if text.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        return Some(text);
    }
    if !text.starts_with(['"', '\'']) {
        return None;
    }
    let end = string_end(text.as_bytes(), 0)?;
    let condition = text[end..].trim_start().strip_prefix("if ")?;
    let (condition, other) = match condition.split_once(" else ") {
        Some((condition, other)) => (condition, literal(other.trim())?),
        None => (condition, ""),
    };
    Some(if separates(condition) {
        other
    } else {
        &text[1..end - 1]
    })
}

/// Turn a template into plain SQL. None for a file that holds no tags, unless
/// it lies in a dbt project and is a model or function there.
///
/// The dialect decides only whether a macro's text can stay in `masked`.
pub(super) fn project(
    path: &str,
    src: &str,
    dbt_project: bool,
    dialect: SqlDialect,
) -> Option<Projection> {
    let jinja::Template { tags, mut damage } = read(src);
    let own = file_entity(path, src, &tags, dbt_project);
    if tags.is_empty() && own.is_none() && damage.is_empty() {
        return None;
    }
    let blocks = jinja::blocks(src, &tags, &mut damage);
    damage.extend(wrong_calls(src, &tags));
    let input = Input {
        src,
        tags: &tags,
        blocks: &blocks,
        dialect,
    };
    // Reading branches together is a guess. Without it each gets its own
    // reading, so keep the better of the two.
    let mut read = input.readings(true);
    if read.joined && !read.problems.is_empty() {
        let apart = input.readings(false);
        if apart.problems.len() < read.problems.len() {
            read = apart;
        }
    }
    let Readings {
        masked,
        mut others,
        mut entities,
        problems,
        ..
    } = read;
    let mut masked = masked;
    damage.extend(problems.into_iter().filter(|p| p.0 != REST));
    // The file of a function holds only its body, often a single expression.
    if let Some(own) = own.filter(|_| entities.is_empty()) {
        if own.kind == "function" && !accepted(&masked, dialect) {
            let select = b"select ";
            let text = [select.as_slice(), &masked].concat();
            if accepted(&text, dialect) {
                blank(&mut masked);
                others.push(Other {
                    text,
                    lead: select.len(),
                    start: 0,
                    fragment: false,
                });
            }
        }
        entities.push(own);
    }
    // The text in a raw block is the author's.
    let written = tags.iter().filter(|t| t.kind != TagKind::Raw);
    let generated: Vec<_> = written.map(|t| t.span.clone()).collect();
    for other in others.iter().filter(|o| !o.fragment && o.lead == 0) {
        declared(path, other, &generated, &mut entities);
    }
    damage.sort();
    damage.dedup();
    report(&mut masked, &damage, dialect);
    Some(Projection {
        masked,
        others,
        #[cfg(test)]
        sites: sites_of(src, &tags),
        entities,
        problems: damage,
        generated,
    })
}

/// Calls that dbt refuses, whatever the project holds.
fn wrong_calls(src: &str, tags: &[Tag]) -> Vec<jinja::Damage> {
    let mut out = Vec::new();
    for tag in tags {
        let text = src.get(tag.inner.clone()).unwrap_or_default();
        if !matches!(tag.kind, TagKind::Expression | TagKind::Statement)
            || definition(text).is_some()
        {
            continue;
        }
        for call in calls_in(text) {
            let least = match call.path.strip_prefix("builtins.").unwrap_or(call.path) {
                "ref" | "function" => 1,
                "source" => 2,
                "config" | "adapter.dispatch" if call.unread => 0,
                _ => continue,
            };
            if call.unread {
                let problem = format!("arguments of {} nested too deep", call.path);
                out.push((tag.span.start, problem));
                continue;
            }
            let plain = call.arguments.iter().filter(|a| a.key.is_none());
            let names: Vec<_> = plain.map(|a| a.text).collect();
            // `ref(*args)`, and `ref('a' 'b')`, which Jinja joins.
            let spread = names.iter().any(|n| n.starts_with('*'));
            let adjacent = names.iter().any(|name| {
                let end = string_end(name.as_bytes(), 0).filter(|_| name.starts_with(['\'', '"']));
                end.is_some_and(|end| name[end..].trim_start().starts_with(['\'', '"']))
            });
            if adjacent || !spread && !(least..=2).contains(&names.len()) {
                let problem = format!("wrong arguments of {}", call.path);
                out.push((tag.span.start, problem));
            }
        }
    }
    out
}

/// Make the grammar report each problem. A dialect can blank a statement that
/// the grammar lacks and the mark with it, so then try around that statement.
fn report(masked: &mut [u8], damage: &[jinja::Damage], dialect: SqlDialect) {
    for (at, _) in damage.iter().take(FAILURES) {
        mark(masked, *at);
    }
    let Some((at, _)) = damage.first() else {
        return;
    };
    let ends = |text: &[u8]| text.iter().position(|c| *c == b';').map(|i| i + 1);
    let places = [
        masked.get(*at..).and_then(ends).map(|i| at + i),
        Some(0),
        masked.iter().rposition(|c| *c == b' '),
    ];
    for place in places.into_iter().flatten() {
        if super::prepare(masked, dialect).masked.contains(&MARK) {
            return;
        }
        mark(masked, place);
    }
}

/// Put a byte that no grammar reads into the first blank from `at` on that is
/// neither in a string nor in a comment. The error that the file reports quotes
/// the source there.
fn mark(masked: &mut [u8], at: usize) {
    let mut lexer = Lexer::default();
    lexer.run(masked, 0, at, |_| {});
    let blank = (at..masked.len()).find(|&i| {
        let found = lexer.state == State::Code && masked[i] == b' ';
        lexer.run(masked, i, i + 1, |_| {});
        found
    });
    let place = blank.or_else(|| masked.iter().position(|c| *c == b' '));
    if let Some(c) = masked.get_mut(place.unwrap_or(at)) {
        *c = MARK;
    }
}

/// How many problems of one file are reported.
const FAILURES: usize = 8;
/// The position of a problem that the reader of `masked` reports itself.
const REST: usize = usize::MAX;

/// Add what a text declares and `entities` lacks. A name that the template
/// writes is no name: its symbol would take the calls of the macro around it.
fn declared(path: &str, other: &Other, generated: &[Range<usize>], entities: &mut Vec<Entity>) {
    static CREATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bcreate\b"));
    let text = &other.text[..];
    let plain = std::str::from_utf8(text).is_ok_and(|t| !has_tags(t));
    if !plain || !CREATE.is_match(text) {
        return;
    }
    let key = |e: &Entity| (e.kind.clone(), e.name.clone());
    let mut known: HashSet<_> = entities.iter().map(key).collect();
    for entity in crate::syntax::parse(path, "SQL", text).entities {
        let span = entity.source_start_byte..entity.source_end_byte;
        if !invented(text, other.start, span, &entity.name, generated) && known.insert(key(&entity))
        {
            entities.push(entity);
        }
    }
}

/// Whether the template wrote part of the name of what a reader declared. The
/// linker's pass takes such symbols back as well, but change analysis reads one
/// file without it.
pub(super) fn invented_entity(template: &Template, e: &Entity) -> bool {
    let span = e.source_start_byte..e.source_end_byte;
    invented(&template.masked, 0, span, &e.name, &template.generated)
}

/// Whether the mask wrote part of the name of what is declared in `span`.
/// `text` starts at `start` in the source.
fn invented(
    text: &[u8],
    start: usize,
    span: Range<usize>,
    name: &str,
    generated: &[Range<usize>],
) -> bool {
    let name = name.rsplit('.').next().unwrap_or(name).as_bytes();
    if name.iter().all(|c| *c == b'_') {
        return true;
    }
    let edge = |c: Option<&u8>| !c.is_some_and(|c| word_byte(*c));
    // Not every name is written in the text. Past the declaration it would be
    // another one.
    let end = span.end.min(text.len());
    let at = (span.start..end).find(|&i| {
        text[i..].starts_with(name)
            && edge(i.checked_sub(1).and_then(|i| text.get(i)))
            && edge(text.get(i + name.len()))
    });
    work(at.unwrap_or(end).saturating_sub(span.start));
    at.is_some_and(|at| {
        let i = generated.partition_point(|g| g.end <= start + at);
        let written = generated.get(i);
        written.is_some_and(|g| g.start < start + at + name.len())
    })
}

struct Input<'a> {
    src: &'a str,
    tags: &'a [Tag],
    blocks: &'a HashMap<usize, Block>,
    dialect: SqlDialect,
}

struct Readings {
    masked: Vec<u8>,
    others: Vec<Other>,
    entities: Vec<Entity>,
    problems: Vec<jinja::Damage>,
    joined: bool,
}

/// What the readings of a file take out of it to read on its own.
struct Parts {
    /// Texts that were read, and those that no rule reads, both with the
    /// offsets of the source.
    stored: Vec<u8>,
    rejected: Vec<u8>,
    /// What the grammar said about a text.
    known: HashMap<Vec<u8>, bool>,
    /// The texts in `Readings::others` that have words in front.
    led: HashSet<(usize, Vec<u8>)>,
}

impl Input<'_> {
    fn projector(&self, plan: Plan) -> Projector<'_> {
        let mut p = Projector {
            src: self.src,
            tags: self.tags,
            blocks: self.blocks,
            plan,
            out: self.src.as_bytes().to_vec(),
            lexer: Lexer::default(),
            region: self.src.len(),
            macros: Vec::new(),
            stored: Vec::new(),
            entities: Vec::new(),
            settled: vec![false; self.tags.len()],
            left: HashMap::new(),
            joined: false,
            damaged: Vec::new(),
            deep: false,
        };
        for (i, tag) in self.tags.iter().enumerate() {
            let gone = match tag.kind {
                TagKind::Statement | TagKind::Comment => true,
                TagKind::Expression => silent(p.text(i)),
                TagKind::Raw => false,
            };
            if gone {
                blank(&mut p.out[tag.span.clone()]);
                p.settled[i] = true;
            }
        }
        p
    }

    /// Read the file until every branch was part of one reading.
    fn readings(&self, join: bool) -> Readings {
        let mut out = Readings {
            masked: Vec::new(),
            others: Vec::new(),
            entities: Vec::new(),
            problems: Vec::new(),
            joined: false,
        };
        let mut seen: HashSet<usize> = HashSet::new();
        let mut open: std::collections::BTreeSet<usize> = Default::default();
        let mut parts = Parts {
            stored: self.empty(),
            rejected: self.empty(),
            known: HashMap::new(),
            led: HashSet::new(),
        };
        let mut target = None;
        for pass in 0..READINGS {
            let mut plan = Plan {
                seen: std::mem::take(&mut seen),
                join,
                ..Plan::default()
            };
            if let Some(branch) = target {
                self.force(branch, &mut plan);
            }
            let mut p = self.projector(plan);
            p.body(0..self.tags.len(), 0);
            p.finish();
            if p.deep && pass == 0 {
                out.problems
                    .push((0, "template blocks nested too deep".into()));
            }
            out.joined |= p.joined;
            out.problems
                .extend(p.damaged.drain(..).map(|at| (at, UNREAD.to_owned())));
            for (region, text) in std::mem::take(&mut p.stored) {
                self.stored(&region, text, &mut parts, &mut out);
            }
            for (region, prefix) in std::mem::take(&mut p.macros) {
                let text = p.out[region.clone()].to_vec();
                if text.trim_ascii().is_empty() {
                    continue;
                }
                if !prefix.is_empty() {
                    blank(&mut p.out[region.clone()]);
                    self.led(region.start, &text, prefix, &mut parts, &mut out);
                    continue;
                }
                let fine = *parts
                    .known
                    .entry(text.clone())
                    .or_insert_with(|| accepted(&text, self.dialect));
                if !fine {
                    blank(&mut p.out[region.clone()]);
                    parts.rejected[region.clone()].copy_from_slice(&text);
                    if !clause(&text, self.dialect) {
                        out.problems.push((region.start, UNREAD.into()));
                    }
                }
            }
            // The caller parses `masked` and reports what is wrong with it.
            if (pass > 0 || p.joined) && !accepted(&p.out, self.dialect) {
                let at = target.map_or(REST, |t: usize| self.tags[t].span.start);
                out.problems.push((at, BRANCH.into()));
            }
            // What this reading left out, and no other took.
            seen = std::mem::take(&mut p.plan.seen);
            for block in self.blocks.values() {
                for branch in &block.branches {
                    match p.left.get(branch) {
                        None => {
                            seen.insert(*branch);
                            open.remove(branch);
                        }
                        Some(more) if *more && !seen.contains(branch) => {
                            open.insert(*branch);
                        }
                        _ => {}
                    }
                }
            }
            if pass == 0 {
                out.masked = p.out;
                out.entities = p.entities;
            } else {
                out.others.push(Other {
                    text: p.out,
                    lead: 0,
                    start: 0,
                    fragment: false,
                });
            }
            // A branch that stays open although it was the target is in a
            // place that no reading reaches.
            if let Some(tried) = target.filter(|t| open.remove(t)) {
                out.problems
                    .push((self.tags[tried].span.start, UNREAD.into()));
                seen.insert(tried);
            }
            target = open.first().copied();
            if target.is_none() {
                break;
            }
        }
        if let Some(left) = target {
            out.problems.push((
                self.tags[left].span.start,
                "too many branches, not all were read".into(),
            ));
        }
        for text in [parts.stored, parts.rejected] {
            if !text.trim_ascii().is_empty() {
                out.others.push(Other {
                    text,
                    lead: 0,
                    start: 0,
                    fragment: true,
                });
            }
        }
        out
    }

    /// The source with everything but line breaks blanked.
    fn empty(&self) -> Vec<u8> {
        let mut out = self.src.as_bytes().to_vec();
        blank(&mut out);
        out
    }

    /// Assume what leads to a branch.
    fn force(&self, branch: usize, plan: &mut Plan) {
        for (open, block) in self.blocks {
            let end = self
                .tags
                .get(block.end)
                .map_or(usize::MAX, |t| t.span.start);
            let at = self.tags[branch].span.start;
            if self.tags[*open].span.start > at || at >= end {
                continue;
            }
            let Some(taken) = block.branches.iter().rev().find(|b| **b <= branch) else {
                continue;
            };
            plan.forced.insert(*open, *taken);
            let text = |i: usize| self.src.get(self.tags[i].inner.clone()).unwrap_or_default();
            for earlier in block.branches.iter().take_while(|b| *b < taken) {
                plan.conditions.assume(text(*earlier), false);
            }
            plan.conditions.assume(text(*taken), true);
        }
    }

    /// Read a part of a statement on its own, completed in the place of the
    /// tags around it.
    fn stored(&self, region: &Range<usize>, text: Vec<u8>, parts: &mut Parts, out: &mut Readings) {
        let first = self.tags.partition_point(|t| t.span.end < region.start);
        let last = self.tags.partition_point(|t| t.span.start < region.end);
        let Some(open) = self.tags.get(first).filter(|_| first < last) else {
            return;
        };
        let end = self.tags.get(last).map_or(region.end, |t| t.span.end);
        let start = open.span.start;
        let inner: Vec<Tag> = self.tags[first + 1..last]
            .iter()
            .map(|t| Tag {
                kind: t.kind,
                span: t.span.start - start..t.span.end - start,
                inner: t.inner.start - start..t.inner.end - start,
            })
            .collect();
        let Some(src) = self.src.get(start..end) else {
            return;
        };
        let part = Input {
            src,
            tags: &inner,
            blocks: &HashMap::new(),
            dialect: self.dialect,
        };
        let mut p = part.projector(Plan::default());
        blank(&mut p.out);
        let content = region.start - start..region.end - start;
        p.out[content.clone()].copy_from_slice(&text);
        // A branch or a nested block that was left out is blank by now.
        for (i, tag) in inner.iter().enumerate() {
            p.settled[i] |= !p.out[tag.span.clone()].starts_with(b"{{");
        }
        let prefix = completion(&text);
        let fits = prefix.is_empty() || put(&mut p.out, 0..content.start, prefix);
        if last < self.tags.len() {
            let tag = self.tags[last].span.start - start..end - start;
            terminate(&mut p.out, &content, tag);
        }
        p.finish();
        let text = p.out;
        if !fits {
            return self.led(start, &text, prefix, parts, out);
        }
        let fine = *parts
            .known
            .entry(text.clone())
            .or_insert_with(|| accepted(&text, self.dialect));
        if fine {
            parts.stored[start..end].copy_from_slice(&text);
        } else {
            parts.rejected[start..end].copy_from_slice(&text);
            if !clause(&text, self.dialect) {
                out.problems.push((start, UNREAD.into()));
            }
        }
    }

    /// Read a part whose tag has no room for the words that complete it.
    fn led(
        &self,
        start: usize,
        text: &[u8],
        prefix: &[&str],
        parts: &mut Parts,
        out: &mut Readings,
    ) {
        let mut whole = prefix.join(" ").into_bytes();
        whole.push(b' ');
        let lead = whole.len();
        whole.extend_from_slice(text);
        if !parts.led.insert((start, whole.clone())) {
            return;
        }
        if !accepted(&whole, self.dialect) && !clause(&whole, self.dialect) {
            out.problems.push((start, UNREAD.into()));
        }
        out.others.push(Other {
            text: whole,
            lead,
            start,
            fragment: true,
        });
    }
}

const UNREAD: &str = "template text that is no SQL this reader knows";
const BRANCH: &str = "template branch with a syntax error";

/// Whether a text is only options of a CREATE statement, as `partition by a`.
/// They name no table, and no statement can be built around them.
fn clause(text: &[u8], dialect: SqlDialect) -> bool {
    let (mut words, mut lexer) = (Vec::new(), Lexer::default());
    lexer.run(text, 0, text.len(), |w| words.push(w.to_owned()));
    let words: Vec<_> = words
        .iter()
        .map(String::as_str)
        .skip_while(|w| *w == "select")
        .collect();
    let option = match words[..] {
        ["partition" | "cluster" | "clustered" | "distributed", "by", ..] => true,
        ["comment", "'", ..] => true,
        ["options" | "distkey" | "sortkey" | "tblproperties", "(", ..] => true,
        ["diststyle" | "location", ..] => true,
        ["using", _] | ["using", _, ";"] => true,
        _ => false,
    };
    let (mut depth, mut balanced) = (0usize, true);
    for w in &words {
        match *w {
            "(" => depth += 1,
            ")" => match depth.checked_sub(1) {
                Some(less) => depth = less,
                None => balanced = false,
            },
            _ => {}
        }
    }
    let end = words.iter().position(|w| *w == ";").unwrap_or(words.len());
    // What is between the parentheses, or after BY, is an expression.
    let inner = || {
        static OPTION: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)\b(?:partition|cluster|clustered|distributed)\s+by\b")
        });
        let Some(by) = OPTION.find(text) else {
            return true;
        };
        let select = b"select ".as_slice();
        accepted(&[select, &text[by.end()..]].concat(), dialect)
            && next_token(&text[..by.start()]) != "partition"
    };
    option
        && balanced
        && depth == 0
        && lexer.state == State::Code
        && end + 1 >= words.len()
        && inner()
        && !words
            .iter()
            .any(|w| matches!(*w, "from" | "join" | "into" | "select" | "update"))
}

/// The plain table names in what `masked` leaves out: other branches, stored
/// text and rejected text. `tables::references` reads `masked` itself.
fn elsewhere(f: &File, mut visit: impl FnMut(tables::Site)) -> Option<()> {
    let src = std::str::from_utf8(&f.content).ok()?;
    let function = f.symbols.iter().any(|s| s.signature.starts_with(FUNCTION));
    // Only blocks have text that one reading leaves out.
    if !function && !src.contains("{%") {
        return None;
    }
    let detected = f.sql();
    let Projection {
        others, generated, ..
    } = project(&f.path, src, function, detected.dialect)?;
    let defined = common_tables(src);
    let routines = f
        .symbols
        .iter()
        .filter(|s| s.kind == "function" && !template_block(&s.signature));
    let routines: Vec<_> = routines
        .map(|s| Symbol {
            kind: s.kind.clone(),
            source_start_byte: s.source_start_byte,
            source_end_byte: s.source_end_byte,
            ..Default::default()
        })
        .collect();
    let breaks: Vec<_> = (0..src.len()).filter(|i| f.content[*i] == b'\n').collect();
    let mut seen = HashSet::new();
    for other in others {
        let lines = breaks.partition_point(|at| *at < other.start);
        let whole = other.lead == 0 && other.start == 0;
        let file = File {
            path: f.path.clone(),
            language: f.language.clone(),
            content: other.text,
            sql: detected.into(),
            symbols: if whole { routines.clone() } else { Vec::new() },
            ..Default::default()
        };
        // A timeout is the same as for `masked`, which reports it.
        let _ = tables::references(&file, |mut site| {
            site.offset = site.offset.saturating_sub(other.lead) + other.start;
            site.line += lines;
            let i = generated.partition_point(|g| g.end <= site.offset);
            let size = site.table.iter().map(|p| p.len() + 1).sum::<usize>();
            let written = generated
                .get(i)
                .is_some_and(|g| g.start + 1 < site.offset + size);
            let local = other.fragment && matches!(&site.table[..], [one] if defined.contains(one));
            if !written && !local && seen.insert(site.offset) {
                visit(site);
            }
        });
    }
    Some(())
}

/// Names that a WITH anywhere in the text defines.
fn common_tables(src: &str) -> HashSet<String> {
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(\w+)\s+as\s+(?:(?:not\s+)?materialized\s+)?\("));
    NAME.captures_iter(src.as_bytes())
        .filter_map(|c| c.get(1))
        .map(|m| String::from_utf8_lossy(m.as_bytes()).to_ascii_lowercase())
        .collect()
}

/// Whether the grammar reads a text with the rules of a dialect. This is the
/// question that `project` asks.
fn accepted(sql: &[u8], dialect: SqlDialect) -> bool {
    let p = super::prepare(sql, dialect);
    p.invalid_hint.is_none() && (p.tree.is_some() || clean_tree(&p.masked).is_some())
}

/// Whether the template wrote part of a declared name. The grammar reads names
/// from the source, so such a symbol would be called `{{ this }}`.
pub(super) fn generated_name(name: &str) -> bool {
    name.contains("{{")
}

// -------------------------------------------------------------- linking

fn directories(path: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(path);
    std::iter::from_fn(move || {
        rest = rest?.rsplit_once('/').map(|p| p.0).or(match rest {
            Some("") => None,
            _ => Some(""),
        });
        rest
    })
}

fn project_file(path: &str) -> Option<&str> {
    let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
    matches!(name, "dbt_project.yml" | "dbt_project.yaml").then_some(directory)
}

/// Declare the models and functions that only their place in a dbt project
/// makes recognizable, as a query without a single tag. Extraction reads one
/// file at a time, so this runs once all of them are known. It also takes
/// back what a cached file got from a project that is gone.
pub(crate) fn declare_models(inv: &mut Inventory) {
    let projects: HashSet<String> = inv
        .files
        .iter()
        .filter_map(|f| project_file(&f.path).map(str::to_owned))
        .collect();
    for f in &mut inv.files {
        if f.skip || f.language != "SQL" {
            continue;
        }
        let Ok(src) = std::str::from_utf8(&f.content) else {
            continue;
        };
        // A dialect's own reader names an object by what the mask left there.
        let plain = |s: &Symbol| !template_block(&s.signature) && !s.signature.starts_with(MODEL);
        if f.symbols.iter().any(plain) {
            if let Some(p) = project(&f.path, src, false, f.sql().dialect) {
                f.symbols.retain(|s| {
                    let span = s.source_start_byte..s.source_end_byte;
                    !plain(s) || !invented(&p.masked, 0, span, &s.name, &p.generated)
                });
            }
        }
        let inside = f.surroundings.as_ref().is_some_and(|s| s.dbt)
            || directories(&f.path).any(|d| projects.contains(d));
        let own = |s: &Symbol| s.signature.starts_with(MODEL) || s.signature.starts_with(FUNCTION);
        let declared = f.symbols.iter().any(own);
        if inside == declared {
            continue;
        }
        let alone = file_entity(&f.path, src, &tags(src), false).is_some();
        if !inside && declared && !alone {
            f.symbols.retain(|s| !own(s));
        }
        if !inside || declared || alone {
            continue;
        }
        let dialect = f.sql().dialect;
        let Some(p) = project(&f.path, src, true, dialect) else {
            continue;
        };
        let function = p.entities.iter().any(|e| e.signature.starts_with(FUNCTION));
        let entities = p.entities.into_iter();
        let own = entities
            .filter(|e| e.signature.starts_with(MODEL) || e.signature.starts_with(FUNCTION));
        let own = own.collect();
        let symbols = crate::symbols::records(&inv.key, f, own);
        f.symbols.extend(symbols);
        f.symbols.sort_by_key(|s| s.start_line);
        // The body of a function alone looked like a broken statement.
        if function && accepted(&p.masked, dialect) {
            let parse = |d: &Diagnostic| {
                matches!(d.code.as_str(), "E_PARSE_ERROR" | "E_UNSUPPORTED_DIALECT")
            };
            inv.failures.retain(|d| d.file_path != f.path || !parse(d));
        }
    }
}

/// What `declare_models` adds, for one file of a dbt project that is read
/// without the others.
pub(crate) fn declare_model(f: &File, parsed: &mut Parsed) {
    let Ok(src) = std::str::from_utf8(&f.content) else {
        return;
    };
    if file_entity(&f.path, src, &tags(src), false).is_some() {
        return;
    }
    let dialect = f.sql().dialect;
    let Some(p) = project(&f.path, src, true, dialect) else {
        return;
    };
    let function = p.entities.iter().any(|e| e.signature.starts_with(FUNCTION));
    let own = p
        .entities
        .into_iter()
        .filter(|e| e.signature.starts_with(MODEL) || e.signature.starts_with(FUNCTION));
    parsed.entities.extend(own);
    parsed.entities.sort_by_key(|e| e.start_line);
    if function && accepted(&p.masked, dialect) {
        parsed
            .failures
            .retain(|d| !matches!(d.code.as_str(), "E_PARSE_ERROR" | "E_UNSUPPORTED_DIALECT"));
    }
}

pub(crate) fn start_models<'a>(inv: &'a Inventory) -> Box<dyn Pass + 'a> {
    Box::new(Models::new(inv))
}

/// The name of a project decides which files a package holds.
pub(crate) fn project_stamp(f: &File) -> Option<Vec<u8>> {
    project_file(&f.path).map(|directory| package(f, directory).into_bytes())
}

/// Without a readable name a project is named like its directory.
fn package(f: &File, directory: &str) -> String {
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?m)^name\s*:\s*['"]?([A-Za-z0-9_]+)"#));
    NAME.captures(&f.content)
        .and_then(|c| c.get(1))
        .map(|m| String::from_utf8_lossy(m.as_bytes()).into_owned())
        .unwrap_or_else(|| directory.rsplit('/').next().unwrap_or("").to_owned())
}

/// How many places an edge shows.
const EVIDENCE: usize = 8;

/// Each relation once, with the places that show it.
#[derive(Default)]
struct Edges {
    edges: Vec<Relation>,
    seen: HashMap<(String, String), usize>,
}

impl Edges {
    fn add(&mut self, edge: Relation, f: &File, kind: &str, line: usize, text: &str) {
        work(1);
        if edge.from_id == edge.to_id {
            return;
        }
        let key = (edge.from_id.clone(), edge.to_id.clone());
        let index = *self.seen.entry(key).or_insert_with(|| {
            self.edges.push(Relation {
                record_type: "relation",
                ..edge
            });
            self.edges.len() - 1
        });
        // Capped like `append_evidence` in link/workspace.rs.
        let edge = &mut self.edges[index];
        if edge.evidence.len() < EVIDENCE {
            edge.evidence
                .push(Evidence::new(kind, &f.path, line, line, text));
            return;
        }
        Self::drop_evidence(edge, 1);
    }

    fn drop_evidence(edge: &mut Relation, count: usize) {
        if edge.evidence_dropped == 0 {
            edge.warning_codes.push("EVIDENCE_TRUNCATED".into());
        }
        edge.evidence_dropped += count;
    }

    /// Count `count` more places for an edge that holds all it can.
    fn repeat(&mut self, from: &str, to: &str, count: usize) {
        work(1);
        let key = (from.to_owned(), to.to_owned());
        if let Some(index) = self.seen.get(&key) {
            Self::drop_evidence(&mut self.edges[*index], count);
        }
    }
}

fn scope(f: &File, target: Option<&Symbol>) -> &'static str {
    let directory = |path| directories(path).next();
    match target {
        None => "external",
        Some(t) if t.file_path == f.path => "file",
        Some(t) if directory(&t.file_path) == directory(&f.path) => "module",
        Some(_) => "workspace",
    }
}

/// The dbt projects of a repository and everything a template can name.
pub(super) struct Models<'a> {
    /// Directory to package name.
    projects: HashMap<&'a str, String>,
    models: HashMap<&'a str, Named<'a>>,
    macros: HashMap<&'a str, Named<'a>>,
    functions: HashMap<&'a str, Named<'a>>,
    /// Macro names after `<adapter>__`.
    implementations: HashMap<&'a str, Named<'a>>,
    inv: &'a Inventory,
    /// The linker's index of names, for what its own readers do not pass to
    /// it. Most repositories never need it.
    names: std::cell::OnceCell<names::Index<'a>>,
}

/// What has one name, also by package. Many calls can ask for a name that many
/// files declare, and must not look through all of them.
#[derive(Default)]
struct Named<'a> {
    all: Vec<&'a Symbol>,
    packages: HashMap<Option<String>, Vec<&'a Symbol>>,
    /// What implements a macro of the package `dbt`. Its own adapters do, each
    /// in a package of its own.
    dbt: Vec<&'a Symbol>,
}

impl<'a> Named<'a> {
    fn add(&mut self, symbol: &'a Symbol, package: Option<&str>) {
        let adapter = || {
            let (adapter, _) = symbol.name.split_once("__")?;
            package?.strip_prefix("dbt_").filter(|p| *p == adapter)
        };
        if package == Some("dbt") || adapter().is_some() {
            self.dbt.push(symbol);
        }
        self.all.push(symbol);
        let package = package.map(str::to_owned);
        self.packages.entry(package).or_default().push(symbol);
    }

    fn within(&self, package: Option<&str>) -> &[&'a Symbol] {
        let package = package.map(str::to_owned);
        self.packages.get(&package).map_or(&[], Vec::as_slice)
    }
}

/// The package of the nearest project above a file.
fn package_of<'p>(projects: &'p HashMap<&str, String>, path: &str) -> Option<&'p str> {
    directories(path).find_map(|d| projects.get(d).map(String::as_str))
}

impl<'a> Models<'a> {
    fn new(inv: &'a Inventory) -> Self {
        let mut out = Self {
            projects: HashMap::new(),
            models: HashMap::new(),
            macros: HashMap::new(),
            functions: HashMap::new(),
            implementations: HashMap::new(),
            inv,
            names: Default::default(),
        };
        for file in &inv.files {
            if let Some(directory) = project_file(&file.path) {
                out.projects.insert(directory, package(file, directory));
            }
        }
        let sql = inv.files.iter().filter(|f| !f.skip && f.language == "SQL");
        for s in sql.flat_map(|f| &f.symbols) {
            let package = package_of(&out.projects, &s.file_path);
            let block = template_block(&s.signature);
            if s.signature.starts_with(FUNCTION) {
                out.functions.entry(&s.name).or_default().add(s, package);
            } else if s.kind == "function" && block {
                out.macros.entry(&s.name).or_default().add(s, package);
                if let Some((_, name)) = s.name.split_once("__") {
                    out.implementations.entry(name).or_default().add(s, package);
                }
            } else if s.kind == "table" && (block || s.signature.starts_with(MODEL)) {
                out.models.entry(&s.name).or_default().add(s, package);
            }
        }
        out
    }

    /// The one table or view that a name means, as `Tables::exact` decides.
    fn relation(
        &self,
        name: &[Segment],
        place: Use<'_>,
        rules: &names::Rules,
        accept: impl Fn(&Symbol) -> bool,
    ) -> Option<&'a Symbol> {
        let index = self.names.get_or_init(|| names::Index::new(self.inv));
        let wanted = |d: &names::Def<'a>| !d.skip && accept(d.symbol);
        let here = |d: &names::Def<'a>| wanted(d) && d.symbol.file_path == place.file;
        let one = |accept: &dyn Fn(&names::Def<'a>) -> bool| match index
            .find(name, place, rules, accept)
            .defs[..]
        {
            [one] => Some(one.symbol),
            _ => None,
        };
        one(&wanted).or_else(|| one(&here))
    }

    /// Table uses in the parts of a file that its first reading leaves out.
    fn branches(&self, f: &File, owners: &names::Owners<'_>, edges: &mut Edges) {
        let rules = names::rules(f);
        let read = |site: tables::Site, edges: &mut Edges| {
            let Some(path) = names::path_at(&f.content, site.offset, &rules.tables()) else {
                return;
            };
            let path = path.meant(&site.table);
            if path.torn(&f.content) || rules.remote(&f.content, &path) {
                return;
            }
            let owner = owners.at(site.offset);
            let place = Use {
                file: &f.path,
                at: site.offset,
                owner,
            };
            let key = site.kind == "sql_foreign_key";
            let found = |name: &[Segment], views: bool| {
                let fits = |s: &Symbol| s.kind == "table" || views && s.kind == "view";
                self.relation(name, place, &rules, fits)
            };
            let Some(target) = found(&path.parts, !key) else {
                return;
            };
            // ALTER TABLE a ... REFERENCES b is a dependency of a.
            let owner = match &site.alter {
                Some(name) => {
                    let name: Vec<_> = name.iter().map(|p| Segment::parse(p)).collect();
                    match found(&name, false) {
                        None => return,
                        altered => altered,
                    }
                }
                None => owner,
            };
            // Nothing else can hold a key than the table it belongs to.
            if key && owner.is_none() {
                return;
            }
            let qualified = path.parts.len() > 1;
            let edge = Relation {
                from_id: owner.map_or(&f.id, |s| &s.id).clone(),
                to_id: target.id.clone(),
                kind: "USES_TYPE".into(),
                confidence: if qualified { 0.95 } else { 0.8 },
                reason: "SQL table dependency".into(),
                relation_scope: scope(f, Some(target)).into(),
                resolution: if qualified { "exact" } else { "name_only" }.into(),
                target_kind: "symbol".into(),
                provenance: "EXTRACTED".into(),
                ..Default::default()
            };
            let text = path
                .parts
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>();
            edges.add(edge, f, site.kind, site.line, &text.join("."));
        };
        elsewhere(f, |site| read(site, edges));
        if edges.edges.is_empty() {
            return;
        }
        // The linker has a relation for each name in the first reading.
        let mut known = Edges::default();
        let _ = tables::references(f, |site| read(site, &mut known));
        let new = |r: &Relation| {
            let key = (r.from_id.clone(), r.to_id.clone());
            r.kind != "USES_TYPE" || !known.seen.contains_key(&key)
        };
        edges.edges.retain(new);
    }

    fn package(&self, path: &str) -> Option<&str> {
        package_of(&self.projects, path)
    }

    /// One match in the named package, else in the file's own, else anywhere.
    fn pick(
        &self,
        from: &str,
        package: Option<&str>,
        anywhere: bool,
        candidates: &Named<'a>,
    ) -> Option<&'a Symbol> {
        match candidates.within(package.or_else(|| self.package(from))) {
            [one] => Some(one),
            [] if package.is_none() && anywhere => match candidates.all[..] {
                [one] => Some(one),
                _ => None,
            },
            _ => None,
        }
    }

    fn model(&self, from: &str, package: Option<&str>, name: &str) -> Option<&'a Symbol> {
        self.pick(from, package, true, self.models.get(name)?)
    }
}

impl Pass for Models<'_> {
    /// Edges for the sites of one file: USES_TYPE to a model, snapshot or
    /// source, and CALLS to a macro. A name that nothing in the repository
    /// declares becomes an external endpoint. An unknown macro does not, as
    /// most of them are dbt's own.
    fn resolve(&self, f: &File, emit: &mut dyn FnMut(Relation)) {
        let Ok(src) = std::str::from_utf8(&f.content) else {
            return;
        };
        let owners = names::Owners::new(f);
        let mut edges = Edges::default();
        // A dispatch has an edge to every implementation. Once all of these
        // hold the evidence they can, another one is only counted.
        let mut dispatches: HashMap<(&str, Target), (usize, Vec<&str>)> = HashMap::new();
        for site in sites(src) {
            let owner = owners.at(site.offset);
            let from = owner.map_or(&f.id, |s| &s.id);
            if matches!(site.target, Target::Dispatch { .. }) {
                if let Some(known) = dispatches.get_mut(&(from.as_str(), site.target.clone())) {
                    known.0 += 1;
                    if known.0 > EVIDENCE {
                        continue;
                    }
                }
            }
            let mut targets = Vec::new();
            let mut endpoint = "type";
            let (kind, detail, external) = match &site.target {
                // The model itself. An edge from it to itself says nothing.
                Target::This => continue,
                Target::Ref {
                    package,
                    name,
                    version,
                } => {
                    let find = |name: &str| self.model(&f.path, package.as_deref(), name);
                    let (found, label) = match version {
                        Some(v) => (find(&format!("{name}_v{v}")), format!("{name}.v{v}")),
                        None => (find(name), name.clone()),
                    };
                    targets.extend(found);
                    let label = match package {
                        Some(package) => format!("{package}.{label}"),
                        None => label,
                    };
                    ("sql_read", label, true)
                }
                Target::Source { source, table } => {
                    let name = [Segment::parse(source), Segment::parse(table)];
                    let place = Use {
                        file: &f.path,
                        at: site.offset,
                        owner,
                    };
                    let plain = |s: &Symbol| {
                        matches!(s.kind.as_str(), "table" | "view")
                            && relation_name(&s.signature, &s.name).is_none()
                    };
                    targets.extend(self.relation(&name, place, &names::rules(f), plain));
                    ("sql_read", format!("{source}.{table}"), true)
                }
                Target::Function { package, name } => {
                    endpoint = "symbol";
                    if let Some(all) = self.functions.get(name.as_str()) {
                        targets.extend(self.pick(&f.path, package.as_deref(), true, all));
                    }
                    ("call_site", name.clone(), true)
                }
                Target::Macro { package, name } => {
                    if let Some(all) = self.macros.get(name.as_str()) {
                        // dbt's own macros can be called without their package.
                        targets.extend(self.pick(&f.path, package.as_deref(), false, all).or_else(
                            || {
                                let internal = package.is_none().then_some("dbt");
                                self.pick(&f.path, Some(internal?), false, all)
                            },
                        ));
                    }
                    ("call_site", name.clone(), false)
                }
                Target::Dispatch { package, name } => {
                    // The adapter at run time selects one of these.
                    let package = package.as_deref().or_else(|| self.package(&f.path));
                    if let Some(all) = self.implementations.get(name.as_str()) {
                        targets.extend(match package {
                            Some("dbt") => &all.dbt,
                            _ => all.within(package),
                        });
                    }
                    let key = (from.as_str(), site.target.clone());
                    dispatches.entry(key).or_insert_with(|| {
                        (1, targets.iter().map(|t: &&Symbol| t.id.as_str()).collect())
                    });
                    ("call_site", name.clone(), false)
                }
            };
            let dispatched = matches!(site.target, Target::Dispatch { .. });
            let called = kind == "call_site";
            let ends: Vec<_> = if targets.is_empty() && external {
                vec![(format!("external:{endpoint}:{detail}"), None)]
            } else {
                targets.iter().map(|t| (t.id.clone(), Some(*t))).collect()
            };
            for (to, target) in ends {
                let external = target.is_none();
                let edge = Relation {
                    from_id: from.clone(),
                    to_id: to,
                    kind: if called { "CALLS" } else { "USES_TYPE" }.into(),
                    confidence: match (external, dispatched) {
                        (true, _) => 0.9,
                        (_, true) => 0.6,
                        _ => 0.95,
                    },
                    reason: if dispatched {
                        "ambiguous template macro dispatch: the adapter selects one"
                    } else if called {
                        "template macro call"
                    } else {
                        "SQL table dependency"
                    }
                    .into(),
                    relation_scope: scope(f, target).into(),
                    resolution: if external || dispatched {
                        "name_only"
                    } else {
                        "exact"
                    }
                    .into(),
                    target_kind: if external { "external" } else { "symbol" }.into(),
                    provenance: if dispatched { "AMBIGUOUS" } else { "EXTRACTED" }.into(),
                    ..Default::default()
                };
                edges.add(edge, f, kind, site.line, &detail);
            }
        }
        for ((from, _), (count, targets)) in dispatches {
            for to in targets.into_iter().filter(|_| count > EVIDENCE) {
                edges.repeat(from, to, count - EVIDENCE);
            }
        }
        // In the fast profile the linker drops what this finds.
        if self.inv.full {
            self.branches(f, &owners, &mut edges);
        }
        edges.edges.into_iter().for_each(emit);
    }
}

#[cfg(test)]
fn projected(path: &str, src: &str) -> Projection {
    let p = project(path, src, false, SqlDialect::Generic).expect("a template");
    assert_eq!(p.masked.len(), src.len());
    for (a, b) in src.bytes().zip(&p.masked) {
        assert_eq!(
            matches!(a, b'\n' | b'\r'),
            matches!(b, b'\n' | b'\r'),
            "{src}"
        );
    }
    p
}

/// The projection with runs of blanks collapsed.
#[cfg(test)]
fn plain(src: &str) -> String {
    let p = projected("models/m.sql", src);
    let text = String::from_utf8(p.masked).expect("UTF-8");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn expressions_become_what_the_position_needs() {
    for src in [
        "{{ config(materialized='table') }}\nselect a, {{ x }} from {{ ref('orders') }} o where {{ cond }}",
        "{{- config(\n  materialized='view',\n  alias='b'\n) -}}\nwith p as (select * from {{ source('shop', 'raw') }}) select * from p",
        "select {{ dbt_utils.star(from=ref('a')) }} from {{ ref('a') }} where d = '{{ var(\"d\") }}' limit {{ n }}",
        "select col_{{ i }}, {{ p }}_x, cast(a as {{ dbt.type_string() }}) from {{ target.schema }}.t",
        "select a from t where b in {{ ids }} and c in ({{ ids }}) and e {{ op }} 5 {{ filter() }} order by 1",
        "with a as ({{ q() }}), b as (select 1 from ({{ q() }}) z) select * from a {{ where_clause }}",
        "{{ simple_cte([\n  ('a','b')\n]) }}\n\n, final as (select * from a) select * from final",
        "{{ q() }} union all {{ q() }}",
        "{{ dbt_utils.union_relations(relations=[ref('a'), ref('b')]) }}",
        "select case {% for x in xs %} when a = {{ x }} then '{{ x }}' {% endfor %} end as c from t",
        "select interval {{ n }} day, a from {{ ref('order') }} -- don't {{ stop }}\nwhere a = 'it''s'",
        "create table {{ this }} as select * from `{{ project }}.{{ dataset }}.t`",
        "insert into {{ params.table }} select * from t where ds = '{{ ds }}'",
        "select * from {{\n  ref(\n    'a'\n  )\n}} where x > {{ {'k': {'v': 1}}['k'] }}",
        "{% raw %} select 1 {{ not_ours }} {% endraw %}",
        "{{ header }}\ncreate table {{ x }} as (select 1); drop {{ t }} if exists {{ x }}",
        "alter {{ relation.type }} {{ relation }} rename to {{ new }}",
        "select * from a {{ except() }} select * from b",
        "select {{ columns() }} count(a) over ({{ partition }} order by b) from ({{ sql }} {{ limit }}) x",
        "select coalesce(low {{ operator }} high, false) from a where b >{{ '=' if inclusive }} {{ c }}",
        "with a as (select 1)\n{{ dedupe('a') }}",
        "with a as (select 1), {{ ctes() }} select {{ star() }} 1 as n, {{ function('f') }}(2 * {{ 2.0 }})",
    ] {
        let p = projected("models/m.sql", src);
        assert!(accepted(&p.masked, SqlDialect::Generic), "{src}\n=> {}", String::from_utf8_lossy(&p.masked));
    }
}

#[test]
fn branches_loops_and_captured_text() {
    for (src, expected) in [
        (
            "select a {% if x %}, b{% else %}, c{% endif %} from t",
            "select a , b , c from t",
        ),
        (
            "select {% if x %}a{% elif y %}b{% else %}c{% endif %} from t",
            "select a from t",
        ),
        (
            "{% if x %}select a from t{% else %}select b from u{% endif %}",
            "select a from t ; select b from u",
        ),
        (
            "select {% for c in cs %}{{ c }}{% if not loop.last %}, {% endif %}{% endfor %} from t",
            "select _______ from t",
        ),
        (
            "select {% for c in cs %}a {{ ',' if not loop.last }}{% endfor %} from t",
            "select a from t",
        ),
        (
            "{% set q %}select 1 from a{% endset %}select 2",
            "select 1 from a ;select 2",
        ),
        (
            "select 1 {% set q %}where b{% endset %} from a",
            "select 1 from a",
        ),
        ("{% set q = ref('a') %}select {# {{ no }} #} 2", "select 2"),
    ] {
        assert_eq!(plain(src), expected, "{src}");
        assert!(
            accepted(&projected("m.sql", src).masked, SqlDialect::Generic),
            "{src}"
        );
    }
}

#[test]
fn a_macro_body_that_is_no_sql_is_reported() {
    let src = "{% macro cents(c) %}\n ({{ c }} / 100)\n{% endmacro %}
{%- macro odd(x) -%} when ) {{ ref('a') }} {%- endmacro -%}
{% test positive(model, column_name) %} select * from {{ model }} where {{ column_name }} < 0 {% endtest %}
{% materialization log, adapter='postgres' %} {{ return({'relations': []}) }} {% endmaterialization %}
{% macro both() %} intersect {% endmacro %}
{% macro ctes() %} with a as (select * from kept) {% endmacro %}
{% macro build(r) %} {{ header }} create table {{ r }} as select * from kept {% endmacro %}
{% snapshot daily %} select * from {{ source('s', 't') }} {% endsnapshot %}";
    let p = projected("macros/m.sql", src);
    // `odd` is no SQL. The mark for it is all that a grammar rejects.
    assert_eq!(p.problems.len(), 1);
    assert!(!accepted(&p.masked, SqlDialect::Generic));
    let text = String::from_utf8_lossy(&p.masked).replace(MARK as char, " ");
    assert!(accepted(text.as_bytes(), SqlDialect::Generic), "{text}");
    let found: Vec<_> = p
        .entities
        .iter()
        .map(|e| format!("{} {}", e.kind, e.name))
        .collect();
    assert_eq!(
        found,
        [
            "function cents",
            "function odd",
            "function test_positive",
            "function materialization_log_postgres",
            "function both",
            "function ctes",
            "function build",
            "table daily",
        ]
    );
    assert_eq!(p.entities[0].end_line, 3);
    assert_eq!(p.masked.windows(4).filter(|w| w == b"kept").count(), 2);
    assert!(generated_name("s.{{ this }}") && !generated_name("s.this"));
    // The body of `odd` is no SQL, but its reference counts.
    assert!(p
        .sites
        .iter()
        .any(|s| s.line == 4 && matches!(s.target, Target::Ref { .. })));
}

#[test]
fn only_templates_are_templates() {
    for src in [
        "select '{{1,2},{3,4}}'::int[], '{{a,b}}'::text[]",
        "select a from t where b like '{%' or b like '%}'",
        "select {'a': {'b': 1}}",
        "select '{{'",
    ] {
        assert!(!has_tags(src), "{src}");
    }
    assert!(has_tags("select '{{ ds }}'"));
    assert_eq!(without_tags("a({{ b(1) }})"), "a(          )");
    // An unclosed or unbalanced tag must not panic.
    for src in [
        "{{ a",
        "{% if %}{% endfor %}{% else %}",
        "{% macro a( %}",
        "{{ 'a }} {{ b }}",
        "{{é}}é",
    ] {
        if let Some(p) = project("m.sql", src, true, SqlDialect::Generic) {
            assert_eq!(p.masked.len(), src.len());
        }
    }
    let deep = "{% if a %}".repeat(3000) + "select 1" + &"{% endif %}".repeat(3000);
    assert!(project("m.sql", &deep, true, SqlDialect::Generic).is_some());
}

/// The steps of every scan in this module while `run` runs.
#[cfg(test)]
fn steps_of(run: impl FnOnce()) -> usize {
    jinja::WORK.with(|w| w.set(0));
    run();
    jinja::WORK.with(std::cell::Cell::get)
}

/// Texts of `n` parts, each of which once made a scan start over.
#[cfg(test)]
fn hostile(n: usize) -> Vec<(&'static str, String)> {
    let go = "insert into {{ .Schema }}.orders (id, total) values ({{ .ID }}, {{ .Total }});\n";
    let each = |text: fn(usize) -> String| (0..n).map(text).collect::<String>();
    vec![
        ("every tag broken, Go", go.repeat(n)),
        ("every tag broken, expressions", "{{ a b }}\n".repeat(n)),
        (
            "every tag broken, statements",
            "{% set a = b c %}\n".repeat(n),
        ),
        ("broken and whole in turn", "{{ a b }} {{ c }}\n".repeat(n)),
        ("unterminated at the end", "{{ a b }}\n".repeat(n) + "{{ a"),
        ("never terminated", "{{ a\n".repeat(n)),
        ("broken in comments", "-- {{ a b }}\n".repeat(n)),
        ("escaped quotes", "{{ a \\'\n".repeat(n)),
        (
            "escaped quotes in a raw block",
            format!("{{% raw %}}{}{{% endraw %}}", "{{ a \\'\n".repeat(n)),
        ),
        (
            "lists that end together",
            "{{ \\'\n".repeat(n) + "' " + &"()\n".repeat(n) + ", }}",
        ),
        (
            "brackets that end together",
            (1..n / 20)
                .map(|i| "(".repeat(i % 40) + " {{ \\'\n")
                .collect::<String>()
                + "' "
                + &"[()]\n".repeat(20 * n)
                + "}}",
        ),
        ("escaped quotes in DROP", "drop {{ a \\' }};\n".repeat(n)),
        (
            "strings that end together",
            "{{ , \\'\n".repeat(n) + "' " + &"()\n".repeat(n) + "}}",
        ),
        (
            "escaped quotes in a macro",
            format!(
                "{{% macro m() %}}{}{{% endmacro %}}",
                "{{ \\' }}\n".repeat(n)
            ),
        ),
        (
            "JavaScript without an end",
            "mle language javascript {{\n".repeat(n),
        ),
        (
            "ends without a start",
            "{% if a %}\n".repeat(n) + &"{% endfor %}\n".repeat(n),
        ),
        (
            "macros after conditions",
            each(|i| format!("{{% if a{i} %}}select 1;{{% endif %}}\n"))
                + &each(|i| format!("{{% macro m{i}() %}}select 1{{% endmacro %}}\n")),
        ),
        (
            "branches before a long gap",
            format!(
                "{{% if a %}}select 1;{}{{% endif %}}{}select 1",
                "{% elif b %}select 1;\n".repeat(n),
                " \n".repeat(n)
            ),
        ),
        (
            "nested calls around a string",
            format!("{{{{ {}'{}' }}}}", "f(".repeat(n), "a\n".repeat(20 * n)),
        ),
        (
            "nested calls that never end",
            format!("{{{{ {} }}}}", "f(\n".repeat(n)),
        ),
        ("open brackets", "{{(".repeat(n)),
        ("open lists", "{{1,".repeat(n)),
        ("open brackets with an end", "{{(".repeat(n) + "}}"),
        ("open lists with an end", "{{1,".repeat(n) + "}}"),
        ("whole tags", "{{ a }} ".repeat(n)),
        ("array literals", "'{{1},{2}}', ".repeat(n)),
        ("open captures", "{% set a %}select ".repeat(n)),
        ("open conditions", "{% if a %}b".repeat(n)),
    ]
}

#[test]
fn hostile_templates_take_linear_steps() {
    let run = |n: usize| {
        hostile(n).into_iter().map(|(name, src)| {
            let reading = steps_of(|| drop(read(&src)));
            let projecting = steps_of(|| {
                if let Some(p) = project("m.sql", &src, true, SqlDialect::Generic) {
                    assert_eq!(p.masked.len(), src.len());
                }
            });
            let calls = steps_of(|| drop(text_of_calls(&src, SqlDialect::SqlServer)));
            (name, src.len(), [reading, projecting, calls])
        })
    };
    for ((name, size, small), (_, double, large)) in run(500).zip(run(1000)) {
        for (i, (small, large)) in small.into_iter().zip(large).enumerate() {
            assert!(
                large <= 2 * small + small / 4 + 1000,
                "{name}, {i}: {small} steps for {size} bytes, {large} for {double}"
            );
        }
        // What one reading of the tags may take, whatever the text.
        assert!(large[0] <= 12 * double, "{name}: {} for {double}", large[0]);
    }
}

/// One file that holds `text` and declares the macros `names`.
#[cfg(test)]
fn macros(text: &str, names: &[String]) -> Inventory {
    let symbol = |(i, name): (usize, &String)| Symbol {
        id: format!("m{i}"),
        kind: "function".into(),
        name: name.as_str().into(),
        signature: "{% macro m() %}".into(),
        file_path: "m.sql".into(),
        ..Default::default()
    };
    Inventory {
        files: vec![File {
            id: "file:m.sql".into(),
            path: "m.sql".into(),
            language: "SQL".into(),
            content: text.into(),
            symbols: names.iter().enumerate().map(symbol).collect(),
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// The edges of `macros`, and the steps that finding them takes.
#[cfg(test)]
fn resolved(text: &str, names: &[String]) -> (Vec<Relation>, usize) {
    let inv = macros(text, names);
    let mut out = Vec::new();
    let steps = steps_of(|| {
        Models::new(&inv).resolve(&inv.files[0], &mut |r| out.push(r));
    });
    (out, steps)
}

#[test]
fn a_call_does_not_look_through_all_macros_of_its_name() {
    for dispatch in [false, true] {
        let steps = |n: usize| {
            let (call, name) = if dispatch {
                ("{{ adapter.dispatch('m')() }}\n", "x__m")
            } else {
                ("{{ nope.m() }}\n", "m")
            };
            let (edges, steps) = resolved(&call.repeat(n), &vec![name.to_owned(); n]);
            assert_eq!(edges.len(), if dispatch { n } else { 0 });
            steps
        };
        let (small, large) = (steps(200), steps(400));
        assert!(
            large <= 2 * small + 1000,
            "dispatch {dispatch}: {small} then {large}"
        );
    }
}

#[test]
fn a_repeated_dispatch_counts_the_evidence_it_drops() {
    for (count, shown, dropped) in [(1, 1, 0), (8, 8, 0), (9, 8, 1), (30, 8, 22)] {
        let text = "{{ adapter.dispatch('m')() }}\n".repeat(count);
        let (edges, _) = resolved(&text, &["a__m".to_owned(), "b__m".to_owned()]);
        assert_eq!(edges.len(), 2);
        for edge in edges {
            let found = (edge.evidence.len(), edge.evidence_dropped);
            assert_eq!(found, (shown, dropped), "{count}");
            assert_eq!(edge.warning_codes.len(), usize::from(dropped > 0));
        }
    }
}

// Length is no reason to leave out what a call says, and depth is reported.
#[test]
fn the_arguments_of_a_call_are_read_or_reported() {
    let columns = "    'a_rather_long_column_name',\n".repeat(400);
    let model = format!(
        "{{{{ config(materialized='table', cluster_by=[\n{columns}], alias='orders') }}}}\nselect * from {{{{ ref('a') }}}}"
    );
    let p = projected("models/m.sql", &model);
    assert_eq!(
        p.entities[0].signature,
        "dbt model m materialized=table alias=orders"
    );
    assert!(p.problems.is_empty());
    let found = graph(&[
        ("models/m.sql", &model),
        ("models/a.sql", "select {{ b }} as b"),
        ("v.sql", "create view v as select * from orders"),
    ]);
    for row in ["m > a", "v > m"] {
        assert!(found.contains(&row.to_owned()), "{row}: {found:?}");
    }
    let nested = |depth: usize| {
        let calls = "f(".repeat(depth) + "ref('a')" + &")".repeat(depth);
        projected("m.sql", &format!("select {{{{ {calls} }}}}"))
    };
    let named = |p: &Projection| {
        let mut sites = p.sites.iter();
        sites.any(|s| matches!(s.target, Target::Ref { .. }))
    };
    let (near, deep) = (nested(CALLS - 1), nested(CALLS));
    assert!(named(&near) && near.problems.is_empty());
    assert!(!named(&deep));
    let problem = "arguments of ref nested too deep";
    assert!(deep.problems.iter().any(|p| p.1 == problem));
}

// Damage must not use up what is needed to read the tags after it.
#[test]
fn valid_tags_after_any_damage_are_read() {
    let others = [
        ("dbt_project.yml", "name: shop\n"),
        ("models/a.sql", "select 1 as a"),
        ("models/b.sql", "select 1 as r"),
    ];
    let broken = "{{ a \\'\n".repeat(400);
    let raw = format!("{{% raw %}}\n{broken}{{% endraw %}}\n");
    let query = "select {{ big('{{ q }}', ref('b')) }} from {{ ref('a') }}";
    let found = graph(&[
        others[0],
        others[1],
        others[2],
        ("models/m.sql", &(raw.clone() + query)),
    ]);
    // The text of the block is no query, so the file is no model.
    for row in ["file:models/m.sql > a", "file:models/m.sql > b"] {
        assert!(found.contains(&row.to_owned()), "{row}: {found:?}");
    }
    // Jinja does not read what is in a raw block.
    assert!(read(&(raw + query)).damage.is_empty());
    let config =
        "{{ config(meta={'x': '{{ y }}'}, alias='z') }}\nselect 1 as a from {{ ref('a') }}";
    let src = broken + config;
    let tags = read(&src).tags;
    let last: Vec<_> = tags
        .iter()
        .rev()
        .take(2)
        .map(|t| &src[t.span.clone()])
        .collect();
    assert_eq!(last[0], "{{ ref('a') }}");
    assert!(last[1].starts_with("{{ config(") && last[1].ends_with("alias='z') }}"));
    let found = graph(&[others[0], others[1], ("models/m.sql", &src)]);
    assert!(found.contains(&"table m".to_owned()), "{found:?}");
    assert!(found.contains(&"m > a".to_owned()), "{found:?}");
}

// The name of a materialization is not written anywhere in the file.
#[test]
fn a_name_is_only_looked_for_in_its_declaration() {
    let steps = |n: usize| {
        let text = b"create table a (b int);\n".repeat(n);
        let size = text.len() / n;
        steps_of(|| {
            for i in 0..n {
                assert!(!invented(
                    &text,
                    0,
                    i * size..(i + 1) * size,
                    "missing",
                    &[]
                ));
            }
        })
    };
    assert_eq!(steps(200), 2 * steps(100));
    let text = b"create table ____ (a int); select kept".as_slice();
    let tag = 13..17;
    assert!(!invented(text, 0, 0..26, "kept", &[34..38]));
    assert!(invented(text, 0, 0..26, "____", &[tag]));
}

#[test]
fn a_macro_forgets_only_its_own_conditions() {
    let mut c = Conditions::default();
    c.assume("if a", true);
    c.assume("if b == 'x'", true);
    let count = c.replaced.len();
    c.assume("if a", false);
    c.assume("if b == 'y'", true);
    c.assume("if c", true);
    assert_eq!(c.holds("if a"), Some(false));
    c.forget(count);
    assert_eq!(c.holds("if a"), Some(true));
    assert_eq!(c.holds("if b == 'x'"), Some(true));
    assert_eq!(c.holds("if b == 'y'"), Some(false));
    assert_eq!(c.holds("if c"), None);
}

// Jinja allows white space before an attribute, and Go puts one there.
#[test]
fn an_attribute_after_white_space_is_no_go_template() {
    let user = ("models/u.sql", "select * from {{ ref('m') }}");
    for src in [
        "select {{ target .name }} as t from orders",
        "select {{ dbt_utils\n    .star('x') }} from orders",
        "select {{ (target .name) }}, {{ f(a .b) | upper }} from orders",
        // One whole statement of Jinja outweighs a broken expression.
        "{% set a = 1 %}select {{ .a }} from orders",
    ] {
        let found = graph(&[("models/m.sql", src), user]);
        assert!(found.contains(&"table m".to_owned()), "{src}: {found:?}");
        assert!(found.contains(&"u > m".to_owned()), "{src}: {found:?}");
        let broken = found.iter().any(|r| r.starts_with("E_"));
        assert_eq!(broken, src.contains("{{ .a"), "{src}: {found:?}");
    }
    assert_eq!(
        edges(&[("models/m.sql", "select {{ target .name }} as t"), user,]),
        ["u > m exact 0.95"]
    );
}

// `{{ .Schema }}` is a tag of Go's templates. dbt does not read such a file.
#[test]
fn go_templates_are_reported_and_are_no_models() {
    let src = "create table customers (id int);
create view v as select id from customers;
insert into {{ .Schema }}.orders (id) select {{ .ID }} from customers;
{{ if .Extra }}create table extra (id int references customers);{{ end }}
";
    for path in ["db/schema.sql", "db/models/schema.sql"] {
        let found = graph(&[(path, src)]);
        assert!(
            found.contains(&format!("E_PARSE_ERROR {path}")),
            "{found:?}"
        );
        for row in ["table customers", "view v", "v > customers"] {
            assert!(found.contains(&row.to_owned()), "{path} {row}: {found:?}");
        }
        assert!(!found.contains(&"table schema".to_owned()), "{found:?}");
        assert!(!found.iter().any(|r| r.ends_with("orders")), "{found:?}");
    }
    let query = "select id from {{ .Schema }}.orders where id = {{ $id }}";
    for query in [
        query,
        "select {{ if eq .A \"b\" }}a{{ else }}b{{ end }} from orders",
        "select {{ printf \"%s\" .X }} from orders",
        "{{ define \"q\" }}select 1{{ end }}",
        "select {{ index .X 1 }}, {{ range $i, $e := .L }}1{{ end }} from orders",
        "{{/* a comment */}} select 1 from orders",
    ] {
        let p = projected("models/q.sql", query);
        assert!(p.entities.is_empty(), "{query}");
        assert!(!p.problems.is_empty(), "{query}");
    }
    // This is an attribute of a variable in Jinja, and a file must not lose its
    // model without a diagnostic.
    let both = projected("models/q.sql", "select {{ (len .X) }} from orders");
    assert!(both.entities.len() == 1 && both.problems.is_empty());
    for src in [
        // The folder of a project decides before the tags do.
        ("dbt_project.yml", "models/q.sql", query),
        // One broken tag does not make a dbt model anything else.
        ("a.yml", "models/q.sql", "select id from {{ ref('orders' }}"),
        (
            "a.yml",
            "models/q.sql",
            "select {{ .a }} from {{ ref('b') }}",
        ),
    ] {
        let (other, path, text) = src;
        let found = graph(&[(other, "name: shop\n"), (path, text)]);
        assert!(found.contains(&"table q".to_owned()), "{text}: {found:?}");
        assert!(
            found.iter().any(|r| r.starts_with("E_")),
            "{text}: {found:?}"
        );
    }
}

#[test]
fn a_query_file_is_a_model() {
    let signature = |path, src| {
        let p = projected(path, src);
        p.entities
            .first()
            .map(|e| (e.kind.clone(), e.signature.clone()))
    };
    let src = "{{ config(materialized='table', alias='Facts', schema=x) }} select 1";
    let text = "dbt model fct_orders materialized=table alias=Facts";
    assert_eq!(
        signature("shop/models/fct_orders.sql", src),
        Some(("table".into(), text.into()))
    );
    assert_eq!(
        relation_name(text, "fct_orders"),
        Some(vec!["Facts".into()])
    );
    assert_eq!(
        signature("tests/a.sql", "select * from {{ ref('a') }}"),
        None
    );
    assert_eq!(signature("dags/a.sql", "select '{{ ds }}'"), None);
    assert_eq!(
        signature("models/a.sql", "create view {{ x }} as select 1"),
        None
    );
    let plain = |path, dbt| project(path, "select 1", dbt, SqlDialect::Generic);
    assert!(plain("models/a.sql", true).is_some_and(|p| p.entities.len() == 1));
    assert!(plain("models/a.sql", false).is_none() && plain("a.sql", true).is_none());
    assert_eq!(
        signature(
            "models/a.sql",
            "{{ config({'alias': 'b', \"x\": 1}) }} select 1"
        ),
        Some(("table".into(), "dbt model a alias=b".into()))
    );
    // A function's file holds only its body.
    let body = project("functions/half.sql", "value / 2", true, SqlDialect::Generic);
    let body = body.expect("a function");
    assert_eq!(body.entities[0].signature, "dbt function half");
    assert!(accepted(&body.masked, SqlDialect::Generic));
}

#[test]
fn template_names_bind_within_their_project() {
    let file = |path: &str, src: &str| {
        let mut f = File {
            id: format!("file:{path}"),
            path: path.into(),
            language: if path.ends_with(".yml") {
                "YAML"
            } else {
                "SQL"
            }
            .into(),
            content: src.into(),
            ..Default::default()
        };
        let entities = project(path, src, false, SqlDialect::Generic).map(|p| p.entities);
        for e in entities.unwrap_or_default() {
            f.symbols.push(Symbol {
                id: format!("{path}#{}", e.name),
                kind: e.kind.into(),
                qualified_name: e.name.as_str().into(),
                name: e.name.as_str().into(),
                signature: e.signature.as_str().into(),
                file_path: path.into(),
                source_start_byte: e.source_start_byte,
                source_end_byte: e.source_end_byte,
                ..Default::default()
            });
        }
        f
    };
    let mut raw = file("ddl.sql", "create table shop.raw (id int)");
    raw.symbols.push(Symbol {
        id: "raw".into(),
        kind: "table".into(),
        name: "raw".into(),
        qualified_name: "shop.raw".into(),
        file_path: "ddl.sql".into(),
        ..Default::default()
    });
    let inv = Inventory {
        files: vec![
            raw,
            file("a/dbt_project.yml", "name: 'shop'\n"),
            file("b/dbt_project.yml", "name: other\n"),
            file("a/models/x.sql", "select * from {{ source('shop', 'raw') }}, {{ source('shop', 'gone') }}"),
            file("b/models/x.sql", "select * from {{ ref('only_a') }}"),
            file("a/models/only_a_v2.sql", "select 1 {{ config() }}"),
            file(
                "a/models/only_a.sql",
                "-- depends_on: {{ ref('x') }}\nselect {{ cents(1) }}, {{ function('half') }}(1), {{ function('lost') }}(1), {{ upper(1) }}, {{ other.cents(1) }} from {{ ref('other', 'x') }}
                 join {{ ref('only_a', v=2) }} join {{ ref('gone') }} join {{ this }} join {{ ref(name) }}",
            ),
            file("a/macros/c.sql", "{% macro cents(a) %}{{ adapter.dispatch('cents')(a) }}{% endmacro %}{% macro default__cents(a) %}1{% endmacro %}"),
            file("a/functions/half.sql", "{{ config() }} value / 2"),
            file("dbt/dbt_project.yml", "name: dbt"),
            file("dbt/m.sql", "{% macro upper(a) %}{{ adapter.dispatch('upper', 'dbt')() }}{% endmacro %}"),
            file("pg/dbt_project.yml", "name: dbt_postgres"),
            file("pg/m.sql", "{% macro postgres__upper(a) %}1{% endmacro %}"),
            file("b/macros/c.sql", "{% macro cents(a) %}1{% endmacro %}"),
        ],
        ..Default::default()
    };
    let models = Models::new(&inv);
    let mut edges = Vec::new();
    for f in &inv.files {
        models.resolve(f, &mut |r| {
            edges.push(format!("{} {} -> {}", r.kind, r.from_id, r.to_id))
        });
    }
    edges.sort();
    assert_eq!(
        edges,
        [
            "CALLS a/macros/c.sql#cents -> a/macros/c.sql#default__cents",
            "CALLS a/models/only_a.sql#only_a -> a/functions/half.sql#half",
            "CALLS a/models/only_a.sql#only_a -> a/macros/c.sql#cents",
            "CALLS a/models/only_a.sql#only_a -> b/macros/c.sql#cents",
            "CALLS a/models/only_a.sql#only_a -> dbt/m.sql#upper",
            "CALLS a/models/only_a.sql#only_a -> external:symbol:lost",
            "CALLS dbt/m.sql#upper -> pg/m.sql#postgres__upper",
            "USES_TYPE a/models/only_a.sql#only_a -> a/models/only_a_v2.sql#only_a_v2",
            "USES_TYPE a/models/only_a.sql#only_a -> a/models/x.sql#x",
            "USES_TYPE a/models/only_a.sql#only_a -> b/models/x.sql#x",
            "USES_TYPE a/models/only_a.sql#only_a -> external:type:gone",
            "USES_TYPE a/models/x.sql#x -> external:type:shop.gone",
            "USES_TYPE a/models/x.sql#x -> raw",
            "USES_TYPE b/models/x.sql#x -> a/models/only_a.sql#only_a",
        ]
    );
}

#[test]
fn every_branch_is_read() {
    let names = |src: &str| {
        let p = projected("models/m.sql", src);
        assert!(p.problems.is_empty(), "{src}: {:?}", p.problems);
        assert!(accepted(&p.masked, SqlDialect::Generic), "{src}");
        let file = File {
            id: "file:m".into(),
            path: "models/m.sql".into(),
            language: "SQL".into(),
            content: src.into(),
            ..Default::default()
        };
        let mut out = Vec::new();
        let mut show =
            |site: tables::Site| out.push(format!("{}:{}", site.line, site.table.join(".")));
        assert!(tables::references(&file, &mut show).is_ok());
        elsewhere(&file, &mut show);
        out.sort();
        out.dedup();
        out.join(" ")
    };
    for (src, expected) in [
        ("{% if x %}select a from t order by a{% else %}select b from u{% endif %}", "1:t 1:u"),
        ("select * from (\n{% if x %}select 1 from t limit 1{% else %}\nwith c as (select 1 from u) select 1 from c{% endif %}) s", "2:t 3:u"),
        ("select a from {% if x %}s.t{% elif y %}u{% else %}v{% endif %} where a = 1", "1:s.t 1:u 1:v"),
        ("select a from {% if x %}t{% endif %}{% if not x %}u{% endif %}", "1:t 1:u"),
        ("select a from {% if x == 'a' %}t{% endif %}{% if x == 'b' %}u{% endif %}", "1:t 1:u"),
        ("select a from {% if x %}{% if y %}t{% else %}u{% endif %}{% else %}v{% endif %}", "1:t 1:u 1:v"),
        ("select a from {% if x %}t{% else %}{{ ref('a') }}{% endif %}", "1:t"),
        ("{% set part %}join u on true{% endset %}select a from t {{ part }}", "1:t 1:u"),
        ("{% set x %}\njoin u on true{% endset %}select a from t {{ x }}", "2:t 2:u"),
        ("with c as (select 1 from t) select 1 from c {% call m() %}join c on true join u on true{% endcall %}", "1:t 1:u"),
        ("select 1 from t{% for a in b %}{% if not loop.last %} union all select 1 from u{% endif %}{% endfor %}", "1:t 1:u"),
        ("{% macro m() %}{% if x %}select 1 from t{% else %}join u on true{% endif %}{% endmacro %}", "1:t 1:u"),
    ] {
        assert_eq!(names(src), expected, "{src}");
    }
    // What only one branch declares is a symbol too.
    let p = projected("m.sql", "{% if x %}create table a (b int){% else %}create table c as select 1 from t{% endif %} -- {{ x }}");
    assert!(p.problems.is_empty(), "{:?}", p.problems);
    let p = projected(
        "m.sql",
        "create table {% if x %}a{% else %}c{% endif %} (b int)",
    );
    assert!(p.entities.iter().any(|e| e.name == "c"), "{:?}", p.entities);
}

#[test]
fn a_generated_name_declares_nothing() {
    let src = "{% macro m() %}{% if x %}create table {{ x }} (a int){% else %}create table {{ x }}_b as select 1 from t{% endif %}{% endmacro %}";
    let p = projected("macros/m.sql", src);
    let names: Vec<_> = p.entities.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["m"]);
}

// Also outside the files that the pass over a project reads.
#[test]
fn a_generated_name_declares_nothing_on_any_route() {
    if !crate::next::use_family("SQL") {
        return;
    }
    for path in ["postgresql/m.sql", "mysql/m.sql", "m.sql"] {
        let rows = graph(&[(path, "create view {{ this }} as select 1")]);
        assert!(
            !rows.iter().any(|r| r.ends_with("this")),
            "{path}: {rows:?}"
        );
        let rows = graph(&[(path, "create view kept as select 1 from {{ this }}")]);
        assert!(rows.contains(&"view kept".to_owned()), "{path}: {rows:?}");
    }
}

#[test]
fn a_diagnostic_says_what_is_wrong_with_a_tag() {
    if !crate::next::use_family("SQL") {
        return;
    }
    let mut inv = Inventory {
        files: vec![File {
            path: "m.sql".into(),
            language: "SQL".into(),
            content: "select 1\nfrom {{ ref() }}\n".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let [failure] = &inv.failures[..] else {
        panic!("{:?}", inv.failures);
    };
    assert_eq!(failure.code, "E_PARSE_ERROR");
    assert!(
        failure.detail.ends_with("; line 2: wrong arguments of ref"),
        "{}",
        failure.detail
    );
}

#[test]
fn braces_in_comments_and_literals_make_no_template() {
    for src in [
        "-- the index {#} builds a list\nselect 1",
        "/* {{ a */ select 1",
        "select * from openjson(N'[{{\"a\":[10,11]}}]') with (a int)",
    ] {
        assert!(
            project("a.sql", src, false, SqlDialect::SqlServer).is_none(),
            "{src}"
        );
        assert_eq!(without_tags(src), src);
    }
    // With a tag elsewhere the file is a template, and the first is one too.
    let src = "-- the index {#} builds a list\nselect {{ a }}";
    assert!(!projected("a.sql", src).problems.is_empty());
}

#[test]
fn nothing_is_left_unread_without_a_diagnostic() {
    for src in [
        "{% macro m() %}select a fom t where{% endmacro %}",
        "{% macro m(c) %}({{ c }} / 100{% endmacro %}",
        "{% macro m(c) %}slect {{ c }} from t{% endmacro %}",
        "{% test t(model) %} * from {{ model }}{% endtest %}",
        "{% snapshot s %}select * fom {{ ref('a') }}{% endsnapshot %}",
        "select a from {% if x %}t{% else %}t where group{% endif %} a",
        "{% set q %}a b c d{% endset %}select 1",
        "select {% for a in b %}{{ a }}{% if not loop.last %}, ,{% endif %}{% endfor %} from t",
        "select * from {{ ref('a') }",
        "select a {{ f() }} as b from t where {{ c }}",
        "select * from {{ ref() }}",
        "select * from {{ source('a') }}",
        "select * from {{ ref('a' 'b') }}",
        "{% if x %}select 1 {{ x }}",
        "{% macro m() %}select 1 from t",
        "{% macro m(a, b) %}\n  alter table {{ a }} rename to {{ b }}\n{%- endmacro -",
    ] {
        let p = projected("macros/m.sql", src);
        for dialect in [SqlDialect::BigQuery, SqlDialect::Redshift] {
            let p = project("m.sql", src, false, dialect).expect("a template");
            assert!(!accepted(&p.masked, dialect), "{src}");
        }
        let fine = accepted(&p.masked, SqlDialect::Generic);
        assert!(!fine, "{src}");
    }
    // An unclosed macro is still a symbol, and its text is read.
    let p = projected("macros/m.sql", "{% macro m() %}select 1 from t");
    assert_eq!(p.entities[0].name, "m");
    // Options of CREATE are parts on purpose.
    for src in [
        "{% macro m(c) %}partition by {{ c }}{% endmacro %}",
        "{% macro m(c) %}comment '{{ c }}'{% endmacro %}",
        "{% macro m(c) %}{{ c }} where a = 1{% endmacro %}",
        "{% macro m(c) %}create view {{ this }} as {{ c }}{% endmacro %}",
    ] {
        assert!(projected("macros/m.sql", src).problems.is_empty(), "{src}");
    }
}

#[test]
fn a_dbt_project_makes_models_of_plain_queries() {
    let file = |path: &str, src: &str| File {
        id: format!("file:{path}"),
        path: path.into(),
        language: if path.ends_with("sql") { "SQL" } else { "YAML" }.into(),
        content: src.into(),
        ..Default::default()
    };
    let mut inv = Inventory {
        files: vec![
            file("shop/dbt_project.yml", "name: shop"),
            file("shop/models/a.sql", "select 1"),
            file("shop/functions/half.sql", "value / 2"),
            file("shop/functions/bad.sql", "value / / 2"),
            file("other/models/a.sql", "select 1"),
        ],
        ..Default::default()
    };
    for path in ["shop/functions/half.sql", "shop/functions/bad.sql"] {
        inv.failures.push(crate::syntax::diagnostic(
            path,
            "E_PARSE_ERROR",
            String::new(),
        ));
    }
    let found = |inv: &Inventory| {
        let all = inv.files.iter().flat_map(|f| &f.symbols);
        all.map(|s| format!("{} {}", s.file_path, s.signature))
            .collect::<Vec<_>>()
    };
    // A second time, as with files from the cache.
    for _ in 0..2 {
        declare_models(&mut inv);
        assert_eq!(
            found(&inv),
            [
                "shop/models/a.sql dbt model a",
                "shop/functions/half.sql dbt function half",
                "shop/functions/bad.sql dbt function bad",
            ]
        );
        assert_eq!(inv.failures.len(), 1, "{:?}", inv.failures);
        assert_eq!(inv.failures[0].file_path, "shop/functions/bad.sql");
    }
    inv.files.remove(0);
    declare_models(&mut inv);
    assert!(found(&inv).is_empty());
}

#[test]
fn a_dispatch_is_ambiguous() {
    let src = "{% macro m() %}{{ adapter.dispatch('m')() }}{% endmacro %}{% macro a__m() %}1{% endmacro %}{% macro b__m() %}1{% endmacro %}{% macro c() %}{{ m() }}{% endmacro %}";
    let mut f = File {
        id: "file:m.sql".into(),
        path: "m.sql".into(),
        language: "SQL".into(),
        content: src.into(),
        ..Default::default()
    };
    f.symbols = crate::symbols::records("k", &f, projected("m.sql", src).entities);
    let inv = Inventory {
        files: vec![f],
        ..Default::default()
    };
    let mut found = Vec::new();
    Models::new(&inv).resolve(&inv.files[0], &mut |r| {
        found.push((
            r.provenance.to_string(),
            r.resolution.to_string(),
            r.confidence,
        ))
    });
    assert_eq!(
        found,
        [
            ("AMBIGUOUS".into(), "name_only".into(), 0.6),
            ("AMBIGUOUS".into(), "name_only".into(), 0.6),
            ("EXTRACTED".into(), "exact".into(), 0.95),
        ]
    );
}

/// Symbols, table uses and failures of a repository that is read as usual.
#[cfg(test)]
fn graph(files: &[(&str, &str)]) -> Vec<String> {
    let mut inv = Inventory {
        full: true,
        files: files
            .iter()
            .map(|(path, src)| File {
                id: format!("file:{path}"),
                path: (*path).into(),
                language: if path.ends_with("sql") { "SQL" } else { "YAML" }.into(),
                content: (*src).into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut rows: Vec<_> = inv
        .failures
        .iter()
        .map(|d| format!("{} {}", d.code, d.file_path))
        .collect();
    let mut names = HashMap::new();
    for s in inv.files.iter().flat_map(|f| &f.symbols) {
        names.insert(s.id.clone(), s.qualified_name.to_string());
        rows.push(format!("{} {}", s.kind, s.qualified_name));
    }
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            let end = |id: &String| names.get(id).unwrap_or(id).clone();
            if matches!(r.kind.as_str(), "USES_TYPE" | "CALLS") {
                rows.push(format!("{} > {}", end(&r.from_id), end(&r.to_id)));
            }
        },
        None,
    );
    rows.sort();
    rows
}

/// The certainty of each relation between two files that are read as usual.
#[cfg(test)]
fn edges(files: &[(&str, &str)]) -> Vec<String> {
    let mut inv = Inventory {
        full: true,
        files: files
            .iter()
            .map(|(path, src)| File {
                id: format!("file:{path}"),
                path: (*path).into(),
                language: if path.ends_with("sql") { "SQL" } else { "YAML" }.into(),
                content: (*src).into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut names = HashMap::new();
    for s in inv.files.iter().flat_map(|f| &f.symbols) {
        names.insert(s.id.clone(), s.qualified_name.to_string());
    }
    let mut rows = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            let end = |id: &String| names.get(id).unwrap_or(id).clone();
            if matches!(r.kind.as_str(), "USES_TYPE" | "CALLS") {
                let ends = format!("{} > {}", end(&r.from_id), end(&r.to_id));
                rows.push(format!("{ends} {} {}", r.resolution, r.confidence));
            }
        },
        None,
    );
    rows.sort();
    rows
}

// The dialect reads what the template leaves, whatever reader it has.
#[test]
fn a_template_composes_with_the_dialect_of_its_file() {
    let own = [
        (
            "postgresql",
            "select a::int, b ->> 'x' from raw where c ~* 'y'",
        ),
        ("sqlite", "select a from raw where b glob 'x*'"),
    ];
    let folders = std::iter::once("plain").chain(
        SqlDialect::ALL
            .into_iter()
            .filter_map(|d| d.names())
            .map(|n| n.0),
    );
    let shared = folders.map(|folder| (folder, "select a from raw"));
    for (folder, body) in shared.chain(own) {
        let model = format!(
            "{{{{ config(materialized='view') }}}}\n{body}\n{{% if x %}} union all select 1 from more {{% else %}} union all select 1 from {{{{ ref('base') }}}}, raw {{% endif %}}"
        );
        let (ddl, m, base) = (
            format!("{folder}/ddl.sql"),
            format!("{folder}/models/m.sql"),
            format!("{folder}/models/base.sql"),
        );
        let files = [
            (
                ddl.as_str(),
                "create table raw (a int); create table more (a int);",
            ),
            (m.as_str(), model.as_str()),
            (base.as_str(), "select 1 as a from {{ source('s', 't') }}"),
        ];
        assert_eq!(
            graph(&files),
            [
                "base > external:type:s.t",
                "m > base",
                "m > more",
                "m > raw",
                "table base",
                "table m",
                "table more",
                "table raw",
            ],
            "{folder}"
        );
        let text = "create view {{ this }} as select split_part(a) from raw; create table t_{{ x }} (a int); -- {% macro split_part(a) %}{% endmacro %}";
        // A view is alone in its batch there.
        let text = if folder == "sqlserver" {
            text.replace("; create", "\nGO\ncreate")
        } else {
            text.to_owned()
        };
        let found = graph(&[files[0], (m.as_str(), text.as_str())]);
        assert_eq!(
            found[1..3],
            ["function split_part", "table more"],
            "{folder} {found:?}"
        );
        let broken = model.replace("from raw", "fom raw where group");
        let files = [files[0], (m.as_str(), broken.as_str())];
        let found = graph(&files);
        assert!(
            found.iter().any(|r| r.starts_with("E_")),
            "{folder} {found:?}"
        );
    }
}

// Oracle holds JavaScript in the braces of a template. It is neither a tag nor
// the start of a string, and a template around it is still one.
#[test]
fn the_source_of_a_javascript_routine_is_no_template() {
    let routine = "create function f(n number) return number as mle language javascript pure\n{{ let x = \"it's\"; return n; }};\n/\n";
    assert!(!has_tags(routine));
    assert_eq!(without_tags(routine), routine);
    let tagged = format!("{routine}select a from {{{{ ref('b') }}}}");
    assert_eq!(tags(&tagged).len(), 1);
    assert!(has_tags("select language {{ x }}"));
    let found = graph(&[(
        "oracle/f.sql",
        &format!("{routine}create table t (a number);"),
    )]);
    assert_eq!(found, ["function f", "table t"]);
}
