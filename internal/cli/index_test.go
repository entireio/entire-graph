package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestIndexBuildsAndReusesHeadCache(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "auth.go", `package auth

func ValidateToken(token string) bool { return token != "" }
`)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")

	cacheDir := t.TempDir()
	run := func(workers string) indexResponse {
		t.Helper()
		var output, progress bytes.Buffer
		err := Run(t.Context(), Options{
			Version: "test-version",
			Env:     EntireEnv{RepoRoot: repo, PluginDataDir: cacheDir},
			Stdout:  &output,
			Stderr:  &progress,
		}, []string{"index", "--repo", repo, "--head", "--format", "json", "--workers", workers})
		if err != nil {
			t.Fatal(err)
		}
		var response indexResponse
		if err := json.Unmarshal(output.Bytes(), &response); err != nil {
			t.Fatalf("decode index response %q: %v", output.String(), err)
		}
		if response.IndexCacheHit {
			if progress.Len() != 0 {
				t.Fatalf("progress on a hit: %q", progress.String())
			}
		} else if !strings.Contains(progress.String(), "phase=parse files=1/1") || strings.ContainsAny(progress.String(), "\r\x1b") {
			t.Fatalf("missing plain progress: %q", progress.String())
		}
		return response
	}

	first := run("1")
	if first.FormatVersion != 1 || first.Provider != "entire-graph" || first.ProviderVersion != "test-version" {
		t.Fatalf("unexpected index product binding: %#v", first)
	}
	if first.IndexCacheHit {
		t.Fatal("first index unexpectedly hit cache")
	}
	if first.RepoRoot != repo || first.Commit == "" || first.Tree == "" || first.Profile != "full" {
		t.Fatalf("unexpected index provenance: %#v", first)
	}
	if first.Counts.Files != 1 || first.Counts.Symbols == 0 {
		t.Fatalf("unexpected index counts: %#v", first.Counts)
	}
	if first.Warnings == nil {
		t.Fatal("warnings must encode as an array")
	}

	second := run("8")
	if first.FilesResolved != 1 || !first.ResolutionFallback || second.FilesResolved != 0 || second.ResolutionFallback {
		t.Fatalf("resolution cold=%+v hit=%+v", first.IndexResolutionStats, second.IndexResolutionStats)
	}
	if len(first.FilesNotReused) != 1 || first.FilesNotReused[0].Path != "auth.go" || first.FilesNotReused[0].Reason == "" || len(second.FilesNotReused) != 0 {
		t.Fatalf("unexpected misses cold=%v warm=%v", first.FilesNotReused, second.FilesNotReused)
	}
	if p := first.PhaseTimings; p.Extraction <= 0 || p.Resolution <= 0 || p.Serialization <= 0 || p.StorePublication <= 0 || p.Extraction+p.Resolution+p.Serialization+p.StorePublication > float64(first.IndexLatencyMS+1) {
		t.Fatalf("bad phase timings %+v in %d ms", p, first.IndexLatencyMS)
	}
	if first.FilesReused != 0 || second.FilesReused != 1 {
		t.Fatalf("cold/warm files reused = %d/%d", first.FilesReused, second.FilesReused)
	}
	if !second.IndexCacheHit {
		t.Fatal("second index did not hit cache")
	}

	t.Run("unread stderr", func(t *testing.T) {
		// An unbuffered pipe blocks even the first progress line. Keep
		// the reader open and idle until the complete JSON has arrived.
		r, w := io.Pipe()
		defer r.Close()
		defer w.Close()
		ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
		defer cancel()
		var output bytes.Buffer
		err := Run(ctx, Options{
			Version: "test-version",
			Env:     EntireEnv{RepoRoot: repo, PluginDataDir: cacheDir},
			Stdout:  &output,
			Stderr:  w,
		}, []string{"index", "--repo", repo, "--head", "--force", "--format", "json"})
		if err != nil {
			t.Fatal(err)
		}
		var response indexResponse
		if err := json.Unmarshal(output.Bytes(), &response); err != nil {
			t.Fatal(err)
		}
		if response.IndexCacheHit || response.Counts.Files != 1 {
			t.Fatalf("expected a complete rebuild, got %+v", response)
		}
	})
}

func TestIndexRepeatableIgnoreAndIncludeFilesShareCanonicalCacheKey(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "keep.go", "package sample\nfunc Keep() {}\n")
	write(t, repo, "ignored_one.go", "package sample\nfunc IgnoredOne() {}\n")
	write(t, repo, "ignored_two.go", "package sample\nfunc IgnoredTwo() {}\n")
	write(t, repo, "reopened_one.go", "package sample\nfunc ReopenedOne() {}\n")
	write(t, repo, "reopened_two.go", "package sample\nfunc ReopenedTwo() {}\n")
	write(t, repo, ".ignore-one", "ignored_one.go\nreopened_one.go\n")
	write(t, repo, ".ignore-two", "ignored_two.go\nreopened_two.go\n")
	write(t, repo, ".include-one", "reopened_one.go\n")
	write(t, repo, ".include-two", "reopened_two.go\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")

	cacheDir := t.TempDir()
	var output bytes.Buffer
	err := Run(t.Context(), Options{
		Version: "test-version",
		Env:     EntireEnv{RepoRoot: repo, PluginDataDir: cacheDir},
		Stdout:  &output,
	}, []string{
		"index", "--repo", repo,
		"--ignore-file", ".ignore-one",
		"--ignore-file", ".ignore-two",
		"--include-file", ".include-one",
		"--include-file", ".include-two",
	})
	if err != nil {
		t.Fatal(err)
	}
	var response indexResponse
	if err := json.Unmarshal(output.Bytes(), &response); err != nil {
		t.Fatalf("decode index response %q: %v", output.String(), err)
	}
	if response.Profile != "full" {
		t.Fatalf("default index profile = %q, want full", response.Profile)
	}
	if response.Counts.Files != 3 {
		t.Fatalf("indexed files = %d, want keep plus two reopened files", response.Counts.Files)
	}

	_, cacheHit, err := sem.PreindexProviderSnapshot(t.Context(), repo, "test-version", sem.ProviderSnapshotOptions{
		Profile:      sem.ProfileFull,
		IgnoreFiles:  []string{".ignore-one", ".ignore-two"},
		IncludeFiles: []string{".include-one", ".include-two"},
	}, cacheDir)
	if err != nil {
		t.Fatal(err)
	}
	if !cacheHit {
		t.Fatal("index flags did not populate the canonical cache key used by search/neighbors")
	}
}

// TestIndexDefaultsItsCacheAndRejectsWorktree replaces an expectation the default
// cache directory made obsolete: `index` with no --cache-dir and no
// ENTIRE_PLUGIN_DATA_DIR used to be an error, because there was nowhere durable to
// write. It now falls back to the platform's per-user cache directory, so the only
// remaining refusal is --worktree, which has no durable tree hash to key on.
func TestIndexDefaultsItsCacheAndRejectsWorktree(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "auth.go", "package auth\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")

	// Point the platform cache root at a temp dir so the test writes nothing to the
	// developer's real cache. (Honoured by os.UserCacheDir everywhere except macOS,
	// which is why the assertion below only requires that the command succeed.)
	t.Setenv("XDG_CACHE_HOME", t.TempDir())
	if err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo}, Stdout: &bytes.Buffer{}}, []string{"index", "--repo", repo, "--format", "json"}); err != nil {
		t.Fatalf("index with no cache flag or env must default its cache directory: %v", err)
	}
	if err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()}, Stdout: &bytes.Buffer{}}, []string{"index", "--worktree"}); err == nil {
		t.Fatal("expected --worktree to fail")
	}
}

// TestResolveCacheDirDefaultsToPlatformCacheDir pins the precedence that turned
// committed-tree caching on for anyone who had not exported
// ENTIRE_PLUGIN_DATA_DIR by hand: explicit flag, then the plugin data dir, then
// the platform's per-user cache directory.
func TestResolveCacheDirDefaultsToPlatformCacheDir(t *testing.T) {
	if got := resolveCacheDir("/flag/dir", "/env/dir"); got != "/flag/dir" {
		t.Fatalf("--cache-dir must win, got %q", got)
	}
	if got := resolveCacheDir("", "/env/dir"); got != "/env/dir" {
		t.Fatalf("ENTIRE_PLUGIN_DATA_DIR must win over the default, got %q", got)
	}
	base, err := os.UserCacheDir()
	if err != nil {
		t.Skipf("platform has no per-user cache directory: %v", err)
	}
	want := filepath.Join(base, cacheDirName)
	if got := resolveCacheDir("", ""); got != want {
		t.Fatalf("resolveCacheDir with nothing set = %q, want the platform cache dir %q", got, want)
	}
}

func TestIndexReportsPartialFailuresAndCompleteness(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "supported.py", "def validate_token(token):\n    return bool(token)\n")
	write(t, repo, "unsupported.for", "subroutine unsupported\nend subroutine unsupported\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")

	var output bytes.Buffer
	if err := Run(t.Context(), Options{
		Version: "test-version",
		Env:     EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()},
		Stdout:  &output,
	}, []string{"index", "--repo", repo, "--format", "json"}); err != nil {
		t.Fatal(err)
	}
	var response indexResponse
	if err := json.Unmarshal(output.Bytes(), &response); err != nil {
		t.Fatalf("decode index response %q: %v", output.String(), err)
	}
	if len(response.PartialFailures) != 1 ||
		response.PartialFailures[0].Code != "E_UNSUPPORTED_LANGUAGE" ||
		response.PartialFailures[0].FilePath != "unsupported.for" {
		t.Fatalf("partial failures = %#v", response.PartialFailures)
	}
	if response.Counts.PartialFailures != len(response.PartialFailures) || response.Counts.CompletenessLevel == "ok" {
		t.Fatalf("counts do not expose incomplete index: %#v", response.Counts)
	}
	if response.Completeness.Languages["Python"].Files != 1 {
		t.Fatalf("completeness = %#v", response.Completeness)
	}
}

func TestParseWorkerLimits(t *testing.T) {
	for _, tc := range []struct {
		env     string
		args    []string
		want    int
		invalid bool
	}{
		{"", nil, 0, false},
		{"3", nil, 3, false},
		{"bogus", []string{"--workers", "12"}, 12, false},
		{"-1", nil, 0, true},
		{"1", []string{"--workers", "0"}, 0, true},
		{"", []string{"--workers", "many"}, 0, true},
		{"", []string{"--workers"}, 0, true},
	} {
		env := EntireEnv{Workers: tc.env}
		index, rest, err := parseIndexFlags(tc.args)
		if err == nil {
			index.Workers, err = env.resolveWorkers(index.Workers)
		}
		if (err != nil) != tc.invalid || len(rest) != 0 || index.Workers != tc.want {
			t.Errorf("index %+v: workers=%d rest=%v err=%v", tc, index.Workers, rest, err)
		}
		stream, rest, err := parseProviderFlags(tc.args)
		if err == nil {
			stream.Workers, err = env.resolveWorkers(stream.Workers)
		}
		if (err != nil) != tc.invalid || len(rest) != 0 || stream.Workers != tc.want {
			t.Errorf("stream %+v: workers=%d rest=%v err=%v", tc, stream.Workers, rest, err)
		}
	}
}

func TestWorkerFlagNormalization(t *testing.T) {
	t.Setenv(envWorkers, "3")
	if got := EnvFromOS().Workers; got != "3" {
		t.Fatalf("workers environment = %q", got)
	}
	for _, command := range []string{"index", "health", "snapshot", "symbols", "edges"} {
		args, err := normalizeCommandArgs(command, []string{"--workers=4"})
		if err != nil || len(args) != 2 || args[0] != "--workers" || args[1] != "4" {
			t.Errorf("%s: normalized %q, err %v", command, args, err)
		}
		if _, err := normalizeCommandArgs(command, []string{"--workers=4", "--workers", "2"}); err == nil {
			t.Errorf("%s accepted duplicate --workers", command)
		}
	}
}

func TestIndexProgressEstimate(t *testing.T) {
	var out bytes.Buffer
	emit, finish := indexProgressLines(t.Context(), &out)
	for _, ms := range []int{100, 200, 2100} {
		elapsed := time.Duration(ms) * time.Millisecond
		emit(sem.ProgressEvent{Phase: sem.BuildPhaseParse, FilesTotal: 40, FilesDone: 10, Elapsed: elapsed, PhaseElapsed: elapsed})
	}
	emit(sem.ProgressEvent{Phase: sem.BuildPhaseRelations, FilesTotal: 40, FilesDone: 40, Elapsed: 2200 * time.Millisecond})
	finish()
	if got := out.String(); strings.Count(got, "\n") != 3 || strings.Count(got, "parse_eta=") != 1 || !strings.Contains(got, "parse_eta=6s\n") {
		t.Fatal(got)
	}
}

func TestIndexProgressSlowPipe(t *testing.T) {
	r, w, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	defer w.Close()
	defer r.Close()
	if !sameIndexOutput(w, w) {
		t.Fatal("merged output would mix progress with JSON")
	}
	emit, finish := indexProgressLines(t.Context(), w)
	done := make(chan struct{})
	go func() {
		for i := range 50000 {
			emit(sem.ProgressEvent{Phase: sem.BuildPhaseParse, Elapsed: time.Duration(i) * time.Second})
		}
		close(done)
	}()
	select {
	case <-done:
	case <-time.After(5 * time.Second):
		r.Close()
		<-done
		finish()
		t.Fatal("unread pipe stalled checkpoint reader")
	}
	drained := make(chan struct{})
	go func() {
		finish()
		close(drained)
	}()
	select {
	case <-drained:
	case <-time.After(5 * time.Second):
		r.Close()
		<-drained
		t.Fatal("unread pipe stalled progress shutdown")
	}
}

func TestIndexProgressCancellation(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	var out bytes.Buffer
	emit, finish := indexProgressLines(ctx, &out)
	cancel()
	emit(sem.ProgressEvent{Phase: sem.BuildPhaseParse})
	finish()
	if out.Len() != 0 {
		t.Fatalf("progress after cancellation: %q", out.String())
	}
}

func TestIndexETAIsExplicit(t *testing.T) {
	for _, enabled := range []bool{false, true} {
		var out bytes.Buffer
		bar := newProgressBar(&out, "renamed")
		bar.showParseETA = enabled
		bar.update(sem.ProgressEvent{Phase: sem.BuildPhaseParse, FilesTotal: 4, FilesDone: 2, PhaseElapsed: 3 * time.Second})
		if strings.Contains(out.String(), "parse_eta=") != enabled {
			t.Fatal(out.String())
		}
	}
}

func TestExtensionAliases(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"example.PYCUSTOM": "def CustomFunction():\n    return 42\n",
		"other.localgo":    "package app\nfunc LocalFunction() {}\n",
		"control.go":       "package app\nfunc ControlFunction() {}\n",
		"unmapped.extra":   "def UnmappedFunction():\n    pass\n",
	})
	const setting = "ENTIRE_GRAPH_EXTENSION_ALIASES"
	cache := t.TempDir()
	run := func(args ...string) string {
		t.Helper()
		out, err := runCLIInRepo(t, repo, append(args, "--cache-dir", cache)...)
		if err != nil {
			t.Fatalf("%v: %v", args, err)
		}
		return out
	}
	index := func(aliases string, files int, hit bool) {
		t.Helper()
		t.Setenv(setting, aliases)
		var got indexResponse
		if err := json.Unmarshal([]byte(run("index", "--head", "--format", "json")), &got); err != nil {
			t.Fatal(err)
		}
		if got.Counts.Files != files || got.IndexCacheHit != hit {
			t.Fatalf("%q: got %d files, hit=%t, want %d, hit=%t", aliases, got.Counts.Files, got.IndexCacheHit, files, hit)
		}
	}
	index("", 1, false)
	index(".pycustom=Python,.localgo=Go", 3, false)
	index(" .LOCALGO = go, .PyCustom = python ", 3, true)
	caps, err := runCLIInRepo(t, repo, "capabilities", "--json")
	if err != nil || !strings.Contains(caps, `".pycustom"`) {
		t.Fatalf("missing custom extension in capabilities: %s, %v", caps, err)
	}
	for _, view := range [][]string{nil, {"--worktree"}} {
		out := run(append([]string{"symbols", "--format", "ndjson"}, view...)...)
		for _, want := range []string{"CustomFunction", "example.PYCUSTOM", "LocalFunction", "ControlFunction"} {
			if !strings.Contains(out, want) {
				t.Fatalf("%v: missing %s in %s", view, want, out)
			}
		}
		if strings.Contains(out, "UnmappedFunction") {
			t.Fatal("alias claimed an unrelated extension")
		}
	}
	if out := run("def", "--head", "CustomFunction"); !strings.Contains(out, "example.PYCUSTOM") {
		t.Fatalf("definition lost the original path: %s", out)
	}
	if out := run("query", "--head", "--query", "CustomFunction", "--profile", "full", "--format", "agent"); !strings.Contains(out, "example.PYCUSTOM") {
		t.Fatalf("query missed the aliased source: %s", out)
	}
	index(".pycustom=Go,.localgo=Python", 3, false)
	index("", 1, true)
	if out := run("symbols", "--format", "ndjson"); strings.Contains(out, "CustomFunction") || !strings.Contains(out, "ControlFunction") {
		t.Fatalf("alias escaped its configuration: %s", out)
	}
}

func TestExtensionAliasImports(t *testing.T) {
	const python = "from lib import fetch\n\ndef use():\n    return fetch()\n"
	const typescript = "import { f as call } from './helper'\nexport function run() { return call(); }\n"
	const goCaller = "package main\nimport \"example.org/project/utils\"\nfunc Use() int { return utils.Fetch() }\n"
	repo := newRiskScopeRepo(t, map[string]string{
		"consumer.PYCUSTOM": python,
		"control.py":        python,
		"lib.py":            "def fetch():\n    return 42\n",
		"main.localts":      typescript,
		"control.ts":        typescript,
		"helper.ts":         "export function f() { return 42; }\n",
		"reverse.py":        "from other import read\n\ndef load():\n    return read()\n",
		"other.pycustom":    "def read():\n    return 1\n",
		"reverse.ts":        "import { lookup } from './other'\nexport function load() { return lookup(); }\n",
		"other.localts":     "export function lookup() { return 1; }\n",
		// These sort first and export the same names. Neither imports nor
		// calls should point at them once a native module has resolved.
		"lib.aapy":    "def fetch():\n    return 0\n",
		"helper.aats": "export function f() { return 0; }\n",

		"go.mod":               "module example.org/project\n\ngo 1.23\n",
		"main.localgo":         goCaller,
		"control.go":           goCaller,
		"utils/a_test.localgo": "package utils\nfunc Fetch() int { return 0 }\n",
		"utils/fetch.localgo":  "package utils\nfunc Fetch() int { return 42 }\n",
		"cmd/mixed.localgo":    "package cmd\nimport \"example.org/project/mixed\"\nfunc Run() int { return mixed.Read() }\n",
		"mixed/a.localgo":      "package mixed\nfunc Read() int { return 1 }\n",
		"mixed/native.go":      "package mixed\nfunc Native() {}\n",

		"Cargo.toml":                 "[package]\nname = \"example\"\nversion = \"0.1.0\"\n",
		"src/lib.rs":                 "pub mod tasks;\npub mod caller;\n",
		"src/caller.localrs":         "use crate::tasks::action;\npub fn start() { action(); }\n",
		"src/tasks.rs":               "pub fn action() {}\n",
		"src/entry.localc":           "#include \"head.h\"\nint entry(void) { return fn(); }\n",
		"src/head.h":                 "int fn(void);\n",
		"Caller.localjava":           "package demo;\nimport demo.helper.A;\nclass Caller {}\n",
		"demo/helper/A.localjava":    "package demo.helper;\npublic class A {}\n",
		"Client.localphp":            "<?php\nuse Demo\\Widget;\nclass Client {}\n",
		"demo/Widget.php":            "<?php\nnamespace Demo;\nclass Widget {}\n",
		"Program.localcs":            "using Factory.Service;\nnamespace Client { class Program {} }\n",
		"Factory/Service/Builder.cs": "namespace Factory.Service { public class Builder {} }\n",
	})
	t.Setenv("ENTIRE_GRAPH_EXTENSION_ALIASES", ".pycustom=Python,.localts=TypeScript,.aapy=Python,.aats=TypeScript,"+
		".localgo=Go,.localrs=Rust,.localc=C,.localjava=Java,.localphp=PHP,.localcs=C#")
	checkAliasImports(t, repo, []aliasImport{
		{"consumer.PYCUSTOM", "lib.py", "lib.py"}, {"control.py", "lib.py", "lib.py"},
		{"main.localts", "helper.ts", "helper.ts"}, {"control.ts", "helper.ts", "helper.ts"},
		{"reverse.py", "other.pycustom", "other.pycustom"}, {"reverse.ts", "other.localts", "other.localts"},
		{"main.localgo", "utils/fetch.localgo", "utils/fetch.localgo"},
		{"control.go", "utils/fetch.localgo", "utils/fetch.localgo"},
		{"cmd/mixed.localgo", "mixed/native.go", "mixed/a.localgo"},
		{"src/caller.localrs", "src/tasks.rs", "src/tasks.rs"},
		{"src/entry.localc", "src/head.h", ""},
		{"Caller.localjava", "demo/helper/A.localjava", ""},
		{"Client.localphp", "demo/Widget.php", ""},
		{"Program.localcs", "Factory/Service/Builder.cs", ""},
	})
}

func TestExtensionAliasImportPaths(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_EXTENSION_ALIASES", ".pycustom=Python,.localts=TypeScript")
	repo := newRiskScopeRepo(t, map[string]string{
		// The explicit path to z.ts must remain searchable when registration
		// places the native files before a.localts and b.localts.
		"tsconfig.json": `{"compilerOptions":{"baseUrl":".","paths":{"@app/native":["z.ts"],"@app/custom":["a.localts"]}}}`,
		"main.ts":       "import { pick } from '@app/native'\nexport function run() { return pick(); }\n",
		"z.ts":          "export function pick() { return 1; }\n",
		"a.localts":     "export function other() { return 2; }\n",
		"b.localts":     "import { other } from '@app/custom'\nexport function check() { return other(); }\n",

		"helper.py":                  "def fetch():\n    return 0\n",
		"pkg/main.py":                "from .helper import fetch\n\ndef use():\n    return fetch()\n",
		"pkg/sub/entry.pycustom":     "from ..helper import fetch\n\ndef read():\n    return fetch()\n",
		"pkg/helper.PYCUSTOM":        "def fetch():\n    return 42\n",
		"pkg/reader.py":              "from .data import value\n\ndef get():\n    return value()\n",
		"pkg/data/__init__.pycustom": "def value():\n    return 42\n",
		"pkg/choose.pycustom":        "from .peer import select_peer\n\ndef choose():\n    return select_peer()\n",
		"pkg/peer.py":                "def select_peer():\n    return 42\n",
		"pkg/peer.pycustom":          "def select_peer():\n    return 0\n",
	})
	checkAliasImports(t, repo, []aliasImport{
		{"main.ts", "z.ts", "z.ts"},
		{"b.localts", "a.localts", "a.localts"},
		{"pkg/main.py", "pkg/helper.PYCUSTOM", "pkg/helper.PYCUSTOM"},
		{"pkg/sub/entry.pycustom", "pkg/helper.PYCUSTOM", "pkg/helper.PYCUSTOM"},
		{"pkg/reader.py", "pkg/data/__init__.pycustom", "pkg/data/__init__.pycustom"},
		{"pkg/choose.pycustom", "pkg/peer.py", "pkg/peer.py"},
	})
}

type aliasImport struct{ from, imported, called string }

func checkAliasImports(t *testing.T, repo string, cases []aliasImport) {
	t.Helper()
	for _, engine := range []string{"rust", "go"} {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			out, err := runCLIInRepo(t, repo, "edges", "--profile", "full", "--relation", "IMPORTS,CALLS",
				"--format", "ndjson", "--cache-dir", t.TempDir())
			if err != nil {
				t.Fatal(err)
			}
			var edges []sem.RelationRecord
			for dec := json.NewDecoder(strings.NewReader(out)); dec.More(); {
				var edge sem.RelationRecord
				if err := dec.Decode(&edge); err != nil {
					t.Fatal(err)
				}
				if edge.Type == "IMPORTS" || edge.Type == "CALLS" {
					edges = append(edges, edge)
				}
			}
			for _, tc := range cases {
				imported, called := false, tc.called == ""
				for _, edge := range edges {
					if edge.Type == "IMPORTS" && strings.HasSuffix(edge.FromID, ":file:"+tc.from) {
						if strings.HasSuffix(edge.ToID, ":file:"+tc.imported) && edge.Resolution == "import_resolved" {
							imported = true
						}
						if strings.HasPrefix(edge.ToID, "external:import:./") {
							t.Errorf("%s reported a local import as external", tc.from)
						}
					}
					if tc.called != "" && edge.Type == "CALLS" && strings.Contains(edge.FromID, ":"+tc.from+":") {
						if edge.Resolution == "import_resolved" && strings.Contains(edge.ToID, ":"+tc.called+":") {
							called = true
						} else {
							t.Errorf("%s: unexpected call to %s (%s)", tc.from, edge.ToID, edge.Resolution)
						}
					}
				}
				if !imported {
					t.Errorf("%s: missing resolved import of %s", tc.from, tc.imported)
				}
				if !called {
					t.Errorf("%s: missing resolved call to %s", tc.from, tc.called)
				}
			}
		})
	}
}

func TestInvalidExtensionAliases(t *testing.T) {
	for _, bad := range []string{".go=Python", ".abc=Missing", ".a=Go,.A=Python", "a/b=Go", ".=Go", "a", ".a=Go,"} {
		t.Setenv("ENTIRE_GRAPH_EXTENSION_ALIASES", bad)
		_, err := runCLIInRepo(t, t.TempDir(), "index", "--head")
		if ExitCode(err) != 1 || !strings.Contains(err.Error(), "ENTIRE_GRAPH_EXTENSION_ALIASES") {
			t.Errorf("%q: expected a setting error, got %v", bad, err)
		}
	}
}

func TestExtensionAliasChangeAnalysis(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_EXTENSION_ALIASES", ".localpy=Python")
	repo := newRiskScopeRepo(t, map[string]string{"one.localpy": "def OldName():\n    pass\n"})
	write(t, repo, "one.localpy", "def OldName():\n    pass\n\ndef AddedName():\n    return 1\n")
	git(t, repo, "commit", "-am", "add a function")
	out, err := runCLIInRepo(t, repo, "commit", "HEAD", "--json")
	if err != nil || !strings.Contains(out, "AddedName") || !strings.Contains(out, "one.localpy") {
		t.Fatalf("alias missing from commit analysis: %s, %v", out, err)
	}
}
