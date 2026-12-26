package gitutil

import (
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"testing"
)

func TestHeaderFunctionMacros(t *testing.T) {
	repo := t.TempDir()
	runGit := func(args ...string) {
		t.Helper()
		cmd := exec.Command("git", args...)
		cmd.Dir = repo
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
	}
	runGit("init", "-q")
	for path, content := range map[string]string{
		"include/a.h":  "#define render(x) #x\n#define LIMIT 4\n  #  define wrap(f, x) f(x)\n",
		"src/b.hpp":    "#define render(x) #x\n#define check(c) c\n",
		"src/main.c":   "#define local(x) x\n",
		"docs/notes.h": "// #define note(x) x\n",
	} {
		full := filepath.Join(repo, path)
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	runGit("add", ".")
	runGit("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", "base")
	names, err := HeaderFunctionMacros(t.Context(), repo, "HEAD", 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	if want := []string{"check", "render", "wrap"}; !slices.Equal(names, want) {
		t.Fatalf("names = %q, want %q", names, want)
	}
	if _, err := HeaderFunctionMacros(t.Context(), repo, "HEAD", 8); !errors.Is(err, ErrHeaderMacrosOverflow) {
		t.Fatalf("small limit: err = %v, want overflow", err)
	}
}
