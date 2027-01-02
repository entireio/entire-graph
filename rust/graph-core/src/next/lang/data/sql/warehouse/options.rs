//! Option lists, column definitions and commands. They have no grammar here,
//! only the words that may occur in them: a name needs a word that announces
//! one, and nothing else may be unknown, doubled or left open at the end.
use super::expressions::{List, TYPES};
use super::{Kind, Reader, Way};

/// Words that need something after them, often a name.
const OPEN: &str = "\
    ADD AFTER AGENT ALLOCATE ALTER AND APPLICATION AS AT BEFORE BY CALL CHANGE CHARSET \
    CHILD_OF_REPLICA CLONE CLUSTERED COLLATE COLUMN CONNECTION CONNECTOR CONSTRAINT \
    DATASET DATASHARE DEALLOCATE DELIMITED_BY DISTSTYLE DROP ENCLOSED ENCODE ENGINE \
    ESCAPED EXCLUDING EXISTS EXPECTATION EXTERNALID FLOW FOR FORMAT FROM FUNCTION GRANT \
    GROUP IAM_ROLE IF IN INTEGRATION INTO IS LABEL LANGUAGE LIBRARY LIKE MACRO MANAGEDBY \
    MASKING MODEL MODEL_TYPE MODIFY MODULE MONITOR NOT NOTEBOOK OF ON OPTIONALLY OR \
    PACKAGE PARTITIONED PIPE PLAN PREPARE PROCEDURE RECIPIENT REFERENCES REMOVE RENAME \
    REPLICA REPOSITORY RESERVATION RETURNS REVOKE ROW_FORMAT RULE SEARCH SECRET SELECT \
    SEQUENCE SERVER SET SHARE SKEWED SORTED STAGE STARTS STREAMLIT TABLESPACE TASK \
    TEMPLATE TERMINATED TEXTIMAGE_ON TO TRIGGER UNSET USAGE USING VARIABLE VIEW VOLUME \
    WHERE WITH WORKSPACE";
/// Words that need something after them, but never the name of an object.
const BOUND: &str = "\
    AGGREGATION AUTHENTICATION CONTACT CREATE CREDENTIALS DELIMITER DYNAMIC FUTURE \
    INHERITED LIFECYCLE MATERIALIZED NETWORK OWNERSHIP PASSWORD PATTERN PREDICTIVE \
    SECONDARY SEMANTIC STORAGE TEMPORARY";
/// Words of an option that need a value after them.
const CUT: &str = "\
    DATEFORMAT FIXEDWIDTH HANDLER INPUTFORMAT INTERLEAVED MAXERROR OUTPUTFORMAT READRATIO STORED \
    TIMEFORMAT";
/// Words that a name can follow, but that can also end a statement.
const EITHER: &str = "\
    ACCOUNT ACCOUNTS ACTION ADMIN ALERT ANALYZE ASSIGNMENT ATTRIBUTES AUTHORIZATION BODY \
    BRANCH BREAK CAPACITY CATALOG CATALOGS CLOSE COLLATION COLUMNS COMMENT COMPACTIONS \
    COMPRESSION CONSTANT CONTINUE CREDENTIAL DATABASE DATABASES DESC DESCRIBE DETAIL DFS \
    DIRECTORY DISTKEY DROPDOWN DUMP EXECUTE EXIT EXTENDED FEATURE FETCH FIELD FIELDS \
    FILE FILEFORMAT FILTER FORMATTED FUNCTIONS GENERATE GET GRANTS GRAPH HISTORY INCLUDE \
    INDEX INPUT ITERATE JAR KEY LEAVE LEVEL LIST LOAD LOCATION LOCKS MASK METADATA \
    METRIC NAME NAMESPACE OBJECT ONLY OPEN OPTIMIZE OUTPUT OWNER PARAMETERS PARTITIONS \
    PATH POLICY POOL PRINCIPALS PROJECT PROVIDER QUERY RAISE READ RECLUSTER REFRESH \
    REPAIR REPLACE RESET RESTORE ROLE ROLES ROOM SCHEMA SCRIPT SERVICE SESSION SHARES \
    SNAPSHOT SORTKEY SOURCE SPECIFIC STATISTICS STREAM TABLE TABLES TAG TAGS TARGET \
    TBLPROPERTIES TEMP TIMESTAMP TYPE USE USER VACUUM VALUE VERBOSE VIEWS WAREHOUSE \
    WIDGET";
/// Other words of options and commands.
const WORDS: &str = "\
    ABORT ABORT_DETACHED_QUERY ABORT_STATEMENT ABS ABSENT ACCEPTINVCHARS ACCESS \
    ACCESS_APPROVAL ACCESS_KEY_ID ACCOUNTADMIN ACOS ACTIVATE ACTIVE ADDQUOTES ADDRESS \
    ADD_MONTHS AES AES_DECRYPT AES_ENCRYPT AGE AGGREGATE AGGREGATION_CONSTRAINT AI \
    ALERTS ALIGN ALL ALLOC_FRACTION ALLOWED ALLOWED_ACCOUNTS \
    ALLOWED_API_AUTHENTICATION_INTEGRATIONS ALLOWED_AUTHENTICATION_SECRETS \
    ALLOWED_DATABASES ALLOWED_NETWORK_RULES ALLOWED_SECONDARY_ROLES ALLOWED_SHARES \
    ALLOWED_VALUES ALLOWLIST ALLOWOVERWRITE ALLOW_CLIENT_MFA_CACHING ALLOW_ID_TOKEN \
    ALLOW_OVERLAPPING_EXECUTION ALWAYS ANONYMOUS ANSI_NULLS ANTI ANY ANY_VALUE API \
    API_BLOCKED_PREFIXES API_KEY APPLY APPROX ARCHIVE ARCHIVES ARCHIVE_FOR_DAYS ARN \
    ARRAY ARRAY_AGG ARRAY_MAX ARRAY_MIN ASC ASCII ASENSITIVE ASIN ASOF \
    ASSERT_ROWS_MODIFIED ASSETS AST ASYMMETRIC ASYNC ATAN ATOMIC ATTACH AUDIT \
    AUTHENTICATION_ARN AUTHORIZATIONS AUTO AUTOCOMMIT AUTOCOMMIT_API_SUPPORTED \
    AUTOINCREMENT AUTO_INCREMENT AUTO_RESUME AUTO_SUSPEND AUTO_SUSPEND_SECS AVG AVRO AWS \
    AZ64 AZURE BACKFILL BACKUP BACKUP_INSTANCE_FAMILIES BACKWARD BASE \
    BASE_LOCATION_PREFIX BATCH BEGIN BERNOULLI BETWEEN BFILL BIGINT BIN BINARY \
    BINARY_CLASSIFICATION BINARY_INPUT_FORMAT BINARY_OUTPUT_FORMAT BINDING \
    BIN_DISTRIBUTE_RATIO BIN_END BIN_START BI_CAPACITY BLANKSASNULL BLOOMFILTER BOOLEAN \
    BOOST BOTH BRANCHES BROTLI BROWSE BUCKET BUCKETS BUFFER_POOL BYTE BYTEDICT BYTEINT \
    BZ2 CA CACHE CALENDAR CALLED CALLER CANCEL CASCADE CASE CASES CASE_INSENSITIVE \
    CASE_SENSITIVE CAST CATALOG_NAME CATALOG_ROLE CATALOG_SYNC CATEGORY CBO CBRT CD CDC \
    CEIL CEILING CELL_FLASH_CACHE CHANGES CHANGE_TRACKING CHANNELS CHAR CHARACTER \
    CHARACTER_LENGTH CHARINDEX CHAR_LENGTH CHECK CHECKSUM CHOICES CHR CI CLASS \
    CLASSIFICATION_PROFILE CLEAN CLEAR CLIENT_ENABLE_LOG_INFO_STATEMENT_PARAMETERS \
    CLIENT_ENCRYPTION_KEY_SIZE CLIENT_MEMORY_LIMIT \
    CLIENT_METADATA_REQUEST_USE_CONNECTION_CTX CLIENT_METADATA_USE_SESSION_DATABASE \
    CLIENT_PREFETCH_THREADS CLIENT_RESULT_CHUNK_SIZE \
    CLIENT_RESULT_COLUMN_CASE_INSENSITIVE CLIENT_SESSION_KEEP_ALIVE \
    CLIENT_SESSION_KEEP_ALIVE_HEARTBEAT_FREQUENCY CLIENT_TIMESTAMP_TYPE_MAPPING CLUSTER \
    CLUSTERING CLUSTERSTATUS CNT COALESCE CODE CODEGEN COLLATIONS COLLECTION COLUMN_NAME \
    COL_NAME COMMIT COMMITTED COMPACT COMPENSATION COMPOUND COMPRESS COMPROWS COMPUTE \
    CONCAT CONCATENATE CONCAT_WS CONDITION CONDITIONAL CONF CONFIG CONFIGURATION \
    CONFLICT CONJUNCTION CONNECTIONS CONNECTION_ID CONNECTORS CONTAINS CONTEXT_HEADERS \
    CONV CONVERT COPARTITION COPY COPY_OPTIONS CORR CORRESPONDING CORTEX COS COSH COST \
    COUNT COUNTER COVAR_POP COVAR_SAMP CRC32 CREATEDB CREATEUSER CREATION CRON CROSS CS \
    CSV CUBE CUME_DIST CURRENT CURRENT_DATABASE CURRENT_DATE CURRENT_PATH CURRENT_ROLE \
    CURRENT_SCHEMA CURRENT_TIME CURRENT_TIMESTAMP CURRENT_USER CURSOR DATA DATABRICKS \
    DATASETS DATASHARES DATA_METRIC_SCHEDULE DATA_RETENTION_TIME_IN_DAYS DATE DATEADD \
    DATEDIFF DATEFORMAT DATETIME DATE_ADD DATE_DIFF DATE_FORMAT DATE_INPUT_FORMAT \
    DATE_OUTPUT_FORMAT DATE_PART DATE_SUB DAY DAYOFMONTH DAYOFWEEK DAYOFYEAR DAYS DB \
    DBFS DBPROPERTIES DBT DBUSER DB_NAME DCM DCPROPERTIES DDL DEBUG DEC DECIMAL DECLARE \
    DECODE DEEP DEFAULT DEFAULTS DEFAULT_DDL_COLLATION DEFAULT_NOTEBOOK_COMPUTE_POOL_CPU \
    DEFAULT_NOTEBOOK_COMPUTE_POOL_GPU DEFAULT_PATH DEFAULT_STREAMLIT_NOTEBOOK_WAREHOUSE \
    DEFERRABLE DEFERRED DEFINE DEFINED DEFINER DEFINITION DEFLATE DEGREES DELAY \
    DELEGATED DELETE DELETION DELIMITED DELTA DELTA32K DENSE_RANK DENY DEPENDENCY \
    DESCRIPTOR DESTINATION DETERMINISTIC DIAGNOSTICS DIMENSIONS DIRECTION DIRECTORIES \
    DISABLE DISABLED DISPLAY_NAME DISTANCE DISTINCT DISTRIBUTE DISTRIBUTED DIV DO DOMAIN \
    DOUBLE DOWNSTREAM DROPPED DRY DUMMY DW EDGE EDITION EFFECTIVE ELSE ELSEIF ELSIF ELT \
    EM EMAIL EMPTY EMPTYASNULL ENABLE ENABLED ENABLE_DATA_COMPACTION \
    ENABLE_FOR_PRIVILEGE ENABLE_INTERNAL_STAGES_PRIVATELINK \
    ENABLE_UNLOAD_PHYSICAL_TYPE_OPTIMIZATION ENCODING ENCRYPTED ENCRYPTION END ENFORCED \
    ENFORCE_SESSION_POLICY ENTITY ENVIRONMENT EQUALITY EQUAL_NULL ERROR \
    ERROR_INTEGRATION ERROR_ON_NONDETERMINISTIC_MERGE ERROR_ON_NONDETERMINISTIC_UPDATE \
    ESCAPE ET EVAL EVEN EVENT EVENTS EVERY EVOLUTION EXACT EXCEPT EXCEPTION EXCHANGE \
    EXCLUDE EXCLUSIVE EXEC EXECUTED EXECUTION EXP EXPECT EXPIRE_SNAPSHOTS EXPIRY_DATE \
    EXPLAIN EXPLICIT_IDS EXPORT EXPR EXPRESSION EXTEND EXTENSION EXTERNAL \
    EXTERNAL_ACCESS_INTEGRATIONS EXTERNAL_OAUTH_ADD_PRIVILEGED_ROLES_TO_BLOCKED_LIST \
    EXTERNAL_OAUTH_AUDIENCE_LIST EXTERNAL_VOLUME EXTRACT FACTS FAIL FAILOVER FALLBACK \
    FALSE FAST FFILL FILES FILL FILLTARGET FINAL FIND_IN_SET FIRST FIRST_NAME \
    FIRST_VALUE FIXEDWIDTH FLAG FLASH_CACHE FLATTEN FLOAT FLOAT4 FLOAT8 FLOOR FOLLOWING \
    FORCE FOREIGN FORMATS FORMAT_OPTIONS FORWARD FOUND FREELIST FREELISTS FREQUENCY \
    FROM_UNIXTIME FROZEN FS FULL FULL_TEXT GAP GB GENERATED GENERIC GEO GEOGRAPHY \
    GEOGRAPHY_OUTPUT_FORMAT GEOMETRY GEOMETRY_OUTPUT_FORMAT GETDATE GIT GIT_CREDENTIALS \
    GLOBAL GO GOOGLE GRACE GRANTED GRAPHVIZ GREATEST GROUPING GROUPS GZIP HANDLER HASH \
    HAVING HEADER HEADERS HEX HIDDEN HIGH HIVE HOUR HOURS HTTP HYBRID HYPERPARAMETERS \
    IAM ICEBERG ID IDENTIFIED IDENTIFIER IDENTITY IDXPROPERTIES IFF IFNULL IGNORE \
    IGNOREEXTRA IGNOREHEADER ILIKE IMAGE IMAGES IMMEDIATE IMMEDIATELY IMMUTABLE IMPORT \
    IMPORTED INCLUDING INCLUSIVE INCREMENT INCREMENTAL INDEXES INDEXING INFO INHERIT \
    INITCAP INITIAL INITIALIZATION_WAREHOUSE INITIALIZE INITIALLY \
    INITIAL_REPLICATION_SIZE_LIMIT_IN_TB INITRANS INLINE INNER INOUT INPATH INPUTDRIVER \
    INPUTFORMAT INSENSITIVE INSERT INSERT_ONLY INSTANCES INSTR INSUFFICIENT INT INTEGER \
    INTEGRATIONS INTERLEAVE INTERLEAVED INTERMEDIATE INTERSECT INTERVAL INVENTORY \
    INVOKER IO ISNULL ISOLATION IS_GENERATED ITEMS JARS JAVASCRIPT \
    JDBC_TREAT_DECIMAL_AS_INT JDBC_TREAT_TIMESTAMP_NTZ_AS_UTC JDBC_USE_SESSION_TIMEZONE \
    JOB JOBS JOIN JOINCOST JSON JSONFILE JSON_ARRAY JSON_EXISTS JSON_INDENT JSON_OBJECT \
    JSON_QUERY JSON_TABLE JSON_VALUE JS_TREAT_INTEGER_AS_BIGINT KAFKA KEEP KEYS KILL \
    KMEANS KMS_KEY_ID KW_BATCH KW_DAYOFWEEK KW_HOLD_DDLTIME KW_NO_DROP KW_OFFLINE \
    KW_PROTECTION KW_READONLY KW_TIMESTAMPTZ LAG LAMBDA LANGUAGES LAST LAST_DAY \
    LAST_NAME LAST_QUERY_ID LATERAL LAZY LCASE LEAD LEADING LEAST LEFT LENGTH LIMIT \
    LINEAR LINES LISTING LITE LIVE LN LOCAL LOCALLY LOCALTIME LOCATE LOCATIONS LOCATOR \
    LOCATORS LOCK LOCK_TIMEOUT LOG LOG10 LOG2 LOGGED LOGGING LOGICAL LOGS LOG_LEVEL LONG \
    LOOKUP LOOP LOW LOWER LPAD LTRIM LZO LZOP MAIN MANAGE MANAGED MANAGEDLOCATION \
    MANAGEMENT MANIFEST MANUAL MAP MAPJOIN MAPPING MARKETPLACE MASTER_SYMMETRIC_KEY \
    MATCH MATCHED MATCHES MATCH_CONDITION MATCH_RECOGNIZE MAX MAXERROR MAXEXTENTS \
    MAXFILESIZE MAXTRANS MAX_BATCH_ROWS MAX_CONCURRENCY_LEVEL \
    MAX_DATA_EXTENSION_TIME_IN_DAYS MAX_INSTANCES MB MCP MD5 MEASURE MEASURES MEDIUM \
    MEMOIZABLE MEMORY MERGE METASTORE METRICS MICROSECOND MICROSECONDS MID MIDDLE_NAME \
    MILLISECOND MILLISECONDS MIN MINEXTENTS MINUS MINUTE MINUTES \
    MIN_DATA_RETENTION_TIME_IN_DAYS MIN_INSTANCES MIN_READY_INSTANCES MIRROR MOD MODE \
    MODELS MODIFIED MODIFIES MONITORS MONTH MONTHS MONTHS_BETWEEN MOST MOSTLY16 MOSTLY32 \
    MOSTLY8 MOVE MSCK MTLS MULTICLASS_CLASSIFICATION MULTI_STATEMENT_COUNT \
    MUST_CHANGE_PASSWORD MYSQL NAMESPACES NANOSECOND NANOSECONDS NATURAL NCHAR NEAREST \
    NEGATIVE NESTED NETWORK_POLICY NEWNAME NEXT NEXT_DAY NFC NFD NFKC NFKD NO NOCOMPRESS \
    NOCOUNT NOCREATEDB NOCREATEUSER NODE NOLOGGING NONATOMIC NONE NOORDER NORELY NOSCAN \
    NOTEBOOKS NOTHING NOTICE NOTIFICATION NOTIFY NOVALIDATE NULL NULLIF NULLS NUMBER \
    NUMERIC NVARCHAR NVARCHAR2 NVL NVL2 OAUTH_CLIENT_RSA_PUBLIC_KEY \
    OAUTH_CLIENT_RSA_PUBLIC_KEY_2 OBJECTIVE OBJECTS OBJECT_VISIBILITY OCTET_LENGTH OFF \
    OFFSET OLD OMIT ONCE ONE ON_CONFLICT ON_CREATE ON_ERROR ON_SCHEDULE OPERATE OPERATOR \
    OPTIMIZATION OPTION OPTIONS ORC ORDER ORDERED ORDINALITY ORG ORGADMIN ORGANIZATION \
    ORIGIN OTHER OTHERS OUT OUTBOUND OUTER OUTPUTDRIVER OUTPUTFORMAT OVER OVERFLOW \
    OVERLAPS OVERLAY OVERRIDE OVERWRITE PACKAGES PARALLEL PARENT PARQUET PARTIAL \
    PARTITION PASSING PASSWORD_HISTORY PASSWORD_LOCKOUT_TIME_MINS PASSWORD_MAX_AGE_DAYS \
    PASSWORD_MAX_LENGTH PASSWORD_MAX_RETRIES PASSWORD_MIN_AGE_DAYS PASSWORD_MIN_LENGTH \
    PASSWORD_MIN_LOWER_CASE_CHARS PASSWORD_MIN_NUMERIC_CHARS PASSWORD_MIN_SPECIAL_CHARS \
    PASSWORD_MIN_UPPER_CASE_CHARS PAST PATHS PAYLOAD PCTFREE PCTINCREASE PCTUSED PER \
    PERCENT PERCENTILE PERCENTILE_CONT PERCENTILE_DISC PERCENT_RANK PERIOD \
    PERIODIC_DATA_REKEYING PERMISSION PERMISSIONS PERMUTE PERSISTENT PFILE PI PIPES \
    PIPE_EXECUTION_PAUSED PIVOT PLACEMENT_GROUP PLACING PLANS PLPYTHONU PLUS POINT \
    POLICIES POOLS PORT POSITION POSITIVE POSTGRES POSTGRESQL POW POWER PRECEDING \
    PRECISION PREDICATE PREPROCESSORS PRESERVE PREVENT_UNLOAD_TO_INLINE_URL \
    PREVENT_UNLOAD_TO_INTERNAL_STAGES PRIMARY PRIORITY PRIVACY PRIVILEGES PROBLEM_TYPE \
    PROCEDURES PROCEDURE_NAME PROFILE PROFILES PROJECTION PROJECTION_CONSTRAINT \
    PROPAGATE PROPERTIES PROPERTY PROVIDERS PRUNE PUBLIC PUBLICACCESSIBLE PURGE PYTHON \
    QUALIFY QUARTER QUERIES QUERY_PARALLELISM QUERY_TAG QUERY_WAREHOUSE QUOTA QUOTE \
    QUOTED_IDENTIFIER QUOTED_IDENTIFIERS_IGNORE_CASE QUOTES RADIANS RAND RANGE RANK RAW \
    RAW_DEFLATE RCFILE READRATIO READS REAL REASON REBUILD RECIPIENTS RECORDREADER \
    RECORDWRITER RECOVER RECURSION RECURSIVE REDSHIFT REDUCE REFERENCE_USAGE \
    REFRESH_INTERVAL REFRESH_MODE REGEXP REGEXP_REPLACE REGION REGIONS REGRESSION \
    REINDEX RELATIONSHIPS RELOAD RELY REMOTE REMOVEQUOTES REOPTIMIZATION REPEAT \
    REPEATABLE REPL REPLICABLE_WITH_FAILOVER_GROUPS REPLICATION REPOSITORIES \
    REQUEST_TRANSLATOR REQUIRE REQUIRE_STORAGE_INTEGRATION_FOR_STAGE_CREATION \
    REQUIRE_STORAGE_INTEGRATION_FOR_STAGE_OPERATION RESOLVE RESOURCE RESOURCES RESPECT \
    RESPONSE_TRANSLATOR RESTRICT RESTRICTED RESTRICTIONS RESULT RESUME RETAIN RETENTION \
    RETRY RETRY_TIMEOUT RETURN RETURNING REVERSE REWRITE RIGHT RLIKE RLS RM ROLLBACK \
    ROLLUP ROOT ROUND ROUNDING_MODE ROUTINES ROW ROWS ROWS_PER_RESULTSET ROW_COUNT \
    ROW_NUMBER ROW_TIMESTAMP ROW_TIMESTAMP_DEFAULT RPAD RS RTRIM RULES RUN RUNBOOK \
    RUNLENGTH RUNNING S3 SAGEMAKER SAML_IDENTITY_PROVIDER SAMPLE SCALAR SCALE SCD \
    SCHEDULE SCHEDULED SCHEDULING_POLICY SCHEMAS SCHEMA_NAME SCORING SECOND SECONDS \
    SECRETS SECRET_ACCESS_KEY SECRET_ARN SECURABLE SECURE SECURITY SECURITYADMIN SEEK \
    SEGMENT SEMI SEPARATED SEQ SEQUENCEFILE SEQUENCES SERDE SERDEPROPERTIES SERIALIZABLE \
    SERVERS SERVICES SERVING SESSIONS SESSION_IDLE_TIMEOUT_MINS SESSION_TOKEN \
    SESSION_UI_IDLE_TIMEOUT_MINS SESSION_USER SETS SETTINGS SET_CURRENT_SNAPSHOT SHA \
    SHA1 SHA2 SHALLOW SHAPEFILE SHARD SHARED SHARE_RESTRICTIONS SHIFTLEFT SHIFTRIGHT \
    SHORT SHOW SHOW_DATABASE SIGN SIMILARITY SIMPLE SIMPLIFY \
    SIMULATED_DATA_SHARING_CONSUMER SIN SINGLE SINH SIZE SKIP SMALLINT SNAPPY SNAPSHOTS \
    SNOWFLAKE SOME SORT SOUNDEX SPACE SPARK SPEC SPECIFICATION SPECIFICATION_TEMPLATE \
    SPLIT SPLIT_PART SPLIT_TO_TABLE SQL SQLDW SQLEXCEPTION SQLSERVER SQLSTATE SQRT SR \
    SRC SS SSH SSL SSO_LOGIN_PAGE STABLE STAGES STAGING STALE START STARTED START_DATE STATE \
    STATEMENT_QUEUED_TIMEOUT_IN_SECONDS STATEMENT_TIMEOUT_IN_SECONDS STATS STATUS STD \
    STDDEV STDDEV_SAMP STEWARD STOP STORAGE_BLOCKED_LOCATIONS STORAGE_LOCATION \
    STORAGE_SERIALIZATION_POLICY STORE STORED STORING STR STRATIFY STREAMING STREAMS \
    STREAMTABLE STRICT STRICT_JSON_OUTPUT STRING STRUCT SUBSET SUBSTR SUBSTRING \
    SUBSTRING_INDEX SUM SUMMARY SUPPORT SUSPEND SUSPENDED \
    SUSPEND_ALERT_AFTER_NUM_FAILURES SUSPEND_IMMEDIATE SUSPEND_TASK_AFTER_NUM_FAILURES \
    SWAP SYMMETRIC SYNC SYNC_PASSWORD SYNONYMS SYS SYSADMIN SYSDATE SYSLOG SYSTEM \
    SYSTEM_PATH SYSTEM_TIME SYSTEM_VERSION TABLESAMPLE TABLE_NAME TAN TANH TARGET_LAG \
    TASKS TB TEMPLATES TEMPTABLE TEMP_TABLE TERSE TEST TEXT TEXT255 TEXTFILE THEN TIES \
    TIME TIMEADD TIMEDIFF TIMEFORMAT TIMEOUT TIMESTAMPADD TIMESTAMPDIFF TIMESTAMPTZ \
    TIMESTAMP_DAY_IS_ALWAYS_24H TIMESTAMP_INPUT_FORMAT TIMESTAMP_LTZ \
    TIMESTAMP_LTZ_OUTPUT_FORMAT TIMESTAMP_NTZ TIMESTAMP_NTZ_OUTPUT_FORMAT \
    TIMESTAMP_OUTPUT_FORMAT TIMESTAMP_TYPE_MAPPING TIMESTAMP_TZ_OUTPUT_FORMAT TIMEZONE \
    TIME_INPUT_FORMAT TIME_OUTPUT_FORMAT TIME_ZONE TINYINT TITLE TODO TOP TOTALS TOUCH \
    TO_BOOLEAN TO_DATE TO_TIMESTAMP TRACE_LEVEL TRACK TRAILING TRANSACTION TRANSACTIONAL \
    TRANSACTIONS TRANSACTION_ABORT_ON_ERROR TRANSACTION_DEFAULT_ISOLATION_LEVEL \
    TRANSFORM TRANSITION TRANSLATE TREE TRIGGERS TRIM TRUE TRUNC TRUNCATE \
    TRUNCATECOLUMNS TRY_CAST TWO_DIGIT_CENTURY_START TYPE_NAME UCASE UNARCHIVE UNBOUNDED \
    UNCACHE UNCOMMITTED UNCONDITIONAL UNDO UNHEX UNICODE UNIFORM UNION UNIONTYPE UNIQUE \
    UNIX_TIMESTAMP UNKNOWN UNLIMITED UNLOAD UNLOCK UNMANAGED UNMATCHED UNNEST UNORDERED \
    UNPIVOT UNRESTRICTED UNSIGNED UNSUPPORTED_DDL_ACTION UNTIL UPDATE UPDATES UPDATING \
    UPPER URI URL USERADMIN USERNAME USERS USER_ID USER_RAISED_EXCEPTION \
    USER_TASK_MANAGED_INITIAL_WAREHOUSE_SIZE USER_TASK_TIMEOUT_MS USE_ANY_ROLE \
    USE_CACHED_RESULT UTC UTC_TMESTAMP UTF16 UTF32 UTF8 UUID V1 V2 VALID VALIDATE VALUES \
    VALUE_LIST VAR VARBINARY VARCHAR VARIABLES VARIANCE VARIANT VARYING VAR_POP VAR_SAMP \
    VECTOR VECTORIZATION VERIFY VERSION VERSIONS VIA VIOLATION VIRTUAL VISIBILITY VOID \
    VOLATILE VOLUMES WAIT WAIT_FOR_COMPLETION WAREHOUSES WAREHOUSE_SIZE WAREHOUSE_TYPE \
    WATERMARK WEEK WEEKOFYEAR WEEKS WEEK_OF_YEAR_POLICY WEEK_START WHEN WHILE WIDTH \
    WIDTH_BUCKET WINDOW WITHIN WITHOUT WORK WORKLOAD WORKLOAD_IDENTITY WORKSPACES \
    WRAPPER WRITE XACT_ABORT XGBOOST XMLTABLE XPATH YAML YEAR YEARS YES YY ZONE ZORDER \
    ZSTD";

fn among(words: &str, text: &[u8]) -> bool {
    words
        .split_ascii_whitespace()
        .any(|w| w.as_bytes().eq_ignore_ascii_case(text))
}

/// Whether an option or command can have this word.
pub(super) fn known(text: &[u8]) -> bool {
    intro(text) || among(BOUND, text) || among(WORDS, text)
}

fn intro(text: &[u8]) -> bool {
    among(OPEN, text) || among(EITHER, text)
}

impl Reader<'_, '_> {
    pub(super) fn before(&self, back: usize) -> Option<super::Tok> {
        self.i.checked_sub(back).map(|p| self.toks[p])
    }

    fn word_before(&self, words: &[&str]) -> bool {
        self.before(1).is_some_and(|t| {
            t.kind == Kind::Word
                && words
                    .iter()
                    .any(|w| self.bytes(t).eq_ignore_ascii_case(w.as_bytes()))
        })
    }

    /// Whether the words read so far can end here.
    pub(super) fn complete(&self) -> Option<()> {
        let t = self.before(1)?;
        let open = match t.kind {
            // CREATE EXTERNAL DATABASE IF NOT EXISTS at the end names it before.
            Kind::Word if self.after("EXISTS") => {
                let named = |back: usize| {
                    self.before(back).is_some_and(|t| {
                        among("KEY DATABASE", self.bytes(t)) && t.kind == Kind::Word
                    })
                };
                !(named(3) || named(4))
            }
            Kind::Word => {
                // SET a TO ON, ROW LEVEL SECURITY ON, FOR CREATE MODEL
                let fixed = self.before(2).is_some_and(|p| {
                    let p = self.bytes(p);
                    p == b"."
                        || p == b"="
                        || p == b"@"
                        || self.after("ON") && among("TO SECURITY DATASHARES", p)
                        || self.after("PASSWORD") && among("RESET", p)
                        || self.after("CREDENTIALS") && among("SHOW STORAGE SERVICE", p)
                        || (self.after("AND") || self.after("OR")) && among("TYPE", p)
                        || self.after("WHERE") && among("FROZEN", p)
                        || ["CLUSTERED", "SORTED", "SKEWED"]
                            .iter()
                            .any(|w| self.after(w))
                            && among("NOT", p)
                        || self.after("MODEL") && among("CREATE", p)
                        || self.after("FUNCTION") && among("EXTERNAL", p)
                });
                // SET DATA TYPE INT, WITH NULL PASSWORD, STORED AS ORC, MAXERROR 1
                let after = |p: &str, t: &str| {
                    self.after(t) && self.before(2).is_some_and(|b| among(p, self.bytes(b)))
                };
                let cut = after("SET", "DATA")
                    || after("WITH", "NULL")
                    || after("SET", "OPTIONS")
                    || after("DROP", "EXTERNAL")
                    || after("DELIMITED", "FIELDS")
                    || after("STORED", "AS")
                    || after("TO", "ROLE")
                    || among(CUT, self.bytes(t));
                // COMMENT 'a' ROW and PARTITION (a = 1) LOCATION
                let ended = self
                    .before(2)
                    .is_some_and(|p| p.kind == Kind::Literal || self.bytes(p) == b")");
                let cut = cut || ended && (self.after("ROW") || self.after("LOCATION"));
                cut || !fixed && (among(OPEN, self.bytes(t)) || among(BOUND, self.bytes(t)))
            }
            Kind::Mark => matches!(self.text[t.start], b',' | b'=' | b'.' | b'-' | b'@' | b':'),
            _ => false,
        };
        (!open).then_some(())
    }

    /// Whether another statement begins among the options of this one, which
    /// lost its semicolon. Its calls and tables are not those of this one.
    pub(super) fn next_statement(&self) -> bool {
        const KINDS: &[&str] = &[
            "TABLE",
            "VIEW",
            "FUNCTION",
            "PROCEDURE",
            "SCHEMA",
            "DATABASE",
        ];
        // GRANT CREATE TABLE, SELECT ON ..., CREATE TASK a AS INSERT ... and
        // ALTER ALERT a MODIFY ACTION INSERT ...
        const WITHIN: &[&str] = &[
            "AS",
            "THEN",
            "DO",
            "SHOW",
            "GRANT",
            "REVOKE",
            "DENY",
            "FOR",
            "ON",
            "OR",
            "AND",
            "TO",
            "EXPLAIN",
            "FROM",
            "INHERITED",
            "ACTION",
            "BEGIN",
        ];
        let begins = match () {
            _ if self.is(0, "CREATE") => self.is(1, "OR") || self.any(1, KINDS),
            // ALTER SHARE a ALTER TABLE b WITHOUT HISTORY
            _ if self.any(0, &["DROP", "ALTER"]) => {
                let share = |t| self.bytes(t).eq_ignore_ascii_case(b"SHARE");
                self.any(1, KINDS) && !self.before(2).is_some_and(share)
            }
            _ if self.is(0, "INSERT") => self.any(1, &["INTO", "OVERWRITE"]),
            _ if self.is(0, "DELETE") => self.is(1, "FROM"),
            _ if self.is(0, "MERGE") => self.is(1, "INTO"),
            _ => self.is(0, "SELECT"),
        };
        let mark = |t: super::Tok| matches!(self.bytes(t), b"," | b"(" | b"=");
        begins && !self.word_before(WITHIN) && !self.before(1).is_some_and(mark)
    }

    /// One option, word, name or value.
    pub(super) fn option(&mut self) -> Option<()> {
        (!self.next_statement()).then_some(())?;
        let t = self.tok(0)?;
        let previous = self.before(1)?;
        let after = self.bytes(previous);
        let word = previous.kind == Kind::Word;
        let named = word && intro(after) || matches!(after, b"," | b"=" | b"(");
        match t.kind {
            Kind::Word | Kind::Name if self.mark(1, b'=') && !self.pair(1, b"=>") => {
                // name = value, in Hive also name == value
                (after != b"=").then_some(())?;
                let double = self.spec.procedural && self.pair(1, b"==");
                self.skip(if double { 3 } else { 2 });
                self.setting()
            }
            Kind::Word if known(self.bytes(t)) => {
                let text = self.bytes(t);
                // LANGUAGE SQL SQL SECURITY INVOKER
                let repeated = word && after.eq_ignore_ascii_case(text) && !self.is(1, "SECURITY");
                // DROP ROLE role
                let last = self.tok(1).is_none()
                    || self.mark(1, b';')
                    || self.any(1, &["AS", "IN"])
                    || self.kind(1) == Some(Kind::Name);
                if repeated && self.names > 0 && last {
                    return self.free_name();
                }
                // WITH ADMIN admin and ADD CONSTRAINT constraint CHECK (a)
                let named =
                    self.is(0, "CONSTRAINT") && self.any(1, &["CHECK", "PRIMARY", "FOREIGN"]);
                if repeated && (named || last && self.after("ADMIN")) {
                    self.skip(1);
                    return Some(());
                }
                let lone = self.is(0, "EXISTS")
                    && !self.word_before(&["IF", "NOT"])
                    && !self.mark(1, b'(')
                    || self.is(0, "IF")
                        && !self.any(1, &["EXISTS", "NOT", "SUSPENDED"])
                        && !self.mark(1, b'(');
                // STORED AS ORC and ROW FORMAT SERDE 'a'
                let torn = self.after("STORED") && !self.any(0, &["AS", "BY"])
                    || self.any_back(2, "STORED") && self.any(0, &["LOCATION", "TBLPROPERTIES"])
                    || self.after("ROW") && self.any(0, &["DELIMITED", "SERDE", "FIELDS"])
                    || self.any_back(2, "ROW")
                        && self.after("FORMAT")
                        && !self.any(0, &["DELIMITED", "SERDE", "AS"])
                    || self.after("INTERLEAVED") && !self.is(0, "SORTKEY")
                    || self.after("DATASHARE") && self.is(0, "OF")
                    || self.after("INPUTFORMAT")
                    || self.after("DISTSTYLE") && self.is(0, "AS")
                    || self.after("DELIMITED") && self.is(0, "TERMINATED")
                    || self.is(0, "BY") && !word && !self.is(1, "NAME")
                    || self.is(0, "SERDE")
                        && self.after("FORMAT")
                        && !self.before(2).is_some_and(|t| among("ROW", self.bytes(t)));
                (!repeated && !lone && !torn).then_some(())?;
                if self.is(0, "EXISTS") && self.mark(1, b'(') || self.is(0, "INTERVAL") {
                    return self.expr();
                }
                if self.any(0, &["WHERE", "WHEN"]) && !self.boundary_at(1)
                    || self.is(0, "BETWEEN")
                    || self.is(0, "OF") && self.after("AS")
                {
                    self.skip(1);
                    return self.expr();
                }
                // db.schema, but not TABLE .t
                let path = self.mark(1, b'.') && self.tok(1).is_some_and(|dot| dot.start == t.end);
                if (word || after == b",") && path || self.is(0, "IDENTIFIER") && self.mark(1, b'(')
                {
                    return self.name().map(|_| ());
                }
                self.skip(1);
                Some(())
            }
            Kind::Word | Kind::Name => {
                // DESCRIBE t c, also with quotes
                let listed = after == b")" || previous.kind == Kind::Name && self.spec.transform;
                let described = listed && self.names > 0;
                if !named && (word || described) && !self.is(1, "IF") {
                    return self.free_name();
                }
                named.then_some(())?;
                if word {
                    self.names = self.names.saturating_sub(1);
                }
                self.name()?;
                self.named = self.i;
                while self.mark(0, b'[') {
                    self.subscript()?;
                }
                Some(())
            }
            Kind::Literal | Kind::Number | Kind::Dollar => {
                let listed = self.spec.flow || self.spec.live_schema || self.shows;
                let value = word && (self.named != self.i || t.kind == Kind::Number || listed);
                // STORED 'a.b.Handler' lacks BY.
                (!self.after("STORED")).then_some(())?;
                (value || matches!(after, b"," | b"=" | b"-")).then_some(())?;
                self.skip(1);
                Some(())
            }
            Kind::Mark => match self.text[t.start] {
                b'(' if self.spec.live_schema
                    && ["OPTIONS", "TBLPROPERTIES"].iter().any(|w| self.after(w)) =>
                {
                    self.properties()
                }
                // INTERLEAVED (a) lacks SORTKEY.
                b'(' => (!self.after("INTERLEAVED")).then(|| self.raw())?,
                b',' => {
                    (!matches!(after, b"," | b"(" | b"=")).then_some(())?;
                    self.skip(1);
                    (!self.done()).then_some(())
                }
                // The body of a policy: -> a = 1
                b'-' if self.spec.flow && self.pair(0, b"->") && !self.flows() => {
                    let sites = self.out.sites.len();
                    self.skip(2);
                    self.expr()?;
                    self.out.sites.truncate(sites);
                    Some(())
                }
                b'-' if self.kind(1) == Some(Kind::Number) => {
                    // a INT -15 lacks DEFAULT.
                    (!TYPES.iter().any(|w| self.after(w))).then_some(())?;
                    self.skip(2);
                    Some(())
                }
                b'*' if self.after("COLUMNS") || self.after("ALL") || self.after("ON") => {
                    self.skip(1);
                    self.star()
                }
                b'@' if self.spec.flow => {
                    self.stage();
                    Some(())
                }
                b'@' | b':' | b'?' | b'[' | b'{' => self.expr(),
                b'=' if matches!(previous.kind, Kind::Literal | Kind::Name | Kind::Word)
                    || after == b")" =>
                {
                    self.skip(1);
                    self.setting()
                }
                _ => None,
            },
            _ => None,
        }
    }

    // An object is named after any word, but only once in a statement.
    fn free_name(&mut self) -> Option<()> {
        const PARTIAL: &str = "MATERIALIZED EXTERNAL DYNAMIC TEMPORARY TEMP SECURE OR REPLACE";
        self.names = self.names.checked_sub(1)?;
        let previous = self.bytes(self.before(1)?);
        (!among(PARTIAL, previous) && !among(BOUND, previous)).then_some(())?;
        self.name()?;
        self.named = self.i;
        Some(())
    }

    // The value after an equals sign.
    fn setting(&mut self) -> Option<()> {
        if self.mark(0, b'(') {
            return if self.attempt(Way::Expression, Self::expr) {
                Some(())
            } else {
                self.raw()
            };
        }
        if self.mark(0, b'@') && self.spec.flow {
            self.stage();
            return Some(());
        }
        // A value, or else a word that cannot be one, such as ON.
        if self.attempt(Way::Expression, Self::expr) {
            return Some(());
        }
        if self.kind(0) == Some(Kind::Word)
            && !self.is(0, "AS")
            && !self.mark(1, b'(')
            && !self.mark(1, b'[')
        {
            self.skip(1);
            while self.mark(0, b'.') || self.mark(0, b'-') && self.kind(1) == Some(Kind::Word) {
                self.skip(1);
                self.label()?;
            }
            return Some(());
        }
        None
    }

    /// A list in parentheses: columns, settings, partitions or a pivot. It
    /// may contain a query.
    pub(super) fn raw(&mut self) -> Option<()> {
        self.deeper()?;
        self.punct(b'(')?;
        let stops = std::mem::replace(&mut self.stops, super::NONE);
        let slicing = std::mem::replace(&mut self.slicing, false);
        while !self.mark(0, b')') {
            if self.query_at(0) {
                self.query()?;
            } else if self.any(0, &["INSERT", "MERGE"]) && self.any(1, &["INTO", "OVERWRITE"]) {
                // Snowflake: REFRESH USING (MERGE INTO SELF ...)
                let scope = self.local.len();
                self.local.push("SELF".to_owned());
                let write = self.write();
                self.local.truncate(scope);
                write?;
            } else {
                self.item_of_list()?;
            }
            if self.punct(b',').is_none() {
                break;
            }
            (!self.mark(0, b')')).then_some(())?;
        }
        self.stops = stops;
        self.slicing = slicing;
        self.depth -= 1;
        self.punct(b')')
    }

    fn item_of_list(&mut self) -> Option<()> {
        let first = self.i;
        // Where the first expression ends, so that a type or alias can follow.
        let mut fresh = 0;
        if self.any(0, &["ORDER", "PARTITION"]) && self.is(1, "BY") {
            self.partitioning()?;
        } else if self.mark(0, b'(')
            && self.kind(1) == Some(Kind::Word)
            && self.mark(2, b'=')
            && self.attempt(Way::List, Self::raw)
        {
            // ((NAME = 'a' URL = 'b'))
        }
        while !self.mark(0, b',') && !self.mark(0, b')') {
            let setting = matches!(self.kind(0), Some(Kind::Word | Kind::Name | Kind::Literal))
                && self.mark(1, b'=')
                && !self.pair(1, b"=>");
            if self.i == first || setting {
                if setting {
                    self.skip(2);
                    self.setting()?;
                } else {
                    self.expr()?;
                    fresh = self.i;
                    if self.pair(0, b"=>") {
                        self.skip(2);
                        if self.mark(0, b'(') {
                            self.raw()?;
                        } else {
                            self.expr()?;
                        }
                    }
                    self.eat_any(&["ASC", "DESC"]);
                }
            } else if self.is(0, "DEFAULT")
                && (self.is(1, "ON")
                    || self.spec.procedural && self.boundary_at(1)
                    || self.spec.procedural && self.is(1, "CELL_FLASH_CACHE"))
            {
                self.skip(1);
            } else if self.any(0, &["FOR", "IN", "AS", "IS", "DEFAULT", "BY"]) {
                self.skip(1);
                if self.mark(0, b'(') {
                    self.raw()?;
                } else {
                    self.expr()?;
                }
            } else if self.mark(0, b':') {
                self.skip(1);
                self.expr()?;
            } else if self.i == fresh && !self.boundary() && !self.any(0, &["COMMENT", "NOT"]) {
                // The type of a column or a short alias.
                if !self.attempt(Way::Type, Self::kind_of_value) {
                    self.option()?;
                }
            } else {
                self.option()?;
            }
        }
        (self.i > first).then_some(())
    }

    /// Words up to the end of the statement.
    /// Spark: OPTIONS ('a' = 1, b.c 2), where the sign can be missing.
    fn properties(&mut self) -> Option<()> {
        self.punct(b'(')?;
        loop {
            if self.kind(0) == Some(Kind::Literal) {
                self.skip(1);
            } else {
                // Any word is a key here, also FROM.
                loop {
                    matches!(self.kind(0), Some(Kind::Word | Kind::Name)).then_some(())?;
                    self.skip(1);
                    if self.punct(b'.').is_none() {
                        break;
                    }
                }
            }
            let sign = self.punct(b'=').is_some();
            if sign || !self.mark(0, b',') && !self.mark(0, b')') {
                self.expr()?;
            }
            if self.punct(b',').is_none() {
                return self.punct(b')');
            }
        }
    }

    pub(super) fn words(&mut self) -> Option<()> {
        self.out.vague = true;
        while !self.ended() {
            self.option()?;
        }
        self.complete()
    }

    /// Column definitions and constraints. Returns whether each column has a
    /// type.
    pub(super) fn columns(&mut self) -> Option<bool> {
        self.deeper()?;
        self.punct(b'(')?;
        let (mut typed, mut commented) = (None, false);
        loop {
            if self.mark(0, b')') {
                // Some dialects allow a comma after the last column.
                (self.before(1).is_some_and(|t| self.bytes(t) == b",")
                    && self.spec.trailing_commas)
                    .then_some(())?;
                break;
            }
            const UNTYPED: &[&str] = &["COMMENT", "WITH", "MASKING", "TAG", "PROJECTION"];
            const TABLE: &[&str] = &[
                "CONSTRAINT",
                "PRIMARY",
                "FOREIGN",
                "UNIQUE",
                "CHECK",
                "EXCLUDE",
                "PERIOD",
                "INDEX",
            ];
            let constraint = self.any(0, TABLE)
                && (self.mark(1, b'(') || self.is(1, "KEY") || self.is(0, "CONSTRAINT"));
            if self.eat("LIKE") {
                (!self.is(0, "LIKE") || self.mark(1, b')')).then_some(())?;
                self.table("sql_read")?;
            } else if constraint {
                if self.eat("CONSTRAINT") {
                    self.label()?;
                    self.any(0, TABLE)
                        .then_some(())
                        .or_else(|| self.any(0, &["EXPECT", "NOT"]).then_some(()))?;
                }
                if self.any(0, &["PRIMARY", "FOREIGN"]) {
                    self.skip(1);
                    self.word("KEY")?;
                }
            } else {
                self.label()?;
                while self.punct(b'.').is_some() {
                    self.label()?;
                }
                let plain = self.mark(0, b',') || self.mark(0, b')');
                if plain || !self.any(0, &["AS", "OPTIONS"]) && !self.any(0, UNTYPED) {
                    (typed.unwrap_or(!plain) == !plain || self.spec.flow).then_some(())?;
                    typed = Some(!plain);
                }
                if plain || self.any(0, UNTYPED) {
                    commented |= self.is(0, "COMMENT");
                } else if !self.is(0, "AS") && !self.is(0, "OPTIONS") {
                    self.punct(b':');
                    const LATER: &[&str] =
                        &["DEFAULT", "NOT", "NULL", "PRIMARY", "REFERENCES", "ENCODE"];
                    (!self.any(0, LATER)).then_some(())?;
                    self.kind_of_value()?;
                    // a 'text' and a b INT
                    // and a TIMESTAMP GETDATE(), which lacks DEFAULT
                    let called = self.mark(1, b'(') && self.any(0, &["GETDATE", "NOW", "SYSDATE"]);
                    let odd = self.kind(0) == Some(Kind::Literal) || self.any(0, TYPES) || called;
                    (!odd).then_some(())?;
                }
            }
            self.attributes()?;
            if self.punct(b',').is_none() {
                break;
            }
        }
        self.depth -= 1;
        self.punct(b')')?;
        // (STRING COMMENT 'a', b STRING) lacks a name.
        (!(commented && typed == Some(true)) || self.spec.flow).then_some(())?;
        Some(typed != Some(false))
    }

    // What can follow the type of a column or the kind of a constraint.
    pub(super) fn attributes(&mut self) -> Option<()> {
        while !self.mark(0, b',') && !self.mark(0, b')') && !self.done() {
            if self.eat("REFERENCES") {
                self.table("sql_foreign_key")?;
                if self.mark(0, b'(') {
                    self.raw()?;
                }
            } else if self.is(0, "DEFAULT") && !self.after("BY") && !self.boundary_at(1)
                || self.is(0, "AS")
                || self.is(0, "EXPECT")
            {
                self.skip(1);
                if self.eat("IDENTITY") {
                    continue;
                }
                self.expr()?;
            } else if self.mark(0, b':') && self.mark(1, b'=') {
                self.skip(2);
                self.expr()?;
            } else if self.is(0, "CHECK") && self.mark(1, b'(') {
                self.skip(1);
                self.arguments()?;
            } else if self.is(0, "NOT") {
                self.skip(1);
                self.any(
                    0,
                    &[
                        "NULL",
                        "ENFORCED",
                        "VALID",
                        "DEFERRABLE",
                        "AGGREGATE",
                        "HIDDEN",
                    ],
                )
                .then_some(())?;
                self.skip(1);
            } else {
                // COMMENT 'a' b STRING lacks a comma.
                let typed = self.any(1, TYPES) && !self.any(0, &["TYPE", "AS", "RETURNS", "DATA"]);
                (!typed).then_some(())?;
                self.option()?;
            }
        }
        self.complete()
    }

    /// (a INT, OUT b TEXT DEFAULT 'x') or only types.
    pub(super) fn parameters(&mut self) -> Option<()> {
        const MODES: &[&str] = &["IN", "OUT", "INOUT", "VARIADIC"];
        self.deeper()?;
        self.punct(b'(')?;
        while !self.mark(0, b')') {
            self.eat_any(MODES);
            self.eat_any(MODES);
            let first = self.tok(0)?;
            self.kind_of_value()?;
            self.eat_any(&["IN", "OUT", "INOUT", "INPUT", "OUTPUT"]);
            self.eat_any(MODES);
            let more = matches!(self.kind(0), Some(Kind::Word | Kind::Name))
                && !self.any(0, &["DEFAULT", "NOT", "NULL", "COMMENT", "AS", "AGGREGATE"]);
            if more {
                // Without a second part the first one is a type.
                let name = String::from_utf8_lossy(self.bytes(first)).into_owned();
                self.inputs.push(name);
                self.kind_of_value()?;
            }
            while !self.mark(0, b',') && !self.mark(0, b')') {
                if self.eat("DEFAULT") || self.eat("AS") || self.punct(b'=').is_some() {
                    self.expr()?;
                } else if self.pair(0, b":=") {
                    self.skip(2);
                    self.expr()?;
                } else if self.eat("NOT") {
                    self.eat_any(&["NULL", "AGGREGATE"]).then_some(())?;
                } else if self.eat("COMMENT") {
                    self.operand_only()?;
                } else if !self.eat_any(&["NULL", "AGGREGATE"]) {
                    return None;
                }
            }
            if self.punct(b',').is_none() {
                break;
            }
            (!self.mark(0, b')')).then_some(())?;
        }
        self.depth -= 1;
        self.punct(b')')
    }

    pub(super) fn operand_only(&mut self) -> Option<()> {
        self.expr()
    }

    /// a = 1, b.c = DEFAULT, (d, e) = (1, 2)
    pub(super) fn assignments(&mut self) -> Option<()> {
        loop {
            if self.mark(0, b'(') && self.any(1, &["UPDATE", "DELETE", "INSERT"]) {
                // BigQuery changes the items of an array this way.
                self.skip(1);
                let sites = self.out.sites.len();
                let stops = std::mem::replace(&mut self.stops, super::NONE);
                self.nested(Self::write)?;
                self.stops = stops;
                self.out.sites.truncate(sites);
                self.punct(b')')?;
                if self.punct(b',').is_none() {
                    return Some(());
                }
                continue;
            }
            if self.mark(0, b'(') {
                self.raw()?;
            } else {
                // a.b[0].(c.d) = 1
                self.name()?;
                loop {
                    if self.mark(0, b'[') {
                        self.subscript()?;
                    } else if self.punct(b'.').is_none() {
                        break;
                    } else if self.mark(0, b'(') {
                        self.raw()?;
                    } else {
                        self.name()?;
                    }
                }
            }
            self.mark(0, b':').then(|| self.skip(1));
            self.punct(b'=')?;
            self.expr()?;
            if self.punct(b',').is_none() {
                return Some(());
            }
        }
    }

    /// WHEN NOT MATCHED AND a THEN INSERT (b) VALUES (c) ...
    pub(super) fn actions(&mut self) -> Option<()> {
        // HPL/SQL: ELSE IGNORE
        while self.spec.procedural && self.is(0, "ELSE") {
            self.skip(1);
            self.word("IGNORE")?;
            if self.done() {
                return Some(());
            }
        }
        self.is(0, "WHEN").then_some(())?;
        while self.eat("WHEN") {
            self.eat("NOT");
            self.word("MATCHED")?;
            if self.eat("BY") {
                self.eat_any(&["SOURCE", "TARGET"]).then_some(())?;
            }
            if self.eat("AND") {
                self.expr()?;
            }
            self.word("THEN")?;
            if self.eat("UPDATE") {
                if self.eat("ALL") {
                    self.word("BY")?;
                    self.word("NAME")?;
                } else {
                    self.word("SET")?;
                    if self.punct(b'*').is_some() {
                        if self.eat("EXCEPT") {
                            self.raw()?;
                        }
                    } else {
                        self.assignments()?;
                    }
                }
            } else if self.eat("INSERT") {
                if self.eat("ALL") {
                    self.word("BY")?;
                    self.word("NAME")?;
                } else if self.punct(b'*').is_some() {
                    if self.eat("EXCEPT") {
                        self.raw()?;
                    }
                } else {
                    if self.mark(0, b'(') {
                        self.raw()?;
                    }
                    if !self.eat("ROW") {
                        self.word("VALUES")?;
                        if self.mark(0, b'(') {
                            self.grouped()?;
                        } else {
                            self.list(List::Plain)?;
                        }
                    }
                }
            } else if self.eat("DO") {
                self.word("NOTHING")?;
            } else {
                self.word("DELETE")?;
            }
            if self.eat("WHERE") {
                self.expr()?;
            }
            if self.spec.procedural && self.eat("ELSE") {
                self.word("IGNORE")?;
            }
        }
        Some(())
    }

    /// DROP TABLE IF EXISTS a, b CASCADE. Needs a kind and a name.
    pub(super) fn dropped(&mut self) -> Option<()> {
        self.skip(1);
        let start = self.i;
        let t = self.tok(0)?;
        (t.kind == Kind::Word && !self.is(0, "IF") && known(self.bytes(t))).then_some(())?;
        // DROP TABLE DROP TABLE a
        (!self.any(1, &["DROP", "CREATE", "ALTER"])).then_some(())?;
        const KINDS: &str = "TABLE VIEW SCHEMA DATABASE INDEX FUNCTION PROCEDURE SEQUENCE";
        self.out.vague |= !among(KINDS, self.bytes(t));
        while !self.ended() {
            (self.names > 0 || !self.is(0, "DROP") || self.is(1, "EXTERNAL")).then_some(())?;
            if self.spec.procedural && self.kind(0) == Some(Kind::Literal) {
                // HPL/SQL: DROP DATABASE 'a' || b
                self.expr()?;
            } else if self.mark(0, b'(') {
                // The types of the parameters of a routine.
                self.parameters()?;
            } else {
                self.option()?;
            }
        }
        (self.i > start + 1).then_some(())?;
        self.complete()
    }
}
