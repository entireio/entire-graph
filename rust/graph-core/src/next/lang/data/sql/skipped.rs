//! Statements that the reader of a dialect accepts without reading all of them,
//! because its rules let any word or token stand somewhere.
//!
//! Each reader lists them in `BaseView::skipped`. What it declares and uses for
//! them stays, but the verdict of the generic rules on such a statement stands
//! as well. Those rules do not know every statement of every dialect, so this
//! holds for the kinds that they handle.
use super::*;

/// The kinds of statement whose generic reading counts, by dialect: those of
/// which the generic rules accepted every one that the dialect's reader skipped
/// in files written for that dialect, with at least two of them in the files.
const KINDS: &[(SqlDialect, &[&str])] = &[
    (
        SqlDialect::BigQuery,
        &["DROP MATERIALIZED", "LOAD", "SHOW TABLES"],
    ),
    (
        SqlDialect::Snowflake,
        &["DROP MATERIALIZED", "DROP ROLE", "DROP USER"],
    ),
    (
        SqlDialect::Redshift,
        &[
            "ALTER DEFAULT",
            "ALTER ROLE",
            "ALTER TABLE",
            "COPY",
            "CREATE GROUP",
            "CREATE ROLE",
            "DROP GROUP",
            "DROP MATERIALIZED",
            "RESET",
            "SHOW ALL",
        ],
    ),
    (
        SqlDialect::Databricks,
        &["COPY", "DROP MATERIALIZED", "REVOKE"],
    ),
    (
        SqlDialect::Hive,
        &[
            "ALTER USER",
            "CREATE ROLE",
            "CREATE USER",
            "DROP MATERIALIZED",
            "DROP ROLE",
            "DROP TRIGGER",
            "DROP USER",
            "GRANT",
            "REVOKE",
            "SET ROLE",
        ],
    ),
    (
        SqlDialect::Trino,
        &["DROP MATERIALIZED", "REFRESH MATERIALIZED", "SHOW CREATE"],
    ),
];

fn handled(dialect: SqlDialect, statement: &[u8]) -> bool {
    let first: Vec<_> = statement
        .split(|b| !super::keyword_char(*b))
        .filter(|w| !w.is_empty())
        .take(2)
        .collect();
    // COPY JOB manages jobs and shares no more than the word.
    let job = first.get(1).is_some_and(|w| w.eq_ignore_ascii_case(b"JOB"));
    let kinds = KINDS.iter().find(|(d, _)| *d == dialect);
    !job && kinds.is_some_and(|(_, kinds)| {
        kinds.iter().any(|kind| {
            let words: Vec<_> = kind.split(' ').collect();
            first.len() >= words.len()
                && words
                    .iter()
                    .zip(&first)
                    .all(|(w, f)| f.eq_ignore_ascii_case(w.as_bytes()))
        })
    })
}

/// Mark each skipped statement that the generic rules reject.
pub(super) fn stand(dialect: SqlDialect, src: &[u8], masked: &mut [u8], skipped: &[Range<usize>]) {
    if skipped.is_empty() || !KINDS.iter().any(|(d, _)| *d == dialect) {
        return;
    }
    let text = dialect.scan(src, Mask::Comments);
    for span in skipped {
        let statement = &text[span.clone()];
        if !handled(dialect, statement) {
            continue;
        }
        // The generic rules read COPY only with a semicolon after it, which the
        // last statement of a file does not need.
        let ended = statement.trim_ascii_end().ends_with(b";");
        let end: &[u8] = if ended { b"" } else { b";" };
        let whole = [statement, end].concat();
        if clean_tree(&prepare(&whole, SqlDialect::Generic).masked).is_none() {
            // No statement of the grammar starts like this.
            masked[span.start] = b')';
        }
    }
}
