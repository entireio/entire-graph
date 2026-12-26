package cli

import (
	"bufio"
	"bytes"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func cacheLocationRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "pkg/a.go", "package pkg\n\nfunc Hello() int { return 1 }\n")
	write(t, repo, "pkg/b.go", "package pkg\n\nfunc Caller() int { return Hello() }\n")
	write(t, repo, "sub/README.md", "a subfolder\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")
	return repo
}

func runIndexJSON(t *testing.T, env EntireEnv, args ...string) indexResponse {
	t.Helper()
	var output bytes.Buffer
	if err := Run(t.Context(), Options{Version: "test-version", Env: env, Stdout: &output}, append([]string{"index"}, args...)); err != nil {
		t.Fatal(err)
	}
	var response indexResponse
	if err := json.Unmarshal(output.Bytes(), &response); err != nil {
		t.Fatalf("decode index response %q: %v", output.String(), err)
	}
	return response
}

func gitStatusPorcelain(t *testing.T, repo string) string {
	t.Helper()
	cmd := exec.Command("git", "status", "--porcelain", "--untracked-files=all")
	cmd.Dir = repo
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("git status: %v\n%s", err, out)
	}
	return string(out)
}

// The trail's first fixture: `--cache-dir ./graphcache` inside the checkout
// must leave `git status` clean and keep the cache's files out of a
// working-tree snapshot.
func TestInRepositoryCacheDirIsExcludedFromGitAndWorktreeSnapshot(t *testing.T) {
	repo := cacheLocationRepo(t)
	t.Chdir(repo)
	runIndexJSON(t, EntireEnv{}, "--repo", ".", "--head", "--cache-dir", "./graphcache", "--format", "json")

	entries, err := os.ReadDir(filepath.Join(repo, "graphcache"))
	if err != nil || len(entries) == 0 {
		t.Fatalf("the index must write its cache under the checkout: entries=%v err=%v", entries, err)
	}
	if status := gitStatusPorcelain(t, repo); status != "" {
		t.Fatalf("git status must stay clean with an in-repository cache, got:\n%s", status)
	}

	var output bytes.Buffer
	if err := Run(t.Context(), Options{Version: "test-version", Stdout: &output},
		[]string{"snapshot", "--repo", ".", "--worktree", "--cache-dir", "./graphcache", "--format", "ndjson"}); err != nil {
		t.Fatal(err)
	}
	sawSource := false
	scanner := bufio.NewScanner(&output)
	scanner.Buffer(make([]byte, 1<<20), 1<<24)
	for scanner.Scan() {
		var record struct {
			RecordType string `json:"record_type"`
			Path       string `json:"path"`
		}
		if err := json.Unmarshal(scanner.Bytes(), &record); err != nil {
			t.Fatalf("decode snapshot record %q: %v", scanner.Text(), err)
		}
		if record.RecordType != "file" {
			continue
		}
		if strings.HasPrefix(record.Path, "graphcache/") {
			t.Fatalf("working-tree snapshot indexed a cache file as source: %s", record.Path)
		}
		if record.Path == "pkg/a.go" {
			sawSource = true
		}
	}
	if err := scanner.Err(); err != nil {
		t.Fatal(err)
	}
	if !sawSource {
		t.Fatalf("control: the snapshot must still list ordinary source, got:\n%s", output.String())
	}
}

// The trail's second fixture: `index` at the root with a relative cache path
// warms an index or query run from a subfolder with `--repo ..`, for the flag
// and for a relative ENTIRE_PLUGIN_DATA_DIR alike.
func TestRelativeCacheDirResolvesAgainstRepositoryRoot(t *testing.T) {
	for _, tc := range []struct {
		name string
		env  func(dir string) EntireEnv
		args func(dir string) []string
	}{
		{"flag", func(string) EntireEnv { return EntireEnv{} }, func(dir string) []string { return []string{"--cache-dir", dir} }},
		{"plugin data dir", func(dir string) EntireEnv { return EntireEnv{PluginDataDir: dir} }, func(string) []string { return nil }},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo := cacheLocationRepo(t)
			t.Chdir(repo)
			first := runIndexJSON(t, tc.env(".gc"), append([]string{"--repo", ".", "--head", "--format", "json"}, tc.args(".gc")...)...)
			if first.IndexCacheHit {
				t.Fatal("first index unexpectedly hit cache")
			}

			t.Chdir(filepath.Join(repo, "sub"))
			second := runIndexJSON(t, tc.env(".gc"), append([]string{"--repo", "..", "--head", "--format", "json"}, tc.args(".gc")...)...)
			if !second.IndexCacheHit {
				t.Fatal("index from a subfolder must reuse the cache the root index wrote")
			}
			if _, err := os.Stat(filepath.Join(repo, "sub", ".gc")); !os.IsNotExist(err) {
				t.Fatalf("a relative cache path must not create a cache under the working directory: %v", err)
			}
			if status := gitStatusPorcelain(t, repo); status != "" {
				t.Fatalf("git status must stay clean, got:\n%s", status)
			}
		})
	}
}

func TestResolveRepoCacheDirLeavesOutsideAndAbsolutePathsAlone(t *testing.T) {
	repo := cacheLocationRepo(t)
	outside := t.TempDir()
	if got := resolveRepoCacheDir(t.Context(), repo, outside, ""); got != outside {
		t.Fatalf("an absolute cache outside the checkout must be used as given, got %q", got)
	}
	if got := resolveRepoCacheDir(t.Context(), "", "rel", ""); got != "rel" {
		t.Fatalf("with no repository the path is left as given, got %q", got)
	}
	if got := resolveRepoCacheDir(t.Context(), repo, filepath.Join(repo, ".git", "graph"), ""); got != filepath.Join(repo, ".git", "graph") {
		t.Fatalf("a cache inside .git must be used as given, got %q", got)
	}
	if data, err := os.ReadFile(filepath.Join(repo, ".git", "info", "exclude")); err == nil && strings.Contains(string(data), "entire graph cache") {
		t.Fatalf("a cache outside the work tree, or inside .git, must not be excluded:\n%s", data)
	}
}

func TestExcludeCacheDirFromRepoIsIdempotentAndLiteral(t *testing.T) {
	repo := cacheLocationRepo(t)
	excludePath := filepath.Join(repo, ".git", "info", "exclude")
	if err := os.WriteFile(excludePath, []byte("*.local"), 0o644); err != nil {
		t.Fatal(err)
	}
	for range 2 {
		resolveRepoCacheDir(t.Context(), repo, "cache [x]", "")
	}
	data, err := os.ReadFile(excludePath)
	if err != nil {
		t.Fatal(err)
	}
	if got, want := string(data), "*.local\n# entire graph cache directory\n/cache \\[x\\]/\n"; got != want {
		t.Fatalf("info/exclude = %q, want %q", got, want)
	}
	// The escaped pattern must match only the literal directory: unescaped,
	// `[x]` would also match `cache x`.
	write(t, repo, "cache [x]/entry.json", "{}\n")
	write(t, repo, "cache x/entry.json", "{}\n")
	if status := gitStatusPorcelain(t, repo); status != "?? \"cache x/entry.json\"\n" && status != "?? cache x/entry.json\n" {
		t.Fatalf("only the literal cache directory may be ignored, git status:\n%s", status)
	}
}

// A linked worktree has no info directory of its own; Git reads the common
// directory's exclude file, so that is the one that must carry the entry.
func TestInRepositoryCacheDirInLinkedWorktreeUsesCommonExclude(t *testing.T) {
	repo := cacheLocationRepo(t)
	linked := filepath.Join(t.TempDir(), "linked")
	git(t, repo, "worktree", "add", "-q", linked)
	resolveRepoCacheDir(t.Context(), linked, "graphcache", "")
	write(t, linked, "graphcache/entry.json", "{}\n")
	if status := gitStatusPorcelain(t, linked); status != "" {
		t.Fatalf("git status in the linked worktree must stay clean, got:\n%s", status)
	}
}

// A --repo naming a subdirectory still places a relative cache at the
// checkout's top level, and the exclude entry is anchored there: Git anchors
// info/exclude patterns at the top level, so a pattern computed from the
// subdirectory would miss the cache and hide an unrelated root directory.
func TestRelativeCacheDirWithSubdirectoryRepoUsesCheckoutTopLevel(t *testing.T) {
	repo := cacheLocationRepo(t)
	got := resolveRepoCacheDir(t.Context(), filepath.Join(repo, "pkg"), ".gc", "")
	if want := filepath.Join(repo, ".gc"); got != want {
		t.Fatalf("relative cache from a subdirectory --repo = %q, want the top-level %q", got, want)
	}
	write(t, repo, ".gc/entry.json", "{}\n")
	write(t, repo, "pkg/.gc/control.json", "{}\n")
	if status := gitStatusPorcelain(t, repo); status != "?? pkg/.gc/control.json\n" {
		t.Fatalf("only the top-level cache may be excluded, git status:\n%s", status)
	}
}

// Metadata the provider refuses to hand to Git must not reach Git through
// the exclude step either: the cache is placed, but no exclude is written.
func TestInRepositoryCacheDirSkipsExcludeWhenMetadataIsRefused(t *testing.T) {
	repo := cacheLocationRepo(t)
	configPath := filepath.Join(repo, ".git", "config")
	config, err := os.ReadFile(configPath)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(configPath, append(config, []byte("[include]\n\tpath = ../other\n")...), 0o644); err != nil {
		t.Fatal(err)
	}
	if got, want := resolveRepoCacheDir(t.Context(), repo, ".gc", ""), filepath.Join(repo, ".gc"); got != want {
		t.Fatalf("cache dir = %q, want %q", got, want)
	}
	if data, err := os.ReadFile(filepath.Join(repo, ".git", "info", "exclude")); err == nil && strings.Contains(string(data), "/.gc/") {
		t.Fatalf("refused metadata still got an exclude entry:\n%s", data)
	}
}

// A planted info/exclude symlink is not written through.
func TestExcludeCacheDirRefusesSymlinkedExcludeFile(t *testing.T) {
	repo := cacheLocationRepo(t)
	target := filepath.Join(t.TempDir(), "elsewhere")
	if err := os.WriteFile(target, []byte("outside\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	excludePath := filepath.Join(repo, ".git", "info", "exclude")
	if err := os.Remove(excludePath); err != nil && !os.IsNotExist(err) {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Dir(excludePath), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(target, excludePath); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	resolveRepoCacheDir(t.Context(), repo, ".gc", "")
	if data, err := os.ReadFile(target); err != nil || string(data) != "outside\n" {
		t.Fatalf("the symlink target was written through: %q, %v", data, err)
	}
}

// The status line resolves a relative cache path against the session's
// checkout, so it reads the entry `index` wrote even when it runs elsewhere.
func TestStatuslineResolvesRelativeCacheDirAgainstSessionRepo(t *testing.T) {
	repo := statuslineRepo(t)
	t.Chdir(repo)
	statuslineIndexAs(t, repo, ".gc", "full")
	transcript := writeGrossCommandTranscript(t, repo, "ls", "a.go")
	t.Chdir(t.TempDir())
	want := "◤ entire graph · " + statuslineRepoSize + "\n"
	if out := runStatuslineForTest(t, 120, ".gc", statuslineStdin(t, transcript, repo, "")); out != want {
		t.Fatalf("stdout = %q, want %q", out, want)
	}
}
