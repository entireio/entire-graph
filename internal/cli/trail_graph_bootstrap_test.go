package cli

import (
	"crypto/sha256"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"strings"
	"testing"
)

// Run the same shell block sent to the sandbox, without a network or an
// installed CLI. The archive contains a stand-in that reports its arguments.
func TestSemanticDiffStandaloneGraph(t *testing.T) {
	if runtime.GOOS != "linux" || (runtime.GOARCH != "amd64" && runtime.GOARCH != "arm64") {
		t.Skip("the hosted runner uses Linux amd64 or arm64")
	}
	var prompt string
	for _, r := range loadEnabledTrailRunners(t) {
		if r.ID == "trail-semantic-diff" {
			prompt = r.Prompt.Template
		}
	}
	_, block, ok := strings.Cut(prompt, "```sh\n")
	script, _, closed := strings.Cut(block, "\n```")
	if !ok || !closed {
		t.Fatal("missing Graph bootstrap")
	}
	dir := t.TempDir()
	write := func(name, body string) {
		t.Helper()
		if err := os.WriteFile(filepath.Join(dir, name), []byte("#!/bin/sh\n"+body+"\n"), 0o700); err != nil {
			t.Fatal(err)
		}
	}
	write("entire-graph", `echo "$@"`)
	archive := filepath.Join(dir, "test.tgz")
	cmd := exec.Command("tar", "-czf", archive, "-C", dir, "./entire-graph")
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("fixture: %v: %s", err, out)
	}
	if err := os.Remove(filepath.Join(dir, "entire-graph")); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(archive)
	if err != nil {
		t.Fatal(err)
	}
	write("curl", `while [ "$1" != "-o" ]; do [ "$#" -gt 0 ] || exit 1; shift; done
cp "$FIXTURE/test.tgz" "$2"`)
	write("mktemp", `mktemp_path="$FIXTURE/work"; mkdir "$mktemp_path" && echo "$mktemp_path"`)
	const base = "0123456789abcdef0123456789abcdef01234567"
	run := func(script string) (string, error) {
		cmd := exec.Command("sh", "-s", "--", base)
		cmd.Dir = dir
		cmd.Env = []string{"PATH=" + dir + ":/usr/bin:/bin", "FIXTURE=" + dir}
		cmd.Stdin = strings.NewReader(script)
		out, err := cmd.CombinedOutput()
		return string(out), err
	}
	work := filepath.Join(dir, "work")
	if out, err := run(script); err == nil || !strings.Contains(out, "FAILED") {
		t.Fatalf("untrusted archive should fail verification: %v: %s", err, out)
	}
	if _, err := os.Stat(filepath.Join(work, "entire-graph")); !os.IsNotExist(err) {
		t.Fatal("unverified binary extracted")
	}
	if err := os.RemoveAll(work); err != nil {
		t.Fatal(err)
	}
	pin := regexp.MustCompile("sha=[0-9a-f]{64}")
	if out, err := run(pin.ReplaceAllString(script, fmt.Sprintf("sha=%x", sha256.Sum256(data)))); err != nil {
		t.Fatalf("verified archive: %v: %s", err, out)
	}
	got, err := os.ReadFile(filepath.Join(work, "diff.json"))
	if err != nil || strings.TrimSpace(string(got)) != "diff --repo . --base "+base+" --head HEAD --json" {
		t.Fatalf("Graph invocation: %v: %s", err, got)
	}
}
