package sem

import (
	"bytes"
	"database/sql"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"testing"
)

func sqlDialects(files []FileRecord) map[string]string {
	dialects := map[string]string{}
	for _, file := range files {
		dialects[file.Path] = file.Dialect
	}
	return dialects
}

// Only the data family records a dialect, and only on positive evidence. A
// file restored from the extraction cache, and every store it goes through,
// must say what a fresh parse says.
func TestSQLDialectSurvivesEveryCache(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	const version = "sql-dialect"
	repo := cacheTestRepo(t)
	write(t, repo, "orders.sql", "CREATE TABLE orders (id INT AUTO_INCREMENT PRIMARY KEY) ENGINE=InnoDB;\n")
	write(t, repo, "users.sql", "CREATE EXTENSION citext;\nCREATE TABLE users (id INT);\n")
	write(t, repo, "plain.sql", "CREATE TABLE plain (id INT);\n")
	write(t, repo, "shop.pkb", "CREATE OR REPLACE PACKAGE BODY shop AS\n  PROCEDURE run IS BEGIN NULL; END;\nEND shop;\n/\n")
	ancestorTestCommit(t, repo, "base")
	want := map[string]string{"app.go": "", "orders.sql": "mysql", "users.sql": "postgresql", "plain.sql": "", "shop.pkb": "oracle"}

	for _, route := range []string{"off", "go", "data", "all"} {
		t.Setenv(nextEnv, route)
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, version, ProviderSnapshotOptions{Profile: ProfileFull})
		if err != nil {
			t.Fatal(err)
		}
		for path, dialect := range sqlDialects(snap.Files) {
			expected := want[path]
			if route == "off" || route == "go" {
				expected = ""
			}
			if dialect != expected {
				t.Errorf("route %s: %s has dialect %q, want %q", route, path, dialect, expected)
			}
		}
	}

	t.Setenv(nextEnv, "data")
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		dir := t.TempDir()
		for step, edit := range []string{"", "package app\nfunc Changed" + strings.ReplaceAll(string(profile), "-", "") + "() {}\n"} {
			if edit != "" {
				write(t, repo, "app.go", edit)
				ancestorTestCommit(t, repo, "edit "+string(profile))
			}
			var reused int
			opts := ProviderSnapshotOptions{Profile: profile, IndexFilesReused: &reused}
			cold, hit, err := PreindexProviderSnapshot(t.Context(), repo, version, opts, dir)
			if err != nil || hit {
				t.Fatalf("%s: hit=%v err=%v", profile, hit, err)
			}
			if step == 1 && reused == 0 {
				t.Errorf("%s: no file came from the extraction cache", profile)
			}
			warm, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, version, opts, dir, false)
			if err != nil || !hit {
				t.Fatalf("%s: hit=%v err=%v", profile, hit, err)
			}
			for name, files := range map[string][]FileRecord{"cold": cold.Files, "warm": warm.Files} {
				for path, dialect := range sqlDialects(files) {
					if dialect != want[path] {
						t.Errorf("%s step %d %s: %s has dialect %q, want %q", profile, step, name, path, dialect, want[path])
					}
				}
			}
			// The published store holds the same record.
			descriptor, err := DescribeSearchStore(t.Context(), repo, version, dir, opts)
			if err != nil {
				t.Fatal(err)
			}
			db, err := sql.Open("sqlite", "file:"+sqliteURLPath(descriptor.Path)+"?mode=ro&immutable=1")
			if err != nil {
				t.Fatal(err)
			}
			var record string
			err = db.QueryRowContext(t.Context(), `SELECT record FROM files WHERE path = 'orders.sql'`).Scan(&record)
			db.Close()
			if err != nil || !strings.Contains(record, `"dialect":"mysql"`) {
				t.Errorf("%s: stored record %s err=%v", profile, record, err)
			}
		}
	}
}

// The dialect travels in a dictionary string that older readers ignore. Their
// checks are those of this decoder, so each row must keep the released arity.
func TestCompactSnapshotFileDialect(t *testing.T) {
	records := compactFixtureRecords()
	plain, _ := encodeCompactFixture(t, records)
	if bytes.Contains(plain, []byte("dialect")) {
		t.Fatal("a snapshot without dialects names one")
	}
	index := slices.IndexFunc(records, func(record any) bool { _, ok := record.(FileRecord); return ok })
	file := records[index].(FileRecord)
	file.Dialect = "oracle"
	other := file
	other.ID, other.Path = file.ID+"2", file.Path+"2"
	records[index] = file
	records = slices.Insert(records, index+1, any(other))
	data, _ := encodeCompactFixture(t, records)
	rows := 0
	for line := range bytes.SplitSeq(data, []byte("\n")) {
		if !bytes.HasPrefix(line, []byte(`["f",`)) {
			continue
		}
		var row []json.RawMessage
		if err := json.Unmarshal(line, &row); err != nil || len(row) != 6 {
			t.Fatalf("file row %s: %v", line, err)
		}
		rows++
	}
	decoded := decodedCompactRecords(t, data)
	if rows < 2 || decoded[index].(FileRecord).Dialect != "oracle" || decoded[index+1].(FileRecord).Dialect != "oracle" {
		t.Fatalf("%d rows; decoded %+v and %+v", rows, decoded[index], decoded[index+1])
	}
	// Both projections must still be one snapshot.
	native, compact := NewSnapshotSemanticHasher(), NewSnapshotSemanticHasher()
	for i := range records {
		if native.Add(records[i]) != nil || compact.Add(decoded[i]) != nil {
			t.Fatal("record is not public")
		}
	}
	if native.SumHex() != compact.SumHex() {
		t.Fatal("the compact form changes the snapshot")
	}
}

// The data route takes a function that COMMENT or DROP names for no call. A
// request for another family reads SQL as the production engine does.
func TestSQLNamesOnOtherRoutes(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := cacheTestRepo(t)
	write(t, repo, "f.sql", "CREATE FUNCTION f(n int) RETURNS int LANGUAGE sql AS 'SELECT 1';\n"+
		"COMMENT ON FUNCTION f(int) IS 'x';\nDROP FUNCTION f(int);\n")
	ancestorTestCommit(t, repo, "base")
	for route, want := range map[string]int{"off": 1, "go": 1, "data": 0} {
		t.Setenv(nextEnv, route)
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "v", ProviderSnapshotOptions{Profile: ProfileFull})
		if err != nil {
			t.Fatal(err)
		}
		calls := 0
		for _, r := range snap.Relations {
			if r.Type == "CALLS" && strings.HasSuffix(r.FromID, "file:f.sql") {
				calls++
			}
		}
		if calls != want {
			t.Errorf("%s: %d calls, want %d", route, calls, want)
		}
	}
}

// The data family reads Oracle's script suffixes as SQL. Every other route
// keeps the two it lists in inventory and ignores the rest.
func TestOracleSuffixRouting(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	language := func(path string) string {
		spec, _ := languageForPathWithEngine(path, RustEngineEnabled)
		return spec.language
	}
	for route, selected := range map[string]bool{"off": false, "go": false, "go,rust": false, "data": true, "go,data": true, "all": true} {
		t.Setenv(nextEnv, route)
		for _, ext := range nextOracleExtensions {
			want := ""
			if selected {
				want = "SQL"
			} else if ext == ".pks" || ext == ".pkb" {
				want = "PLSQL"
			}
			for _, path := range []string{"db/a" + ext, "db/A" + strings.ToUpper(ext)} {
				if got := language(path); got != want {
					t.Errorf("route %s: %s is %q, want %q", route, path, got, want)
				}
			}
		}
		// Not Oracle source, or not only Oracle's.
		for _, path := range []string{"a.syn", "pks", "a.pks.bak"} {
			if got := language(path); got != "" {
				t.Errorf("route %s: %s is %q", route, path, got)
			}
		}
		if got := language("dockerfile.pks"); got != "Dockerfile" {
			t.Errorf("route %s: dockerfile.pks is %q", route, got)
		}
	}
	// An alias that already routes one of them keeps deciding it.
	for _, route := range []string{"off", "data"} {
		t.Setenv(nextEnv, route)
		t.Setenv(extensionAliasesEnv, ".trg=SQL,.pls=Ruby")
		if err := ValidateExtensionAliases(); err != nil {
			t.Fatalf("route %s: %v", route, err)
		}
		if got := language("a.trg") + " " + language("a.pls"); got != "SQL Ruby" {
			t.Errorf("route %s: aliases give %q", route, got)
		}
		t.Setenv(extensionAliasesEnv, "")
	}
	t.Setenv(nextEnv, "data")
	t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
	if got := language("a.pks") + language("a.trg"); got != "" {
		t.Errorf("the rollback engine routes Oracle suffixes to %q", got)
	}
}

// The companion reads a commit on its own in some modes. Both tables must name
// the same suffixes.
func TestOracleSuffixesMatchTheCompanion(t *testing.T) {
	source, err := os.ReadFile("../../rust/graph-core/src/next/input/mod.rs")
	if err != nil {
		t.Fatal(err)
	}
	_, body, ok := strings.Cut(string(source), "fn oracle_script(")
	if !ok {
		t.Fatal("oracle_script is missing")
	}
	body, _, _ = strings.Cut(body, "\n}\n")
	var suffixes []string
	for _, match := range regexp.MustCompile(`"([a-z]+)"`).FindAllStringSubmatch(body, -1) {
		suffixes = append(suffixes, "."+match[1])
	}
	slices.Sort(suffixes)
	if !slices.Equal(suffixes, nextOracleExtensions) {
		t.Fatalf("companion reads %v, host routes %v", suffixes, nextOracleExtensions)
	}
}

// The cases are also those of oracle_content_matches_the_host in the companion.
func TestOracleContent(t *testing.T) {
	cases, err := os.ReadFile("testdata/oracle_content.txt")
	if err != nil {
		t.Fatal(err)
	}
	for line := range strings.Lines(string(cases)) {
		verdict, text, _ := strings.Cut(strings.TrimSuffix(line, "\n"), " ")
		text = strings.NewReplacer(`\n`, "\n", `\0`, "\x00", `\r`, "\r").Replace(text)
		for path, want := range map[string]bool{"a.PLS": verdict != "no", "a.plb": verdict == "sql", "a.pkg": verdict == "sql"} {
			if got := oracleSource(path, text); got != want {
				t.Errorf("%q in %s is SQL: %v", text, path, got)
			}
		}
	}
	if oracleScript("\xff\xfe[\x00p\x00l\x00a\x00y\x00") || !oracleScript("\xff\xfer\x00e\x00m\x00 \x00") ||
		!oracleScript("--"+strings.Repeat("x", 2000)) {
		t.Error("UTF-16 or a long comment is misread")
	}
}

// A file with one of Oracle's suffixes that is not SQL is read as it is off the
// data route: a script by its first line, a package by its inventory, and a
// playlist or an archive not at all.
func TestOracleSuffixNeedsSQL(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	for path, content := range map[string]string{
		"radio.pls":  "[playlist]\nFile1=http://example.org/a\n",
		"game.pck":   "GDPC\x00\x01\x02",
		"script.pls": "#!/usr/bin/perl\nsub f { 1 }\n",
		"notes.pkb":  "not a package\n",
		"real.pls":   "CREATE TABLE a (b int);\n",
		"real.plb":   "create or replace procedure p is begin null; end;\n",
		"real.pkg":   "create or replace package p as end;\n",
		"wrap.plb":   "create or replace package body p wrapped \na000000\n",
		"setup.pkg":  "xar!\x00\x1c\x00\x01",
	} {
		want := map[string]string{"script.pls": "Perl", "notes.pkb": "PLSQL", "real.pls": "SQL", "real.plb": "SQL", "real.pkg": "SQL"}[path]
		for _, route := range []string{"off", "data"} {
			t.Setenv(nextEnv, route)
			if route == "off" && want == "SQL" {
				continue
			}
			repo := t.TempDir()
			if err := os.WriteFile(filepath.Join(repo, path), []byte(content), 0o600); err != nil {
				t.Fatal(err)
			}
			snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
			if err != nil {
				t.Fatal(err)
			}
			got := ""
			for _, file := range snapshot.Files {
				got += file.Language
			}
			if got != want || len(snapshot.Header.PartialFailures) != 0 {
				t.Errorf("route %s: %s is %q, want %q; failures %+v", route, path, got, want, snapshot.Header.PartialFailures)
			}
		}
	}
}

// A file in an unsupported dialect is partly read. Any number of them leaves
// the graph usable, more than a quarter degrades it, and they stay visible.
func TestUnsupportedDialectsNeverMakeHealthUnsafe(t *testing.T) {
	health := func(files, dialects, broken, large int) (GraphHealth, ProviderStats) {
		var records []FileRecord
		var failures []PartialFailure
		for i := range files {
			path := fmt.Sprintf("f%d.sql", i)
			records = append(records, FileRecord{Path: path, Language: "SQL"})
			switch {
			case i < dialects:
				failures = append(failures, PartialFailure{Code: UnsupportedDialectCode, FilePath: path, Language: "SQL"})
			case i < dialects+broken:
				failures = append(failures, PartialFailure{Code: "E_PARSE_ERROR", FilePath: path, Language: "SQL"})
			case i < dialects+broken+large:
				failures = append(failures, PartialFailure{Code: "E_FILE_TOO_LARGE", FilePath: path, Language: "SQL"})
			}
		}
		stats := ProviderStats{Files: files, ParsedFiles: files - large, Symbols: 1}
		return calculateGraphHealth(records, failures, stats), stats
	}
	for _, test := range []struct {
		files, dialects, broken, large int
		status, reason                 string
	}{
		{20, 5, 0, 0, "ok", ""},
		{20, 6, 0, 0, "degraded", "6 of 20 source files are in SQL dialects"},
		{20, 20, 0, 0, "degraded", "20 of 20 source files are in SQL dialects"},
		// Real damage still decides.
		{20, 1, 6, 0, "unsafe", "6 of 20 source files (30.0%) have parser diagnostics"},
		{20, 1, 0, 11, "unsafe", "only 9 of 20 recorded files were parsed"},
		{20, 0, 0, 5, "ok", ""},
	} {
		got, stats := health(test.files, test.dialects, test.broken, test.large)
		if got.Status != test.status || got.UnsupportedDialectFiles != test.dialects ||
			got.FlaggedFiles != test.broken || got.IntentionalSkippedFiles != test.dialects+test.large {
			t.Errorf("%+v: %+v", test, got)
		}
		if reason := GraphHealthReason(got, stats); !strings.HasPrefix(reason, test.reason) || (reason == "") != (test.reason == "") {
			t.Errorf("%+v: reason %q", test, reason)
		}
	}
}

const (
	sqlMySQL    = "CREATE TABLE %s (b int) ENGINE=InnoDB;\n"
	sqlPostgres = "ALTER TABLE ONLY %s ADD COLUMN b int;\n"
)

// A file that does not show its dialect follows its neighbours. When they
// change, its cached extraction must not outlive them: an index that replays
// one says what a cold one does.
func TestSQLNeighboursInvalidateCachedFiles(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(nextEnv, "data")
	const version = "sql-neighbours"
	// Quoted, and in another case: one table in MySQL, two in PostgreSQL.
	plain := "CREATE TABLE plain (id INT);\nCREATE VIEW v AS SELECT * FROM \"PLAIN\";\n"
	repo := cacheTestRepo(t)
	write(t, repo, "db/plain.sql", plain)
	write(t, repo, "db/a.sql", fmt.Sprintf(sqlMySQL, "a"))
	write(t, repo, "db/b.sql", fmt.Sprintf(sqlMySQL, "b"))
	ancestorTestCommit(t, repo, "base")
	git(t, repo, "branch", "base")
	steps := []struct {
		name, dialect string
		edit          func()
	}{
		{"base", "mysql:neighbors", func() {}},
		{"unrelated edit", "mysql:neighbors", func() { write(t, repo, "app.go", "package app\n") }},
		{"add one that differs", "", func() { write(t, repo, "db/c.sql", fmt.Sprintf(sqlPostgres, "c")) }},
		{"rename it away", "mysql:neighbors", func() { git(t, repo, "mv", "db/c.sql", "db/c.txt") }},
		{"remove one", "", func() { git(t, repo, "rm", "-q", "db/a.sql") }},
		{"two of another", "postgresql:neighbors", func() {
			write(t, repo, "db/b.sql", fmt.Sprintf(sqlPostgres, "b"))
			write(t, repo, "db/d.sql", fmt.Sprintf(sqlPostgres, "d"))
		}},
	}
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			git(t, repo, "checkout", "-q", "-B", string(profile), "base")
			dir := t.TempDir()
			for _, step := range steps {
				step.edit()
				git(t, repo, "add", "-A")
				git(t, repo, "commit", "-q", "--allow-empty", "-m", step.name)
				opts := ProviderSnapshotOptions{Profile: profile}
				warm, _, err := PreindexProviderSnapshot(t.Context(), repo, version, opts, dir)
				if err != nil {
					t.Fatalf("%s: %v", step.name, err)
				}
				cold, err := BuildProviderSnapshotWithOptions(t.Context(), repo, version, ProviderSnapshotOptions{Profile: profile})
				if err != nil {
					t.Fatalf("%s: %v", step.name, err)
				}
				if got := sqlDialects(warm.Files)["db/plain.sql"]; got != step.dialect {
					t.Errorf("%s: dialect %q, want %q", step.name, got, step.dialect)
				}
				if got, want := semanticDigest(t, warm), semanticDigest(t, cold); got != want {
					t.Errorf("%s: the replayed index differs from a cold one", step.name)
				}
			}
		})
	}
}

func semanticDigest(t *testing.T, snap ProviderSnapshot) string {
	t.Helper()
	h := NewSnapshotSemanticHasher()
	for _, f := range snap.Files {
		if err := h.Add(f); err != nil {
			t.Fatal(err)
		}
	}
	for _, s := range snap.Symbols {
		if err := h.Add(s); err != nil {
			t.Fatal(err)
		}
	}
	for _, r := range snap.Relations {
		if err := h.Add(r); err != nil {
			t.Fatal(err)
		}
	}
	return h.SumHex()
}

// Change analysis reads one file at a time. It must still name what the
// snapshot of either side names: a dbt model without a single tag, and the
// objects of a file whose dialect only its neighbours show.
func TestSQLChangesAgreeWithTheSnapshot(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(nextEnv, "data")
	repo := cacheTestRepo(t)
	write(t, repo, "shop/dbt_project.yml", "name: shop\n")
	write(t, repo, "shop/models/a.sql", "select 1 as a\n")
	write(t, repo, "shop/models/b.sql", "select 1 as b\n")
	write(t, repo, "outside/models/c.sql", "select 1 as c\n")
	// Without its neighbours this is a parse error, and so a warning.
	write(t, repo, "db/a.sql", fmt.Sprintf(sqlMySQL, "a"))
	write(t, repo, "db/b.sql", fmt.Sprintf(sqlMySQL, "b"))
	write(t, repo, "db/f.sql", "CREATE FUNCTION f() RETURNS INT DETERMINISTIC RETURN 1;\n")
	// The files here show that the directory is not named after the system.
	for _, name := range []string{"c", "d", "e"} {
		write(t, repo, "Oracle/"+name+".sql", fmt.Sprintf(sqlMySQL, name))
	}
	write(t, repo, "Oracle/g.sql", "CREATE FUNCTION g() RETURNS INT DETERMINISTIC RETURN 1;\n")
	ancestorTestCommit(t, repo, "base")
	write(t, repo, "shop/models/b.sql", "select 2 as b\n")
	write(t, repo, "shop/models/new.sql", "select 3 as n\n")
	write(t, repo, "outside/models/c.sql", "select 2 as c\n")
	write(t, repo, "db/f.sql", "CREATE FUNCTION f() RETURNS INT DETERMINISTIC RETURN 2;\n")
	write(t, repo, "Oracle/g.sql", "CREATE FUNCTION g() RETURNS INT DETERMINISTIC RETURN 2;\n")
	ancestorTestCommit(t, repo, "head")
	snap, err := BuildProviderSnapshot(t.Context(), repo, "v")
	if err != nil {
		t.Fatal(err)
	}
	if got := sqlDialects(snap.Files)["Oracle/g.sql"]; got != "mysql:neighbors" {
		t.Errorf("dialect %q", got)
	}
	kinds := map[string]string{}
	for _, s := range snap.Symbols {
		kinds[s.FilePath+" "+s.Name] = s.Kind
	}
	if kinds["shop/models/b.sql b"] != "table" || kinds["outside/models/c.sql c"] != "" {
		t.Fatalf("snapshot has %v", kinds)
	}
	result, err := AnalyzeGitRange(t.Context(), repo, "HEAD~1", "HEAD", nil)
	if err != nil {
		t.Fatal(err)
	}
	changes := map[string]string{}
	for _, file := range result.Files {
		for _, change := range file.Changes {
			changes[file.Path+" "+change.Name] = change.Kind
		}
	}
	for name, want := range map[string]string{"shop/models/b.sql b": "table", "shop/models/new.sql new": "table", "db/f.sql f": "function", "Oracle/g.sql g": "function"} {
		if changes[name] != want {
			t.Errorf("%s is %q, want %q; changes %v", name, changes[name], want, changes)
		}
	}
	for name, kind := range changes {
		if strings.HasPrefix(name, "outside/") && kind == "table" {
			t.Errorf("%s is a model outside a project", name)
		}
	}
	if len(result.Warnings) != 0 {
		t.Errorf("warnings %v", result.Warnings)
	}
}

// A request for a part of the tree still asks all of it.
func TestSQLNeighboursOutsideAFocusedRequest(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(nextEnv, "data")
	repo := cacheTestRepo(t)
	write(t, repo, "db/plain.sql", "CREATE TABLE plain (id INT);\n")
	write(t, repo, "db/a.sql", fmt.Sprintf(sqlMySQL, "a"))
	write(t, repo, "db/b.sql", fmt.Sprintf(sqlMySQL, "b"))
	write(t, repo, "shop/dbt_project.yml", "name: shop\n")
	write(t, repo, "shop/models/m.sql", "select 1 as m\n")
	ancestorTestCommit(t, repo, "base")
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "v", ProviderSnapshotOptions{Profile: ProfileFull, OnlyFiles: []string{"db/plain.sql", "shop/models/m.sql"}})
	if err != nil {
		t.Fatal(err)
	}
	if got := sqlDialects(snap.Files)["db/plain.sql"]; got != "mysql:neighbors" {
		t.Errorf("dialect %q", got)
	}
	if !slices.ContainsFunc(snap.Symbols, func(s SymbolRecord) bool { return s.Name == "m" && s.Kind == "table" }) {
		t.Error("the model is missing")
	}
}

// Nothing above reaches a route that does not select the data family: what it
// reads, and what it reports, is what the production engine does.
func TestSQLFallbackStaysOnTheDataRoute(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := cacheTestRepo(t)
	write(t, repo, "db/plain.sql", "CREATE TABLE plain (id INT);\n")
	write(t, repo, "db/a.sql", fmt.Sprintf(sqlMySQL, "a"))
	write(t, repo, "db/b.sql", fmt.Sprintf(sqlMySQL, "b"))
	write(t, repo, "x.sql", "CREATE FUNCTION hr.f() AS (1);\n")
	write(t, repo, "shop/dbt_project.yml", "name: shop\n")
	write(t, repo, "shop/models/m.sql", "select 1 as m\n")
	ancestorTestCommit(t, repo, "base")
	digests, failed := map[string]string{}, map[string]bool{}
	for _, route := range []string{"off", "go", "data"} {
		t.Setenv(nextEnv, route)
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "v", ProviderSnapshotOptions{Profile: ProfileFull})
		if err != nil {
			t.Fatal(err)
		}
		digests[route] = semanticDigest(t, snap)
		failed[route] = slices.ContainsFunc(snap.Header.PartialFailures, func(f PartialFailure) bool { return f.FilePath == "x.sql" })
	}
	if digests["go"] != digests["off"] || digests["data"] == digests["off"] {
		t.Errorf("digests %v", digests)
	}
	if !failed["off"] || !failed["go"] || failed["data"] {
		t.Errorf("x.sql fails on %v", failed)
	}
}
