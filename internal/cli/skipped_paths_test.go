package cli

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"slices"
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

// Gitlinks, independent child object databases and a checkout ahead of its
// pin cannot be represented by a flat source fixture. Build them in place,
// without a remote, a clone, or a submodule update.
func checkoutFixture(t *testing.T) (repo, pin, named string) {
	t.Helper()
	t.Setenv("GIT_ALLOW_PROTOCOL", "")
	repo = t.TempDir()
	initRepo := func(dir string) {
		git(t, repo, "init", "-q", dir)
		git(t, dir, "config", "user.name", "Graph Test")
		git(t, dir, "config", "user.email", "graph@example.invalid")
	}
	initRepo(repo)
	commitChild := func(path, name string) string {
		dir := filepath.Join(repo, path)
		initRepo(dir)
		write(t, dir, "lib.ts", "export function "+name+"() { return 1 }\n")
		write(t, dir, ".graphignore", "private.ts\n")
		write(t, dir, "private.ts", "export function privateChild() {}\n")
		git(t, dir, "add", ".")
		git(t, dir, "commit", "-qm", "child")
		return strings.TrimSpace(gitOutput(t, dir, "rev-parse", "HEAD"))
	}
	pin = commitChild("dep", "pinned")
	named = commitChild("parts/first", "named")
	commitChild("other", "unlisted")
	write(t, repo, "app.ts", `import { pinned } from "./dep/lib"
import { named } from "./parts/first/lib"
import { control } from "./control"
export function use() { return pinned() + named() + control() }
`)
	write(t, repo, "control.ts", "export function control() { return 0 }\n")
	write(t, repo, ".gitmodules", "[submodule \"dep\"]\n\tpath = dep\n\turl = ./unused\n")
	git(t, repo, "add", "app.ts", "control.ts", ".gitmodules")
	git(t, repo, "update-index", "--add", "--cacheinfo", "160000,"+pin+",dep")
	git(t, repo, "commit", "-qm", "parent")
	git(t, repo, "submodule", "absorbgitdirs", "dep")
	dep := filepath.Join(repo, "dep")
	write(t, dep, "lib.ts", "export function drifted() {}\n")
	git(t, dep, "commit", "-qam", "move HEAD beyond pin")
	write(t, dep, "lib.ts", "export function dirty() {}\n")
	write(t, dep, ".graphignore", "lib.ts\n")
	write(t, dep, "untracked.ts", "export function untracked() {}\n")
	write(t, repo, "parts/first/lib.ts", "export function dirtyNamed() {}\n")
	return repo, pin, named
}

func TestCheckoutSelectionAndPinnedImports(t *testing.T) {
	repo, pin, named := checkoutFixture(t)
	child := filepath.Join(repo, "dep")
	before := strings.TrimSpace(gitOutput(t, child, "rev-parse", "HEAD"))
	cache := t.TempDir()
	snapshot := func(args ...string) string {
		return runGraph(t, repo, append([]string{"snapshot", "--cache-dir", cache}, args...)...)
	}
	check := func(text string, sub, nest bool) {
		t.Helper()
		checkCheckoutSnapshot(t, text, pin, named, sub, nest)
	}
	plain := snapshot()
	check(plain, false, false)
	sub := snapshot("--submodules")
	check(sub, true, false)
	one := snapshot("--nested-repo=parts/first")
	check(one, false, true)
	both := snapshot("--submodules", "--nested-repo", "parts/first")
	check(both, true, true)
	check(snapshot("--worktree", "--submodules", "--nested-repo", "parts/first"), true, true)

	git(t, repo, "config", "--local", "graph.submodules", "true")
	if snapshot() != sub {
		t.Fatal("submodule setting differs from flag")
	}
	git(t, repo, "config", "--local", "--add", "graph.nestedRepo", "parts/first")
	if snapshot("--nested-repo", "parts/first") != both {
		t.Fatal("configured selection or duplicate name changed snapshot")
	}
	git(t, repo, "config", "--local", "graph.submodules", "false")
	if snapshot() != one {
		t.Fatal("nested setting differs from flag")
	}
	git(t, repo, "config", "--local", "--unset-all", "graph.nestedRepo")
	if snapshot() != plain {
		t.Fatal("opt-in data reached default cache")
	}
	if strings.TrimSpace(gitOutput(t, child, "rev-parse", "HEAD")) != before || gitOutput(t, child, "status", "--porcelain") == "" {
		t.Fatal("child checkout changed")
	}
}

func checkCheckoutSnapshot(t *testing.T, text, pin, named string, sub, nest bool) {
	t.Helper()
	var header sem.SnapshotHeader
	first, body, _ := strings.Cut(text, "\n")
	if err := json.Unmarshal([]byte(first), &header); err != nil {
		t.Fatal(err)
	}
	checkouts := map[string]sem.Checkout{}
	for _, c := range header.Checkouts {
		checkouts[c.Path] = c
	}
	dep := checkouts["dep"]
	if dep.Kind != "submodule" || (!sub && dep.Skipped != "disabled") || (sub && (dep.Skipped != "" || dep.Commit != pin)) {
		t.Fatalf("wrong pin or disposition: %+v", header.Checkouts)
	}
	if n, ok := checkouts["parts/first"]; ok != nest || (nest && (n.Kind != "nested_repository" || n.Commit != named)) {
		t.Fatalf("wrong nested selection: %+v", header.Checkouts)
	}
	imports := map[string]bool{}
	calls := map[string]bool{}
	for line := range strings.SplitSeq(strings.TrimSpace(body), "\n") {
		var r struct {
			Type       string `json:"type"`
			To         string `json:"to_id"`
			From       string `json:"from_id"`
			Resolution string `json:"resolution"`
		}
		if err := json.Unmarshal([]byte(line), &r); err != nil {
			t.Fatal(err)
		}
		if r.Resolution != "import_resolved" {
			continue
		}
		if r.Type == "IMPORTS" && strings.HasSuffix(r.From, ":file:app.ts") {
			imports[strings.TrimPrefix(r.To, header.RepoKey+":file:")] = true
		}
		if r.Type == "CALLS" && strings.HasSuffix(r.From, ":function:use") {
			calls[strings.TrimPrefix(r.To, header.RepoKey+":TypeScript:")] = true
		}
	}
	for _, tc := range []struct {
		path, name string
		want       bool
	}{
		{"control.ts", "control", true}, {"dep/lib.ts", "pinned", sub}, {"parts/first/lib.ts", "named", nest},
	} {
		if imports[tc.path] != tc.want || calls[tc.path+":function:"+tc.name] != tc.want {
			t.Fatalf("import/call for %s want %t, got imports %v calls %v", tc.path, tc.want, imports, calls)
		}
	}
	for _, bad := range []string{"drifted", "dirty", "untracked.ts", "private.ts", "other/lib.ts"} {
		if strings.Contains(body, bad) {
			t.Fatalf("snapshot leaked %q", bad)
		}
	}
}

func TestCheckoutIndexAndNavigation(t *testing.T) {
	repo, pin, named := checkoutFixture(t)
	cache := t.TempDir()
	index := func(flags ...string) indexResponse {
		t.Helper()
		var out indexResponse
		text := runGraph(t, repo, append([]string{"index", "--json", "--cache-dir", cache}, flags...)...)
		if err := json.Unmarshal([]byte(text), &out); err != nil {
			t.Fatal(err)
		}
		return out
	}
	basic := index()
	if basic.SkippedPaths.ByReason["submodule"] != 1 || basic.SkippedPaths.ByReason["nested_repository"] != 2 {
		t.Fatalf("default skip report = %+v", basic.SkippedPaths)
	}
	flags := []string{"--nested-repo", "parts/first", "--submodules"}
	first := index(flags...)
	if first.IndexCacheHit || first.SkippedPaths.ByReason["submodule"] != 0 || first.SkippedPaths.ByReason["nested_repository"] != 1 {
		t.Fatalf("wrong extended index: %+v", first)
	}
	if again := index(flags...); !again.IndexCacheHit || !reflect.DeepEqual(first.Checkouts, again.Checkouts) {
		t.Fatalf("index did not preserve provenance: %+v", again.Checkouts)
	}
	for _, args := range [][]string{
		{"query", "--head", "--profile", "full", "--query", "pinned", "--format", "json"},
		{"def", "pinned", "--format", "text"},
		{"neighbors", "--symbol", "pinned", "--direction", "in", "--head", "--format", "json"},
		{"impact", "--symbol", "pinned", "--head", "--format", "json"},
	} {
		text := runGraph(t, repo, append(append(args, "--cache-dir", cache), flags...)...)
		if !strings.Contains(text, "dep/lib.ts") || strings.Contains(text, "drifted") || strings.Contains(text, "dirty") {
			t.Fatalf("%s read the wrong child: %s", args[0], text)
		}
		if args[0] == "query" || args[0] == "def" {
			if !strings.Contains(text, "return 1") {
				t.Fatalf("%s missed committed source: %s", args[0], text)
			}
		} else if !strings.Contains(text, "app.ts") || !strings.Contains(text, "--submodules") || !strings.Contains(text, "--nested-repo") {
			t.Fatalf("%s lost caller or next-step selection: %s", args[0], text)
		}
	}
	dir := filepath.Join(repo, "parts", "first")
	git(t, dir, "commit", "-qam", "advance selected clone")
	next := index(flags...)
	if next.IndexCacheHit || len(next.Checkouts) != 2 || next.Checkouts[0].Commit != pin || next.Checkouts[1].Commit == named || next.Checkouts[1].Commit != strings.TrimSpace(gitOutput(t, dir, "rev-parse", "HEAD")) {
		t.Fatalf("named HEAD change did not invalidate the selected index: %+v", next.Checkouts)
	}
	if !index().IndexCacheHit {
		t.Fatal("child head invalidated the ordinary index")
	}
}

func TestCheckoutMissingPinAndUnknownNames(t *testing.T) {
	repo, _, _ := checkoutFixture(t)
	absent := strings.TrimSpace(gitOutput(t, repo, "rev-parse", "HEAD"))
	for _, path := range []string{"dep", "uninitialized"} {
		git(t, repo, "update-index", "--add", "--cacheinfo", "160000,"+absent+","+path)
	}
	git(t, repo, "commit", "-qm", "unavailable child objects")
	text := runGraph(t, repo, "snapshot", "--submodules")
	if !strings.Contains(text, "pinned commit unavailable locally") || !strings.Contains(text, "not initialized") || strings.Contains(text, "dep/lib.ts") || strings.Contains(text, "drifted") {
		t.Fatalf("missing pin used a substitute: %s", text)
	}
	for _, name := range []string{"", ".", "../dep", "parts/../dep", ".git", "dep", "dep/inside", "absent", "app.ts", filepath.ToSlash(repo)} {
		err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()}}, []string{"snapshot", "--nested-repo", name})
		// An empty name is refused before the command runs, as every empty path value is.
		if err == nil || !strings.Contains(err.Error(), "nested repository") && !(name == "" && strings.Contains(err.Error(), "--nested-repo requires a non-empty value")) {
			t.Errorf("nested name %q: %v", name, err)
		}
	}
}

func TestCheckoutPathBoundaries(t *testing.T) {
	repo, _, _ := checkoutFixture(t)
	// This Git directory is local and on the same volume, but outside the
	// workspace. A gitfile must not turn it into a named child.
	outside := t.TempDir()
	git(t, outside, "init", "-q")
	write(t, outside, "outside.ts", "export function outside() {}\n")
	git(t, outside, "add", ".")
	git(t, outside, "-c", "user.name=Graph Test", "-c", "user.email=graph@example.invalid", "commit", "-qm", "outside")
	write(t, repo, "redirect/.git", "gitdir: "+filepath.ToSlash(filepath.Join(outside, ".git"))+"\n")
	write(t, repo, "parent/.git", "gitdir: ../.git\n")
	write(t, repo, "sibling/.git", "gitdir: ../other/.git\n")
	refuse := func(paths ...string) {
		t.Helper()
		args := []string{"snapshot"}
		for _, p := range paths {
			args = append(args, "--nested-repo", p)
		}
		var out bytes.Buffer
		err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()}, Stdout: &out}, args)
		if err == nil || out.Len() != 0 {
			t.Errorf("expected refusal before indexing %q, got %v (%d bytes)", paths, err, out.Len())
		}
	}
	refuse("parent")
	refuse("sibling")
	refuse("redirect")
	refuse("DEP")
	refuse("parts/first", "parts")
	refuse("parts/first", "parts/first/inner")
	if err := os.Symlink(filepath.Join(repo, "parts"), filepath.Join(repo, "linked")); err == nil {
		refuse("linked/first")
	}
	selected := runGraph(t, repo, "snapshot", "--nested-repo", "parts/first", "--nested-repo", "other")
	for _, path := range []string{"parts/first/lib.ts", "other/lib.ts"} {
		if !strings.Contains(selected, `"path":"`+path+`"`) {
			t.Fatalf("missing %s", path)
		}
	}
	if strings.Contains(selected, "outside.ts") || strings.Contains(selected, `"path":"dep/lib.ts"`) {
		t.Fatal("named checkout selected an unrelated repository")
	}
}

func TestCheckoutLocalSettingsAndChildLanguages(t *testing.T) {
	repo, _, _ := checkoutFixture(t)
	// Included settings and manifests cannot opt a repository in.
	write(t, repo, ".git/options", "[graph]\n\tsubmodules = true\n\tnestedRepo = parts/first\n")
	git(t, repo, "config", "--local", "include.path", "options")
	plain := runGraph(t, repo, "snapshot")
	if strings.Contains(plain, "W_GIT_WORKTREE_FALLBACK") || strings.Contains(plain, "\"path\":\"dep/lib.ts\"") || strings.Contains(plain, "\"path\":\"parts/first/lib.ts\"") {
		t.Fatal("included config opted in to checkout discovery")
	}
	// The parent has no Python files. A composite index must cover the
	// child's languages without changing the revision set of the parent.
	dir := filepath.Join(repo, "other")
	write(t, dir, "child.py", "def child_only():\n    return 1\n")
	git(t, dir, "add", "child.py")
	git(t, dir, "commit", "-qm", "child language")
	git(t, repo, "config", "--local", "--add", "graph.nestedRepo", "other")
	cache := t.TempDir()
	for _, wantHit := range []bool{false, true} {
		text := runGraph(t, repo, "index", "--json", "--cache-dir", cache)
		var index indexResponse
		if err := json.Unmarshal([]byte(text), &index); err != nil {
			t.Fatal(err)
		}
		if index.IndexCacheHit != wantHit {
			t.Fatalf("composite cache hit = %t, want %t", index.IndexCacheHit, wantHit)
		}
	}
	text := runGraph(t, repo, "def", "--head", "child_only", "--cache-dir", cache)
	if !strings.Contains(text, "other/child.py") || !strings.Contains(text, "return 1") {
		t.Fatal("index lost source for a child-only language")
	}
}

func TestCheckoutConfigPreservesWorktreeFallback(t *testing.T) {
	t.Setenv("GIT_ALLOW_PROTOCOL", "")
	repo := t.TempDir()
	write(t, repo, ".git", "gitdir: ./missing-dir\n")
	write(t, repo, "app.ts", "export function fallback() {}\n")
	if text := runGraph(t, repo, "snapshot", "--worktree"); !strings.Contains(text, "\"path\":\"app.ts\"") {
		t.Fatal("unusable Git metadata prevented filesystem discovery")
	}
}

func TestCheckoutInventoryPolicy(t *testing.T) {
	repo, _, _ := checkoutFixture(t)
	flags := []string{"snapshot", "--submodules", "--nested-repo", "parts/first"}
	write(t, repo, ".graphignore", "parts/first/lib.ts\n")
	text := runGraph(t, repo, flags...)
	if strings.Contains(text, `"path":"parts/first/lib.ts"`) || !strings.Contains(text, `"path":"dep/lib.ts"`) {
		t.Fatal("parent policy was not applied to prefixed paths")
	}
	// One file budget covers the sorted union, not each root in turn.
	t.Setenv("ENTIRE_GRAPH_MAX_FILES", "3")
	text = runGraph(t, repo, flags...)
	if !strings.Contains(text, "W_FILE_LIMIT") || !strings.Contains(text, `"path":"control.ts"`) || strings.Contains(text, `"path":"dep/lib.ts"`) {
		t.Fatalf("combined listing was not capped once in path order: %s", text)
	}
}

func TestCheckoutWorktreeDisposition(t *testing.T) {
	repo, pin, named := checkoutFixture(t)
	for _, selectNamed := range []bool{false, true} {
		args := []string{"snapshot", "--worktree"}
		if selectNamed {
			args = append(args, "--nested-repo", "parts/first")
		}
		checkCheckoutSnapshot(t, runGraph(t, repo, args...), pin, named, false, selectNamed)
	}
}

func TestCheckoutExplicitIncludes(t *testing.T) {
	repo, pin, named := checkoutFixture(t)
	write(t, repo, ".graphignore", "dep/\n!dep/lib.ts\nparts/\n!parts/first/lib.ts\ncontrol.ts\n")
	write(t, repo, "include", "dep/lib.ts\nparts/first/lib.ts\ncontrol.ts\n")
	for _, worktree := range []bool{false, true} {
		args := []string{"snapshot", "--submodules", "--nested-repo", "parts/first"}
		if worktree {
			args = append(args, "--worktree")
		}
		// Ordinary negation cannot reopen an excluded directory.
		text := runGraph(t, repo, args...)
		for _, path := range []string{"dep/lib.ts", "parts/first/lib.ts", "control.ts"} {
			if strings.Contains(text, "\"path\":\""+path+"\"") {
				t.Fatalf("ordinary negation reopened %s", path)
			}
		}
		checkCheckoutSnapshot(t, runGraph(t, repo, append(args, "--include-file", "include")...), pin, named, true, true)
	}
}

func TestCheckoutRelationDiffIgnoresLocalSettings(t *testing.T) {
	repo, _, _ := checkoutFixture(t)
	git(t, repo, "commit", "-qm", "same tree", "--allow-empty")
	check := func(base, head string) {
		t.Helper()
		args := []string{"relation-diff", "--base", base, "--format", "json"}
		if head != "" {
			args = append(args, "--head", head)
		}
		var r relationDiffResponse
		if err := json.Unmarshal([]byte(runGraph(t, repo, args...)), &r); err != nil {
			t.Fatal(err)
		}
		if r.AddedTotal+r.RemovedTotal+r.ChangedTotal != 0 || len(r.PartialFailures) > 0 || r.Truncated {
			t.Errorf("%s to %s changed identical inputs: +%d -%d ~%d", base, head, r.AddedTotal, r.RemovedTotal, r.ChangedTotal)
		}
	}
	check("HEAD~1", "HEAD")
	git(t, repo, "config", "--local", "graph.submodules", "true")
	check("HEAD~1", "HEAD")
	git(t, repo, "config", "--local", "graph.nestedRepo", "parts/first")
	check("HEAD~1", "HEAD")
	check("HEAD", "HEAD~1")
	git(t, repo, "config", "--local", "graph.nestedRepo", "nowhere")
	check("HEAD", "")
}

func TestCheckoutAncestorRequiresSameSelection(t *testing.T) {
	repo, _, _ := checkoutFixture(t)
	cache := t.TempDir()
	// One changed parent file must stay below the store's 5% cutoff.
	for i := 0; i < 23; i++ {
		write(t, repo, fmt.Sprintf("ctrl/%d.ts", i), fmt.Sprintf("export function local%d() {}\n", i))
	}
	git(t, repo, "add", "ctrl")
	git(t, repo, "commit", "-qm", "parent controls")
	sub := []string{"--submodules"}
	nested := []string{"--nested-repo", "parts/first"}
	both := []string{"--submodules", "--nested-repo", "parts/first"}
	index := func(flags []string) {
		t.Helper()
		runGraph(t, repo, append([]string{"index", "--json", "--cache-dir", cache}, flags...)...)
	}
	for _, flags := range [][]string{nil, sub, nested, both} {
		index(flags)
	}
	write(t, repo, "ctrl/0.ts", "export function edited() {}\n")
	git(t, repo, "add", "ctrl/0.ts")
	git(t, repo, "commit", "-qm", "one parent edit")
	check := func(flags []string, task, wantPath string) {
		t.Helper()
		args := append([]string{"context", "--cache-dir", cache, "--allow-ancestor", "1", "--task", task}, flags...)
		text := runGraph(t, repo, args...)
		var r struct {
			Stale       *sem.StoreContextStale `json:"stale"`
			Unavailable bool                   `json:"store_unavailable"`
		}
		if err := json.Unmarshal([]byte(text), &r); err != nil {
			t.Fatal(err)
		}
		if wantPath == "" {
			if !r.Unavailable || r.Stale != nil {
				t.Errorf("changed child reused an old store: %s", text)
			}
			return
		}
		if r.Unavailable || r.Stale == nil || r.Stale.CommitsBehind != 1 || !reflect.DeepEqual(r.Stale.ChangedFiles, []string{"ctrl/0.ts"}) || !strings.Contains(text, wantPath) {
			t.Errorf("%v lost unchanged context for %s: %s", flags, task, text)
		}
	}
	check(nil, "local1", "ctrl/1.ts")
	check(sub, "pinned", "dep/lib.ts")
	check(nested, "named", "parts/first/lib.ts")
	check(both, "pinned", "dep/lib.ts")
	git(t, filepath.Join(repo, "parts", "first"), "commit", "-qam", "new named HEAD")
	check(nested, "named", "")
	check(both, "named", "")
	index(sub)
	git(t, repo, "add", "dep")
	git(t, repo, "commit", "-qm", "new child pin")
	check(sub, "pinned", "")
}

func TestCheckoutCyclesUseSelectedCommits(t *testing.T) {
	repo, _, _ := checkoutFixture(t)
	// Each child imports the parent, closing a cycle only when selected.
	write(t, repo, "dep/lib.ts", "import { use } from '../app'\nexport function pinned() { return use() }\n")
	git(t, filepath.Join(repo, "dep"), "commit", "-qm", "cycle at pin", "--", "lib.ts")
	git(t, repo, "add", "dep")
	git(t, repo, "commit", "-qm", "pin cycle")
	write(t, repo, "dep/lib.ts", "export function unrelated() {}\n")
	git(t, filepath.Join(repo, "dep"), "commit", "-qm", "move past pin", "--", "lib.ts")
	write(t, repo, "parts/first/lib.ts", "import { use } from '../../app'\nexport function named() { return use() }\n")
	git(t, filepath.Join(repo, "parts", "first"), "commit", "-qm", "named cycle", "--", "lib.ts")
	write(t, repo, "parts/first/lib.ts", "export function dirty() {}\n")
	cycles := func(args ...string) cyclesResponse {
		t.Helper()
		text := runGraph(t, repo, append([]string{"cycles", "--format=json"}, args...)...)
		var report cyclesResponse
		if err := json.Unmarshal([]byte(text), &report); err != nil {
			t.Fatal(err)
		}
		return report
	}
	if len(cycles("--head").Cycles) != 0 {
		t.Fatal("default lookup included child cycles")
	}
	for _, head := range []bool{false, true} {
		flags := []string{"--submodules", "--nested-repo=parts/first"}
		if head {
			flags = append(flags, "--head")
		}
		got := cycles(flags...)
		var drift, wantDrift []string
		for _, w := range got.Warnings {
			if w.Code == sem.HeadWorktreeDiffersCode {
				drift = append(drift, w.FilePath)
			}
		}
		if head {
			wantDrift = []string{"dep/lib.ts", "parts/first/lib.ts"}
		}
		if !slices.Equal(drift, wantDrift) {
			t.Errorf("cycles head=%t drift paths %v, want %v", head, drift, wantDrift)
		}
		if len(got.Cycles) != 1 || !reflect.DeepEqual(got.Cycles[0].Files, []string{"app.ts", "dep/lib.ts", "parts/first/lib.ts"}) || len(got.Cycles[0].Edges) != 4 {
			t.Fatalf("lost cross-checkout cycle: %+v", got.Cycles)
		}
		if len(got.NextSteps) != 1 || !strings.Contains(strings.Join(got.NextSteps[0].Args, " "), "--submodules --nested-repo parts/first") {
			t.Fatalf("cycle next step lost selection: %+v", got.NextSteps)
		}
	}
}

// Each child calls the same parent identifier. Leave an unrelated commit
// above the pin and move the call in both working copies.
func checkoutConsumers(t *testing.T) string {
	t.Helper()
	repo, _, _ := checkoutFixture(t)
	write(t, repo, "control.ts", "export function sharedValue() { return 44 }\n")
	write(t, repo, "app.ts", "import { sharedValue } from './control'\nexport function outer() { return sharedValue() }\n")
	for _, c := range []struct{ path, name, prefix string }{
		{"dep", "pinned", "../"}, {"parts/first", "named", "../../"},
	} {
		dir := filepath.Join(repo, c.path)
		write(t, dir, "lib.ts", "import { sharedValue } from '"+c.prefix+"control'\nexport function "+c.name+"() {\n    return sharedValue()\n}\n")
		write(t, dir, "main.go", "package main\nfunc main() {}\n")
		git(t, dir, "add", "lib.ts", "main.go")
		git(t, dir, "commit", "-qm", "consume parent identifier")
	}
	git(t, repo, "add", "dep", "control.ts", "app.ts")
	git(t, repo, "commit", "-qm", "pin child call")
	write(t, repo, "dep/lib.ts", "export function moved() {}\n")
	git(t, filepath.Join(repo, "dep"), "commit", "-qm", "move past pin", "--", "lib.ts")
	for _, path := range []string{"dep", "parts/first"} {
		write(t, repo, path+"/lib.ts", "\n\n\n\n\n\nexport function dirty() { return sharedValue() }\n")
	}
	return repo
}

func TestCheckoutIdentifierUsageScope(t *testing.T) {
	repo := checkoutConsumers(t)
	cache := t.TempDir()
	for _, tc := range []struct {
		args []string
		want []string
	}{
		{[]string{"--head"}, []string{"app.ts"}},
		{[]string{"--head", "--submodules"}, []string{"app.ts", "dep/lib.ts"}},
		{[]string{"--head", "--nested-repo", "parts/first"}, []string{"app.ts", "parts/first/lib.ts"}},
		{[]string{"--head", "--submodules", "--nested-repo", "parts/first"}, []string{"app.ts", "dep/lib.ts", "parts/first/lib.ts"}},
		{[]string{"--submodules", "--nested-repo", "parts/first"}, []string{"app.ts", "dep/lib.ts", "parts/first/lib.ts"}},
	} {
		args := []string{"query", "--format", "json", "--profile", "full", "--top-k", "20", "--query", "sharedValue", "--cache-dir", cache}
		text := runGraph(t, repo, append(args, tc.args...)...)
		var got sem.SearchResponse
		if err := json.Unmarshal([]byte(text), &got); err != nil {
			t.Fatal(err)
		}
		var usages []string
		for _, result := range got.Results {
			if slices.Contains(result.Signals, "symbol-usage") {
				usages = append(usages, result.FilePath)
			}
		}
		slices.Sort(usages)
		if got.Stats.IdentifierUsages != len(tc.want) || !slices.Equal(usages, tc.want) || strings.Contains(text, "dirty()") || strings.Contains(text, "moved()") {
			t.Errorf("%v: found %d usages in %v, want %v at selected commits", tc.args, got.Stats.IdentifierUsages, usages, tc.want)
		}
		if len(tc.want) == 1 && got.Stats.UsagePreselectionBackend != "git-tree-grep" {
			t.Error("ordinary committed lookup lost Git preselection")
		}
	}
}

func TestCheckoutPathReadsSelectedCallLines(t *testing.T) {
	repo := checkoutConsumers(t)
	for _, name := range []string{"pinned", "named"} {
		for _, head := range []bool{false, true} {
			args := []string{"path", "--from", name, "--to", "sharedValue", "--format", "json", "--submodules", "--nested-repo", "parts/first"}
			if head {
				args = append(args, "--head")
			}
			var got pathResponse
			if err := json.Unmarshal([]byte(runGraph(t, repo, args...)), &got); err != nil {
				t.Fatal(err)
			}
			if !got.Found || len(got.Steps) != 1 || got.Steps[0].Line != 3 {
				t.Errorf("%s head=%t: want selected call on line 3, got %+v", name, head, got.Steps)
			}
		}
	}
}

func TestCheckoutWorktreeUsesIndexGitlinks(t *testing.T) {
	repo, pin, _ := checkoutFixture(t)
	git(t, repo, "update-index", "--force-remove", "dep")
	git(t, repo, "update-index", "--add", "--cacheinfo", "160000,"+pin+",staged")
	// Explicit selection still reads the parent's committed pin, even if
	// the index removed it and the child working directory moved on.
	checkCheckoutSnapshot(t, runGraph(t, repo, "snapshot", "--worktree", "--submodules"), pin, "", true, false)
	git(t, repo, "update-index", "--add", "--cacheinfo", "120000,"+strings.TrimSpace(gitOutput(t, repo, "rev-parse", "HEAD:control.ts"))+",not-a-gitlink")
	for _, tc := range []struct {
		args []string
		want string
	}{
		{nil, "dep"},
		{[]string{"--worktree"}, "staged"},
		{[]string{"--worktree", "--nested-repo", "parts/first"}, "staged"},
	} {
		text := runGraph(t, repo, append([]string{"snapshot"}, tc.args...)...)
		var h sem.SnapshotHeader
		if err := json.NewDecoder(strings.NewReader(text)).Decode(&h); err != nil {
			t.Fatal(err)
		}
		var paths []string
		for _, c := range h.Checkouts {
			if c.Kind == "submodule" && c.Skipped == "disabled" {
				paths = append(paths, c.Path)
			}
		}
		if !reflect.DeepEqual(paths, []string{tc.want}) {
			t.Errorf("%v: disabled gitlinks %v, want %s", tc.args, paths, tc.want)
		}
	}
}

func TestCheckoutLinkedWorktreeModules(t *testing.T) {
	repo, pin, _ := checkoutFixture(t)
	linked := filepath.Join(t.TempDir(), "parent")
	git(t, repo, "worktree", "add", "-q", "--detach", linked, "HEAD")
	git(t, filepath.Join(repo, "dep"), "worktree", "add", "-q", "--detach", filepath.Join(linked, "dep"), pin)
	text := runGraph(t, linked, "snapshot", "--submodules")
	checkCheckoutSnapshot(t, text, pin, "", true, false)
	// A named checkout cannot borrow a module's private gitdir.
	marker, err := os.ReadFile(filepath.Join(linked, "dep", ".git"))
	if err != nil {
		t.Fatal(err)
	}
	write(t, linked, "alias/.git", string(marker))
	err = Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: linked, PluginDataDir: t.TempDir()}}, []string{"snapshot", "--nested-repo", "alias"})
	if err == nil || !strings.Contains(err.Error(), "not a safe local checkout") {
		t.Fatalf("named checkout accepted module metadata: %v", err)
	}
}

func TestCheckoutCommandSelection(t *testing.T) {
	repo := checkoutConsumers(t)
	write(t, repo, "dep/main.go", "package main\nfunc edited() {}\n")
	cache := t.TempDir()
	flags := []string{"--submodules", "--nested-repo", "parts/first"}
	for _, tc := range []struct {
		args []string
		want []string
	}{
		{[]string{"health", "--json", "--cache-dir", cache}, []string{"\"dep\"", "\"parts/first\"", "nested_repository"}},
		{[]string{"store", "--cache-dir", cache}, []string{"entry_digest", "\"dep\"", "\"parts/first\""}},
		{[]string{"file", "--head", "--format", "json", "dep/lib.ts"}, []string{"dep/lib.ts", "pinned", "control.ts"}},
		{[]string{"entry-points", "--head", "--format", "json"}, []string{"dep/main.go", "parts/first/main.go"}},
		{[]string{"symbols"}, []string{"dep/lib.ts", "parts/first/lib.ts", "pinned", "named"}},
		{[]string{"edges", "--to", "sharedValue"}, []string{"dep/lib.ts", "parts/first/lib.ts", "import_resolved"}},
	} {
		text := runGraph(t, repo, append(tc.args, flags...)...)
		if tc.args[0] == "entry-points" {
			if got := headDriftJSONPaths(t, text); !slices.Equal(got, []string{"dep/main.go"}) {
				t.Errorf("entry-point drift paths %v, want dep/main.go", got)
			}
		}
		for _, want := range tc.want {
			if !strings.Contains(text, want) {
				t.Errorf("%s missing %q: %s", tc.args[0], want, text)
			}
		}
	}
	var out bytes.Buffer
	opts := Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: cache}, Stdin: strings.NewReader("dep/lib.ts:3: Cannot find name 'pinned'.\n"), Stdout: &out}
	if err := Run(t.Context(), opts, append([]string{"explain", "--head", "--no-echo"}, flags...)); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(out.String(), "dep/lib.ts") || !strings.Contains(out.String(), "pinned") {
		t.Fatalf("explain lost selected child: %s", out.String())
	}
}

func TestCheckoutFlagBoundaries(t *testing.T) {
	repo, _, _ := checkoutFixture(t)
	git(t, repo, "config", "--local", "graph.submodules", "invalid")
	opts := Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()}}
	if err := Run(t.Context(), opts, []string{"def", "use"}); err == nil || !strings.Contains(err.Error(), "graph.submodules needs a boolean value") {
		t.Fatalf("invalid local setting: %v", err)
	}
	for _, args := range [][]string{{"--submodules"}, {"--nested-repo", "parts/first"}} {
		if _, err := parseRelationDiffFlags(args); err == nil || !strings.Contains(err.Error(), "relation-diff received unexpected argument") {
			t.Errorf("unexpected argument handling for %v: %v", args, err)
		}
	}
}

func commitCheckoutFile(t *testing.T, dir, path, content string) string {
	t.Helper()
	write(t, dir, path, content)
	git(t, dir, "add", "--", path)
	git(t, dir, "-c", "user.name=Graph Test", "-c", "user.email=graph@example.invalid", "commit", "-qm", "record "+path)
	return rev(t, dir, "HEAD")
}

func refuseCheckout(t *testing.T, root, reason string, args ...string) {
	t.Helper()
	var out bytes.Buffer
	opts := Options{Version: "test", Env: EntireEnv{RepoRoot: root, PluginDataDir: t.TempDir()}, Stdout: &out}
	err := Run(t.Context(), opts, args)
	if err == nil || !strings.Contains(err.Error(), reason) || out.Len() != 0 {
		t.Errorf("%v: want refusal containing %q before output, got %v (%d bytes)", args, reason, err, out.Len())
	}
}

// The parent owns staged entries even before they appear in its HEAD. A
// named checkout at a newer commit must not supply the parent's missing call.
func TestCheckoutStagedParentOverlap(t *testing.T) {
	t.Setenv("GIT_ALLOW_PROTOCOL", "")
	for _, kind := range []string{"gitlink", "file"} {
		t.Run(kind, func(t *testing.T) {
			repo := t.TempDir()
			git(t, repo, "init", "-q")
			commitCheckoutFile(t, repo, "app.ts", "import { newOnly } from './dep/lib'\nexport function caller() { return newOnly() }\n")
			dir := filepath.Join(repo, "dep")
			const parent = "export function parentOnly() { return 0 }\n"
			if kind == "file" {
				write(t, dir, "lib.ts", parent)
				git(t, repo, "add", "dep/lib.ts")
			}
			git(t, repo, "init", "-q", dir)
			commitCheckoutFile(t, dir, "lib.ts", "export function oldOnly() {}\n")
			if kind == "gitlink" {
				git(t, repo, "add", "dep")
			}
			newer := commitCheckoutFile(t, dir, "lib.ts", "export function newOnly() {}\n")
			if kind == "file" {
				write(t, dir, "lib.ts", parent)
			}
			plain := runGraph(t, repo, "snapshot", "--worktree")
			if kind == "file" && !strings.Contains(plain, ":function:parentOnly") {
				t.Fatal("ordinary worktree lost the parent definition")
			}
			if kind == "gitlink" {
				var h sem.SnapshotHeader
				if err := json.NewDecoder(strings.NewReader(plain)).Decode(&h); err != nil {
					t.Fatal(err)
				}
				if !slices.Equal(h.Checkouts, []sem.Checkout{{Path: "dep", Kind: "submodule", Skipped: "disabled"}}) {
					t.Fatalf("unexpected staged gitlink disposition: %+v", h.Checkouts)
				}
			}
			const overlap = "overlaps a tracked"
			refuseCheckout(t, repo, overlap, "snapshot", "--worktree", "--nested-repo", "dep")
			refuseCheckout(t, repo, overlap, "impact", "--symbol", "newOnly", "--submodules", "--nested-repo", "dep")
			git(t, repo, "config", "--local", "graph.nestedRepo", "dep")
			refuseCheckout(t, repo, overlap, "snapshot", "--worktree")
			refuseCheckout(t, repo, overlap, "neighbors", "--symbol", "newOnly", "--direction", "in")
			// A committed parent view still sees no tracked dep.
			head := runGraph(t, repo, "snapshot")
			if !strings.Contains(head, newer) || !strings.Contains(head, ":function:newOnly") {
				t.Fatal("staged path changed the committed selection")
			}
		})
	}
}

func TestCheckoutIndexOwnership(t *testing.T) {
	t.Setenv("GIT_ALLOW_PROTOCOL", "")
	root := t.TempDir()
	git(t, root, "init", "-q")
	commitCheckoutFile(t, root, "main.ts", "export function rootFunction() {}\n")
	git(t, root, "init", "-q", "sdk/lib")
	child := commitCheckoutFile(t, filepath.Join(root, "sdk/lib"), "lib.ts", "export function target() {}\n")
	write(t, root, "sdk/lib2/local.ts", "export function local() {}\n")
	git(t, root, "add", "sdk/lib2/local.ts")
	args := []string{"snapshot", "--worktree", "--nested-repo", "sdk/lib"}
	if data := runGraph(t, root, args...); !strings.Contains(data, ":function:target") || !strings.Contains(data, ":function:local") {
		t.Fatal("a sibling with a shared prefix changed the selection")
	}
	// A folded ancestor occupies the named path, even if the worktree
	// still has the child directory. Do not fall back on an unreadable index.
	git(t, root, "update-index", "--add", "--cacheinfo", "160000,"+child+",SDK")
	refuseCheckout(t, root, "overlaps a tracked", args...)
	write(t, root, ".git/index", "broken index\n")
	refuseCheckout(t, root, "list Git index paths", args...)
}

// An outer Git repository is optional for a worktree assembled from
// independent clones. Only the selected child commits supply their sources.
func TestCheckoutNamedWorkspace(t *testing.T) {
	t.Setenv("GIT_ALLOW_PROTOCOL", "")
	for _, layout := range []string{"ordinary", "separate"} {
		t.Run(layout, func(t *testing.T) {
			root := t.TempDir()
			child := func(name, path, src string) string {
				t.Helper()
				dir := filepath.Join(root, name)
				args := []string{"init", "-q"}
				if layout == "separate" {
					args = append(args, "--separate-git-dir", filepath.Join(root, name+"-storage"))
				}
				git(t, root, append(args, dir)...)
				return commitCheckoutFile(t, dir, path, src)
			}
			consumer := child("consumer", "app.ts", "import { answer } from '../library/lib'\nexport function caller() { return answer() }\n")
			library := child("library", "lib.ts", "export function answer() { return 42 }\n")
			write(t, root, "library/lib.ts", "export function dirtyLibrary() {}\n")
			write(t, root, "parent.ts", "export function parentControl() {}\n")
			header := func(data string) sem.SnapshotHeader {
				t.Helper()
				var h sem.SnapshotHeader
				if err := json.NewDecoder(strings.NewReader(data)).Decode(&h); err != nil {
					t.Fatal(err)
				}
				return h
			}
			ordinary := runGraph(t, root, "snapshot", "--worktree")
			if !strings.Contains(ordinary, ":function:dirtyLibrary") || len(header(ordinary).Checkouts) != 0 {
				t.Fatal("ordinary filesystem fallback changed")
			}
			flags := []string{"--nested-repo", "library", "--nested-repo", "consumer"}
			data := runGraph(t, root, append([]string{"snapshot", "--worktree"}, flags...)...)
			h := header(data)
			want := []sem.Checkout{
				{Path: "consumer", Kind: "nested_repository", Commit: consumer},
				{Path: "library", Kind: "nested_repository", Commit: library},
			}
			if h.Commit != "" || h.Tree != "" || !slices.Equal(h.Checkouts, want) {
				t.Fatalf("unexpected parent %q/%q or child commits %+v", h.Commit, h.Tree, h.Checkouts)
			}
			if !strings.Contains(data, ":function:parentControl") || !strings.Contains(data, ":library/lib.ts:function:answer") || strings.Contains(data, "dirtyLibrary") {
				t.Fatal("workspace source set does not match the selected commits")
			}
			query := runGraph(t, root, append([]string{"query", "--query", "answer", "--format", "json"}, flags...)...)
			if !strings.Contains(query, "return 42") || strings.Contains(query, "dirtyLibrary") {
				t.Fatal("query did not read the selected library commit")
			}
			var neighbors neighborResponse
			text := runGraph(t, root, append([]string{"neighbors", "--symbol", "answer", "--direction", "in", "--format", "json"}, flags...)...)
			if err := json.Unmarshal([]byte(text), &neighbors); err != nil {
				t.Fatal(err)
			}
			if len(neighbors.Matches) != 1 || neighbors.Matches[0].Symbol.FilePath != "library/lib.ts" || len(neighbors.Matches[0].Incoming) != 1 {
				t.Fatal("missing cross-checkout incoming call")
			}
			edge := neighbors.Matches[0].Incoming[0]
			if edge.Resolution != "import_resolved" || edge.Endpoint.Name != "caller" || edge.CallSite == nil ||
				edge.CallSite.FilePath != "consumer/app.ts" || edge.CallSite.Line != 2 {
				t.Fatalf("unexpected incoming call: %+v", edge)
			}
			var impact impactResponse
			text = runGraph(t, root, append([]string{"impact", "--symbol", "answer", "--format", "json"}, flags...)...)
			if err := json.Unmarshal([]byte(text), &impact); err != nil {
				t.Fatal(err)
			}
			if impact.Focus == nil || impact.Focus.ID != neighbors.Matches[0].Symbol.ID || len(impact.Callers.Entries) != 1 ||
				impact.Callers.Entries[0].Endpoint.ID != edge.Endpoint.ID || !reflect.DeepEqual(impact.Callers.Entries[0].CallSite, edge.CallSite) {
				t.Fatal("impact disagrees with the selected incoming call")
			}
			refuseCheckout(t, root, "worktree view", "snapshot", "--nested-repo", "consumer")
			one := runGraph(t, root, "snapshot", "--worktree", "--nested-repo", "consumer")
			if strings.Contains(one, "library/lib.ts") || strings.Contains(one, "dirtyLibrary") || !strings.Contains(one, ":consumer/app.ts:function:caller") {
				t.Fatal("consumer-only workspace has the wrong source files")
			}
			if got := header(one).Checkouts; !slices.Equal(got, []sem.Checkout{
				want[0],
				{Path: "library", Kind: "nested_repository", Skipped: "disabled"},
			}) {
				t.Errorf("consumer-only checkouts: %+v", got)
			}
			other := runGraph(t, root, "snapshot", "--worktree", "--nested-repo", "library")
			if got := header(other).Checkouts; !slices.Equal(got, []sem.Checkout{
				{Path: "consumer", Kind: "nested_repository", Skipped: "disabled"},
				want[1],
			}) || strings.Contains(other, "consumer/app.ts") || !strings.Contains(other, ":library/lib.ts:function:answer") {
				t.Errorf("library-only checkout selection: %+v", got)
			}
			// The pointer sweep also visits ignored subtrees for metadata.
			// That must not publish an ignored clone as a skipped checkout.
			write(t, root, ".graphignore", "library/\n")
			ignored := runGraph(t, root, "snapshot", "--worktree", "--nested-repo", "consumer")
			if got := header(ignored).Checkouts; !slices.Equal(got, want[:1]) {
				t.Errorf("ignored clone disclosed: %+v", got)
			}
			// A policy deeper in the ignored tree can keep the walk open
			// for individual files without making the clone root visible.
			write(t, root, "library/sub/.graphignore", "unrelated.ts\n")
			deeper := runGraph(t, root, "snapshot", "--worktree", "--nested-repo", "consumer")
			if got := header(deeper).Checkouts; !slices.Equal(got, want[:1]) || strings.Contains(deeper, "library/lib.ts") {
				t.Errorf("ignored clone disclosed under nested policy: %+v", got)
			}
			if _, err := os.Lstat(filepath.Join(root, ".git")); !os.IsNotExist(err) {
				t.Fatal("workspace acquired parent metadata")
			}
		})
	}
}

func TestCheckoutWorkspaceAncestorPolicy(t *testing.T) {
	t.Setenv("GIT_ALLOW_PROTOCOL", "")
	root := t.TempDir()
	const name = "parts/first"
	dir := filepath.Join(root, name)
	git(t, root, "init", "-q", dir)
	write(t, root, "parent.ts", "export function parentControl() {}\n")
	write(t, dir, "lib.ts", "export function allowed() {}\n")
	write(t, dir, "other.ts", "export function sibling() {}\n")
	write(t, dir, "private.ts", "export function hidden() {}\n")
	git(t, dir, "add", "lib.ts", "other.ts", "private.ts")
	commit := commitCheckoutFile(t, dir, ".graphignore", "private.ts\n")
	// The parent walk must stop at the boundary. Only the committed child
	// policy decides which files the child contributes.
	write(t, dir, ".graphignore", "lib.ts\n")
	selected := []sem.Checkout{{Path: name, Kind: "nested_repository", Commit: commit}}
	for _, tc := range []struct {
		name, rule, include string
		lib, other          bool
	}{
		{"visible", "", "", true, true},
		{"excluded", "first/\n", "", false, false},
		{"negation", "first/\n!first/lib.ts\n", "", false, false},
		{"one-file", "first/other.ts\n", "", true, false},
		{"other-file", "first/lib.ts\n", "", false, true},
		{"reopen", "first/\n", "parts/first/lib.ts\n", true, false},
		{"no-match", "first/\n", "parts/first/missing.ts\n", false, false},
		{"child-excluded", "first/\n", "parts/first/private.ts\n", false, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			write(t, root, "parts/.graphignore", tc.rule)
			args := []string{"snapshot", "--worktree", "--nested-repo", name}
			if tc.include != "" {
				write(t, root, "include", tc.include)
				args = append(args, "--include-file", "include")
			}
			data := runGraph(t, root, args...)
			var h sem.SnapshotHeader
			if err := json.NewDecoder(strings.NewReader(data)).Decode(&h); err != nil {
				t.Fatal(err)
			}
			var want []sem.Checkout
			if tc.lib || tc.other {
				want = selected
			}
			if !slices.Equal(h.Checkouts, want) {
				t.Errorf("checkouts %v, want %v", h.Checkouts, want)
			}
			for file, present := range map[string]bool{
				"parent.ts":          true,
				name + "/lib.ts":     tc.lib,
				name + "/other.ts":   tc.other,
				name + "/private.ts": false,
			} {
				if strings.Contains(data, "\"path\":\""+file+"\"") != present {
					t.Errorf("want %s present=%t", file, present)
				}
			}
		})
	}
}

func TestCheckoutWorkspaceBoundaries(t *testing.T) {
	t.Setenv("GIT_ALLOW_PROTOCOL", "")
	root := t.TempDir()
	outside := t.TempDir()
	git(t, outside, "init", "-q")
	commitCheckoutFile(t, outside, "blocked.ts", "export function blocked() {}\n")
	write(t, root, "redirect/.git", "gitdir: "+filepath.ToSlash(filepath.Join(outside, ".git"))+"\n")
	refuseCheckout(t, root, "not a safe local checkout", "snapshot", "--worktree", "--nested-repo", "redirect")
	refuseCheckout(t, root, "Git worktree root", "snapshot", "--worktree", "--submodules", "--nested-repo", "redirect")
	git(t, root, "init", "-q", "other")
	commitCheckoutFile(t, filepath.Join(root, "other"), "other.ts", "export function other() {}\n")
	write(t, root, "alias/.git", "gitdir: ../other/.git\n")
	refuseCheckout(t, root, "not a safe local checkout", "snapshot", "--worktree", "--nested-repo", "alias")
	// A subdirectory of an existing worktree is not an independent workspace.
	git(t, outside, "init", "-q", "inner/child")
	commitCheckoutFile(t, filepath.Join(outside, "inner/child"), "lib.ts", "export function inChild() {}\n")
	refuseCheckout(t, filepath.Join(outside, "inner"), "Git worktree root", "snapshot", "--worktree", "--nested-repo", "child")
}
