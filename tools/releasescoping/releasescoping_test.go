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
	"flag"
	"fmt"
	"io"
	"maps"
	"os"
	"os/exec"
	"path"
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
	// pythonVariable names the interpreter that reads the workflows. It needs
	// PyYAML; the default is python3.
	pythonVariable = "ENTIRE_GRAPH_RELEASE_SCOPING_PYTHON"
	revisionMoved  = "language identity revision changed"
	noPack         = "no compatible extraction cache"
)

// build is one release build. Its revision files are those of the checkout
// with the listed revisions raised by one, so two consecutive variants differ
// in exactly one revision file. Its host is stamped with the version the
// release workflow stamps for a push of tag.
type build struct {
	name  string
	bumps []string // revision files under internal/identity/revisions
	tag   string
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

// Only CI selects a phase. Keep the default local invocation end to end.
var phase = flag.String("scoping", "all", "all, a release variant to build, or verify")

var variants = []build{
	{"base", nil, "v9.0.0"},
	{"python", []string{"languages/python"}, "v9.0.1"},
	{"typescript", []string{"languages/python", "languages/typescript"}, "v9.0.1"},
	{"core", []string{"languages/python", "languages/typescript", "core"}, "v9.0.1"},
}

// TestReleaseBuildsInvalidateOnlyWhatARevisionCovers builds the engine as a
// release four times from copies of this checkout, each through
// scripts/release.sh and stamped with the version the release workflow
// stamps: as it is (tag v9.0.0), with Python bumped and the next patch
// version (v9.0.1), then also TypeScript, then also core. On one cache
// directory: a repository without the bumped language keeps every file's
// extraction across the upgrade; in a mixed repository only that language's
// files, and the files whose extractor embeds it (a component's script), are
// extracted again; a core bump extracts everything again. A nightly of the
// same source as a release, tagged as the nightly workflow tags it, and a
// build of the same source stamped as the workflow stamps a branch build
// share nothing with any release, because each keys on its binary.
func TestReleaseBuildsInvalidateOnlyWhatARevisionCovers(t *testing.T) {
	if *phase != "all" && (os.Getenv(enableVariable) != "1" || runtime.GOOS != "linux") {
		t.Fatal("split release scoping requires the enabled Linux job")
	}
	if os.Getenv(enableVariable) != "1" {
		t.Skipf("builds the Rust engine four times as a release, which takes tens of minutes; set %s=1 (mise run test:release-scoping)", enableVariable)
	}
	if runtime.GOOS == "windows" {
		t.Skip("the release build here is the Unix one; the keys do not depend on the platform")
	}
	work := os.Getenv(dirVariable)
	if work == "" {
		work = t.TempDir()
	}
	work, err := filepath.Abs(work)
	if err != nil {
		t.Fatal(err)
	}
	switch *phase {
	case "verify":
		hosts, err := downloadedHosts(work)
		if err != nil {
			t.Fatal(err)
		}
		checkCache(t, work, hosts)
	case "all":
		checkCache(t, work, buildHosts(t, work, *phase))
	default:
		hosts := buildHosts(t, work, *phase)
		for name, host := range hosts {
			dir := filepath.Join(work, "bundle", name)
			if err := os.MkdirAll(dir, 0o755); err != nil {
				t.Fatal(err)
			}
			for _, file := range []string{"entire-graph", "standalone-graph"} {
				if err := os.Rename(filepath.Join(filepath.Dir(host), file), filepath.Join(dir, file)); err != nil {
					t.Fatal(err)
				}
			}
		}
	}
}

func buildHosts(t *testing.T, work, selected string) map[string]string {
	t.Helper()
	for _, tool := range []string{"cargo", "python3", "go", "git", "bash", "tar"} {
		if _, err := exec.LookPath(tool); err != nil {
			if selected != "all" {
				t.Fatalf("building the companion needs %s: %v", tool, err)
			}
			t.Skipf("building the companion needs %s: %v", tool, err)
		}
	}
	root := strings.TrimSpace(run(t, "", nil, "git", "rev-parse", "--show-toplevel"))
	target := filepath.Join(work, "cargo-target")

	// Snapshot the checkout once, so every variant builds the same source
	// even if the working tree changes during the builds.
	source := filepath.Join(work, "source")
	_ = os.RemoveAll(source)
	copyCheckout(t, root, source)

	workflow := readReleaseWorkflow(t, source)
	hosts := map[string]string{}
	for _, b := range variants {
		if selected != "all" && selected != b.name {
			continue
		}
		hosts[b.name] = buildRelease(t, source, work, target, b.name, b.bumps, workflow.tag(t, b.tag))
		// Restamp immediately, in the same source and Cargo target. A
		// separate worker would compile another, potentially different engine.
		switch b.name {
		case "python":
			hosts["python-ci"] = restamp(t, work, target, hosts, b.name, "python-ci", workflow.branch(t, "main"))
		case "typescript":
			nightly := nightlyTag(t, source, filepath.Join(work, "tags"), b.tag)
			hosts["typescript-nightly"] = restamp(t, work, target, hosts, b.name, "typescript-nightly", workflow.tag(t, nightly))
		}
	}
	if len(hosts) == 0 {
		t.Fatalf("unknown release variant %q", selected)
	}
	return hosts
}

// Artifacts lose executable modes. Require the full set of real archive
// members before any index can install a missing companion from its host.
func downloadedHosts(work string) (map[string]string, error) {
	hosts := map[string]string{}
	for _, name := range []string{"base", "python", "python-ci", "typescript", "typescript-nightly", "core"} {
		variant, _, _ := strings.Cut(name, "-")
		dir := filepath.Join(work, "scope-"+variant, name)
		for _, file := range []string{"entire-graph", "standalone-graph"} {
			path := filepath.Join(dir, file)
			info, err := os.Lstat(path)
			if err != nil {
				return nil, err
			}
			if !info.Mode().IsRegular() || info.Size() == 0 {
				return nil, fmt.Errorf("invalid release executable %s", path)
			}
			if err := os.Chmod(path, 0o700); err != nil {
				return nil, err
			}
		}
		hosts[name] = filepath.Join(dir, "entire-graph")
	}
	return hosts, nil
}

// The downloaded files start without execute permission. Exercise only the
// layout and mode restoration here, never launch the inert archive members.
func TestDownloadedReleasePairs(t *testing.T) {
	work := t.TempDir()
	want := map[string]string{}
	for variant, names := range map[string][]string{
		"base":       {"base"},
		"python":     {"python", "python-ci"},
		"typescript": {"typescript", "typescript-nightly"},
		"core":       {"core"},
	} {
		for _, name := range names {
			dir := filepath.Join(work, "scope-"+variant, name)
			if err := os.MkdirAll(dir, 0o755); err != nil {
				t.Fatal(err)
			}
			want[name] = filepath.Join(dir, "entire-graph")
			for _, file := range []string{"entire-graph", "standalone-graph"} {
				if err := os.WriteFile(filepath.Join(dir, file), []byte(name), 0o600); err != nil {
					t.Fatal(err)
				}
			}
		}
	}
	got, err := downloadedHosts(work)
	if err != nil || !maps.Equal(got, want) {
		t.Fatalf("downloaded hosts %v, want %v, error %v", got, want, err)
	}
	// A pattern download can succeed with fewer artifacts than requested.
	// Even if the remaining uploads are valid, require every worker.
	for _, variant := range variants {
		dir := filepath.Join(work, "scope-"+variant.name)
		if err := os.Rename(dir, dir+".absent"); err != nil {
			t.Fatal(err)
		}
		if _, err := downloadedHosts(work); !os.IsNotExist(err) {
			t.Fatalf("missing %s upload: got %v", variant.name, err)
		}
		if err := os.Rename(dir+".absent", dir); err != nil {
			t.Fatal(err)
		}
	}
	sibling := filepath.Join(filepath.Dir(got["typescript-nightly"]), "standalone-graph")
	if runtime.GOOS != "windows" {
		for _, file := range []string{got["python-ci"], sibling} {
			if info, err := os.Stat(file); err != nil || info.Mode().Perm() != 0o700 {
				t.Fatalf("expected executable %s: %v", file, err)
			}
		}
	}
	if err := os.Truncate(sibling, 0); err != nil {
		t.Fatal(err)
	}
	if _, err := downloadedHosts(work); err == nil {
		t.Fatal("accepted empty nightly companion")
	}
	if err := os.Remove(sibling); err != nil {
		t.Fatal(err)
	}
	if _, err := downloadedHosts(work); !os.IsNotExist(err) {
		t.Fatalf("expected missing nightly companion, got %v", err)
	}
}

// Both paths use one fresh cache and the same ordered assertions.
func checkCache(t *testing.T, work string, hosts map[string]string) {
	t.Helper()
	cacheDir := filepath.Join(work, "cache")
	if err := os.RemoveAll(cacheDir); err != nil {
		t.Fatal(err)
	}
	goOnly := testRepo(t, filepath.Join(work, "repos", "go-only"), goOnlyFiles)
	mixed := testRepo(t, filepath.Join(work, "repos", "mixed"), mixedFiles)
	index := func(host, repo string) indexRun {
		t.Helper()
		out := run(t, "", releaseEnv(), hosts[host], "index", "--repo", repo, "--head", "--profile", "full", "--cache-dir", cacheDir, "--format", "json")
		var result indexRun
		if err := json.Unmarshal([]byte(out), &result); err != nil {
			t.Fatalf("%s index %s: %v\n%s", host, repo, err, out)
		}
		t.Logf("%-18s %-8s hit=%-5v reused=%d not_reused=%v", host, filepath.Base(repo), result.Hit, result.Reused, result.misses())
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

	// Check the identities embedded in the actual hosts after transfer.
	// Each bump changes the identity. Restamping the same source must not.
	revisions := map[string]string{}
	for _, name := range slices.Sorted(maps.Keys(hosts)) {
		out := strings.TrimSpace(run(t, "", releaseEnv(), hosts[name], "version", "--json"))
		t.Logf("%-18s %s", name, out)
		var version struct {
			Revision string `json:"identity_revision"`
		}
		if err := json.Unmarshal([]byte(out), &version); err != nil || version.Revision == "" {
			t.Fatalf("%s: expected an identity revision in %s", name, out)
		}
		revisions[name] = version.Revision
	}
	seen := map[string]string{}
	for _, b := range variants {
		id := revisions[b.name]
		if id == "" || seen[id] != "" {
			t.Fatalf("%s: missing or repeated release identity %q (previously %s)", b.name, id, seen[id])
		}
		seen[id] = b.name
	}
	for name, original := range map[string]string{"python-ci": "python", "typescript-nightly": "typescript"} {
		if revisions[name] != revisions[original] {
			t.Fatalf("%s changed the identity of %s", name, original)
		}
	}

	expect("base", goOnly, goOnlyFiles, false, every(goOnlyFiles, noPack))
	expect("base", mixed, mixedFiles, false, every(mixedFiles, noPack))

	// The upgrade to the next patch release, Python bumped: the Go repository
	// keeps every file's extraction (its snapshot records the version, so it
	// is rebuilt); in the mixed one only app.py is extracted again.
	expect("python", goOnly, goOnlyFiles, false, map[string]string{})
	expect("python", mixed, mixedFiles, false, map[string]string{"app.py": revisionMoved})

	// TypeScript bumped too, same version: the Go repository keeps its
	// snapshot; util.ts and the component whose script the TypeScript
	// extractor reads are extracted again, the Razor view and the rest are
	// reused.
	expect("typescript", goOnly, goOnlyFiles, true, nil)
	expect("typescript", mixed, mixedFiles, false, map[string]string{"util.ts": revisionMoved, "App.vue": revisionMoved})

	// A nightly of the same source as "typescript" keys on its binary, as
	// every build of main does (isReleaseVersion), so it shares nothing with
	// any release, though its engine and revisions match "typescript".
	expect("typescript-nightly", goOnly, goOnlyFiles, false, every(goOnlyFiles, noPack))
	expect("typescript-nightly", mixed, mixedFiles, false, every(mixedFiles, noPack))

	// A branch build of the "python" source keys on its binary, so it shares
	// nothing with any release, though its revisions match "python".
	expect("python-ci", goOnly, goOnlyFiles, false, every(goOnlyFiles, noPack))
	expect("python-ci", mixed, mixedFiles, false, every(mixedFiles, noPack))

	// Core bumped: every cache of every repository is discarded.
	expect("core", goOnly, goOnlyFiles, false, every(goOnlyFiles, noPack))
	expect("core", mixed, mixedFiles, false, every(mixedFiles, noPack))

	// A stale archive companion can appear to work because the release
	// host installs a private, digest-named copy from its embed. Require
	// each index to have used its archive sibling without that fallback.
	for name, host := range hosts {
		entries, err := os.ReadDir(filepath.Dir(host))
		if err != nil {
			t.Fatal(err)
		}
		for _, entry := range entries {
			if strings.HasPrefix(entry.Name(), "standalone-graph-") {
				t.Fatalf("%s installed %s instead of using its archive companion", name, entry.Name())
			}
		}
	}
}

// releaseWorkflow is how .github/workflows/release.yml turns the ref it runs
// for into the version it stamps: the shell script of the step whose output
// the archive build passes to scripts/release.sh as VERSION, and the tag
// patterns whose push starts it.
type releaseWorkflow struct {
	script string
	tags   []string
}

type workflowStep struct {
	ID    string            `json:"id"`
	Shell string            `json:"shell"`
	Run   string            `json:"run"`
	Env   map[string]string `json:"env"`
}

type workflowFile struct {
	On struct {
		Push struct {
			Tags []string `json:"tags"`
		} `json:"push"`
	} `json:"on"`
	Jobs map[string]struct {
		Steps []workflowStep `json:"steps"`
	} `json:"jobs"`
}

// readWorkflow parses a workflow as YAML (PyYAML, through workflow_json.py).
func readWorkflow(t *testing.T, path string) workflowFile {
	t.Helper()
	python := os.Getenv(pythonVariable)
	if python == "" {
		python = "python3"
	}
	helper, err := filepath.Abs("workflow_json.py")
	if err != nil {
		t.Fatal(err)
	}
	out := run(t, "", nil, python, "-I", "-B", helper, path)
	var result workflowFile
	if err := json.Unmarshal([]byte(out), &result); err != nil {
		t.Fatalf("%s: %v", path, err)
	}
	return result
}

func readReleaseWorkflow(t *testing.T, source string) releaseWorkflow {
	t.Helper()
	path := filepath.Join(source, ".github", "workflows", "release.yml")
	file := readWorkflow(t, path)
	if len(file.On.Push.Tags) == 0 {
		t.Fatalf("%s: no tag push starts a release", path)
	}
	steps := file.Jobs["build"].Steps
	var id string
	for _, step := range steps {
		if strings.TrimSpace(step.Run) != "scripts/release.sh" {
			continue
		}
		output, ok := strings.CutPrefix(step.Env["VERSION"], "${{ steps.")
		if !ok {
			t.Fatalf("%s: scripts/release.sh is given VERSION %q, not a step's output", path, step.Env["VERSION"])
		}
		output, ok = strings.CutSuffix(output, ".outputs.version }}")
		if !ok {
			t.Fatalf("%s: scripts/release.sh is given VERSION %q, not a step's version output", path, step.Env["VERSION"])
		}
		id = output
	}
	if id == "" {
		t.Fatalf("%s: no build step runs scripts/release.sh", path)
	}
	for _, step := range steps {
		if step.ID == id {
			if step.Shell != "bash" {
				t.Fatalf("%s: step %s runs in %q, want bash", path, id, step.Shell)
			}
			return releaseWorkflow{script: step.Run, tags: file.On.Push.Tags}
		}
	}
	t.Fatalf("%s: no step %s", path, id)
	return releaseWorkflow{}
}

// tag returns the version the release workflow stamps for a push of tag,
// which must be one of the tags that start it.
func (w releaseWorkflow) tag(t *testing.T, tag string) string {
	t.Helper()
	matched := false
	for _, pattern := range w.tags {
		ok, err := path.Match(pattern, tag)
		if err != nil {
			t.Fatalf("release tag pattern %q: %v", pattern, err)
		}
		matched = matched || ok
	}
	if !matched {
		t.Fatalf("a push of tag %s starts no release (tags %v)", tag, w.tags)
	}
	return w.stamp(t, "refs/tags/"+tag, tag)
}

// branch returns the version the release workflow stamps when it runs for a
// branch (on a pull request or a dispatch).
func (w releaseWorkflow) branch(t *testing.T, name string) string {
	t.Helper()
	return w.stamp(t, "refs/heads/"+name, name)
}

// stamp runs the version step as the runner runs a bash step.
func (w releaseWorkflow) stamp(t *testing.T, ref, name string) string {
	t.Helper()
	dir := t.TempDir()
	script, output := filepath.Join(dir, "step.sh"), filepath.Join(dir, "output")
	if err := os.WriteFile(script, []byte(w.script), 0o644); err != nil {
		t.Fatal(err)
	}
	env := []string{"PATH=" + os.Getenv("PATH"), "GITHUB_REF=" + ref, "GITHUB_REF_NAME=" + name, "GITHUB_OUTPUT=" + output}
	run(t, dir, env, "bash", "--noprofile", "--norc", "-eo", "pipefail", script)
	data, err := os.ReadFile(output)
	if err != nil {
		t.Fatal(err)
	}
	for _, line := range strings.Split(string(data), "\n") {
		if version, ok := strings.CutPrefix(line, "version="); ok {
			t.Logf("release workflow stamps %s for %s", version, ref)
			return version
		}
	}
	t.Fatalf("the version step wrote no version for %s: %q", ref, data)
	return ""
}

// nightlyTag returns the tag the nightly workflow's tag step creates for a
// commit after the stable tag stable, by running the script that step runs
// in a scratch repository.
func nightlyTag(t *testing.T, source, dir, stable string) string {
	t.Helper()
	nightly := filepath.Join(source, ".github", "workflows", "nightly.yml")
	const script = "scripts/create-nightly-tag.sh"
	found := false
	for _, job := range readWorkflow(t, nightly).Jobs {
		for _, step := range job.Steps {
			found = found || step.ID == "tag" && strings.Contains(step.Run, script)
		}
	}
	if !found {
		t.Fatalf("%s: no step tag runs %s", nightly, script)
	}
	repo := testRepo(t, dir, map[string]string{"README.md": "# Release\n"})
	env := append(releaseEnv(), "GIT_AUTHOR_NAME=Entire Graph Test", "GIT_AUTHOR_EMAIL=graph@example.com",
		"GIT_COMMITTER_NAME=Entire Graph Test", "GIT_COMMITTER_EMAIL=graph@example.com")
	run(t, repo, env, "git", "tag", stable)
	run(t, repo, env, "git", "commit", "-q", "--allow-empty", "-m", "next")
	return strings.TrimSpace(run(t, repo, env, "bash", filepath.Join(source, filepath.FromSlash(script))))
}

// buildRelease copies the source snapshot, raises the build's revisions and
// builds the release with its bundled companion. It returns the host's path.
func buildRelease(t *testing.T, source, work, target, name string, bumps []string, version string) string {
	t.Helper()
	dir := filepath.Join(work, name)
	src := filepath.Join(dir, "src")
	_ = os.RemoveAll(src)
	copyTree(t, source, src)
	for _, bump := range bumps {
		bumpRevision(t, filepath.Join(src, "internal", "identity", "revisions", filepath.FromSlash(bump)))
	}
	return releaseHost(t, src, dir, target, version)
}

// restamp builds the source of the release from again as name, stamped with
// version, and checks that it bundles the very companion that release does.
// It must run right after from was built: the engines share one Cargo
// target, whose engine is then from's and up to date with from's source, so
// the build reuses that engine and only the host, which embeds the version,
// is built again. The engine is not compiled a second time because two
// builds of one tree need not give the same bytes: the build script compiles
// the vendored grammars on several threads, each of which declares its
// library to the linker when it finishes, so the link order, and with it the
// binary, follows thread timing.
// Should anything rebuild the engine or leave another build's engine in the
// target, the companion differs from from's and the check fails.
func restamp(t *testing.T, work, target string, hosts map[string]string, from, name, version string) string {
	t.Helper()
	host := releaseHost(t, filepath.Join(work, from, "src"), filepath.Join(work, name), target, version)
	companion := func(host string) []byte {
		t.Helper()
		data, err := os.ReadFile(filepath.Join(filepath.Dir(host), "standalone-graph"))
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	if !bytes.Equal(companion(host), companion(hosts[from])) {
		t.Fatalf("%s does not bundle the companion of %s", name, from)
	}
	return host
}

// releaseHost builds the release archive of src stamped with version, with
// scripts/release.sh as the release workflow runs it, and unpacks it into
// dir/bin. It returns the host's path, beside it the companion it bundles.
func releaseHost(t *testing.T, src, dir, target, version string) string {
	t.Helper()
	out, bin := filepath.Join(dir, "dist"), filepath.Join(dir, "bin")
	for _, path := range []string{out, bin} {
		_ = os.RemoveAll(path)
	}
	if err := os.MkdirAll(bin, 0o755); err != nil {
		t.Fatal(err)
	}
	var env []string
	for _, entry := range os.Environ() {
		switch name, _, _ := strings.Cut(entry, "="); name {
		case "VERSION", "OUT_DIR", "ENTIRE_RELEASE_TARGET", "COSIGN_KEY", "GPG_SIGNING_KEY", "CARGO_TARGET_DIR":
			continue
		}
		env = append(env, entry)
	}
	env = append(env, "VERSION="+version, "OUT_DIR="+out, "CARGO_TARGET_DIR="+target)
	t.Logf("building the release of %s as %s", filepath.Base(dir), version)
	run(t, src, env, "sh", "scripts/release.sh")
	archives, err := filepath.Glob(filepath.Join(out, "*.tar.gz"))
	if err != nil || len(archives) != 1 {
		t.Fatalf("scripts/release.sh wrote archives %v (%v), want one", archives, err)
	}
	run(t, "", nil, "tar", "-xzf", archives[0], "-C", bin)
	host := filepath.Join(bin, "entire-graph")
	if got := strings.TrimSpace(run(t, "", releaseEnv(), host, "version")); got != version {
		t.Fatalf("%s reports version %q, want %q", host, got, version)
	}
	_ = os.RemoveAll(out)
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
		if strings.HasPrefix(name, "ENTIRE_GRAPH_") && name != enableVariable && name != dirVariable && name != pythonVariable {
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
