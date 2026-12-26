package cli

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func skipFixture(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "main.go", "package main\n\nfunc Main() {}\n")
	for _, dir := range []string{"vendor/x", "node_modules/y", "third_party/z"} {
		write(t, repo, dir+"/v.go", "package x\n\nfunc Vend() {}\n")
	}
	write(t, repo, "src/real.ts", "export function target() { return 1 }\n")
	write(t, repo, "app.ts", "import { target } from \"./pkg/link\";\nexport function use() { return target() }\n")
	if err := os.MkdirAll(filepath.Join(repo, "pkg"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("../src/real.ts", filepath.Join(repo, "pkg/link.ts")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	if err := os.Symlink("../outside.ts", filepath.Join(repo, "escape.ts")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	// Git configured not to store links checks them in as plain files.
	if out := gitOutput(t, repo, "config", "--bool", "--default", "true", "core.symlinks"); strings.TrimSpace(out) != "true" {
		t.Skip("core.symlinks is false")
	}
	// A credential store under a vendored tree is excluded by the built-in
	// secret rules and must never be named, nor searched for a name.
	write(t, repo, "vendor/x/.env", "SECRET_TOKEN=Vend\n")
	write(t, repo, "expert.mq5", "int OnInit() { return 0; }\n")
	// .cl is Common Lisp's suffix; the companion declines an OpenCL kernel.
	write(t, repo, "kernel.cl", "__kernel void scale(__global float *x) { x[0] *= 2; }\n")
	write(t, repo, "tools.cl", "(defun tool () 1)\n")
	write(t, repo, "app.min.js", "var a=1;"+strings.Repeat("a=a+1;", 4000)+"\n")
	write(t, repo, "big.go", "package main\n\n"+strings.Repeat("// padding line\n", 300000))
	git(t, repo, "add", "-A")
	git(t, repo, "commit", "-m", "fixture")
	head := strings.TrimSpace(gitOutput(t, repo, "rev-parse", "HEAD"))
	git(t, repo, "update-index", "--add", "--cacheinfo", "160000,"+head+",lib")
	git(t, repo, "commit", "-m", "submodule")
	// An untracked clone inside the checkout.
	inner := filepath.Join(repo, "inner")
	git(t, repo, "init", inner)
	write(t, inner, "lib.go", "package inner\n\nfunc Inner() {}\n")
	// One below a wholly untracked directory, which Git lists only as scratch/.
	git(t, repo, "init", filepath.Join(repo, "scratch", "clone"))
	return repo
}

func gitOutput(t *testing.T, dir string, args ...string) string {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	out, err := cmd.Output()
	if err != nil {
		t.Fatalf("git %v: %v", args, err)
	}
	return string(out)
}

func runGraph(t *testing.T, repo string, args ...string) string {
	t.Helper()
	var out, stderr bytes.Buffer
	cache := filepath.Join(t.TempDir(), "cache")
	if err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: cache}, Stdout: &out, Stderr: &stderr}, args); err != nil {
		t.Fatalf("%v: %v\n%s", args, err, stderr.String())
	}
	return out.String()
}

func TestHealthReportsEverySkippedPathByReason(t *testing.T) {
	repo := skipFixture(t)
	var r healthResponse
	if err := json.Unmarshal([]byte(runGraph(t, repo, "health", "--json")), &r); err != nil {
		t.Fatal(err)
	}
	got := map[string]string{}
	for _, s := range r.SkippedPaths.Paths {
		got[s.Path] = s.Reason
	}
	want := map[string]string{
		"vendor/x/v.go":       "builtin_directory_rule",
		"node_modules/y/v.go": "builtin_directory_rule",
		"third_party/z/v.go":  "builtin_directory_rule",
		"lib":                 "submodule",
		"pkg/link.ts":         "symlink",
		"escape.ts":           "symlink",
		"inner":               "nested_repository",
		"scratch/clone":       "nested_repository",
		"expert.mq5":          "unrecognized_extension",
		"kernel.cl":           "unrecognized_extension",
		"app.min.js":          "minified",
		"big.go":              "size",
	}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("skipped paths = %v, want %v", got, want)
	}
	if r.SkippedPaths.Total != len(want) || r.SkippedPaths.ByReason["builtin_directory_rule"] != 3 || r.SkippedPaths.ByReason["symlink"] != 2 {
		t.Fatalf("skip counts = %+v", r.SkippedPaths)
	}
	// Every committed tree entry is either a file record or a skipped path:
	// nothing is dropped without a trace. Size and minified skips keep a file
	// record, nested repositories are not in the tree, and the one credential
	// store is excluded by policy rather than skipped.
	tree := strings.Count(gitOutput(t, repo, "ls-tree", "-r", "-z", "HEAD"), "\x00") - 1
	listed := 0
	for _, s := range r.SkippedPaths.Paths {
		if s.Reason != "size" && s.Reason != "minified" && s.Reason != "nested_repository" {
			listed++
		}
	}
	if r.Counts.Files+listed != tree {
		t.Fatalf("%d file records + %d skipped paths != %d tree entries", r.Counts.Files, listed, tree)
	}
	text := runGraph(t, repo, "health")
	for _, line := range []string{
		"  Skipped paths: 12 (builtin_directory_rule: 3, minified: 1, nested_repository: 2, size: 1, submodule: 1, symlink: 2, unrecognized_extension: 2)",
		"  expert.mq5 (unrecognized_extension)",
		"  lib (submodule)",
		"  inner (nested_repository)",
		"  scratch/clone (nested_repository)",
		"  pkg/link.ts (symlink): resolved to src/real.ts",
		"  vendor/x/v.go (builtin_directory_rule)",
	} {
		if !strings.Contains(text, line) {
			t.Fatalf("health text missing %q:\n%s", line, text)
		}
	}
	index := runGraph(t, repo, "index", "--format", "text")
	if !strings.Contains(index, "12 path(s) skipped (builtin_directory_rule: 3,") {
		t.Fatalf("index text missing skip summary:\n%s", index)
	}
}

func TestHealthReportsNoSkipsForPlainRepository(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "main.go", "package main\n\nfunc Main() {}\n")
	git(t, repo, "add", "-A")
	git(t, repo, "commit", "-m", "fixture")
	var r healthResponse
	if err := json.Unmarshal([]byte(runGraph(t, repo, "health", "--json")), &r); err != nil {
		t.Fatal(err)
	}
	if r.SkippedPaths.Total != 0 || len(r.SkippedPaths.Paths) != 0 {
		t.Fatalf("plain repository reported skips: %+v", r.SkippedPaths)
	}
}

func TestCommittedVendorReincludedByRule(t *testing.T) {
	repo := skipFixture(t)
	policy := func(name, content string) string {
		path := filepath.Join(t.TempDir(), name)
		if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
		return path
	}
	for _, tc := range []struct {
		name   string
		args   []string
		vendor bool
	}{
		{"control", nil, false},
		{"ignore-file negation", []string{"--ignore-file", policy("ignore", "!vendor/\n")}, true},
		{"include-file rule", []string{"--include-file", policy("include", "vendor/\n")}, true},
		// In an include file `!` excludes, so this asks for vendor to stay out.
		{"include-file negation", []string{"--include-file", policy("include", "!vendor/\n")}, false},
		// A glob names files, not the directory, and the whitelist idiom
		// names no directory in particular.
		{"include-file glob", []string{"--include-file", policy("include", "*.go\n**/*.ts\n")}, false},
		{"whitelist negation", []string{"--ignore-file", policy("ignore", "!*/\n")}, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			args := append([]string{"snapshot", "--repo", repo, "--format", "ndjson", "--no-network"}, tc.args...)
			text := runGraph(t, repo, args...)
			if got := strings.Contains(text, `"path":"vendor/x/v.go"`); got != tc.vendor {
				t.Fatalf("vendor/x/v.go indexed = %v, want %v", got, tc.vendor)
			}
			// The rule names vendor only; the other dependency trees stay out.
			if strings.Contains(text, "node_modules/y/v.go") || strings.Contains(text, "third_party/z/v.go") {
				t.Fatal("a rule for vendor/ re-included another dependency tree")
			}
		})
	}
}

func TestCommittedSymlinkImportResolvesToTarget(t *testing.T) {
	repo := skipFixture(t)
	text := runGraph(t, repo, "snapshot", "--repo", repo, "--format", "ndjson", "--no-network")
	var resolved bool
	for _, line := range strings.Split(text, "\n") {
		var r struct {
			RecordType string `json:"record_type"`
			Type       string `json:"type"`
			FromID     string `json:"from_id"`
			ToID       string `json:"to_id"`
			Resolution string `json:"resolution"`
		}
		if json.Unmarshal([]byte(line), &r) != nil || r.RecordType != "relation" || r.Type != "IMPORTS" {
			continue
		}
		if strings.HasSuffix(r.FromID, ":file:app.ts") && strings.HasSuffix(r.ToID, ":file:src/real.ts") && r.Resolution == "import_resolved" {
			resolved = true
		}
	}
	if !resolved {
		t.Fatalf("import through pkg/link.ts did not resolve to src/real.ts:\n%s", text)
	}
	// The link itself is not a second copy of the target's symbols.
	if strings.Contains(text, `"path":"pkg/link.ts"`) || strings.Contains(text, `"path":"escape.ts"`) {
		t.Fatal("a symlink was indexed as a file")
	}
	if strings.Contains(text, "vendor/x/.env") {
		t.Fatal("a credential store was named")
	}
}

// runGraphMiss is runGraph for a lookup expected to find nothing: the miss
// is a no-match error, and the answer is still written to stdout.
func runGraphMiss(t *testing.T, repo string, args ...string) string {
	t.Helper()
	var out, stderr bytes.Buffer
	cache := filepath.Join(t.TempDir(), "cache")
	err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: cache}, Stdout: &out, Stderr: &stderr}, args)
	if err == nil || !strings.Contains(err.Error(), "no ") {
		t.Fatalf("%v: want a no-match error, got %v\n%s", args, err, stderr.String())
	}
	return out.String()
}

func TestLookupMissNamesSkippedFiles(t *testing.T) {
	repo := skipFixture(t)
	for _, args := range [][]string{
		{"def", "--repo", repo, "--head"},
		{"neighbors", "--repo", repo, "--head", "--format", "agent", "--symbol"},
		{"query", "--repo", repo, "--head", "--format", "agent", "--query"},
	} {
		t.Run(args[0], func(t *testing.T) {
			text := runGraphMiss(t, repo, append(args, "Vend")...)
			for _, want := range []string{`"Vend" appears in 3 file(s) the graph skips at HEAD`, "  vendor/x/v.go (builtin_directory_rule)"} {
				if !strings.Contains(text, want) {
					t.Fatalf("miss output missing %q:\n%s", want, text)
				}
			}
			// A name defined nowhere gets no mention.
			if text := runGraphMiss(t, repo, append(args, "Nowhere")...); strings.Contains(text, "the graph skips at HEAD") {
				t.Fatalf("unrelated miss named skipped files:\n%s", text)
			}
		})
	}
	// Control: a name that is indexed is answered without the note.
	if text := runGraph(t, repo, "def", "--repo", repo, "--head", "Main"); strings.Contains(text, "the graph skips at HEAD") {
		t.Fatalf("hit carried a skipped-file note:\n%s", text)
	}
}

func TestHealthTextCapsSkippedPaths(t *testing.T) {
	report := sem.SkipReport{Total: healthTextSkippedPaths + 7, ByReason: map[string]int{"unrecognized_extension": healthTextSkippedPaths + 7}}
	for i := 0; i < healthTextSkippedPaths+7; i++ {
		report.Paths = append(report.Paths, sem.SkippedPath{Path: fmt.Sprintf("asset%03d.bin", i), Reason: "unrecognized_extension"})
	}
	var out bytes.Buffer
	if err := writeHealth(&out, indexResponse{SkippedPaths: report}, true, false); err != nil {
		t.Fatal(err)
	}
	text := out.String()
	if strings.Count(text, "(unrecognized_extension)") != healthTextSkippedPaths || !strings.Contains(text, "  7 more — run with --json for the list\n") ||
		!strings.Contains(text, fmt.Sprintf("  Skipped paths: %d (unrecognized_extension: %d)", report.Total, report.Total)) {
		t.Fatalf("health text did not cap the list:\n%s", text)
	}
}
