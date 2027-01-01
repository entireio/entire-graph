//go:build unix

package sem

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"testing"
	"time"
)

// A blocking open cannot observe cancellation. Bound both the above-scope
// reader and the worktree's on-demand manifest probes in a child process.
func TestVerifyAboveScopeRefusesFIFOManifest(t *testing.T) {
	const helper = "ENTIRE_GRAPH_TEST_FIFO_MANIFEST"
	repo := os.Getenv(helper)
	if repo == "" {
		repo = t.TempDir()
		writeFile(t, repo, "sub/data.go", "package data\n")
		git(t, repo, "init")
		for _, name := range []string{"go.mod", "package.json", "sub/go.mod", "sub/package.json"} {
			if err := syscall.Mkfifo(filepath.Join(repo, name), 0600); err != nil {
				t.Fatal(err)
			}
		}
		ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
		defer cancel()
		cmd := exec.CommandContext(ctx, os.Args[0], "-test.run=^TestVerifyAboveScopeRefusesFIFOManifest$")
		cmd.Env = append(os.Environ(), helper+"="+repo)
		cmd.WaitDelay = time.Second
		if output, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("manifest reads: %v (%v)\n%s", err, ctx.Err(), output)
		}
		return
	}
	above, closeScope, ok := openSearchVerifyAboveScope(t.Context(), filepath.Join(repo, "sub"), "", false)
	if !ok {
		t.Fatal("valid physical checkout refused")
	}
	defer closeScope()
	source, err := openSource(t.Context(), repo, "", sourceOptions{})
	if err != nil {
		t.Fatal(err)
	}
	defer source.close()
	for _, name := range []string{"go.mod", "package.json"} {
		start := time.Now()
		if _, found := above.read(name); found {
			t.Errorf("accepted above-scope FIFO %s", name)
		}
		if elapsed := time.Since(start); elapsed > time.Second {
			t.Fatalf("FIFO refusal blocked for %v", elapsed)
		}
		for _, path := range []string{name, "sub/" + name} {
			if _, found := source.read(path); found {
				t.Errorf("accepted worktree FIFO %s", path)
			}
		}
	}
	if content, ok := source.read("sub/data.go"); !ok || content != "package data\n" {
		t.Fatal("unaffected source unavailable")
	}
}
