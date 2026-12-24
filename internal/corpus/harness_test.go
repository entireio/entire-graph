package corpus_test

import (
	"crypto/sha256"
	"os"
	"path/filepath"
	"testing"

	"github.com/entireio/entire-graph/internal/corpus"
	"github.com/entireio/entire-graph/internal/sem"
)

// A missing companion fails the build for a reason that has nothing to do
// with the fixture; runFixture must stop on it rather than record it.
func TestEngineFailureIsNotFixtureOutput(t *testing.T) {
	dir := t.TempDir()
	if err := corpus.WriteDir(dir, []corpus.File{{Path: "a.py", Data: []byte("def f():\n    pass\n")}}); err != nil {
		t.Fatal(err)
	}
	if err := writeRepo(dir, []corpus.File{{Path: "a.py", Data: []byte("def f():\n    pass\n")}}); err != nil {
		t.Fatal(err)
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", filepath.Join(t.TempDir(), "missing-standalone-graph"))
	_, err := sem.BuildProviderSnapshotWithOptions(t.Context(), dir, "0.0.0-test", sem.ProviderSnapshotOptions{})
	if err == nil {
		t.Fatal("build succeeded without a companion")
	}
	if !engineFailure(err) {
		t.Fatalf("engineFailure(%q) = false; -update would record it as the fixture's output", err)
	}
	// Control: a fixture's own refusal is output, not an engine failure.
	if engineFailure(os.ErrInvalid) {
		t.Fatal("an unrelated error was taken for an engine failure")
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

// Byte-identical fixtures produce the same output, so they must agree on
// whether that output is a known gap: otherwise one copy records as correct
// what the other records as wrong.
func TestIdenticalFixturesAgreeOnGaps(t *testing.T) {
	byContent := map[[32]byte][]string{}
	for _, name := range listFixtures(t) {
		data, err := os.ReadFile(filepath.Join("testdata", filepath.FromSlash(name)+".fixture"))
		if err != nil {
			t.Fatal(err)
		}
		sum := sha256.Sum256(data)
		byContent[sum] = append(byContent[sum], name)
	}
	twins := 0
	for _, names := range byContent {
		if len(names) < 2 {
			continue
		}
		twins++
		var with, without []string
		for _, name := range names {
			if _, err := os.Stat(filepath.Join("testdata", filepath.FromSlash(name)+".gap")); err == nil {
				with = append(with, name)
			} else {
				without = append(without, name)
			}
		}
		if len(with) > 0 && len(without) > 0 {
			t.Errorf("identical fixtures disagree: %v record a gap, %v do not", with, without)
		}
	}
	if twins == 0 {
		t.Fatal("non-vacuity: no identical fixtures found")
	}
}
