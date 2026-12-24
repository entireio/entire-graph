package cli

import (
	"bytes"
	"encoding/json"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// runDiffCommand runs `diff --repo repo args...` and returns stdout and the error.
func runDiffCommand(t *testing.T, repo string, args ...string) (string, error) {
	t.Helper()
	var out, errOut bytes.Buffer
	err := Run(t.Context(), Options{Stdout: &out, Stderr: &errOut, Version: "test-version"},
		append([]string{"diff", "--repo", repo}, args...))
	return out.String(), err
}

func diffWarningCodes(t *testing.T, output string) []string {
	t.Helper()
	var result sem.Result
	if err := json.Unmarshal([]byte(output), &result); err != nil {
		t.Fatalf("decode diff JSON: %v\n%s", err, output)
	}
	var codes []string
	for _, warning := range result.Warnings {
		codes = append(codes, warning.Code)
	}
	return codes
}

// TestDiffTakesTwoPositionalRevisionsAsBaseAndHead pins the natural spelling `diff HEAD~1 HEAD`.
// It used to be read as two path filters that matched nothing, and the command exited 0 with
// "No semantic entity changes detected" over a range that has a change.
func TestDiffTakesTwoPositionalRevisionsAsBaseAndHead(t *testing.T) {
	t.Parallel()
	repo := twoCommitRepo(t)

	want, err := runDiffCommand(t, repo, "--base", "HEAD~1", "--head", "HEAD", "--json")
	if err != nil {
		t.Fatalf("control diff --base HEAD~1 --head HEAD: %v", err)
	}
	if !strings.Contains(want, `"name": "audit"`) {
		t.Fatalf("control diff does not list the added function:\n%s", want)
	}
	for _, args := range [][]string{
		{"HEAD~1", "HEAD", "--json"},
		{"--json", "HEAD~1", "HEAD"},
		{"HEAD~1", "HEAD", "--json", "--", "a.go"},
	} {
		got, err := runDiffCommand(t, repo, args...)
		if err != nil {
			t.Errorf("diff %v: %v", args, err)
			continue
		}
		if got != want {
			t.Errorf("diff %v differs from diff --base HEAD~1 --head HEAD:\n%s\nwant:\n%s", args, got, want)
		}
	}

	text, err := runDiffCommand(t, repo, "HEAD~1", "HEAD")
	if err != nil {
		t.Fatalf("diff HEAD~1 HEAD: %v", err)
	}
	if strings.Contains(text, "No semantic entity changes detected") || !strings.Contains(text, "audit") {
		t.Fatalf("diff HEAD~1 HEAD does not list the change:\n%s", text)
	}
}

// TestDiffRejectsPositionalArgumentsThatAreNotPaths covers every positional spelling that used to
// be filed as a path filter matching nothing, so the command exited 0 with a false all-clear.
func TestDiffRejectsPositionalArgumentsThatAreNotPaths(t *testing.T) {
	t.Parallel()
	repo := twoCommitRepo(t)

	for _, tc := range []struct {
		args []string
		want string
	}{
		{[]string{"bogus1", "bogus2"}, `"bogus1" is neither a path in the repository nor a revision`},
		{[]string{"HEAD~1", "bogus"}, `"HEAD~1" is a revision, not a path`},
		{[]string{"HEAD"}, `"HEAD" is a revision, not a path`},
		{[]string{"--base", "HEAD~1", "HEAD"}, `"HEAD" is a revision, not a path`},
		{[]string{"HEAD~1", "HEAD", "a.go"}, `"HEAD~1" is a revision, not a path`},
		{[]string{"--base", "HEAD~1", "--head", "HEAD", "nope.go"}, `"nope.go" is neither a path`},
	} {
		out, err := runDiffCommand(t, repo, tc.args...)
		if err == nil {
			t.Errorf("diff %v exited 0; want an error\n%s", tc.args, out)
			continue
		}
		if !strings.Contains(err.Error(), tc.want) || !strings.Contains(err.Error(), "--base <rev> --head <rev>") {
			t.Errorf("diff %v error = %q; want it to contain %q and name --base/--head", tc.args, err, tc.want)
		}
	}
}

// TestDiffRejectsARevisionThatIsAlsoAPath keeps the two-argument form from guessing: a branch
// that shares its name with a file could mean either, so the command asks for the explicit form.
func TestDiffRejectsARevisionThatIsAlsoAPath(t *testing.T) {
	t.Parallel()
	repo := twoCommitRepo(t)
	git(t, repo, "branch", "a.go", "HEAD~1")

	_, err := runDiffCommand(t, repo, "a.go", "HEAD")
	if err == nil || !strings.Contains(err.Error(), `"a.go" is both a revision and a path`) {
		t.Fatalf("diff a.go HEAD error = %v; want the ambiguity named", err)
	}
	// A path that the default range HEAD~1..HEAD deletes is still a path under the other reading.
	git(t, repo, "rm", "-q", "a.go")
	git(t, repo, "commit", "-m", "remove a.go")
	_, err = runDiffCommand(t, repo, "a.go", "HEAD")
	if err == nil || !strings.Contains(err.Error(), `"a.go" is both a revision and a path`) {
		t.Fatalf("diff a.go HEAD after deleting a.go: error = %v; want the ambiguity named", err)
	}
	git(t, repo, "revert", "--no-edit", "HEAD")

	// The explicit spellings still work for both readings.
	if _, err := runDiffCommand(t, repo, "--base", "a.go", "--head", "HEAD"); err != nil {
		t.Fatalf("diff --base a.go --head HEAD: %v", err)
	}
	if _, err := runDiffCommand(t, repo, "--base", "HEAD~1", "--head", "HEAD", "a.go"); err != nil {
		t.Fatalf("diff --base HEAD~1 --head HEAD a.go: %v", err)
	}
}

// TestDiffAcceptsPositionalPaths is the control for the rejection above: a positional argument
// that names a path, matches a tracked file as a pathspec, or names a directory still filters.
func TestDiffAcceptsPositionalPaths(t *testing.T) {
	t.Parallel()
	repo := twoCommitRepo(t)
	write(t, repo, "docs/readme.go", "package docs\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "three")

	for _, filter := range []string{"a.go", "*.go", ":(glob)a.*", "docs"} {
		if _, err := runDiffCommand(t, repo, "--base", "HEAD~2", "--head", "HEAD~1", "--json", filter); err != nil {
			t.Errorf("diff --base HEAD~2 --head HEAD~1 %s: %v", filter, err)
		}
	}
	// An existing path that the range does not change is accepted, and the warning says so.
	out, err := runDiffCommand(t, repo, "--base", "HEAD~2", "--head", "HEAD~1", "--json", "docs")
	if err != nil {
		t.Fatal(err)
	}
	if codes := diffWarningCodes(t, out); len(codes) != 1 || codes[0] != sem.PathFilterNoMatchCode {
		t.Fatalf("warnings = %v; want one %s", codes, sem.PathFilterNoMatchCode)
	}
}

// TestDiffWarnsWhenAPathFilterMatchesNothing pins the report for `-- nope.go`: the filter used to
// produce the same "No semantic entity changes detected" as a range with nothing in it.
func TestDiffWarnsWhenAPathFilterMatchesNothing(t *testing.T) {
	t.Parallel()
	repo := twoCommitRepo(t)

	text, err := runDiffCommand(t, repo, "--base", "HEAD~1", "--head", "HEAD", "--", "nope.go")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(text, sem.PathFilterNoMatchCode) ||
		!strings.Contains(text, `path filter "nope.go" matched no file changed between HEAD~1 and HEAD`) {
		t.Fatalf("diff -- nope.go does not say the filter matched nothing:\n%s", text)
	}

	out, err := runDiffCommand(t, repo, "--base", "HEAD~1", "--head", "HEAD", "--json", "--", "nope.go", "a.go")
	if err != nil {
		t.Fatal(err)
	}
	if codes := diffWarningCodes(t, out); len(codes) != 1 || codes[0] != sem.PathFilterNoMatchCode {
		t.Fatalf("diff -- nope.go a.go warnings = %v; want exactly one %s", codes, sem.PathFilterNoMatchCode)
	}
	if !strings.Contains(out, `"name": "audit"`) {
		t.Fatalf("diff -- nope.go a.go lost the a.go change:\n%s", out)
	}

	// Control: filters that match, and no filter at all, carry no such warning.
	for _, args := range [][]string{
		{"--base", "HEAD~1", "--head", "HEAD", "--json", "--", "a.go"},
		{"--base", "HEAD~1", "--head", "HEAD", "--json", "--", "a.go", "*.go"},
		{"--base", "HEAD~1", "--head", "HEAD", "--json"},
	} {
		out, err := runDiffCommand(t, repo, args...)
		if err != nil {
			t.Fatalf("diff %v: %v", args, err)
		}
		if codes := diffWarningCodes(t, out); len(codes) != 0 {
			t.Errorf("diff %v warnings = %v; want none", args, codes)
		}
	}
}

// TestDiffWarnsWhenAPathFilterMatchesOnlyExcludedFiles covers a filter whose changed files the
// graph does not index: without a warning the output reads "No semantic entity changes detected".
func TestDiffWarnsWhenAPathFilterMatchesOnlyExcludedFiles(t *testing.T) {
	t.Parallel()
	repo := twoCommitRepo(t)
	write(t, repo, ".graphignore", "gen/\n")
	write(t, repo, "gen/out.go", "package gen\n\nfunc one() {}\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "three")
	write(t, repo, "gen/out.go", "package gen\n\nfunc one() {}\n\nfunc two() {}\n")
	write(t, repo, "a.go", "package main\n\nfunc validate() bool { return false }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "four")

	for _, args := range [][]string{
		{"--", "gen/out.go"},
		{"--", "gen"},
		{"--", "a.go", "gen"},
	} {
		out, err := runDiffCommand(t, repo, append([]string{"--base", "HEAD~1", "--head", "HEAD", "--json"}, args...)...)
		if err != nil {
			t.Fatalf("diff %v: %v", args, err)
		}
		// The excluded file still changed, so it is also named as changed, not analysed.
		if codes := diffWarningCodes(t, out); !slices.Equal(codes, []string{sem.PathFilterNoMatchCode, sem.ChangedNotAnalyzedCode}) {
			t.Fatalf("diff %v warnings = %v; want %s then %s", args, codes, sem.PathFilterNoMatchCode, sem.ChangedNotAnalyzedCode)
		}
		if !strings.Contains(out, "all excluded from the graph") {
			t.Fatalf("diff %v does not say the matched files are excluded:\n%s", args, out)
		}
	}
	// Control: a filter that matches an indexed change carries no warning.
	out, err := runDiffCommand(t, repo, "--base", "HEAD~1", "--head", "HEAD", "--json", "--", "a.go")
	if err != nil {
		t.Fatal(err)
	}
	if codes := diffWarningCodes(t, out); len(codes) != 0 {
		t.Fatalf("diff -- a.go warnings = %v; want none", codes)
	}
}
