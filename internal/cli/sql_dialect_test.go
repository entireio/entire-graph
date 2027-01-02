package cli

import (
	"encoding/json"
	"strings"
	"testing"
)

// The data family reads every SQL dialect it names, so a file in one is either
// read or broken. Valid ClickHouse leaves no diagnostic there, while the other
// routes reject it. Broken SQL stays a parse error, in a known dialect as in
// none, and is never excused as an unsupported dialect. TestUnsupportedDialects*
// in internal/sem covers how the host treats that code.
func TestHealthReadsEverySQLDialect(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "a.ts", "export function a() { return 1; }\n")
	write(t, repo, "b.ts", "export function b() { return 1; }\n")
	write(t, repo, "events.sql", "CREATE TABLE raw (id INT);\nCREATE TABLE events (id UInt64) ENGINE = MergeTree ORDER BY id;\n")
	write(t, repo, "damaged.sql", "CREATE TABLE kept (id UInt64) ENGINE = MergeTree ORDER BY id;\nCREATE TABLE lost (id UInt64;;\nSELECT FROM WHERE;\n")
	write(t, repo, "broken.sql", "CREATE TABLE broken(x) bogus;\n")
	git(t, repo, "add", "-A")
	git(t, repo, "commit", "-m", "fixture")

	for _, route := range []struct {
		next   string
		broken int
	}{{"off", 3}, {"go", 3}, {"data", 2}} {
		t.Setenv("ENTIRE_GRAPH_NEXT", route.next)
		var r healthResponse
		if err := json.Unmarshal([]byte(runGraph(t, repo, "health", "--json")), &r); err != nil {
			t.Fatal(err)
		}
		c := r.Categories["E_PARSE_ERROR"]
		if len(r.Categories) != 1 || c.IntentionalSkip || c.Files != route.broken || len(r.IntentionalSkips) != 0 {
			t.Fatalf("route %s: categories = %+v; intentional skips = %+v", route.next, r.Categories, r.IntentionalSkips)
		}
		if h := r.Completeness.Health; h.FlaggedFiles != route.broken || h.IntentionalSkippedFiles != 0 {
			t.Fatalf("route %s: health = %+v", route.next, h)
		}
		if route.next != "data" {
			continue
		}
		for _, failure := range r.PartialFailures {
			if failure.FilePath == "events.sql" {
				t.Fatalf("valid ClickHouse is reported: %+v", failure)
			}
		}
	}
	snapshot := runGraph(t, repo, "snapshot", "--repo", repo, "--format", "ndjson", "--no-network")
	for _, part := range []string{`"dialect":"clickhouse"`, `:table:raw"`, `:table:events"`, `:table:kept"`} {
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
