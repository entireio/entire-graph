//! The dialects of SQL and the rules each one contributes. A dialect with code
//! has a file of its own beside this one. All of them share one grammar, so a
//! rule projects the dialect's syntax onto it and keeps every byte offset.
use super::*;

/// The dialect of one SQL file. `Dialect` in `extract/dialect.rs` is
/// unrelated: it selects another grammar for ArkTS, Luau and Rattle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// Nothing constructs the dialects without rules until phase 3 of trail 3824
// detects them.
#[expect(dead_code)]
pub(super) enum SqlDialect {
    /// Undetermined. The file gets the rules of every dialect that has any.
    Generic,
    PostgreSql,
    Sqlite,
    SqlServer,
    MySql,
    MariaDb,
    Oracle,
    BigQuery,
    Snowflake,
    Redshift,
    /// Databricks and Spark.
    Databricks,
    Hive,
    /// Trino and Presto.
    Trino,
    ClickHouse,
    DuckDb,
    Db2,
    Teradata,
    CockroachDb,
}

/// One file while its dialect's rules rewrite it.
pub(super) struct SqlView<'a> {
    pub dialect: SqlDialect,
    /// The text as written.
    pub src: &'a [u8],
    /// What the grammar will read, with comments blanked.
    pub masked: &'a mut [u8],
    /// `masked` with the contents of literals and quoted names blanked too.
    /// Empty while the base dialect runs, and not updated by every edit.
    pub code: Vec<u8>,
    /// Where each batch ends, in order.
    pub batches: Vec<usize>,
    /// Declarations read from text that the grammar cannot parse.
    pub declarations: &'a mut Vec<Entity>,
    /// A DO block cannot contain another.
    pub in_do_block: bool,
}

/// What a dialect contributes, in the order the rules run.
pub(super) struct SqlRules {
    /// Statement boundaries: blank data that the file carries between its
    /// statements. Runs on the original text, before the scan for literals.
    pub inline_data: fn(src: &[u8], masked: &mut [u8]),
    /// Quoting: spell names the way the grammar quotes them.
    pub quoting: fn(&mut SqlView),
    /// Statement boundaries: replace separators the grammar does not know.
    /// Refreshes `code`, so that `routines` sees the new separators.
    pub boundaries: fn(&mut SqlView),
    /// Routine headers and bodies, and other declarations without a node in
    /// the grammar. Emit the declaration and leave the grammar what it can read.
    pub routines: fn(&mut SqlView),
    /// Project the remaining clauses. The second argument is `masked` without
    /// literals. Returns the offset of a clause that is invalid even in the dialect.
    pub clauses: fn(masked: &mut [u8], search: &[u8]) -> Option<usize>,
    /// Call syntax: the text in which the binder looks for calls. All dialects
    /// share one reader until phase 5 adds `EXEC`.
    pub calls: fn(&str) -> String,
}

impl SqlRules {
    pub const DEFAULT: Self = Self {
        inline_data: |_, _| {},
        quoting: |_| {},
        boundaries: |_| {},
        routines: |_| {},
        clauses: |_, _| None,
        calls: shared::calls,
    };
}

/// Which dialects' rules read a file, and in what order.
pub(super) struct Pipeline {
    /// Runs first. Only its `inline_data` and `routines` apply, since the
    /// sole base so far has no other rules.
    pub base: SqlDialect,
    /// Run next, unless the file contains brackets or `GO` and the grammar
    /// accepts it with those left alone.
    pub guesses: &'static [SqlDialect],
    /// Whose `clauses` run last. They also run in that first attempt.
    pub clauses: &'static [SqlDialect],
}

const GENERIC: Pipeline = Pipeline {
    base: SqlDialect::PostgreSql,
    guesses: &[
        SqlDialect::Sqlite,
        SqlDialect::SqlServer,
        SqlDialect::Oracle,
    ],
    clauses: &[
        SqlDialect::Oracle,
        SqlDialect::PostgreSql,
        SqlDialect::CockroachDb,
    ],
};

impl SqlDialect {
    /// Every dialect still reads like an undetermined file. Phases 5 to 8 give
    /// each its own pipeline.
    pub fn pipeline(self) -> &'static Pipeline {
        &GENERIC
    }

    pub fn rules(self) -> &'static SqlRules {
        match self {
            Self::PostgreSql => &postgresql::RULES,
            Self::Sqlite => &sqlite::RULES,
            Self::SqlServer => &sqlserver::RULES,
            Self::Oracle => &oracle::RULES,
            Self::CockroachDb => &cockroachdb::RULES,
            _ => &SqlRules::DEFAULT,
        }
    }
}
