package corpus_test

import (
	"os"
	"path/filepath"
	"runtime"
	"testing"

	"github.com/entireio/entire-graph/internal/corpus"
)

// A companion that is missing, present but not a program, or a program that
// exits at once must stop the corpus before any fixture is compared or any
// golden written: none of those failures may read as a fixture's output.
func TestBrokenEngineStopsTheCorpus(t *testing.T) {
	real := os.Getenv("ENTIRE_GRAPH_RUST_BINARY")
	if real == "" {
		t.Fatal("set ENTIRE_GRAPH_RUST_BINARY to the standalone-graph companion")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	bin := t.TempDir()
	notAProgram := filepath.Join(bin, "garbage-standalone-graph")
	if runtime.GOOS == "windows" {
		notAProgram += ".exe"
	}
	if err := os.WriteFile(notAProgram, []byte("this is not an executable\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	broken := map[string]string{
		"missing":       filepath.Join(bin, "missing-standalone-graph"),
		"not a program": notAProgram,
	}
	if runtime.GOOS != "windows" {
		exits := filepath.Join(bin, "exits-standalone-graph")
		if err := os.WriteFile(exits, []byte("#!/bin/sh\nexit 3\n"), 0o755); err != nil {
			t.Fatal(err)
		}
		broken["exits at once"] = exits
	}
	for name, path := range broken {
		t.Run(name, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_RUST_BINARY", path)
			err := probeEngine(t.TempDir())
			if err == nil {
				t.Fatal("the probe built a repository with a broken companion")
			}
			if fixtureRefusal(err) {
				t.Fatalf("%v would be recorded as a fixture's output", err)
			}
		})
	}
	// Control: the real companion passes the probe.
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", real)
	if err := probeEngine(t.TempDir()); err != nil {
		t.Fatalf("probe with the real companion: %v", err)
	}
}

// The per-user excludes and attributes files apply to `git add` even when
// GIT_CONFIG_GLOBAL names nothing. Neither may change what a fixture commits.
func TestFixtureCommitIgnoresUserGitFiles(t *testing.T) {
	home := t.TempDir()
	if err := os.MkdirAll(filepath.Join(home, "git"), 0o755); err != nil {
		t.Fatal(err)
	}
	for name, content := range map[string]string{"ignore": "*.json\n", "attributes": "*.cs text eol=lf\n"} {
		if err := os.WriteFile(filepath.Join(home, "git", name), []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("XDG_CONFIG_HOME", home)
	files := []corpus.File{
		// The fixture's own ignore file routes it through Git.
		{Path: ".gitignore", Data: []byte("*.log\n")},
		{Path: "settings.local.json", Data: []byte("{}\n")},
		{Path: "crlf.cs", Data: []byte("class A {}\r\n")},
		{Path: "drop.log", Data: []byte("x\n")},
	}
	dir := t.TempDir()
	if err := corpus.WriteDir(dir, files); err != nil {
		t.Fatal(err)
	}
	commitFixture(t, dir, files)
	if got := git(t, dir, "ls-tree", "-r", "--name-only", "HEAD"); got != ".gitignore\ncrlf.cs\nsettings.local.json" {
		t.Fatalf("committed files:\n%s\nwant the fixture's own .gitignore to be the only rule applied", got)
	}
	raw := git(t, dir, "cat-file", "-s", "HEAD:crlf.cs")
	if raw != "12" {
		t.Fatalf("crlf.cs committed as %s bytes, want its 12 bytes unconverted", raw)
	}
}
