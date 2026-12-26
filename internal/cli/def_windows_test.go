package cli

import (
	"bytes"
	"path/filepath"
	"strings"
	"testing"
)

// Use a second declaration with the same basename and symbol so dropping
// the filter, or matching only the basename, cannot satisfy these lookups.
func TestWindowsDefFilePaths(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "other/demo.go", "package other\nfunc PathProbe() {}\n")
	for _, tc := range []struct{ name, dir string }{
		{"relative", "src"},
		{"absolute", "src"},
		{"mixed", "src/nested"},
		{"spaces", "two words"},
		{"unicode", "東京"},
		{"long", strings.Repeat("long-directory/", 18) + "src"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			path := tc.dir + "/demo.go"
			write(t, repo, path, "package demo\nfunc PathProbe() {}\n")
			file := filepath.FromSlash(path)
			switch tc.name {
			case "absolute":
				file = filepath.Join(repo, file)
			case "mixed":
				file = strings.Replace(file, `\`, "/", 1)
			}
			var out bytes.Buffer
			err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo}, Stdout: &out}, []string{"def", "--repo", repo, "--file", file, "PathProbe"})
			if err != nil || !strings.Contains(out.String(), path+":2") || strings.Contains(out.String(), "other/demo.go") {
				t.Fatalf("def --file %q: %v\n%s", file, err, out.String())
			}
		})
	}
}
