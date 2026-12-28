package sem

import (
	"os"
	"path/filepath"
	"strconv"
	"testing"
)

func BenchmarkGitMetadataSafeForSubprocess(b *testing.B) {
	repo := b.TempDir()
	gitDir := filepath.Join(repo, ".git")
	for _, dir := range []string{
		filepath.Join(gitDir, "objects", "info"),
		filepath.Join(gitDir, "refs", "heads"),
		filepath.Join(gitDir, "info"),
	} {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			b.Fatal(err)
		}
	}
	for name, content := range map[string]string{
		"HEAD":   "ref: refs/heads/main\n",
		"config": "[core]\n\trepositoryformatversion = 0\n",
	} {
		if err := os.WriteFile(filepath.Join(gitDir, name), []byte(content), 0o644); err != nil {
			b.Fatal(err)
		}
	}
	b.ResetTimer()
	for b.Loop() {
		if !gitMetadataSafeForSubprocess(repo) {
			b.Fatal("valid local metadata refused")
		}
	}
}

// Tools keep scratch trees below .git, and every graph command walks them.
func BenchmarkGitMetadataNestedDirectories(b *testing.B) {
	repo := b.TempDir()
	gitDir := filepath.Join(repo, ".git")
	for _, dir := range []string{"objects", "refs"} {
		if err := os.MkdirAll(filepath.Join(gitDir, dir), 0o755); err != nil {
			b.Fatal(err)
		}
	}
	if err := os.WriteFile(filepath.Join(gitDir, "HEAD"), []byte("ref: refs/heads/main\n"), 0o644); err != nil {
		b.Fatal(err)
	}
	for outer := range 50 {
		for inner := range 20 {
			dir := filepath.Join(gitDir, "scratch", strconv.Itoa(outer), strconv.Itoa(inner))
			if err := os.MkdirAll(dir, 0o755); err != nil {
				b.Fatal(err)
			}
			for file := range 10 {
				if err := os.WriteFile(filepath.Join(dir, strconv.Itoa(file)), nil, 0o644); err != nil {
					b.Fatal(err)
				}
			}
		}
	}
	b.ResetTimer()
	for b.Loop() {
		if !gitMetadataSafeForSubprocess(repo) {
			b.Fatal("valid local metadata refused")
		}
	}
}
