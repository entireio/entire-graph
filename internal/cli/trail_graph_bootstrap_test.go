package cli

import (
	"crypto/sha256"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

// Run the same shell block sent to the sandbox, without a network or an
// installed CLI. The archive contains a stand-in that reports its arguments.
func TestSemanticDiffStandaloneGraph(t *testing.T) {
	if runtime.GOOS != "linux" {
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
[ "$3" = "$URL" ] || { echo "unexpected download $3"; exit 1; }
cp "$FIXTURE/test.tgz" "$2"`)
	write("mktemp", `echo "$WORK"`)
	write("uname", `echo "$PLATFORM"`)
	const base = "0123456789abcdef0123456789abcdef01234567"
	run := func(script, rev, platform, url, work string) (string, error) {
		cmd := exec.Command("sh", "-s", "--", rev)
		cmd.Dir = dir
		cmd.Env = []string{"PATH=" + dir + ":/usr/bin:/bin", "FIXTURE=" + dir,
			"PLATFORM=" + platform, "URL=" + url, "WORK=" + work}
		cmd.Stdin = strings.NewReader(script)
		out, err := cmd.CombinedOutput()
		return string(out), err
	}
	for _, tc := range []struct{ rev, platform string }{
		{"--help", "Linux x86_64"},
		{base, "Linux riscv64"},
	} {
		work := t.TempDir()
		if out, err := run(script, tc.rev, tc.platform, "", work); err == nil || strings.Contains(out, "unexpected download") {
			t.Errorf("expected rejection before download for %v: %v: %s", tc, err, out)
		}
	}

	// Keep these independent expectations in sync with the two Linux rows
	// of the published release's checksums.txt (see docs/operations.md).
	const release = "https://github.com/entireio/entire-graph/releases/download/v0.6.0/entire-graph_0.6.0_linux_"
	for _, tc := range []struct{ platform, arch, digest string }{
		{"Linux x86_64", "amd64", "b1600fdfb6dfbbc1bd0b53ee319c6db87b5af5804206a6f7b1a105f3e97b87ca"},
		{"Linux aarch64", "arm64", "f11f38f2b8625f83f911a177e7667648e01a37e7174b4fc1c36c392469c13c97"},
	} {
		t.Run(tc.arch, func(t *testing.T) {
			url := release + tc.arch + ".tar.gz"
			untrusted := t.TempDir()
			if out, err := run(script, base, tc.platform, url, untrusted); err == nil || !strings.Contains(out, "FAILED") {
				t.Fatalf("untrusted archive should fail verification: %v: %s", err, out)
			}
			if _, err := os.Stat(filepath.Join(untrusted, "entire-graph")); !os.IsNotExist(err) {
				t.Fatal("unverified binary extracted")
			}

			// Replace only this architecture's expected digest. A missing,
			// stale or swapped pin must fail the positive case.
			trusted := strings.Replace(script, tc.digest, fmt.Sprintf("%x", sha256.Sum256(data)), 1)
			work := t.TempDir()
			if out, err := run(trusted, base, tc.platform, url, work); err != nil {
				t.Fatalf("verified archive: %v: %s", err, out)
			}
			got, err := os.ReadFile(filepath.Join(work, "diff.json"))
			if err != nil || strings.TrimSpace(string(got)) != "diff --repo . --base "+base+" --head HEAD --json" {
				t.Fatalf("Graph invocation: %v: %s", err, got)
			}
		})
	}
}
