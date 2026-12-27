package cli

import (
	"bytes"
	"errors"
	"io"
	"os"
	"slices"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestCheckImports(t *testing.T) {
	repo := t.TempDir()
	if err := os.CopyFS(repo, os.DirFS("testdata/import-check")); err != nil {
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
		{"whole repository", ".", "storage", 5,
			"\"storage_public/label.ts\" -> \"storage/db.ts\"\n\"ui/panel.ts\" -> \"storage/db.ts\"\n", ""},
		{"exact file", "ui", "storage_public/label.ts", 5,
			"\"ui/panel.ts\" -> \"storage_public/label.ts\"\n\"ui/safe.ts\" -> \"storage_public/label.ts\"\n", ""},
		{"missing source", "u", "storage", 2, "", "No indexed files at \"u\""},
		{"missing target", "ui", "stor", 2, "", "No indexed files at \"stor\""},
	} {
		t.Run(tc.name, func(t *testing.T) {
			var out, stderr bytes.Buffer
			err := Run(t.Context(), Options{Stdout: &out, Stderr: &stderr}, []string{"check-imports", "--repo", repo, "--from", tc.from, "--forbid-import=" + tc.to})
			code := ExitCode(err)
			wantStderr := "Warning: W_WORKTREE_SNAPSHOT\n"
			if tc.diagnostic != "" {
				wantStderr += tc.diagnostic + "\n"
			}
			if code != tc.code || out.String() != tc.out || stderr.String() != wantStderr {
				t.Fatalf("exit %d, stdout %q, stderr %q, error %v", code, out.String(), stderr.String(), err)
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
		{"--repo=", "--from", "ui", "--forbid-import", "storage"},
		{"--from=", "--forbid-import", "storage"},
		{"--from", "ui", "--forbid-import="},
		{"--from", "ui", "--forbid-import", "storage", "--forbid-import=other"},
		{"--from", "ui", "--forbid-import", "storage", "--format", "ndjson"},
		{"--from", "ui", "--forbid-import", "storage", "--format=text", "--json"},
		{"--from", "ui", "--forbid-import", "storage", "--profile", "fast"},
		{"--from", "ui", "--forbid-import", "storage", "--profile", "syntax-only"},
		{"--from", "ui", "--forbid-import", "storage", "--limit", "1"},
		{"--from", "ui", "--forbid-import", "storage", "--condensed"},
		{"--from", "ui", "--forbid-import", "storage", "--submodules"},
		{"--from", "ui", "--forbid-import", "storage", "--nested-repo", "parts/first"},
	} {
		var out bytes.Buffer
		err := Run(t.Context(), Options{Stdout: &out}, append([]string{"check-imports"}, args...))
		if ExitCode(err) != 1 || err.Error() == "" || out.Len() != 0 {
			t.Errorf("%q: expected a usage error, got %v and stdout %q", args, err, out.String())
		}
	}
}

func TestImportOptionBoundaries(t *testing.T) {
	if _, err := parseCheckImportsFlags([]string{"--profile", "fast"}); err == nil || err.Error() != "check-imports requires --from and --forbid-import" {
		t.Fatalf("missing scopes must precede profile validation, got %v", err)
	}
	check, err := parseCheckImportsFlags([]string{"--ignore-file", "--from", "--from", "--condensed", "--forbid-import", "storage", "--head"})
	if err != nil || check.from != "--condensed" || check.forbidden != "storage" || check.Worktree || len(check.IgnoreFile) != 1 || check.IgnoreFile[0] != "--from" {
		t.Fatalf("check-imports flag values: %+v, %v", check, err)
	}
	cycles, err := parseCyclesFlags([]string{"--include-file", "--condensed", "--head"})
	if err != nil || cycles.condensed || cycles.Worktree || len(cycles.IncludeFile) != 1 || cycles.IncludeFile[0] != "--condensed" {
		t.Fatalf("cycles flag values: %+v, %v", cycles, err)
	}
}

func TestCheckColonPaths(t *testing.T) {
	// Use exact POSIX names without requiring the host filesystem to support them.
	for _, path := range []string{"ui/panel:v2.ts", "storage/db:v2.ts", "data:v2/file.ts"} {
		s, err := parseImportScope(path)
		if err != nil || !s.contains(path) {
			t.Errorf("exact path %q: scope %q, error %v", path, s, err)
		}
	}
}

func checkSnapshot() sem.ProviderSnapshot {
	return sem.ProviderSnapshot{
		Files: []sem.FileRecord{{ID: "source", Path: "ui/a.ts"}, {ID: "target", Path: "storage/b.ts"}},
		Symbols: []sem.SymbolRecord{
			{ID: "caller", FilePath: "ui/a.ts"},
			{ID: "callee", FilePath: "storage/b.ts"},
			{ID: "unindexed", FilePath: "storage/missing.ts"},
		},
	}
}

func checkAnswer(t *testing.T, snapshot sem.ProviderSnapshot) importCheckResponse {
	t.Helper()
	return buildImportCheck(t.Context(), snapshot, importCheckFlags{from: "ui", forbidden: "storage"})
}

func checkText(t *testing.T, snapshot sem.ProviderSnapshot, wantCode int, wantOut, wantStderr string) {
	t.Helper()
	var out, stderr bytes.Buffer
	err := checkAnswer(t, snapshot).write(Options{Stdout: &out, Stderr: &stderr}, "text")
	if ExitCode(err) != wantCode || out.String() != wantOut || stderr.String() != wantStderr {
		t.Fatalf("exit %d, stdout %q, stderr %q, error %v; want exit %d, stdout %q, stderr %q", ExitCode(err), out.String(), stderr.String(), err, wantCode, wantOut, wantStderr)
	}
}

const checkPair = "\"ui/a.ts\" -> \"storage/b.ts\"\n"

func TestCheckRecordedEdges(t *testing.T) {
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
		{"unknown target", "IMPORTS", "source", "unknown", 0},
		{"path is not an ID", "IMPORTS", "source", "storage/b.ts", 0},
		{"unindexed symbol", "IMPORTS", "caller", "unindexed", 0},
	} {
		t.Run(tc.name, func(t *testing.T) {
			snapshot := checkSnapshot()
			snapshot.Relations = []sem.RelationRecord{{Type: tc.relation, FromID: tc.from, ToID: tc.to}}
			want := ""
			if tc.code == 5 {
				want = checkPair
			}
			checkText(t, snapshot, tc.code, want, "")
		})
	}
	snapshot := checkSnapshot()
	for _, from := range []string{"caller", "source"} {
		snapshot.Relations = append(snapshot.Relations, sem.RelationRecord{Type: "IMPORTS", FromID: from, ToID: "callee"})
	}
	checkText(t, snapshot, 5, checkPair, "")
}

func TestCheckCoverage(t *testing.T) {
	for _, tc := range []struct {
		file string
		code int
	}{
		{"ui/bad.ts", 4}, {"storage/bad.ts", 4}, {"storage_public/bad.ts", 0},
	} {
		snapshot := checkSnapshot()
		snapshot.Header.PartialFailures = []sem.PartialFailure{{Code: "E_PARSE_ERROR", FilePath: tc.file, EffectScope: sem.EffectScopeFile}}
		want := ""
		if tc.code == 4 {
			want = "Incomplete: E_PARSE_ERROR \"" + tc.file + "\"\n"
		}
		checkText(t, snapshot, tc.code, "", want)
	}
	snapshot := checkSnapshot()
	snapshot.Header.PartialFailures = []sem.PartialFailure{{Code: "E_PARSE_ERROR", FilePath: "other.ts"}}
	checkText(t, snapshot, 4, "", "Incomplete: E_PARSE_ERROR \"other.ts\"\n")
	snapshot.Relations = []sem.RelationRecord{{Type: "IMPORTS", FromID: "source", ToID: "target"}}
	checkText(t, snapshot, 5, checkPair, "Incomplete: E_PARSE_ERROR \"other.ts\"\n")
}

func TestCheckInventoryWarnings(t *testing.T) {
	for _, warning := range []string{
		"W_FILE_LIMIT", "W_WALK_UNREADABLE_DIRECTORY", "W_WALK_UNREADABLE_IGNORE_POLICY", "W_WALK_MOUNT_SKIPPED",
		"W_GITDIR_POINTER_READ_BUDGET", "W_GITDIR_POINTER_UNREADABLE", "W_GITDIR_SWEEP_BUDGET",
		"W_GITDIR_SWEEP_CANCELLED", "W_GITDIR_SWEEP_UNREADABLE_DIRECTORY",
	} {
		t.Run(warning, func(t *testing.T) {
			snapshot := checkSnapshot()
			snapshot.Header.Warnings = []sem.ProviderWarning{
				{Code: warning, Detail: "omitted ui/private"},
				{Code: "W_WORKTREE_SNAPSHOT"},
			}
			want := "Incomplete: " + warning + " (omitted ui/private)\nWarning: W_WORKTREE_SNAPSHOT\n"
			checkText(t, snapshot, 4, "", want)
			snapshot.Relations = []sem.RelationRecord{{Type: "IMPORTS", FromID: "source", ToID: "target"}}
			checkText(t, snapshot, 5, checkPair, want)
			snapshot.Files = snapshot.Files[1:]
			checkText(t, snapshot, 4, "", want)
		})
	}
}

func TestCheckWarningOutput(t *testing.T) {
	snapshot := checkSnapshot()
	snapshot.Header.Warnings = []sem.ProviderWarning{
		{Code: "W_WORKTREE_SNAPSHOT"},
		{Code: "W_REPO_IGNORED_SOURCE", FilePath: "hidden\nfile.ts", Detail: "ignored\nby policy"},
	}
	checkText(t, snapshot, 0, "", "Warning: W_WORKTREE_SNAPSHOT\nWarning: W_REPO_IGNORED_SOURCE \"hidden\\nfile.ts\" (ignored\\x0aby policy)\n")
}

func TestCheckMissingScope(t *testing.T) {
	for _, tc := range []struct{ present, missing string }{{"ui", "storage"}, {"storage", "ui"}} {
		t.Run(tc.missing, func(t *testing.T) {
			path := tc.present + "/bad.ts"
			snapshot := sem.ProviderSnapshot{Files: []sem.FileRecord{{ID: "bad", Path: path}}}
			snapshot.Header.PartialFailures = []sem.PartialFailure{{Code: "E_PARSE_ERROR", FilePath: path, EffectScope: sem.EffectScopeFile}}
			want := "Incomplete: E_PARSE_ERROR \"" + path + "\"\n"
			checkText(t, snapshot, 2, "", want+"No indexed files at \""+tc.missing+"\"\n")
			snapshot.Header.Warnings = []sem.ProviderWarning{{Code: "W_FILE_LIMIT"}}
			checkText(t, snapshot, 4, "", want+"Incomplete: W_FILE_LIMIT\n")
		})
	}
}

type checkClosedWriter struct{}

func (checkClosedWriter) Write([]byte) (int, error) { return 0, io.ErrClosedPipe }

func TestCheckWriteErrors(t *testing.T) {
	args := []string{"check-imports", "--repo", "testdata/import-check", "--from", "ui", "--forbid-import", "storage"}
	for _, cmd := range [][]string{{"check-imports", "--help"}, {"help", "check-imports"}, args, append(args, "--json")} {
		err := Run(t.Context(), Options{Stdout: checkClosedWriter{}}, cmd)
		if ExitCode(err) != 1 || !errors.Is(err, io.ErrClosedPipe) {
			t.Fatalf("unwritable %q: %v", cmd, err)
		}
	}
	t.Setenv("ENTIRE_GRAPH_MAX_FILES", "1")
	err := Run(t.Context(), Options{Stderr: checkClosedWriter{}}, args)
	if ExitCode(err) != 1 || !errors.Is(err, io.ErrClosedPipe) {
		t.Fatalf("unwritable incomplete diagnostic: %v", err)
	}
}

func TestCheckImportsKeepsParentScope(t *testing.T) {
	repo, _, _ := checkoutFixture(t)
	git(t, repo, "config", "--local", "graph.submodules", "true")
	git(t, repo, "config", "--local", "graph.nestedRepo", "parts/first")

	// app.ts imports both configured children and one file in the parent.
	// A repository-wide rule must still catch just the parent import.
	cache := t.TempDir()
	for _, view := range []string{"--head", "--worktree"} {
		var out bytes.Buffer
		args := []string{"check-imports", "--repo", repo, view, "--cache-dir", cache, "--json", "--from", "app.ts", "--forbid-import", "."}
		err := Run(t.Context(), Options{Version: "test", Stdout: &out}, args)
		if ExitCode(err) != ExitThreshold {
			t.Fatalf("%s: expected a parent violation, got %v", view, err)
		}
		got := decodeLookup[importCheckResponse](t, out.String())
		if got.Incomplete || !slices.Equal(got.Violations, []importViolation{{From: "app.ts", To: "control.ts"}}) {
			t.Errorf("%s: unexpected import scope: %s", view, out.String())
		}
	}
}

func TestCheckCommittedCacheAndWorktree(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"ui/panel.ts":   "import { read } from '../storage/db'\nexport const display = read()\n",
		"storage/db.ts": "export function read() { return 42 }\n",
		"unrelated.ts":  "export const v = 1\n",
	})
	cache := t.TempDir()
	run := func(code int, extra ...string) importCheckResponse {
		t.Helper()
		var out, stderr bytes.Buffer
		args := []string{"check-imports", "--repo=" + repo, "--cache-dir", cache, "--profile=full", "--from", "ui", "--forbid-import", "storage"}
		err := Run(t.Context(), Options{Version: "test", Stdout: &out, Stderr: &stderr}, append(args, extra...))
		if ExitCode(err) != code || stderr.Len() != 0 {
			t.Fatalf("check %q: exit %d, error %v, stderr %q", extra, ExitCode(err), err, stderr.String())
		}
		result := decodeLookup[importCheckResponse](t, out.String())
		if result.From != "ui" || result.ForbidImport != "storage" || result.Incomplete ||
			result.PartialFailures == nil || result.Violations == nil || len(result.Missing) > 0 {
			t.Fatalf("unexpected JSON %s", out.String())
		}
		return result
	}
	run(5, "--head", "--json", "--no-cache")
	if files, err := os.ReadDir(cache); err != nil || len(files) != 0 {
		t.Fatalf("--no-cache populated the shared cache: %v, %v", files, err)
	}
	first := run(5, "--head", "--json")
	if !slices.Equal(first.Violations, []importViolation{{From: "ui/panel.ts", To: "storage/db.ts"}}) ||
		len(first.NextSteps) != 1 || !slices.Equal(first.NextSteps[0].Args, []string{"file", "--path", "ui/panel.ts", "--repo", repo, "--head", "--cache-dir", cache}) {
		t.Fatalf("committed result: %+v", first)
	}
	_, hit, err := loadLookupSnapshot(t.Context(), repo, "test", sem.ProviderSnapshotOptions{NoNetwork: true, Profile: sem.ProfileFull}, cache, false, lookupFocus{}, false, io.Discard)
	if err != nil || !hit {
		t.Fatalf("expected a shared full snapshot cache hit, got %t, %v", hit, err)
	}
	write(t, repo, "ui/panel.ts", "export const display = 42\n")
	write(t, repo, "unrelated.ts", "export const v = 2\n")
	current := run(0, "--worktree", "--format=json")
	if len(current.Violations) != 0 || len(current.NextSteps) != 0 {
		t.Fatalf("local edit ignored: %+v", current)
	}
	head := run(5, "--head", "--format", "json")
	if !slices.Equal(head.Violations, first.Violations) || len(head.Warnings) != 1 || head.Warnings[0].Code != "W_HEAD_WORKTREE_DIFFERS" || head.Warnings[0].FilePath != "ui/panel.ts" {
		t.Fatalf("expected drift only in the rule's paths: %+v", head)
	}
}

func TestCheckJSONDiagnostics(t *testing.T) {
	snapshot := checkSnapshot()
	snapshot.Files = snapshot.Files[:1]
	snapshot.Header.PartialFailures = []sem.PartialFailure{
		{Code: "E_PARSE_ERROR", FilePath: "ui/a.ts", EffectScope: sem.EffectScopeFile},
		{Code: "E_PARSE_ERROR", FilePath: "other.ts", EffectScope: sem.EffectScopeFile},
	}
	for _, code := range []int{2, 4} {
		if code == 4 {
			snapshot.Header.Warnings = []sem.ProviderWarning{{Code: "W_WALK_UNREADABLE_DIRECTORY", Detail: "unreadable"}}
		}
		var out, stderr bytes.Buffer
		err := checkAnswer(t, snapshot).write(Options{Stdout: &out, Stderr: &stderr}, "json")
		r := decodeLookup[importCheckResponse](t, out.String())
		if ExitCode(err) != code || stderr.Len() != 0 || !r.Incomplete || len(r.PartialFailures) != 1 || r.PartialFailures[0].FilePath != "ui/a.ts" {
			t.Fatalf("diagnostic exit %d: %s, stderr %q, error %v", code, out.String(), stderr.String(), err)
		}
		if code == 2 && !slices.Equal(r.Missing, []importScope{"storage"}) || code == 4 && (len(r.Missing) != 0 || len(r.Warnings) != 1 || r.Warnings[0].Code != "W_WALK_UNREADABLE_DIRECTORY") {
			t.Fatalf("missing paths require a complete inventory: %+v", r)
		}
	}
}
