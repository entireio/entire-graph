package cli

import (
	"encoding/json"
	"strings"
	"testing"
)

// A file in a dialect without rules of its own is not broken. Health names the
// dialect, leaves the file out of the failures and lists it as an intentional
// skip, while the graph keeps what it could read. Broken SQL in a dialect that
// is read, or in none that is known, stays a parse error.
func TestHealthNamesUnsupportedSQLDialect(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "a.ts", "export function a() { return 1; }\n")
	write(t, repo, "b.ts", "export function b() { return 1; }\n")
	write(t, repo, "events.sql", "CREATE TABLE raw (id INT);\nCREATE TABLE events (id UInt64) ENGINE = MergeTree ORDER BY id;\n")
	write(t, repo, "broken.sql", "CREATE TABLE broken(x) bogus;\n")
	git(t, repo, "add", "-A")
	git(t, repo, "commit", "-m", "fixture")

	health := func() healthResponse {
		var r healthResponse
		if err := json.Unmarshal([]byte(runGraph(t, repo, "health", "--json")), &r); err != nil {
			t.Fatal(err)
		}
		return r
	}
	const code = "E_UNSUPPORTED_DIALECT"
	for _, route := range []string{"off", "go"} {
		t.Setenv("ENTIRE_GRAPH_NEXT", route)
		r := health()
		if _, ok := r.Categories[code]; ok || r.Categories["E_PARSE_ERROR"].Files != 2 {
			t.Fatalf("route %s: categories = %+v", route, r.Categories)
		}
	}

	t.Setenv("ENTIRE_GRAPH_NEXT", "data")
	r := health()
	if c := r.Categories[code]; !c.IntentionalSkip || c.Files != 1 {
		t.Fatalf("%s category = %+v; categories %+v", code, c, r.Categories)
	}
	if c := r.Categories["E_PARSE_ERROR"]; c.IntentionalSkip || c.Files != 1 {
		t.Fatalf("E_PARSE_ERROR category = %+v", c)
	}
	if len(r.IntentionalSkips) != 1 || r.IntentionalSkips[0].FilePath != "events.sql" ||
		!strings.HasPrefix(r.IntentionalSkips[0].Detail, "the ClickHouse dialect of SQL is not supported: ") {
		t.Fatalf("intentional skips = %+v", r.IntentionalSkips)
	}
	if r.SkippedPaths.ByReason["dialect"] != 1 || r.SkippedPaths.Paths[0].Path != "events.sql" {
		t.Fatalf("skipped paths = %+v", r.SkippedPaths)
	}
	if h := r.Completeness.Health; h.FlaggedFiles != 1 || h.IntentionalSkippedFiles != 1 {
		t.Fatalf("health = %+v", h)
	}
	snapshot := runGraph(t, repo, "snapshot", "--repo", repo, "--format", "ndjson", "--no-network")
	for _, part := range []string{`"dialect":"clickhouse"`, `:table:raw"`, `"effect_scope":"file"`} {
		if !strings.Contains(snapshot, part) {
			t.Errorf("snapshot has no %s:\n%s", part, snapshot)
		}
	}
}

// A dialect that no reader covers is named, in the file record and in the
// diagnostic, and does not make the graph unsafe. What the shared rules read
// stays. Without an error there is nothing to report.
func TestHealthNamesADialectWithoutAReader(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "a.ts", "export function a() { return 1; }\n")
	write(t, repo, "informix/stock.sql", "CREATE TABLE stock (id INT);\nCREATE TABLE times (b DATETIME YEAR TO SECOND) LOCK MODE ROW;\n")
	write(t, repo, "informix/plain.sql", "CREATE TABLE plain (id INT);\n")
	git(t, repo, "add", "-A")
	git(t, repo, "commit", "-m", "fixture")
	t.Setenv("ENTIRE_GRAPH_NEXT", "data")
	var r healthResponse
	if err := json.Unmarshal([]byte(runGraph(t, repo, "health", "--json")), &r); err != nil {
		t.Fatal(err)
	}
	c := r.Categories["E_UNSUPPORTED_DIALECT"]
	if len(r.Categories) != 1 || !c.IntentionalSkip || c.Files != 1 {
		t.Fatalf("categories = %+v", r.Categories)
	}
	if h := r.Completeness.Health; h.FlaggedFiles != 0 || h.UnsupportedDialectFiles != 1 || h.Status == "unsafe" {
		t.Fatalf("health = %+v", h)
	}
	snapshot := runGraph(t, repo, "snapshot", "--repo", repo, "--format", "ndjson", "--no-network")
	for _, part := range []string{`"dialect":"informix"`, "the informix dialect of SQL is not supported", `:table:stock"`} {
		if !strings.Contains(snapshot, part) {
			t.Errorf("snapshot has no %s", part)
		}
	}
}
