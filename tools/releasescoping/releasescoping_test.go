// Package releasescoping proves with real release builds that an identity
// revision bump invalidates only what it covers (trail #3653). Unlike the
// cache tests in internal/sem, nothing here pins the engine digest or sets
// revisions in process: each build is compiled from a copy of this checkout
// whose revision files differ, and runs as a user's release would, with the
// companion it bundles.
package releasescoping

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"maps"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"testing"
)

const (
	enableVariable = "ENTIRE_GRAPH_RELEASE_SCOPING"
	dirVariable    = "ENTIRE_GRAPH_RELEASE_SCOPING_DIR"
	releaseVersion = "v9.0.0"
	revisionMoved  = "language identity revision changed"
	noPack         = "no compatible extraction cache"
)

// build is one engine and host build. Each variant's revision files are
// those of the checkout with the listed revisions raised by one, so two
// consecutive variants differ in exactly one revision file.
type build struct {
	name    string
	bumps   []string // revision files under internal/identity/revisions
	version string
}

type indexRun struct {
	Hit      bool `json:"index_cache_hit"`
	Reused   int  `json:"files_reused"`
	NotReuse []struct {
		Path   string `json:"path"`
		Reason string `json:"reason"`
	} `json:"files_not_reused"`
}

func (r indexRun) misses() map[string]string {
	result := map[string]string{}
	for _, miss := range r.NotReuse {
		result[miss.Path] = miss.Reason
	}
	return result
}

var (
	goOnlyFiles = map[string]string{
		"app.go":    "package app\n\nfunc Alpha() int { return Beta() }\n\nfunc Beta() int { return 1 }\n",
		"README.md": "# Notes\n\nA Go repository.\n",
	}
	mixedFiles = map[string]string{
		"app.go":            "package app\n\nfunc Alpha() int { return Beta() }\n\nfunc Beta() int { return 1 }\n",
		"app.py":            "def greet():\n    return 1\n\n\ndef run():\n    return greet()\n",
		"util.ts":           "export function total(values: number[]): number {\n  return values.reduce((a, b) => a + b, 0);\n}\n",
		"App.vue":           "<template>\n  <p>{{ count }}</p>\n</template>\n\n<script setup lang=\"ts\">\nconst count: number = 1;\nfunction bump(): number {\n  return count + 1;\n}\n</script>\n",
		"Views/Home.cshtml": "@{\n    var title = \"Home\";\n}\n<h1>@title</h1>\n@functions {\n    public string Greet() { return \"hi\"; }\n}\n",
		"README.md":         "# Notes\n\nA mixed repository.\n",
	}
)

// TestReleaseBuildsInvalidateOnlyWhatARevisionCovers builds the engine as a
// release four times from copies of this checkout: as it is, with Python
// bumped, then also TypeScript, then also core. On one cache directory:
// a repository without the bumped language keeps its snapshot; in a mixed
// repository only that language's files, and the files whose extractor
// embeds it (a component's script), are extracted again; a core bump
// extracts everything again. A development build of the same source shares
// nothing with the release, because it keys on its binary.
func TestReleaseBuildsInvalidateOnlyWhatARevisionCovers(t *testing.T) {
	if os.Getenv(enableVariable) != "1" {
		t.Skipf("builds the Rust engine four times as a release, which takes tens of minutes; set %s=1 (mise run test:release-scoping)", enableVariable)
	}
	if runtime.GOOS == "windows" {
		t.Skip("the release build here is the Unix one; the keys do not depend on the platform")
	}
	for _, tool := range []string{"cargo", "python3", "go", "git"} {
		if _, err := exec.LookPath(tool); err != nil {
			t.Skipf("building the companion needs %s: %v", tool, err)
		}
	}
	root := strings.TrimSpace(run(t, "", nil, "git", "rev-parse", "--show-toplevel"))
	work := os.Getenv(dirVariable)
	if work == "" {
		work = t.TempDir()
	}
	work, err := filepath.Abs(work)
	if err != nil {
		t.Fatal(err)
	}
	target := filepath.Join(work, "cargo-target")

	builds := []build{
		{"base", nil, releaseVersion},
		{"python", []string{"languages/python"}, releaseVersion},
		{"typescript", []string{"languages/python", "languages/typescript"}, releaseVersion},
		{"core", []string{"languages/python", "languages/typescript", "core"}, releaseVersion},
	}
	// Snapshot the checkout once, so every variant builds the same source
	// even if the working tree changes during the builds.
	source := filepath.Join(work, "source")
	_ = os.RemoveAll(source)
	copyCheckout(t, root, source)
	hosts := map[string]string{}
	for _, b := range builds {
		hosts[b.name] = buildRelease(t, source, work, target, b)
	}
	// The same source as "python", stamped as a development build. It needs
	// no second engine build: the host bundles the staged companion again.
	hosts["python-dev"] = buildHost(t, filepath.Join(work, "python", "src"), filepath.Join(work, "python", "stage"), filepath.Join(work, "python-dev"), "dev")

	cacheDir := filepath.Join(work, "cache")
	_ = os.RemoveAll(cacheDir)
	goOnly := testRepo(t, filepath.Join(work, "repos", "go-only"), goOnlyFiles)
	mixed := testRepo(t, filepath.Join(work, "repos", "mixed"), mixedFiles)
	index := func(host, repo string) indexRun {
		t.Helper()
		out := run(t, "", releaseEnv(), hosts[host], "index", "--repo", repo, "--head", "--profile", "full", "--cache-dir", cacheDir, "--format", "json")
		var result indexRun
		if err := json.Unmarshal([]byte(out), &result); err != nil {
			t.Fatalf("%s index %s: %v\n%s", host, repo, err, out)
		}
		t.Logf("%-10s %-8s hit=%-5v reused=%d not_reused=%v", host, filepath.Base(repo), result.Hit, result.Reused, result.misses())
		return result
	}
	expect := func(host, repo string, files map[string]string, hit bool, misses map[string]string) {
		t.Helper()
		got := index(host, repo)
		if got.Hit != hit {
			t.Fatalf("%s on %s: hit=%v, want %v", host, filepath.Base(repo), got.Hit, hit)
		}
		if hit {
			return
		}
		if !maps.Equal(got.misses(), misses) || got.Reused != len(files)-len(misses) {
			t.Fatalf("%s on %s: reused=%d not reused %v, want %d reused and not reused %v", host, filepath.Base(repo), got.Reused, got.misses(), len(files)-len(misses), misses)
		}
		// Control: the build finds what it just wrote.
		if again := index(host, repo); !again.Hit {
			t.Fatalf("control: %s missed its own snapshot of %s", host, filepath.Base(repo))
		}
	}
	every := func(files map[string]string, reason string) map[string]string {
		result := map[string]string{}
		for path := range files {
			result[path] = reason
		}
		return result
	}

	for _, b := range builds {
		t.Logf("%-10s %s", b.name, strings.TrimSpace(run(t, "", releaseEnv(), hosts[b.name], "version", "--json")))
	}
	expect("base", goOnly, goOnlyFiles, false, every(goOnlyFiles, noPack))
	expect("base", mixed, mixedFiles, false, every(mixedFiles, noPack))

	// Python bumped: the Go repository keeps its snapshot; in the mixed one
	// only app.py is extracted again.
	expect("python", goOnly, goOnlyFiles, true, nil)
	expect("python", mixed, mixedFiles, false, map[string]string{"app.py": revisionMoved})

	// TypeScript bumped too: util.ts and the component whose script the
	// TypeScript extractor reads; the Razor view and the rest are reused.
	expect("typescript", goOnly, goOnlyFiles, true, nil)
	expect("typescript", mixed, mixedFiles, false, map[string]string{"util.ts": revisionMoved, "App.vue": revisionMoved})

	// A development build of the "python" source keys on its binary, so it
	// shares nothing with any release, though its revisions match "python".
	expect("python-dev", goOnly, goOnlyFiles, false, every(goOnlyFiles, noPack))

	// Core bumped: every cache of every repository is discarded.
	expect("core", goOnly, goOnlyFiles, false, every(goOnlyFiles, noPack))
	expect("core", mixed, mixedFiles, false, every(mixedFiles, noPack))
}

// buildRelease copies the source snapshot, raises the build's revisions and
// builds the release host with its bundled companion. It returns the host's
// path.
func buildRelease(t *testing.T, source, work, target string, b build) string {
	t.Helper()
	dir := filepath.Join(work, b.name)
	src := filepath.Join(dir, "src")
	_ = os.RemoveAll(src)
	copyTree(t, source, src)
	for _, name := range b.bumps {
		bumpRevision(t, filepath.Join(src, "internal", "identity", "revisions", filepath.FromSlash(name)))
	}
	stage := filepath.Join(dir, "stage")
	_ = os.RemoveAll(stage)
	env := append(os.Environ(), "CARGO_TARGET_DIR="+target)
	t.Logf("building the %s engine", b.name)
	run(t, src, env, "python3", "scripts/graph-core.py", "stage", stage)
	return buildHost(t, src, stage, dir, b.version)
}

// buildHost builds a release host (as scripts/release.sh does) bundling the
// staged companion, and places that companion beside it.
func buildHost(t *testing.T, src, stage, dir, version string) string {
	t.Helper()
	bin := filepath.Join(dir, "bin")
	_ = os.RemoveAll(bin)
	if err := os.MkdirAll(bin, 0o755); err != nil {
		t.Fatal(err)
	}
	host := filepath.Join(bin, "entire-graph")
	run(t, src, nil, "go", "build", "-trimpath", "-tags", "graph_release", "-overlay", filepath.Join(stage, "overlay.json"),
		"-ldflags", "-X main.version="+version, "-o", host, "./cmd/entire-graph")
	copyFile(t, filepath.Join(stage, "standalone-graph"), filepath.Join(bin, "standalone-graph"), 0o755)
	return host
}

// copyCheckout copies the files Git tracks or would track (so uncommitted
// edits are built), as they are in the working tree.
func copyCheckout(t *testing.T, root, dest string) {
	t.Helper()
	list := run(t, root, nil, "git", "ls-files", "-z", "--cached", "--others", "--exclude-standard")
	for _, rel := range strings.Split(list, "\x00") {
		if rel == "" {
			continue
		}
		from, to := filepath.Join(root, rel), filepath.Join(dest, rel)
		info, err := os.Lstat(from)
		if os.IsNotExist(err) {
			continue // deleted in the working tree
		}
		if err != nil {
			t.Fatal(err)
		}
		if err := os.MkdirAll(filepath.Dir(to), 0o755); err != nil {
			t.Fatal(err)
		}
		switch {
		case info.Mode()&os.ModeSymlink != 0:
			link, err := os.Readlink(from)
			if err != nil {
				t.Fatal(err)
			}
			if err := os.Symlink(link, to); err != nil {
				t.Fatal(err)
			}
		case info.Mode().IsRegular():
			copyFile(t, from, to, info.Mode().Perm())
		}
	}
}

// copyTree copies a directory of regular files and symbolic links.
func copyTree(t *testing.T, from, to string) {
	t.Helper()
	err := filepath.WalkDir(from, func(path string, entry os.DirEntry, err error) error {
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(from, path)
		if err != nil {
			return err
		}
		dest := filepath.Join(to, rel)
		info, err := entry.Info()
		if err != nil {
			return err
		}
		switch {
		case entry.IsDir():
			return os.MkdirAll(dest, 0o755)
		case info.Mode()&os.ModeSymlink != 0:
			link, err := os.Readlink(path)
			if err != nil {
				return err
			}
			return os.Symlink(link, dest)
		case info.Mode().IsRegular():
			copyFile(t, path, dest, info.Mode().Perm())
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
}

func copyFile(t *testing.T, from, to string, mode os.FileMode) {
	t.Helper()
	in, err := os.Open(from)
	if err != nil {
		t.Fatal(err)
	}
	defer in.Close()
	out, err := os.OpenFile(to, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, mode)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := io.Copy(out, in); err != nil {
		t.Fatal(err)
	}
	if err := out.Close(); err != nil {
		t.Fatal(err)
	}
}

// bumpRevision raises the revision line of one revision file by one.
func bumpRevision(t *testing.T, path string) {
	t.Helper()
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	lines := strings.Split(string(data), "\n")
	found := false
	for i, line := range lines {
		key, value, ok := strings.Cut(line, ":")
		if !ok || strings.TrimSpace(key) != "revision" {
			continue
		}
		n, err := strconv.Atoi(strings.TrimSpace(value))
		if err != nil {
			t.Fatalf("%s: %v", path, err)
		}
		lines[i] = fmt.Sprintf("revision: %d", n+1)
		found = true
		break
	}
	if !found {
		t.Fatalf("%s has no revision line", path)
	}
	if err := os.WriteFile(path, []byte(strings.Join(lines, "\n")), 0o644); err != nil {
		t.Fatal(err)
	}
}

func testRepo(t *testing.T, dir string, files map[string]string) string {
	t.Helper()
	_ = os.RemoveAll(dir)
	for _, path := range slices.Sorted(maps.Keys(files)) {
		full := filepath.Join(dir, filepath.FromSlash(path))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(files[path]), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	env := append(releaseEnv(), "GIT_AUTHOR_NAME=Entire Graph Test", "GIT_AUTHOR_EMAIL=graph@example.com",
		"GIT_COMMITTER_NAME=Entire Graph Test", "GIT_COMMITTER_EMAIL=graph@example.com")
	run(t, dir, env, "git", "init", "-q")
	run(t, dir, env, "git", "add", ".")
	run(t, dir, env, "git", "commit", "-q", "-m", "initial")
	return dir
}

// releaseEnv is the environment of a user running a release: no engine
// selection or companion override, so the host runs the companion it bundles.
func releaseEnv() []string {
	var env []string
	for _, entry := range os.Environ() {
		name, _, _ := strings.Cut(entry, "=")
		if strings.HasPrefix(name, "ENTIRE_GRAPH_") && name != enableVariable && name != dirVariable {
			continue
		}
		env = append(env, entry)
	}
	return env
}

func run(t *testing.T, dir string, env []string, name string, args ...string) string {
	t.Helper()
	cmd := exec.Command(name, args...)
	cmd.Dir = dir
	if env != nil {
		cmd.Env = env
	}
	var stdout, stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	if err := cmd.Run(); err != nil {
		t.Fatalf("%s %s: %v\n%s", name, strings.Join(args, " "), err, stderr.String())
	}
	return stdout.String()
}
