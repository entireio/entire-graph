//! Prepare SQL for the shared grammar. Each dialect's rules project its own
//! syntax and recover the declarations that the grammar cannot read.
use super::*;
use std::sync::LazyLock;
#[path = "sql/cockroachdb.rs"]
mod cockroachdb;
#[path = "sql/dialects.rs"]
mod dialects;
#[path = "sql/oracle.rs"]
mod oracle;
#[path = "sql/postgresql.rs"]
mod postgresql;
#[path = "sql/shared.rs"]
mod shared;
#[path = "sql/sqlite.rs"]
mod sqlite;
#[path = "sql/sqlserver.rs"]
mod sqlserver;
#[path = "tables.rs"]
pub(crate) mod tables;
use dialects::{SqlDialect, SqlRules, SqlView};
use shared::*;

pub(super) fn calls(src: &str) -> String {
    let dialect = SqlDialect::Generic.pipeline().base;
    (dialect.rules().calls)(src)
}

pub(super) struct Prepared {
    pub masked: Vec<u8>,
    pub ddl: Vec<Entity>,
    pub invalid_hint: Option<usize>,
    pub tree: Option<Tree>,
}

pub(super) fn prepare(src: &[u8]) -> Prepared {
    prepared(src, SqlDialect::Generic, false)
}

fn prepared(src: &[u8], dialect: SqlDialect, in_do_block: bool) -> Prepared {
    let pipeline = dialect.pipeline();
    let base = pipeline.base.rules();
    let mut raw = src.to_vec();
    (base.inline_data)(src, &mut raw);
    let mut masked = scan(&raw, Mask::Comments);
    let mut result = Vec::new();
    if std::str::from_utf8(&masked).is_err() {
        return Prepared {
            masked,
            ddl: result,
            invalid_hint: None,
            tree: None,
        };
    }
    (base.routines)(&mut SqlView {
        dialect,
        src,
        masked: &mut masked,
        code: Vec::new(),
        batches: Vec::new(),
        declarations: &mut result,
        in_do_block,
    });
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
            };
        }
    }
    let invalid_hint = clauses(dialect, &mut masked);
    Prepared {
        masked,
        ddl: result,
        invalid_hint,
        tree: None,
    }
}

// Rewrite delimiters and unsupported headers only in the view without
// comments and literals.
fn guess(dialect: SqlDialect, src: &[u8], masked: &mut [u8], declarations: &mut Vec<Entity>) {
    let code = scan(masked, Mask::Literals);
    let mut view = SqlView {
        dialect,
        src,
        masked,
        code,
        batches: Vec::new(),
        declarations,
        in_do_block: false,
    };
    for guess in dialect.pipeline().guesses {
        let rules = guess.rules();
        (rules.quoting)(&mut view);
        (rules.boundaries)(&mut view);
        (rules.routines)(&mut view);
    }
}

fn clauses(dialect: SqlDialect, masked: &mut [u8]) -> Option<usize> {
    let search = scan(masked, Mask::Literals);
    let mut invalid_hint = None;
    for dialect in dialect.pipeline().clauses {
        let hint = (dialect.rules().clauses)(masked, &search);
        invalid_hint = invalid_hint.or(hint);
    }
    mask_constraints(masked, &search);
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
        inv.failures.iter().any(|f| f.code == "E_PARSE_ERROR"),
        "{sql}: {:?}",
        symbols(&inv)
    );
}
