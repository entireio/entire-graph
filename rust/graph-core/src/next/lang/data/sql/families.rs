//! Where each dialect looks for a bare name, and the names it defines itself.
//! The sources are in `notes/sql-qualified-names.md`.
use super::SqlDialect;
use std::collections::HashSet;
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
    /// A related dialect defines it, and nobody has listed this one's names.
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
        list.contains(name)
    };
    let mysql = || call && MYSQL.contains(name.to_ascii_uppercase().as_str());
    let (found, if_found) = match dialect {
        PostgreSql => (postgresql(), Supplied::Yes),
        MySql | MariaDb => (mysql(), Supplied::Yes),
        CockroachDb | Redshift => (postgresql(), Supplied::Perhaps),
        Generic => (postgresql() || mysql(), Supplied::Perhaps),
        _ => (false, Supplied::No),
    };
    if found {
        if_found
    } else {
        Supplied::No
    }
}

struct Names {
    functions: HashSet<&'static str>,
    relations: HashSet<&'static str>,
}

static POSTGRESQL: LazyLock<Names> = LazyLock::new(|| {
    let text = include_str!("postgresql_names.txt");
    let list = |head: &str| {
        let lines = text.lines().skip_while(|line| *line != head).skip(1);
        lines
            .take_while(|line| !line.starts_with('@'))
            .flat_map(str::split_whitespace)
            .collect()
    };
    Names {
        functions: list("@functions"),
        relations: list("@relations"),
    }
});

/// The functions of MySQL and MariaDB, of any version, from the reader's rules.
static MYSQL: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    let lines = include_str!("mysql.rules").lines();
    let names = |line: &'static str| {
        line.strip_prefix("@native ")
            .or_else(|| line.strip_prefix("@function "))
    };
    lines
        .filter_map(names)
        .flat_map(str::split_whitespace)
        .collect()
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
        (SqlDialect::MariaDb, "length", true, Yes),
        (SqlDialect::MySql, "Now", true, Yes),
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
