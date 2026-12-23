package sem

import (
	"slices"
	"testing"
)

const cockroachMigration = `CREATE TABLE inventory (id INT PRIMARY KEY);
CREATE TABLE "app"."Work Queue" (
  id INT PRIMARY KEY,
  name TEXT DEFAULT 'LOCALITY GLOBAL;'
) LOCALITY REGIONAL BY TABLE IN PRIMARY REGION;
CREATE INDEX "by name" ON "app"."Work Queue"(name);
COMMENT ON INDEX "app"."Work Queue"@"by name" IS 'jobs';
SELECT * FROM "app"."Work Queue"@"by name" AS jobs;
ALTER INDEX "app"."Work Queue"@"by name" RENAME TO by_title;
DROP INDEX IF EXISTS "app"."Work Queue"@by_title;
CREATE TABLE audit (id INT) LOCALITY GLOBAL;
CREATE INDEX audit_id ON audit(id);
`

// Keep each form isolated as well as testing recovery across statements.
// Both the provider ordering test and the independent assertions use these files.
func writeCockroachFixtures(t *testing.T, repo string) {
	t.Helper()
	for path, source := range map[string]string{
		"object_comments.sql": `COMMENT ON CONSTRAINT users_pkey ON users IS 'a; b';
COMMENT ON POLICY tenant_scope ON users IS 'tenant''s policy; still text';
COMMENT ON RULE rename ON users IS 'rule';
COMMENT ON STATISTICS counts IS NULL;
COMMENT ON EVENT TRIGGER update_stats IS 'trigger';
COMMENT ON FOREIGN DATA WRAPPER remote IS 'wrapper';
COMMENT ON FOREIGN TABLE upstream IS 'table';
COMMENT ON LARGE OBJECT 1234 IS 'blob';
COMMENT ON PROCEDURAL LANGUAGE plpgsql IS 'language';
COMMENT ON ROUTINE check_user(integer) IS 'routine';
COMMENT ON CONVERSION my_conversion IS 'conversion';
COMMENT ON CONSTRAINT c ON t IS E'primary key; user\'s id';
COMMENT ON POLICY p ON t IS $$scope; user's tenants$$;
COMMENT ON RULE r ON t IS $tag$condition; comment$tag$;`,
		"list.sql":      `SELECT * FROM a, b@idx, c@"and" WHERE a.id = b.id;`,
		"quoted.sql":    `SELECT * FROM t@"where" WHERE enabled;`,
		"mixed.sql":     cockroachMigration,
		"global.sql":    "CREATE TABLE t (id INT) LOCALITY GLOBAL;",
		"regional.sql":  "CREATE TABLE app /* comment */ . \"Work Queue\" (id INT) LoCaLiTy /* note */ REGIONAL BY TABLE IN\r\nPRIMARY REGION;",
		"drop.sql":      "DROP INDEX IF EXISTS public.t@by_id CASCADE;",
		"drop_list.sql": "DROP INDEX IF EXISTS t@by_id, r@by_id;",
		"alter.sql":     "ALTER INDEX t@by_id RENAME TO renamed;",
		"comment.sql":   "COMMENT ON INDEX t@by_id IS 'index';",
		"select.sql":    "SELECT * FROM t@by_id AS l JOIN other@by_id AS r ON l.id = r.id;",
		"view.sql":      "CREATE VIEW v AS SELECT * FROM t@by_id;",
		"unnamed.sql":   "CREATE INDEX ON public.t (id);",
		"bad_index.sql": "DROP INDEX t@by_id@oops;",
		"bad.sql":       "CREATE TABLE broken (id INT, ) LOCALITY GLOBAL;\nCREATE TABLE recovered (id INT);",
	} {
		writeFile(t, repo, path, source)
	}
}

func TestCockroachDBSnapshot(t *testing.T) {
	repo := t.TempDir()
	writeCockroachFixtures(t, repo)
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	var failures []string
	for _, failure := range snap.Header.PartialFailures {
		failures = append(failures, failure.FilePath+":"+failure.Code)
	}
	if !slices.Equal(failures, []string{"bad.sql:E_PARSE_ERROR", "bad_index.sql:E_PARSE_ERROR"}) {
		t.Errorf("want parse errors only in the two malformed files, got %+v", snap.Header.PartialFailures)
	}
	type fact struct {
		id         string
		start, end int
	}
	var got []fact
	for _, s := range snap.Symbols {
		if s.FilePath == "view.sql" && s.Signature != "CREATE VIEW v AS SELECT * FROM t@by_id" {
			t.Errorf("view signature lost the index hint: %q", s.Signature)
		}
		got = append(got, fact{s.ID, s.StartLine, s.EndLine})
	}
	prefix := snap.Header.RepoKey + ":SQL:"
	want := []fact{
		{prefix + "bad.sql:table:broken", 1, 1},
		{prefix + "bad.sql:table:recovered", 2, 2},
		{prefix + "global.sql:table:t", 1, 1},
		{prefix + "mixed.sql:table:inventory", 1, 1},
		{prefix + "mixed.sql:table:app.Work Queue", 2, 5},
		{prefix + "mixed.sql:index:by name", 6, 6},
		{prefix + "mixed.sql:table:audit", 11, 11},
		{prefix + "mixed.sql:index:audit_id", 12, 12},
		{prefix + "regional.sql:table:app.Work Queue", 1, 1},
		{prefix + "unnamed.sql:index:public.t", 1, 1},
		{prefix + "view.sql:view:v", 1, 1},
	}
	if !slices.Equal(got, want) {
		t.Errorf("SQL IDs and line ranges = %v, want %v", got, want)
	}
}

func malformedCockroachStatements() []string {
	return []string{
		"CREATE TABLE t (id INT) LOCALITY REGIONAL BY TABLE IN PRIMARY;",
		"CREATE TABLE t (id INT) LOCALITY GLOBAL extra;",
		"DROP INDEX t@;",
		"DROP INDEX t@ CASCADE;",
		"DROP INDEX t@idx.bad;",
		"COMMENT ON INDEX t@idx IS ;",
		"COMMENT ON CONSTRAINT users_pkey ON users IS ;",
		"COMMENT ON POLICY tenant_scope ON users IS ;",
		"SELECT * FROM t@ AS a;",
		"SELECT * FROM t@ WHERE enabled;",
		"SELECT * FROM t@ AND enabled;",
		"SELECT * FROM t@ or enabled;",
		"SELECT * FROM a, b@ AND enabled;",
		"SELECT * FROM t@ /* comment */ wHeRe enabled;",
		"SELECT * FROM t@ JOIN other;",
		"SELECT * FROM t@ ORDER BY id;",
		"SELECT * FROM t@ LIMIT 1;",
		"SELECT * FROM t@ /* missing */ LEFT JOIN other ON true;",
		"COMMENT ON INDEX t@ IS 'missing index';",
		"DROP INDEX t@ RESTRICT;",
	}
}

func TestCockroachDBRejectsMalformedStatements(t *testing.T) {
	for _, src := range malformedCockroachStatements() {
		_, _, status := (TreeSitterParser{}).ParseWithStatus("migration.sql", src)
		if !status.ParseError {
			t.Errorf("missing parse error for %q", src)
		}
	}
}

func unrelatedCockroachStatements() []string {
	return []string{
		`SELECT '; DROP INDEX t@idx; CREATE TABLE t (id INT) LOCALITY GLOBAL;';`,
		`SELECT $$; DROP INDEX t@idx;$$;`,
		`SELECT "from t@idx" FROM t;`,
		`SELECT TRIM('a' FROM value@other) FROM t;`,
		`SELECT a,b@idx FROM t ORDER BY a,b@idx;`,
		`SELECT x IS DISTINCT FROM y@z FROM t;`,
		`DROP INDEX IF EXISTS "app"."t@idx";`,
	}
}

func TestCockroachDBMaskPreservesOtherSQL(t *testing.T) {
	for _, src := range unrelatedCockroachStatements() {
		got := []byte(src)
		maskCockroachSyntax(got, maskSQLLiteralContentsForSearch(src))
		if string(got) != src {
			t.Errorf("changed unrelated SQL %q to %q", src, got)
		}
	}
}
