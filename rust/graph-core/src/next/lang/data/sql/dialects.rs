//! The dialects of SQL and the rules each one contributes. A dialect with code
//! has a file of its own beside this one. All of them share one grammar, so a
//! rule projects the dialect's syntax onto it and keeps every byte offset.
use super::*;

/// The dialect of one SQL file. `Dialect` in `extract/dialect.rs` is
/// unrelated: it selects another grammar for ArkTS, Luau and Rattle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// Nothing detects a dialect yet, so those without rules are never constructed.
// Remove this attribute once detection constructs them. Do not keep it satisfied.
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

/// The rules that read every file of a pipeline first, on its original text.
/// This is a type of its own so that a dialect whose rules need the scan for
/// literals or the batches in `SqlView` cannot be made a base by mistake.
pub(super) struct BaseRules {
    /// Statement boundaries: blank data that the file carries between its
    /// statements. Runs before the scan for literals.
    pub inline_data: fn(src: &[u8], masked: &mut [u8]),
    /// Routine headers and bodies that the scan for literals would hide.
    pub routines: fn(&mut BaseView),
    /// Call syntax: the text in which the binder looks for calls.
    pub calls: fn(&str) -> String,
}

pub(super) struct BaseView<'a> {
    pub dialect: SqlDialect,
    /// The text with comments blanked.
    pub masked: &'a mut [u8],
    /// Declarations read from text that the grammar cannot parse.
    pub declarations: &'a mut Vec<Entity>,
    /// Whether this is the body of a DO block. A block cannot hold another.
    pub in_do_block: bool,
}

/// What a dialect contributes after the base, in the order the rules run.
pub(super) struct SqlRules {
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
}

pub(super) struct SqlView<'a> {
    /// The text as written.
    pub src: &'a [u8],
    /// What the grammar will read, with comments blanked.
    pub masked: &'a mut [u8],
    /// `masked` with the contents of literals and quoted names blanked too.
    /// Not updated by every edit.
    pub code: Vec<u8>,
    /// Where each batch ends, in order.
    pub batches: Vec<usize>,
    /// Declarations read from text that the grammar cannot parse.
    pub declarations: &'a mut Vec<Entity>,
}

impl SqlRules {
    pub const DEFAULT: Self = Self {
        quoting: |_| {},
        boundaries: |_| {},
        routines: |_| {},
        clauses: |_, _| None,
    };
}

/// Which rules read a file, and in what order.
pub(super) struct Pipeline {
    pub base: &'static BaseRules,
    /// Run next, unless the file contains brackets or `GO` and the grammar
    /// accepts it with those left alone. Their `clauses` do not run here.
    pub guesses: &'static [SqlDialect],
    /// Whose `clauses` run last. They also run in that first attempt.
    pub clauses: &'static [SqlDialect],
}

const GENERIC: Pipeline = Pipeline {
    base: &postgresql::BASE,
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
    /// Every dialect reads like an undetermined file until it has a pipeline
    /// of its own.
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

// Pins current behaviour, not desired behaviour. SQLite runs before GO becomes
// a semicolon, so its trigger has no terminator yet and hides what follows.
#[test]
fn undetermined_files_try_sqlite_before_sql_server() {
    let sql = "CREATE TABLE t1 (a INT);
CREATE TRIGGER g AFTER INSERT ON t1 BEGIN INSERT INTO t1 VALUES (1); END
GO
CREATE TABLE t2 (a INT);";
    assert_invalid(sql);
    assert_eq!(symbols(&inventory(sql)), ["table t1"]);
}

// Pins current behaviour, not desired behaviour. The semicolon from GO also
// completes an Oracle package, which needs one after its END.
#[test]
fn undetermined_files_try_sql_server_before_oracle() {
    assert_symbols(
        "CREATE PACKAGE p AS PROCEDURE f; END p\nGO\nCREATE TABLE t (a INT);",
        &["module p", "function p.f", "table t"],
    );
}

// Pins current behaviour, not desired behaviour. Where matches overlap, the
// last rule to run wins. Each input holds such an overlap for two neighbours.
#[test]
fn undetermined_files_keep_the_order_of_clauses() {
    for (sql, expected) in [
        // Oracle, then PostgreSQL, which hides the whole statement.
        (
            "ALTER TABLE t ADD (b VARCHAR2(9)); SELECT 1;",
            "                                   SELECT 1;",
        ),
        // PostgreSQL, then CockroachDB, whose index has the name of a type.
        (
            "SELECT * FROM a@bigserial WHERE id = 1;",
            "SELECT * FROM a           WHERE id = 1;",
        ),
        // PostgreSQL, then the constraints that all dialects share.
        (
            "CREATE TABLE a (d date, CHECK (d < current_date));",
            "CREATE TABLE a (d date, _ int                   );",
        ),
    ] {
        let p = super::prepare(sql.as_bytes());
        assert_eq!(String::from_utf8_lossy(&p.masked), expected);
    }
}
