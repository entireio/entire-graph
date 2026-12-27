package main

import (
	"bytes"
	"io"
	"os"
	"os/exec"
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
		{"missing source", "u", "storage", 2, "", "No indexed files at \"u\""},
		{"missing target", "ui", "stor", 2, "", "No indexed files at \"stor\""},
	} {
		t.Run(tc.name, func(t *testing.T) {
			var out, stderr bytes.Buffer
			code := run(t.Context(), []string{"--repo", repo, "--from", tc.from, "--forbid-import=" + tc.to}, &out, &stderr)
			wantStderr := "Warning: W_WORKTREE_SNAPSHOT\n"
			if tc.diagnostic != "" {
				wantStderr += tc.diagnostic + "\n"
			}
			if code != tc.code || out.String() != tc.out || stderr.String() != wantStderr {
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
		{"--from", "C:/ui", "--forbid-import", "storage"},
		{"--from", "ui", "--forbid-import", "d:storage"},
		{"--from", "ui", "--forbid-import", "C:\\storage"},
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

func TestCheckColonPaths(t *testing.T) {
	// Use exact POSIX names without requiring the host filesystem to support them.
	for _, path := range []string{"ui/panel:v2.ts", "storage/db:v2.ts", "data:v2/file.ts"} {
		var s scope
		if err := s.set(path); err != nil || !s.contains(path) {
			t.Errorf("exact path %q: scope %q, error %v", path, s.path, err)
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
	} {
		if err := r.observe(record); err != nil {
			t.Fatal(err)
		}
	}
	for _, tc := range []struct {
		name, relation, from, to string
		code                     int
	}{
		{"file to file", "IMPORTS", "source", "target", 5},
		{"file to symbol", "IMPORTS", "source", "callee", 5},
		{"symbol to file", "IMPORTS", "caller", "target", 5},
		{"symbol to symbol", "IMPORTS", "caller", "callee", 5},
		{"non-import", "CALLS", "caller", "callee", 0},
		{"unknown source", "IMPORTS", "unknown", "target", 0},
		{"path is not an ID", "IMPORTS", "source", "storage/b.ts", 0},
		{"unindexed symbol", "IMPORTS", "caller", "unindexed", 0},
	} {
		t.Run(tc.name, func(t *testing.T) {
			clear(r.violations)
			edge := sem.RelationRecord{Type: tc.relation, FromID: tc.from, ToID: tc.to}
			if err := r.observe(edge); err != nil {
				t.Fatal(err)
			}
			var out bytes.Buffer
			want := ""
			if tc.code == 5 {
				want = "\"ui/a.ts\" -> \"storage/b.ts\"\n"
			}
			if code := r.report(&out, io.Discard); code != tc.code || out.String() != want {
				t.Fatalf("exit %d, stdout %q", code, out.String())
			}
		})
	}
	clear(r.violations)
	for _, from := range []string{"caller", "source"} {
		if err := r.observe(sem.RelationRecord{Type: "IMPORTS", FromID: from, ToID: "callee"}); err != nil {
			t.Fatal(err)
		}
	}
	var out bytes.Buffer
	if code := r.report(&out, io.Discard); code != 5 || out.String() != "\"ui/a.ts\" -> \"storage/b.ts\"\n" {
		t.Fatalf("duplicate file pair: exit %d, stdout %q", code, out.String())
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

func TestCheckInventoryWarnings(t *testing.T) {
	for _, warning := range []string{
		"W_FILE_LIMIT", "W_WALK_UNREADABLE_DIRECTORY", "W_WALK_UNREADABLE_IGNORE_POLICY", "W_WALK_MOUNT_SKIPPED",
		"W_GITDIR_POINTER_READ_BUDGET", "W_GITDIR_POINTER_UNREADABLE", "W_GITDIR_SWEEP_BUDGET",
		"W_GITDIR_SWEEP_CANCELLED", "W_GITDIR_SWEEP_UNREADABLE_DIRECTORY",
	} {
		t.Run(warning, func(t *testing.T) {
			r := rule{
				from:      scope{path: "ui", files: map[string]bool{"ui/a.ts": true}},
				forbidden: scope{path: "storage", files: map[string]bool{"storage/b.ts": true}},
			}
			r.summary.Warnings = []sem.ProviderWarning{
				{Code: warning, Detail: "omitted ui/private"},
				{Code: "W_WORKTREE_SNAPSHOT"},
			}
			var stderr bytes.Buffer
			want := "Incomplete: " + warning + " (omitted ui/private)\nWarning: W_WORKTREE_SNAPSHOT\n"
			if code := r.report(io.Discard, &stderr); code != 4 || stderr.String() != want {
				t.Fatalf("unseen imports possible: exit %d, stderr %q", code, stderr.String())
			}
			r.violations = map[string]bool{"pair": true}
			var out bytes.Buffer
			stderr.Reset()
			if code := r.report(&out, &stderr); code != 5 || out.String() != "pair\n" || stderr.String() != want {
				t.Fatalf("known violation: exit %d, stdout %q, stderr %q", code, out.String(), stderr.String())
			}
			r.violations, r.from.files = nil, nil
			stderr.Reset()
			if code := r.report(io.Discard, &stderr); code != 4 || stderr.String() != want {
				t.Fatalf("missing scope under incomplete inventory: exit %d, stderr %q", code, stderr.String())
			}
		})
	}
}

func TestCheckWarningOutput(t *testing.T) {
	r := rule{
		from:      scope{path: "ui", files: map[string]bool{"ui/a.ts": true}},
		forbidden: scope{path: "storage", files: map[string]bool{"storage/b.ts": true}},
	}
	r.summary.Warnings = []sem.ProviderWarning{
		{Code: "W_WORKTREE_SNAPSHOT"},
		{Code: "W_REPO_IGNORED_SOURCE", FilePath: "hidden\nfile.ts", Detail: "ignored\nby policy"},
	}
	var stderr bytes.Buffer
	want := "Warning: W_WORKTREE_SNAPSHOT\nWarning: W_REPO_IGNORED_SOURCE \"hidden\\nfile.ts\" (ignored\\x0aby policy)\n"
	if code := r.report(io.Discard, &stderr); code != 0 || stderr.String() != want {
		t.Fatalf("informational warnings: exit %d, stderr %q", code, stderr.String())
	}
}

func TestCheckMissingScope(t *testing.T) {
	for _, tc := range []struct{ present, missing string }{{"ui", "storage"}, {"storage", "ui"}} {
		t.Run(tc.missing, func(t *testing.T) {
			r := newRule()
			if err := r.from.set("ui"); err != nil {
				t.Fatal(err)
			}
			if err := r.forbidden.set("storage"); err != nil {
				t.Fatal(err)
			}
			path := tc.present + "/bad.ts"
			if err := r.observe(sem.FileRecord{ID: "bad", Path: path}); err != nil {
				t.Fatal(err)
			}
			r.summary.PartialFailures = []sem.PartialFailure{{Code: "E_PARSE_ERROR", FilePath: path, EffectScope: sem.EffectScopeFile}}
			var stderr bytes.Buffer
			want := "Incomplete: E_PARSE_ERROR \"" + path + "\"\nNo indexed files at \"" + tc.missing + "\"\n"
			if code := r.report(io.Discard, &stderr); code != 2 || stderr.String() != want {
				t.Fatalf("complete inventory: exit %d, stderr %q", code, stderr.String())
			}
			stderr.Reset()
			r.summary.Warnings = []sem.ProviderWarning{{Code: "W_FILE_LIMIT"}}
			if code := r.report(io.Discard, &stderr); code != 4 || !strings.Contains(stderr.String(), "W_FILE_LIMIT") || strings.Contains(stderr.String(), "No indexed files") {
				t.Fatalf("truncated inventory: exit %d, stderr %q", code, stderr.String())
			}
		})
	}
}

type failedWriter struct{}

func (failedWriter) Write([]byte) (int, error) { return 0, io.ErrClosedPipe }

func TestCheckWriteErrors(t *testing.T) {
	if code := run(t.Context(), []string{"--help"}, io.Discard, failedWriter{}); code != 1 {
		t.Fatalf("unwritable help: exit %d", code)
	}
	args := []string{"--repo", "testdata/layers", "--from", "ui", "--forbid-import", "storage"}
	var stderr bytes.Buffer
	if code := run(t.Context(), args, failedWriter{}, &stderr); code != 1 || !strings.Contains(stderr.String(), io.ErrClosedPipe.Error()) {
		t.Fatalf("unwritable report: exit %d, stderr %q", code, stderr.String())
	}
	t.Setenv("ENTIRE_GRAPH_MAX_FILES", "1")
	if code := run(t.Context(), args, io.Discard, failedWriter{}); code != 1 {
		t.Fatalf("unwritable incomplete diagnostic: exit %d", code)
	}
}

// Only a real standard descriptor triggers Go's default SIGPIPE termination.
func TestCheckClosedPipe(t *testing.T) {
	if os.Getenv("GRAPH_CHECK_PIPE_CHILD") == "1" {
		os.Args = []string{"graph-check", "--help"}
		main()
	}
	reader, writer, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	defer writer.Close()
	if err := reader.Close(); err != nil {
		t.Fatal(err)
	}
	cmd := exec.CommandContext(t.Context(), os.Args[0], "-test.run=^TestCheckClosedPipe$")
	cmd.Env = append(os.Environ(), "GRAPH_CHECK_PIPE_CHILD=1")
	cmd.Stderr = writer
	if err := cmd.Run(); cmd.ProcessState == nil || cmd.ProcessState.ExitCode() != 1 {
		t.Fatalf("closed stderr: want exit 1, got %v", err)
	}
}
