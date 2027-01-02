//! Prepare SQL for the shared grammar. Each dialect's rules project its own
//! syntax and recover the declarations that the grammar cannot read.
use super::*;
use std::ops::Range;
use std::sync::LazyLock;
#[path = "sql/bigquery.rs"]
mod bigquery;
#[path = "sql/clickhouse.rs"]
mod clickhouse;
#[path = "sql/cockroachdb.rs"]
mod cockroachdb;
#[path = "sql/damage.rs"]
mod damage;
#[path = "sql/databricks.rs"]
mod databricks;
#[path = "sql/db2.rs"]
mod db2;
#[path = "sql/detect.rs"]
mod detect;
#[path = "sql/dialects.rs"]
mod dialects;
#[path = "sql/duckdb.rs"]
mod duckdb;
#[path = "sql/engines.rs"]
mod engines;
#[path = "sql/fallback.rs"]
pub(crate) mod fallback;
#[path = "sql/grammar.rs"]
mod grammar;
#[path = "sql/hive.rs"]
mod hive;
#[path = "sql/lists.rs"]
mod lists;
#[path = "sql/mysql.rs"]
mod mysql;
#[path = "sql/names.rs"]
pub(crate) mod names;
#[path = "sql/oracle.rs"]
mod oracle;
#[path = "sql/passes.rs"]
pub(crate) mod passes;
#[path = "sql/postgresql.rs"]
mod postgresql;
#[path = "sql/redshift.rs"]
mod redshift;
#[path = "sql/shared.rs"]
mod shared;
#[path = "sql/skipped.rs"]
mod skipped;
#[path = "sql/snowflake.rs"]
mod snowflake;
#[path = "sql/sqlite.rs"]
mod sqlite;
#[path = "sql/sqlserver.rs"]
mod sqlserver;
#[path = "sql/statements.rs"]
mod statements;
#[path = "tables.rs"]
pub(crate) mod tables;
#[path = "sql/templated.rs"]
pub(crate) mod templated;
#[path = "sql/teradata.rs"]
mod teradata;
#[path = "sql/trino.rs"]
mod trino;
#[path = "sql/warehouse.rs"]
mod warehouse;
pub(crate) use detect::Detected;
pub(crate) use dialects::SqlDialect;
use dialects::{BaseRules, BaseView, SqlRules, SqlView, TableSites, Template, TemplateRules};
use shared::*;

/// What a file is read as. Every reader of a SQL file asks this, so that its
/// declarations, calls and table references follow the same dialect.
pub(super) fn detect(path: &str, src: &[u8]) -> Detected {
    if crate::next::use_family("SQL") {
        detect::detect(path, src)
    } else {
        // Other routes read all SQL alike. A dialect's rules must not reach them.
        SqlDialect::Generic.into()
    }
}

/// The rules for template tags. The one place to register them.
const TEMPLATES: &TemplateRules = &templated::RULES;

fn templates() -> &'static TemplateRules {
    #[cfg(test)]
    if let Some(rules) = dialects::TEMPLATE_HOOKS.get() {
        return rules;
    }
    if crate::next::use_family("SQL") {
        TEMPLATES
    } else {
        &TemplateRules::NONE
    }
}

/// Whether a template wrote this declared name.
pub(super) fn generated_name(name: &str) -> bool {
    (templates().generated_name)(name)
}

fn template(path: &str, src: &[u8], dialect: SqlDialect) -> Option<Template> {
    let template = (templates().project)(path, std::str::from_utf8(src).ok()?, dialect);
    template.filter(|t| t.masked.len() == src.len())
}

/// The text that every reader of a file starts from, once it is plain SQL.
fn opened(src: &[u8], dialect: SqlDialect) -> Vec<u8> {
    let mut masked = src.to_vec();
    (dialect.rules().client)(src, &mut masked);
    masked
}

impl File {
    /// What was decided for the whole repository before the file was read.
    /// For a file on its own, what its path and text say.
    pub(crate) fn sql(&self) -> Detected {
        *self.sql.get_or_init(|| detect(&self.path, &self.content))
    }

    /// Whether table names fold as in SQLite.
    pub(crate) fn sqlite(&self) -> bool {
        if crate::next::use_family("SQL") {
            self.sql().dialect == SqlDialect::Sqlite
        } else {
            detect::production(&self.path) == SqlDialect::Sqlite
        }
    }

    /// The dialect to record on the file. Only the data family records one,
    /// and only on positive evidence.
    pub(crate) fn recorded_dialect(&self) -> Option<std::borrow::Cow<'static, str>> {
        let records = self.language == "SQL" && !self.skip && crate::next::use_family("SQL");
        records.then(|| self.sql().recorded())?
    }
}

pub(super) fn calls(f: &File, src: &str) -> String {
    let file = f.sql();
    let base = file.dialect.pipeline().base;
    let rules = file.dialect.rules();
    let plain = (templates().calls)(src, file.dialect);
    let text = opened(plain.as_bytes(), file.dialect);
    let mut code = match rules.scan {
        Some(scan) => scan(&text, Mask::Calls),
        None => (base.calls)(std::str::from_utf8(&text).unwrap_or(&plain)).into_bytes(),
    };
    (rules.call_forms)(&plain, &mut code);
    // Every other route reads these names as the library does.
    if crate::next::use_family("SQL") {
        lists::drop_lists(&mut code, plain.as_bytes(), file.dialect);
    }
    // The binder reads positions in this text as positions in the file.
    debug_assert_eq!(code.len(), src.len());
    String::from_utf8(code)
        .ok()
        .filter(|code| code.len() == src.len())
        .unwrap_or_else(|| src.to_owned())
}

/// The grammar ends the signature of a routine before `RETURN 1`. Every reader
/// of a dialect keeps what is on the first line, so this does too for the one
/// that leaves routines to the grammar.
pub(super) fn complete_signatures(detected: Detected, src: &[u8], entities: &mut [Entity]) {
    if detected.dialect != SqlDialect::CockroachDb {
        return;
    }
    for e in entities.iter_mut().filter(|e| e.kind == "function") {
        let Some(block) = src.get(e.source_start_byte..e.source_end_byte) else {
            continue;
        };
        let block = String::from_utf8_lossy(block);
        let line = normalize(block.lines().next().unwrap_or_default());
        let body = line.strip_prefix(&e.signature).map(str::trim_start);
        let word = body.and_then(|b| b.split_ascii_whitespace().next());
        if word.is_some_and(|w| w.eq_ignore_ascii_case("return")) {
            e.signature = line.trim_end_matches([';', ' ']).to_owned();
            e.fingerprint = fingerprint(e, &block);
        }
    }
}

/// Report a file the grammar rejects by its dialect, where no rules read that
/// dialect. What could be read stays in the graph.
pub(super) fn name_unhandled_dialect(detected: Detected, failures: &mut [Diagnostic]) {
    let unhandled = detected
        .dialect
        .names()
        .filter(|_| !detected.dialect.handled());
    let Some(name) = detected.foreign.or(unhandled.map(|n| n.1)) else {
        return;
    };
    for failure in failures.iter_mut().filter(|f| f.code == "E_PARSE_ERROR") {
        failure.code = "E_UNSUPPORTED_DIALECT".into();
        failure.effect_on_semantic_completeness =
            "declarations and relations that the shared SQL rules could not read are missing"
                .into();
        failure.detail = format!(
            "the {name} dialect of SQL is not supported{}: {}",
            if detected.templated {
                ", and the file holds template tags"
            } else {
                ""
            },
            failure.detail
        );
    }
}

/// Say what is wrong with the tags where the grammar only found a mark.
pub(super) fn explain_tags(tags: &[(usize, String)], src: &[u8], failures: &mut [Diagnostic]) {
    let Some(failure) = failures.iter_mut().find(|f| f.code == "E_PARSE_ERROR") else {
        return;
    };
    for (at, problem) in tags.iter().take(3) {
        let before = &src[..(*at).min(src.len())];
        let line = 1 + before.iter().filter(|c| **c == b'\n').count();
        failure
            .detail
            .push_str(&format!("; line {line}: {problem}"));
    }
}

pub(super) struct Prepared {
    pub masked: Vec<u8>,
    pub ddl: Vec<Entity>,
    pub invalid_hint: Option<usize>,
    pub tree: Option<Tree>,
    /// What is wrong with the file's template tags, and where.
    pub tags: Vec<(usize, String)>,
    /// Statements that the reader accepted without reading all of them.
    pub skipped: Vec<Range<usize>>,
}

/// Prepare the text of a whole file.
pub(super) fn prepare_file(path: &str, src: &[u8], file: Detected) -> Prepared {
    let Some(template) = template(path, src, file.dialect) else {
        return prepare(src, file.dialect);
    };
    let mut prepared = prepare(&template.masked, file.dialect);
    prepared
        .ddl
        .retain(|e| !templated::invented_entity(&template, e));
    prepared.ddl.extend(template.entities);
    prepared.tags = template.problems;
    prepared
}

fn prepare(src: &[u8], dialect: SqlDialect) -> Prepared {
    let mut raw = opened(src, dialect);
    let filled = names::fill(&mut raw, dialect);
    let mut prepared = prepared(src, raw, dialect, false);
    for entity in &mut prepared.ddl {
        for (word, written) in &filled {
            let parts = entity
                .name
                .split('.')
                .map(|p| if p == word { written } else { p });
            entity.name = parts.collect::<Vec<_>>().join(".");
        }
    }
    prepared
}

/// `raw` is `src` as `opened` left it.
fn prepared(src: &[u8], mut raw: Vec<u8>, dialect: SqlDialect, in_do_block: bool) -> Prepared {
    let base = dialect.pipeline().base;
    (base.inline_data)(src, &mut raw);
    let mut masked = dialect.scan(&raw, Mask::Comments);
    let (mut result, mut skipped) = (Vec::new(), Vec::new());
    if std::str::from_utf8(&masked).is_err() {
        return Prepared {
            masked,
            ddl: result,
            invalid_hint: None,
            tree: None,
            tags: Vec::new(),
            skipped,
        };
    }
    (base.routines)(&mut BaseView {
        dialect,
        src,
        masked: &mut masked,
        declarations: &mut result,
        skipped: &mut skipped,
        in_do_block,
    });
    skipped::stand(dialect, src, &mut masked, &skipped);
    // The grammar's identifiers stop at Latin Extended-A.
    if !masked.is_ascii() {
        super::mask::identifiers(&mut masked, super::mask::Names::Sql);
    }
    // GO and square brackets also occur in ordinary PostgreSQL. Try
    // the grammar with the original tokens before rewriting for T-SQL.
    let ambiguous = masked.contains(&b'[')
        || masked
            .split(|&c| c == b'\n')
            .any(|line| line.trim_ascii().eq_ignore_ascii_case(b"go"));
    if ambiguous {
        let mut original = masked.clone();
        let hint = clauses(dialect, &mut original);
        if let Some(tree) = clean_tree(&original) {
            return Prepared {
                masked: original,
                ddl: result,
                invalid_hint: hint,
                tree: Some(tree),
                tags: Vec::new(),
                skipped,
            };
        }
    }
    guess(dialect, src, &mut masked, &mut result);
    // SQLite accepts referential actions after a foreign key. Preserve
    // them if projecting the trigger headers was sufficient for parsing.
    if result.iter().any(|ddl| ddl.kind == "trigger") {
        if let Some(tree) = clean_tree(&masked) {
            return Prepared {
                masked,
                ddl: result,
                invalid_hint: None,
                tree: Some(tree),
                tags: Vec::new(),
                skipped,
            };
        }
    }
    let invalid_hint = clauses(dialect, &mut masked);
    Prepared {
        masked,
        ddl: result,
        invalid_hint,
        tree: None,
        tags: Vec::new(),
        skipped,
    }
}

// Rewrite delimiters and unsupported headers only in the view without
// comments and literals.
fn guess(dialect: SqlDialect, src: &[u8], masked: &mut [u8], declarations: &mut Vec<Entity>) {
    let code = dialect.scan(masked, Mask::Literals);
    let mut view = SqlView {
        dialect,
        src,
        masked,
        code,
        batches: Vec::new(),
        declarations,
    };
    for guess in dialect.pipeline().guesses {
        let rules = guess.rules();
        (rules.quoting)(&mut view);
        (rules.boundaries)(&mut view);
        (rules.routines)(&mut view);
    }
}

fn clauses(dialect: SqlDialect, masked: &mut [u8]) -> Option<usize> {
    let search = dialect.scan(masked, Mask::Literals);
    let mut invalid_hint = None;
    for dialect in dialect.pipeline().clauses {
        let hint = (dialect.rules().clauses)(masked, &search);
        invalid_hint = invalid_hint.or(hint);
    }
    mask_constraints(masked, &search, dialect);
    invalid_hint
}

/// The published symbols of one file as `kind name`, without its diagnostics.
#[cfg(test)]
fn symbols(inv: &Inventory) -> Vec<String> {
    inv.files[0]
        .symbols
        .iter()
        .map(|s| format!("{} {}", s.kind, s.qualified_name))
        .collect()
}

#[cfg(test)]
fn inventory(sql: &str) -> Inventory {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:schema.sql".into(),
            path: "schema.sql".into(),
            language: "SQL".into(),
            content: sql.into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    inv
}

/// The table uses of one file as `user > table`.
#[cfg(test)]
fn table_edges(path: &str, sql: &str) -> Vec<String> {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: format!("file:{path}"),
            path: path.into(),
            language: "SQL".into(),
            content: sql.into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let short = |id: &str| id.rsplit([':', '/']).next().unwrap_or(id).to_owned();
    let mut edges = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "USES_TYPE" {
                edges.push(format!("{} > {}", short(&r.from_id), short(&r.to_id)));
            }
        },
        None,
    );
    edges
}

#[cfg(test)]
fn assert_symbols(sql: &str, expected: &[&str]) {
    let inv = inventory(sql);
    assert!(inv.failures.is_empty(), "{sql}: {:?}", inv.failures);
    assert_eq!(symbols(&inv), expected, "{sql}");
}

#[cfg(test)]
fn assert_invalid(sql: &str) {
    let inv = inventory(sql);
    assert!(
        inv.failures
            .iter()
            .any(|f| matches!(f.code.as_str(), "E_PARSE_ERROR" | "E_UNSUPPORTED_DIALECT")),
        "{sql}: {:?}",
        symbols(&inv)
    );
}
