//! Where each dialect looks for a bare name, and the names it defines itself.
//! The sources are in `notes/sql-qualified-names.md`.
use super::SqlDialect;
use std::collections::HashMap;
use std::sync::LazyLock;

/// What the schema of the calling object means for a bare name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Home {
    /// The dialect searches it, before all others.
    First,
    /// The session's search path, default schema or database decides. The
    /// caller's schema is no more than a guess.
    Path,
    /// Nobody knows the dialect. The caller's schema is the best guess.
    Unknown,
}

impl Home {
    pub fn of(dialect: SqlDialect) -> Self {
        use SqlDialect::*;
        match dialect {
            Oracle | SqlServer | MySql | MariaDb | Snowflake => Self::First,
            PostgreSql | CockroachDb | Redshift | DuckDb | Sqlite | Trino | Databricks | Hive
            | ClickHouse | BigQuery | Db2 | Teradata => Self::Path,
            Generic => Self::Unknown,
        }
    }
}

/// Whether a bare name is one that the system defines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Supplied {
    No,
    /// Some versions define it, or a related dialect does and nobody has listed
    /// the names of this one.
    Perhaps,
    Yes,
}

/// Whether the lists hold every name that the dialect itself defines. Without
/// that, a name that the search path does not explain can be one of them.
pub(super) fn lists_all(dialect: SqlDialect) -> bool {
    dialect == SqlDialect::PostgreSql
}

/// `name` is folded as the dialect does. Calls and tables have separate lists.
pub(super) fn supplied(dialect: SqlDialect, name: &str, call: bool) -> Supplied {
    use SqlDialect::*;
    let postgresql = || {
        let list = if call {
            &POSTGRESQL.functions
        } else {
            &POSTGRESQL.relations
        };
        match list.get(name) {
            Some(true) => Supplied::Yes,
            Some(false) => Supplied::Perhaps,
            None => Supplied::No,
        }
    };
    let (found, if_found) = match dialect {
        PostgreSql => return postgresql(),
        CockroachDb | Redshift => (postgresql() != Supplied::No, Supplied::Perhaps),
        Generic => (postgresql() != Supplied::No, Supplied::Perhaps),
        _ => (false, Supplied::No),
    };
    if found {
        if_found
    } else {
        Supplied::No
    }
}

/// Each name with whether all versions have it.
struct Names {
    functions: HashMap<&'static str, bool>,
    relations: HashMap<&'static str, bool>,
}

static POSTGRESQL: LazyLock<Names> = LazyLock::new(|| {
    let text = include_str!("postgresql_names.txt");
    let list = |head: &'static str| {
        let lines = text.lines().skip_while(move |line| *line != head).skip(1);
        lines
            .take_while(|line| !line.starts_with(['@', '#']))
            .flat_map(str::split_whitespace)
    };
    let both = |all: &'static str, some: &'static str| {
        let all = list(all).map(|name| (name, true));
        all.chain(list(some).map(|name| (name, false))).collect()
    };
    Names {
        functions: both("@functions", "@functions of some versions"),
        relations: both("@relations", "@relations of some versions"),
    }
});

#[test]
fn the_lists_hold_functions_and_relations() {
    use Supplied::*;
    for (dialect, name, call, expected) in [
        (SqlDialect::PostgreSql, "length", true, Yes),
        (SqlDialect::PostgreSql, "length", false, No),
        (SqlDialect::PostgreSql, "pg_class", false, Yes),
        (SqlDialect::PostgreSql, "pg_class", true, No),
        (SqlDialect::PostgreSql, "fn", true, No),
        (SqlDialect::PostgreSql, "trim", true, Yes),
        // Version 18 is the first, and version 14 the last.
        (SqlDialect::PostgreSql, "uuidv7", true, Perhaps),
        (SqlDialect::PostgreSql, "pg_start_backup", true, Perhaps),
        (SqlDialect::Redshift, "now", true, Perhaps),
        (SqlDialect::Generic, "now", true, Perhaps),
        (SqlDialect::Oracle, "now", true, No),
    ] {
        assert_eq!(
            supplied(dialect, name, call),
            expected,
            "{dialect:?} {name}"
        );
    }
}
