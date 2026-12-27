package main

import (
	"bytes"
	"io"
	"os"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/testenv"
)

func TestMain(m *testing.M) { os.Exit(testenv.OfflineGit(m.Run)) }

func TestCheckImports(t *testing.T) {
	repo := t.TempDir()
	if err := os.CopyFS(repo, os.DirFS("testdata/layers")); err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		name, from, to  string
		code            int
		out, diagnostic string
	}{
		{"direct", "./ui/", "storage", 5, "\"ui/panel.ts\" -> \"storage/db.ts\"\n", ""},
		{"indirect and similar prefix", "ui/safe.ts", "storage", 0, "", ""},
		{"reverse", "storage", "ui", 0, "", ""},
		{"exact file", "ui", "storage_public/label.ts", 5,
			"\"ui/panel.ts\" -> \"storage_public/label.ts\"\n\"ui/safe.ts\" -> \"storage_public/label.ts\"\n", ""},
		{"missing source", "u", "storage", 1, "", "No indexed files at \"u\""},
		{"missing target", "ui", "stor", 1, "", "No indexed files at \"stor\""},
	} {
		t.Run(tc.name, func(t *testing.T) {
			var out, stderr bytes.Buffer
			code := run(t.Context(), []string{"--repo", repo, "--from", tc.from, "--forbid-import=" + tc.to}, &out, &stderr)
			if code != tc.code || out.String() != tc.out || strings.TrimSpace(stderr.String()) != tc.diagnostic {
				t.Fatalf("exit %d, stdout %q, stderr %q", code, out.String(), stderr.String())
			}
		})
	}
}

func TestCheckArguments(t *testing.T) {
	for _, args := range [][]string{
		{}, {"--from", "ui"}, {"--forbid-import", "storage"},
		{"--from", "../ui", "--forbid-import", "storage"},
		{"--from", "ui", "--forbid-import", "/storage"},
		{"--from", "ui", "--from", "other", "--forbid-import", "storage"},
		{"--repo", ".", "--repo", "other", "--from", "ui", "--forbid-import", "storage"},
		{"--from", "ui", "--forbid-import", "storage", "extra"},
	} {
		var stderr bytes.Buffer
		if code := run(t.Context(), args, io.Discard, &stderr); code != 1 || !strings.Contains(stderr.String(), "Usage: graph-check") {
			t.Errorf("%q: exit %d, stderr %q", args, code, stderr.String())
		}
	}
}

func TestCheckRecordedEdges(t *testing.T) {
	r := newRule()
	if err := r.from.set("ui"); err != nil {
		t.Fatal(err)
	}
	if err := r.forbidden.set("storage"); err != nil {
		t.Fatal(err)
	}
	for _, record := range []any{
		sem.FileRecord{ID: "source", Path: "ui/a.ts"},
		sem.SymbolRecord{ID: "caller", FilePath: "ui/a.ts"},
		sem.FileRecord{ID: "target", Path: "storage/b.ts"},
		sem.SymbolRecord{ID: "callee", FilePath: "storage/b.ts"},
		sem.SymbolRecord{ID: "unindexed", FilePath: "storage/missing.ts"},
		sem.RelationRecord{Type: "CALLS", FromID: "caller", ToID: "callee"},
		sem.RelationRecord{Type: "IMPORTS", FromID: "source", ToID: "storage/b.ts"},
		sem.RelationRecord{Type: "IMPORTS", FromID: "caller", ToID: "unindexed"},
	} {
		if err := r.observe(record); err != nil {
			t.Fatal(err)
		}
	}
	if code := r.report(io.Discard, io.Discard); code != 0 {
		t.Fatalf("a call or unknown endpoint broke the rule: %d", code)
	}
	for _, from := range []string{"caller", "source"} {
		if err := r.observe(sem.RelationRecord{Type: "IMPORTS", FromID: from, ToID: "callee"}); err != nil {
			t.Fatal(err)
		}
	}
	var out bytes.Buffer
	if code := r.report(&out, io.Discard); code != 5 || out.String() != "\"ui/a.ts\" -> \"storage/b.ts\"\n" {
		t.Fatalf("exit %d, stdout %q", code, out.String())
	}
}

func TestCheckCoverage(t *testing.T) {
	r := rule{
		from:      scope{path: "ui", files: map[string]bool{"ui/a.ts": true}},
		forbidden: scope{path: "storage", files: map[string]bool{"storage/b.ts": true}},
	}
	for _, tc := range []struct {
		file string
		code int
	}{
		{"ui/bad.ts", 4},
		{"storage/bad.ts", 4},
		{"storage_public/bad.ts", 0},
	} {
		r.summary.PartialFailures = []sem.PartialFailure{{Code: "E_PARSE_ERROR", FilePath: tc.file, EffectScope: sem.EffectScopeFile}}
		var stderr bytes.Buffer
		if code := r.report(io.Discard, &stderr); code != tc.code || (code == 4 && !strings.Contains(stderr.String(), tc.file)) {
			t.Errorf("%s: exit %d, stderr %q", tc.file, code, stderr.String())
		}
	}
	r.summary = sem.SnapshotSummary{Warnings: []sem.ProviderWarning{{Code: "W_FILE_LIMIT"}}}
	if code := r.report(io.Discard, io.Discard); code != 4 {
		t.Fatalf("truncated inventory: exit %d", code)
	}
	r.violations = map[string]bool{"pair": true}
	var out bytes.Buffer
	if code := r.report(&out, io.Discard); code != 5 || out.String() != "pair\n" {
		t.Fatalf("known violation in truncated inventory: exit %d, stdout %q", code, out.String())
	}
}
