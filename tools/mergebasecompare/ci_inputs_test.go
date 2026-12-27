package main

import (
	"maps"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/corpus"
)

// TestCIInputs runs ci-inputs.sh, which the workflow uses to read the
// corpus and the intended-removals lists from the merge base and the head,
// on a repository whose merge base holds the single list of a commit from
// before the directory of lists, whose next commit holds that directory, and
// whose head deleted a fixture and has no tools/mergebasecompare at all: the
// head's corpus holds only the corpus, the merge base's copy of the deleted
// fixture is still replayed, each list is copied under its own name, a
// missing list reads as none and a commit that cannot be read fails.
func TestCIInputs(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("the workflow runs the script on Linux")
	}
	script, err := filepath.Abs("ci-inputs.sh")
	if err != nil {
		t.Fatal(err)
	}
	repo := t.TempDir()
	run := func(name string, args ...string) (string, error) {
		cmd := exec.Command(name, args...)
		cmd.Dir = repo
		cmd.Env = append(os.Environ(), "GIT_CONFIG_GLOBAL="+os.DevNull, "GIT_CONFIG_NOSYSTEM=1",
			"GIT_AUTHOR_NAME=t", "GIT_AUTHOR_EMAIL=t@example.com", "GIT_COMMITTER_NAME=t", "GIT_COMMITTER_EMAIL=t@example.com")
		out, err := cmd.CombinedOutput()
		return strings.TrimSpace(string(out)), err
	}
	must := func(name string, args ...string) string {
		t.Helper()
		out, err := run(name, args...)
		if err != nil {
			t.Fatalf("%s %v: %v\n%s", name, args, err, out)
		}
		return out
	}
	write := func(path string, data []byte) {
		t.Helper()
		path = filepath.Join(repo, filepath.FromSlash(path))
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, data, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	fixture := func(name, source string) {
		t.Helper()
		data, err := corpus.Format([]corpus.File{{Path: "m.py", Data: []byte(source)}})
		if err != nil {
			t.Fatal(err)
		}
		write("internal/corpus/testdata/corpus/"+name+".fixture", data)
	}
	commit := func() string {
		must("git", "add", "-A")
		must("git", "commit", "--quiet", "--no-verify", "-m", "c")
		return must("git", "rev-parse", "HEAD")
	}

	must("git", "init", "--quiet")
	fixture("case-0001", "def a():\n    pass\n")
	fixture("case-0002", "def b():\n    pass\n")
	list := "corpus/case-0002 * relation CALLS a -> b # gone\n"
	write("tools/mergebasecompare/intended-removals.txt", []byte(list))
	write("README.md", []byte("outside the corpus\n"))
	base := commit()
	must("git", "rm", "--quiet", "tools/mergebasecompare/intended-removals.txt")
	fragments := map[string]string{"1-a.txt": list, "2-b.txt": "corpus/case-0001 full symbol a # gone too\n"}
	for name, data := range fragments {
		write("tools/mergebasecompare/intended-removals/"+name, []byte(data))
	}
	write("tools/mergebasecompare/intended-removals/notes.md", []byte("not a list\n"))
	split := commit()
	must("git", "rm", "--quiet", "-r", "tools", "internal/corpus/testdata/corpus/case-0002.fixture")
	fixture("case-0003", "def c():\n    pass\n")
	head := commit()

	baseSrc, headSrc := filepath.Join(t.TempDir(), "base"), filepath.Join(t.TempDir(), "head")
	must("bash", script, "corpus", base, baseSrc)
	must("bash", script, "corpus", head, headSrc)
	for _, outside := range []string{"README.md", "tools"} {
		if _, err := os.Stat(filepath.Join(headSrc, outside)); !os.IsNotExist(err) {
			t.Errorf("the head's corpus checkout holds %s (err %v)", outside, err)
		}
	}
	baseFixtures, err := loadFixtures(baseSrc)
	if err != nil {
		t.Fatal(err)
	}
	headFixtures, err := loadFixtures(headSrc)
	if err != nil {
		t.Fatal(err)
	}
	var names []string
	for _, f := range corpusUnion(baseFixtures, headFixtures) {
		names = append(names, f.Name)
	}
	if want := []string{"corpus/case-0001", "corpus/case-0002", "corpus/case-0003"}; !slices.Equal(names, want) {
		t.Errorf("replayed fixtures %v, want %v", names, want)
	}

	read := func(rev string) map[string]string {
		t.Helper()
		out := filepath.Join(t.TempDir(), "intended")
		must("bash", script, "intended", rev, out)
		entries, err := os.ReadDir(out)
		if err != nil {
			t.Fatal(err)
		}
		got := map[string]string{}
		for _, e := range entries {
			data, err := os.ReadFile(filepath.Join(out, e.Name()))
			if err != nil {
				t.Fatal(err)
			}
			got[e.Name()] = string(data)
		}
		return got
	}
	if got, want := read(base), map[string]string{"intended-removals.txt": list}; !maps.Equal(got, want) {
		t.Errorf("merge base's lists %q, want %q", got, want)
	}
	if got := read(split); !maps.Equal(got, fragments) {
		t.Errorf("the directory's lists read %q, want %q", got, fragments)
	}
	if got := read(head); len(got) != 0 {
		t.Errorf("a head without lists read %q, want none", got)
	}
	if out, err := run("bash", script, "intended", strings.Repeat("0", 40), filepath.Join(t.TempDir(), "x")); err == nil {
		t.Errorf("an unreadable commit read as a list, want a failure; output %q", out)
	}
}
