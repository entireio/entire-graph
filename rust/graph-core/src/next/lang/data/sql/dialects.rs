//! The dialects of SQL and the rules each one contributes. A dialect with code
//! has a file of its own beside this one. All of them share one grammar, so a
//! rule projects the dialect's syntax onto it and keeps every byte offset.
use super::*;
use std::ops::Range;

/// The dialect of one SQL file. `Dialect` in `extract/dialect.rs` is
/// unrelated: it selects another grammar for ArkTS, Luau and Rattle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SqlDialect {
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

#[cfg(test)]
thread_local!(pub(super) static ASKED: std::cell::RefCell<Vec<SqlDialect>> = const { std::cell::RefCell::new(Vec::new()) });

// Stands in for the rules of every dialect in a test.
#[cfg(test)]
thread_local!(pub(super) static HOOKS: std::cell::Cell<Option<&'static SqlRules>> = const { std::cell::Cell::new(None) });

// Stands in for the rules of templates in a test.
#[cfg(test)]
thread_local!(pub(super) static TEMPLATE_HOOKS: std::cell::Cell<Option<&'static TemplateRules>> = const { std::cell::Cell::new(None) });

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
    /// The text as written, apart from template tags.
    pub src: &'a [u8],
    /// The text with comments blanked.
    pub masked: &'a mut [u8],
    /// Declarations read from text that the grammar cannot parse.
    pub declarations: &'a mut Vec<Entity>,
    /// Statements that the reader accepts without reading every part of them,
    /// for `skipped::stand`.
    pub skipped: &'a mut Vec<Range<usize>>,
    /// Whether this is the body of a DO block. A block cannot hold another.
    pub in_do_block: bool,
}

/// What a dialect contributes, in the order the rules run. Every field of
/// `DEFAULT` keeps what undetermined files get, so a dialect sets only the
/// fields it needs: `SqlRules { scan: Some(scan), ..SqlRules::DEFAULT }`.
///
/// The fields up to `clauses` run for each dialect that a pipeline lists. Those
/// after it belong to the whole file and run only for the file's own dialect.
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

    /// Client commands that separate statements, such as `DELIMITER`, `GO` or
    /// a lone `/`. Runs before any scan, on the whole file or on one symbol's
    /// text, for declarations, calls and table references alike. Edit `masked`,
    /// which starts as `src` without template tags.
    pub client: fn(src: &[u8], masked: &mut [u8]),
    /// Comments and literals. Replaces `shared::scan` wherever the file is
    /// scanned and must honour every `Mask`. The result has the length of the
    /// input and keeps its line breaks.
    pub scan: Option<fn(&[u8], Mask) -> Vec<u8>>,
    /// Calls that are not written `name(`. `code` has comments and literals
    /// blanked, and the binder takes every `name(` in it for a call, so turn
    /// the byte after the name of `EXEC name args` into a parenthesis.
    pub call_forms: fn(src: &str, code: &mut [u8]),
    /// What the grammar reads for table references. `src` has routine bodies
    /// opened, and names are read from it at the offsets the grammar finds.
    /// The default, `names::references`, spells names so that the grammar can
    /// read them. A dialect with more to project calls it first.
    pub references: fn(src: &[u8], masked: &mut [u8], dialect: SqlDialect),
    /// Read a possibly qualified name at the start of the text. Returns its
    /// parts as they are written, with their delimiters, and the bytes that it
    /// covers. None reads what `names::Rules` of the dialect allows.
    pub name: Option<ReadName>,
    /// The one spelling of all those that name the same object. Gets one part
    /// as written, with its delimiters. Names that are the same must also be
    /// equal without regard to case. None folds by `names::Rules`.
    pub fold: Option<fn(&str) -> String>,
    /// The name that a declaration of any kind gives its object, where the
    /// first name in `text` that reads like `name`, the symbol's qualified
    /// name, is not it. Returns the parts as `name` above does.
    pub declared_name: Option<DeclaredName>,
    /// Table uses, for a dialect that reads whole files itself. Gets the text
    /// as `client` left it. A site's offset is where the file starts to write
    /// the name of the table, and the linker reads the name there again.
    pub tables: Option<fn(&[u8]) -> TableSites>,
}

pub(super) type ReadName = fn(&str) -> Option<(Vec<String>, usize)>;
pub(super) type DeclaredName = fn(text: &str, name: &str) -> Option<Vec<String>>;

/// What a dialect read itself, and what it leaves to the grammar.
#[derive(Default)]
pub(super) struct TableSites {
    pub sites: Vec<tables::Site>,
    /// The text whose table uses are still to be found, with the length of the
    /// input. None when `sites` is complete.
    pub rest: Option<Vec<u8>>,
    /// Whether `rest` still holds routine bodies as literals to open.
    pub routines: bool,
}

/// How template tags disappear before any dialect reads the text. Every field
/// of `NONE` leaves the text alone.
pub(super) struct TemplateRules {
    /// Turn a file into plain SQL. Asked for every file of the data family,
    /// because a dbt model needs no tag. None leaves the file as it is.
    pub project: fn(path: &str, src: &str, dialect: SqlDialect) -> Option<Template>,
    /// Blank the tags of a file or of one symbol before the scan for calls.
    pub calls: fn(&str, SqlDialect) -> String,
    /// Whether a template wrote this name, so that it declares nothing.
    pub generated_name: fn(&str) -> bool,
    /// Whether a function with this signature is a template block, whose body
    /// is not that of a routine.
    pub block: fn(signature: &str) -> bool,
    /// The name of a table that a template declares, as `DeclaredName`.
    pub declared_name: fn(signature: &str, name: &str) -> Option<Vec<String>>,
}

/// Stands where a template has a broken tag. No dialect reads this byte, while
/// T-SQL takes the control characters below the space for spaces.
pub(super) const MARK: u8 = 0x7f;

pub(super) struct Template {
    /// Plain SQL with the length and the line breaks of the source.
    pub masked: Vec<u8>,
    /// What the template itself declares.
    pub entities: Vec<Entity>,
    /// Text the template produces, in order. A table name that overlaps one
    /// is not the author's.
    pub generated: Vec<std::ops::Range<usize>>,
    /// What is wrong with the tags, and where. The mask makes the grammar
    /// report the same places.
    pub problems: Vec<(usize, String)>,
}

impl TemplateRules {
    pub const NONE: Self = Self {
        project: |_, _, _| None,
        calls: |src, _| src.to_owned(),
        generated_name: |_| false,
        block: |_| false,
        declared_name: |_, _| None,
    };
}

pub(super) struct SqlView<'a> {
    /// The dialect of the file, not of the rules that are running.
    pub dialect: SqlDialect,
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
        client: |_, _| {},
        scan: None,
        call_forms: |_, _| {},
        references: names::references,
        name: None,
        fold: None,
        declared_name: None,
        tables: None,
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
    /// The dialect that stands for all those which run each other's scripts:
    /// CockroachDB and Redshift take PostgreSQL's, MariaDB takes MySQL's, and
    /// Spark and Databricks read the tables of a Hive metastore. A name in one
    /// system cannot mean an object in another one. None if undetermined.
    pub(super) fn family(self) -> Option<Self> {
        match self {
            Self::Generic => None,
            Self::CockroachDb | Self::Redshift => Some(Self::PostgreSql),
            Self::MariaDb => Some(Self::MySql),
            Self::Databricks => Some(Self::Hive),
            own => Some(own),
        }
    }

    /// Every dialect that detection can name.
    pub const ALL: [Self; 17] = [
        Self::PostgreSql,
        Self::Sqlite,
        Self::SqlServer,
        Self::MySql,
        Self::MariaDb,
        Self::Oracle,
        Self::BigQuery,
        Self::Snowflake,
        Self::Redshift,
        Self::Databricks,
        Self::Hive,
        Self::Trino,
        Self::ClickHouse,
        Self::DuckDb,
        Self::Db2,
        Self::Teradata,
        Self::CockroachDb,
    ];

    /// The value recorded on the file, and the name a diagnostic gives it.
    pub fn names(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            Self::Generic => return None,
            Self::PostgreSql => ("postgresql", "PostgreSQL"),
            Self::Sqlite => ("sqlite", "SQLite"),
            Self::SqlServer => ("sqlserver", "SQL Server"),
            Self::MySql => ("mysql", "MySQL"),
            Self::MariaDb => ("mariadb", "MariaDB"),
            Self::Oracle => ("oracle", "Oracle"),
            Self::BigQuery => ("bigquery", "BigQuery"),
            Self::Snowflake => ("snowflake", "Snowflake"),
            Self::Redshift => ("redshift", "Redshift"),
            Self::Databricks => ("databricks", "Databricks"),
            Self::Hive => ("hive", "Hive"),
            Self::Trino => ("trino", "Trino"),
            Self::ClickHouse => ("clickhouse", "ClickHouse"),
            Self::DuckDb => ("duckdb", "DuckDB"),
            Self::Db2 => ("db2", "Db2"),
            Self::Teradata => ("teradata", "Teradata"),
            Self::CockroachDb => ("cockroachdb", "CockroachDB"),
        })
    }

    /// Whether the reader claims to understand this dialect. A file of any
    /// other one that the grammar rejects is reported as unsupported, not as
    /// broken. Add a dialect here once its own rules read it.
    pub fn handled(self) -> bool {
        matches!(
            self,
            Self::Generic
                | Self::PostgreSql
                | Self::Sqlite
                | Self::SqlServer
                | Self::MySql
                | Self::MariaDb
                | Self::Oracle
                | Self::BigQuery
                | Self::Snowflake
                | Self::Redshift
                | Self::Databricks
                | Self::Hive
                | Self::Trino
                | Self::ClickHouse
                | Self::DuckDb
                | Self::Db2
                | Self::Teradata
                | Self::CockroachDb
        )
    }

    /// Every dialect reads like an undetermined file until it has a pipeline
    /// of its own.
    pub(super) fn pipeline(self) -> &'static Pipeline {
        #[cfg(test)]
        ASKED.with_borrow_mut(|asked| asked.push(self));
        match self {
            Self::Generic => &GENERIC,
            Self::PostgreSql => &postgresql::PIPELINE,
            Self::Sqlite => &sqlite::PIPELINE,
            Self::SqlServer => &sqlserver::PIPELINE,
            Self::MySql => &mysql::MYSQL,
            Self::MariaDb => &mysql::MARIADB,
            Self::Oracle => &oracle::PIPELINE,
            Self::BigQuery => &bigquery::PIPELINE,
            Self::Snowflake => &snowflake::PIPELINE,
            Self::Redshift => &redshift::PIPELINE,
            Self::Databricks => &databricks::PIPELINE,
            Self::Hive => &hive::PIPELINE,
            Self::Trino => &trino::PIPELINE,
            Self::ClickHouse => &clickhouse::PIPELINE,
            Self::DuckDb => &duckdb::PIPELINE,
            Self::Db2 => &db2::PIPELINE,
            Self::Teradata => &teradata::PIPELINE,
            Self::CockroachDb => &cockroachdb::PIPELINE,
        }
    }

    pub(super) fn rules(self) -> &'static SqlRules {
        #[cfg(test)]
        if let Some(rules) = HOOKS.get() {
            return rules;
        }
        match self {
            Self::Generic => &SqlRules::DEFAULT,
            Self::PostgreSql => &postgresql::RULES,
            Self::Sqlite => &sqlite::RULES,
            Self::SqlServer => &sqlserver::RULES,
            Self::MySql => &mysql::MYSQL_RULES,
            Self::MariaDb => &mysql::MARIADB_RULES,
            Self::Oracle => &oracle::RULES,
            Self::BigQuery => &bigquery::RULES,
            Self::Snowflake => &snowflake::RULES,
            Self::Redshift => &redshift::RULES,
            Self::Databricks => &databricks::RULES,
            Self::Hive => &hive::RULES,
            Self::Trino => &trino::RULES,
            Self::ClickHouse => &clickhouse::RULES,
            Self::DuckDb => &duckdb::RULES,
            Self::Db2 => &db2::RULES,
            Self::Teradata => &teradata::RULES,
            Self::CockroachDb => &cockroachdb::RULES,
        }
    }

    /// Blank comments and literals the way this dialect writes them.
    pub(super) fn scan(self, src: &[u8], mode: Mask) -> Vec<u8> {
        self.rules().scan.unwrap_or(shared::scan)(src, mode)
    }
}

// Pins current behaviour, not desired behaviour. SQLite runs before GO becomes
// a semicolon, so its trigger has no terminator yet and hides what follows.
#[test]
fn undetermined_files_try_sqlite_before_sql_server() {
    let sql = "CREATE TABLE t1 (a INT);
CREATE TRIGGER g AFTER INSERT ON t1 BEGIN INSERT INTO t1 VALUES (1); END
GO
CREATE TABLE t2 (a VARCHAR2(9));";
    assert_eq!(detect("a.sql", sql.as_bytes()).dialect, SqlDialect::Generic);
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
        let p = super::prepare(sql.as_bytes(), SqlDialect::Generic);
        assert_eq!(String::from_utf8_lossy(&p.masked), expected);
    }
}

/// Takes the hooks of a test out again.
#[cfg(test)]
pub(super) struct Reset;

#[cfg(test)]
impl Drop for Reset {
    fn drop(&mut self) {
        HOOKS.set(None);
        TEMPLATE_HOOKS.set(None);
    }
}

// Each hook reaches every reader it documents, and no hook shifts an offset.
#[test]
fn hooks_reach_declarations_calls_and_references() {
    static RULES: SqlRules = SqlRules {
        // `~~` ends a statement, `#` opens a comment, RUN calls, {x} is a name.
        client: |src, masked| {
            for i in src
                .windows(2)
                .enumerate()
                .filter(|w| w.1 == b"~~")
                .map(|w| w.0)
            {
                masked[i..i + 2].copy_from_slice(b"; ");
            }
        },
        scan: Some(|src, mode| {
            let mut src = src.to_vec();
            for line in src.split_mut(|c| *c == b'\n') {
                if let Some(i) = line.iter().position(|c| *c == b'#') {
                    blank(&mut line[i..]);
                }
            }
            shared::scan(&src, mode)
        }),
        call_forms: |src, code| {
            if let Some(i) = src.find("RUN load") {
                code[i + 8] = b'(';
            }
        },
        references: |_, masked, _| {
            for c in masked.iter_mut().filter(|c| matches!(c, b'{' | b'}')) {
                *c = b'"';
            }
        },
        name: Some(|text| {
            let end = text.find('}')?;
            Some((vec![text.get(1..end)?.to_owned()], end + 1))
        }),
        fold: Some(str::to_uppercase),
        ..SqlRules::DEFAULT
    };
    let _reset = Reset;
    HOOKS.set(Some(&RULES));
    let sql = "CREATE TABLE a (id INT) ~~ # it's fake()\nCREATE TABLE b (id INT) ~~";
    // A dialect of its own whose pipeline leaves plain DDL to the grammar.
    let p = super::prepare(sql.as_bytes(), SqlDialect::CockroachDb);
    assert_eq!(
        String::from_utf8_lossy(&p.masked).trim_end(),
        "CREATE TABLE a (id INT) ;               \nCREATE TABLE b (id INT) ;"
    );
    let file = |sql: &str| File {
        path: "cockroachdb/a.sql".into(),
        content: sql.into(),
        ..Default::default()
    };
    let sql = "RUN load 1; # fake()";
    assert_eq!(super::calls(&file(sql), sql), "RUN load(1;         ");
    let mut tables = Vec::new();
    let sql = "SELECT * FROM {orders} ~~ # FROM {fake}\n";
    assert!(tables::references(&file(sql), |s| tables.push(s.table)).is_ok());
    assert_eq!(tables, [["ORDERS"]]);
}

// A reader of whole files returns its own table uses, at offsets of the file.
#[test]
fn a_whole_file_reader_replaces_or_precedes_the_grammar() {
    fn site(src: &[u8], word: &str, kind: &'static str) -> tables::Site {
        let text = std::str::from_utf8(src).expect("text");
        let mark = word.len() - word.trim_start_matches('~').len();
        let offset = text.find(word).expect("site") + mark;
        tables::Site {
            offset,
            line: 1 + text[..offset].matches('\n').count(),
            table: vec!["app".into(), word.trim_start_matches('~').into()],
            kind,
            alter: None,
        }
    }
    static WHOLE: SqlRules = SqlRules {
        tables: Some(|src| TableSites {
            sites: vec![
                site(src, "~a", "sql_read"),
                site(src, "~v", "sql_trigger_table"),
            ],
            ..TableSites::default()
        }),
        declared_name: Some(|text, _| {
            let word = text.split_whitespace().nth(2)?;
            Some(vec!["app".into(), word.into()])
        }),
        ..SqlRules::DEFAULT
    };
    static PARTLY: SqlRules = SqlRules {
        tables: Some(|src| TableSites {
            sites: vec![site(src, "~a", "sql_read")],
            rest: Some(String::from_utf8_lossy(src).replace('~', " ").into_bytes()),
            routines: false,
        }),
        fold: Some(|part| part.trim_matches('"').to_lowercase()),
        ..SqlRules::DEFAULT
    };
    let _reset = Reset;
    HOOKS.set(Some(&WHOLE));
    // The trigger's table is the last part of its name. SELECT is not read.
    let sql = "CREATE TABLE a (b int);\nCREATE VIEW v AS SELECT 1 FROM a;\nCREATE TRIGGER g AFTER INSERT ON a BEGIN SELECT 1; END;\n-- ~a ~v\n";
    assert_eq!(
        super::table_edges("mysql/a.sql", sql),
        ["a.sql > a", "a.sql > v"]
    );

    HOOKS.set(Some(&PARTLY));
    let file = File {
        path: "mysql/a.sql".into(),
        content: "SELECT 1 FROM ~b, \"C\"; -- ~a".into(),
        ..Default::default()
    };
    let mut found = Vec::new();
    assert!(tables::references(&file, |s| found.push((s.table.join("."), s.offset))).is_ok());
    assert_eq!(
        found,
        [("app.a".into(), 27), ("b".into(), 15), ("c".into(), 18)]
    );
}

// A routine can hold another one. What follows the inner one is the outer's.
#[test]
fn a_site_belongs_to_the_nearest_symbol_around_it() {
    let sql = "CREATE TABLE a (b int);
GO
CREATE PROCEDURE p AS BEGIN
CREATE TABLE t (c VARCHAR2(9));
DELETE FROM a;
END
GO
SELECT 1 FROM t;";
    // GO and VARCHAR2 contradict each other.
    assert_eq!(detect("a.sql", sql.as_bytes()).dialect, SqlDialect::Generic);
    assert_eq!(super::table_edges("a.sql", sql), ["p > a", "a.sql > t"]);
}

#[test]
fn templates_become_plain_sql_for_every_reader() {
    static RULES: TemplateRules = TemplateRules {
        project: |path, src, dialect| {
            assert_eq!(
                (path, dialect),
                ("cockroachdb/m.sql", SqlDialect::CockroachDb)
            );
            let start = src.find("{{")?;
            let end = src.find("}}")? + 2;
            let mut masked = src.as_bytes().to_vec();
            shared::replacement(&mut masked[start..end], b"_");
            Some(Template {
                masked,
                entities: vec![shared::entity(
                    src.as_bytes(),
                    0,
                    src.len(),
                    "table",
                    "m".into(),
                )],
                generated: vec![start..end],
                problems: Vec::new(),
            })
        },
        calls: |src, _| src.replace("{{ ref() }}", "           "),
        block: |signature| signature.starts_with("{%"),
        generated_name: |name| name.contains("{{"),
        declared_name: |_, name| Some(vec!["dbt".into(), name.into()]),
    };
    let _reset = Reset;
    TEMPLATE_HOOKS.set(Some(&RULES));
    let sql = "SELECT load(1) FROM {{ ref() }} JOIN b ON 1 = 1";
    let file = File {
        path: "cockroachdb/m.sql".into(),
        content: sql.into(),
        ..Default::default()
    };
    let p = super::prepare_file(&file.path, &file.content, file.sql());
    assert_eq!(p.masked.len(), sql.len());
    assert!(clean_tree(&p.masked).is_some());
    assert_eq!(p.ddl.len(), 1);
    assert!(!super::calls(&file, sql).contains("ref("));
    let mut found = Vec::new();
    assert!(tables::references(&file, |s| found.push(s.table.join("."))).is_ok());
    assert_eq!(found, ["b"]);
}
