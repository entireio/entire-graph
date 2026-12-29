package cli

import (
	"bytes"
	"encoding/json"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func initDoctorRepo(t *testing.T, dir, remote string) {
	t.Helper()
	for _, args := range [][]string{
		{"init", "-q"},
		{"config", "user.email", "t@example.com"},
		{"config", "user.name", "t"},
	} {
		cmd := exec.Command("git", args...)
		cmd.Dir = dir
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
	}
	if remote != "" {
		cmd := exec.Command("git", "remote", "add", "origin", remote)
		cmd.Dir = dir
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git remote add: %v\n%s", err, out)
		}
	}
}

// TestDoctorReportsRepoKeyAndSchemaVersion pins the seam handshake. entire-brain
// runs `graph doctor --json` before every snapshot; reporting the repo_key this
// binary WILL stamp into the snapshot, plus the schema version it speaks, lets
// the consumer verify compatibility in milliseconds instead of discovering a
// mismatch after a full (up to 30 minute) snapshot run.
func TestDoctorReportsRepoKeyAndSchemaVersion(t *testing.T) {
	for _, tc := range []struct {
		name    string
		remote  string
		wantKey func(dir string) string
	}{
		{
			name:    "github-remote",
			remote:  "git@github.com:example/repo.git",
			wantKey: func(string) string { return "gh/example/repo" },
		},
		{
			name:    "no-remote",
			remote:  "",
			wantKey: func(dir string) string { return "local/" + filepath.Base(dir) },
		},
		{
			name:    "gitlab-remote",
			remote:  "https://gitlab.com/acme/widget.git",
			wantKey: func(dir string) string { return "local/" + filepath.Base(dir) },
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo := t.TempDir()
			initDoctorRepo(t, repo, tc.remote)

			var out bytes.Buffer
			if err := Run(t.Context(), Options{
				Version: "0.1.0",
				Env:     EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()},
				Stdout:  &out,
			}, []string{"doctor", "--json"}); err != nil {
				t.Fatalf("doctor: %v", err)
			}
			var report map[string]any
			if err := json.Unmarshal(out.Bytes(), &report); err != nil {
				t.Fatalf("doctor json invalid:\n%s\n%v", out.String(), err)
			}
			if got, want := report["repo_key"], tc.wantKey(repo); got != want {
				t.Fatalf("doctor repo_key = %v, want %q (report: %s)", got, want, out.String())
			}
			if got, want := report["schema_version"], sem.SchemaVersion; got != want {
				t.Fatalf("doctor schema_version = %v, want %q", got, want)
			}
		})
	}
}

// TestDoctorRepoKeyMatchesSnapshotHeader is the anti-drift gate: whatever
// doctor advertises must be byte-identical to what the snapshot header carries,
// or the handshake is worse than no handshake at all.
func TestDoctorRepoKeyMatchesSnapshotHeader(t *testing.T) {
	repo := t.TempDir()
	initDoctorRepo(t, repo, "")
	t.Chdir(repo)
	root := "."

	var doctorOut bytes.Buffer
	if err := Run(t.Context(), Options{
		Version: "0.1.0",
		Env:     EntireEnv{RepoRoot: root, PluginDataDir: t.TempDir()},
		Stdout:  &doctorOut,
	}, []string{"doctor", "--json"}); err != nil {
		t.Fatalf("doctor: %v", err)
	}
	var report map[string]any
	if err := json.Unmarshal(doctorOut.Bytes(), &report); err != nil {
		t.Fatalf("doctor json invalid: %v", err)
	}
	snapshot, err := sem.BuildProviderSnapshot(t.Context(), root, "0.1.0")
	if err != nil {
		t.Fatalf("build provider snapshot: %v", err)
	}
	if got, want := report["repo_key"], snapshot.Header.RepoKey; got != want {
		t.Fatalf("doctor repo_key = %v, snapshot repo_key = %q", got, want)
	}
	if got, want := report["repo_root"], snapshot.Header.RepoRoot; got != want {
		t.Fatalf("doctor repo_root = %v, snapshot repo_root = %q", got, want)
	}
	if got, want := report["schema_version"], snapshot.Header.SchemaVersion; got != want {
		t.Fatalf("doctor schema_version = %v, snapshot schema_version = %q", got, want)
	}
}

// TestRepoKeyContractGoldenVectors is the shared contract table. entire-brain
// asserts the SAME vectors in providerSemanticRepoKey's test, so changing the
// rule on either side breaks a test on both rather than silently splitting the
// seam.
func TestRepoKeyContractGoldenVectors(t *testing.T) {
	type remote struct {
		name string
		url  string
	}
	for _, tc := range []struct {
		name    string
		remotes []remote
		want    string
	}{
		{"github scp", []remote{{"origin", "git@github.com:example/repo.git"}}, "gh/example/repo"},
		{"github https git suffix", []remote{{"origin", "https://github.com/example/repo.git"}}, "gh/example/repo"},
		{"github https", []remote{{"origin", "https://github.com/example/repo"}}, "gh/example/repo"},
		{"github ssh", []remote{{"origin", "ssh://git@github.com/example/repo.git"}}, "gh/example/repo"},
		{"github http", []remote{{"origin", "http://github.com/example/repo.git"}}, "gh/example/repo"},
		{"nested github path", []remote{{"origin", "https://github.com/example/nested/repo.git"}}, ""},
		{"gitlab origin", []remote{{"origin", "https://gitlab.com/acme/widget.git"}}, ""},
		{"bitbucket origin", []remote{{"origin", "git@bitbucket.org:acme/widget.git"}}, ""},
		{"self-hosted origin", []remote{{"origin", "https://git.corp.internal/acme/widget.git"}}, ""},
		{"no remotes", nil, ""},
		{"github origin wins", []remote{
			{"upstream", "https://github.com/upstream-owner/widget.git"},
			{"origin", "https://github.com/origin-owner/widget.git"},
		}, "gh/origin-owner/widget"},
		{"github upstream after gitlab origin", []remote{
			{"origin", "https://gitlab.com/acme/widget.git"},
			{"upstream", "https://github.com/upstream-owner/widget.git"},
		}, "gh/upstream-owner/widget"},
		{"github upstream without origin", []remote{
			{"upstream", "https://github.com/upstream-owner/widget.git"},
		}, "gh/upstream-owner/widget"},
		{"last origin URL is checked", []remote{
			{"origin", "https://github.com/first-owner/widget.git"},
			{"origin", "https://gitlab.com/acme/widget.git"},
		}, ""},
		{"last origin GitHub URL wins", []remote{
			{"origin", "https://github.com/first-owner/widget.git"},
			{"origin", "https://github.com/last-owner/widget.git"},
		}, "gh/last-owner/widget"},
		{"non-origin URLs keep config order", []remote{
			{"upstream", "https://github.com/first-owner/widget.git"},
			{"mirror", "https://github.com/second-owner/widget.git"},
		}, "gh/first-owner/widget"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo := t.TempDir()
			initDoctorRepo(t, repo, "")
			for _, configured := range tc.remotes {
				git(t, repo, "config", "--add", "remote."+configured.name+".url", configured.url)
			}
			want := tc.want
			if want == "" {
				want = "local/" + filepath.Base(repo)
			}
			if got := sem.RepoKey(t.Context(), repo); got != want {
				t.Fatalf("sem.RepoKey(remotes=%v) = %q, want %q", tc.remotes, got, want)
			}
		})
	}
}

// sameNamedRepo creates <parent>/<name> as a committed git repository with no
// remote, so its repo_key is `local/<name>`. Two of these under different
// parents are two DIFFERENT repositories that publish the SAME key.
func sameNamedRepo(t *testing.T, parent, name, file, content string) string {
	t.Helper()
	repo := filepath.Join(parent, name)
	if err := os.MkdirAll(repo, 0o755); err != nil {
		t.Fatal(err)
	}
	initDoctorRepo(t, repo, "")
	write(t, repo, file, content)
	git(t, repo, "add", "-A")
	cmd := exec.Command("git", "commit", "-m", "initial")
	cmd.Dir = repo
	cmd.Env = append(os.Environ(),
		"GIT_AUTHOR_DATE=2000-01-01T00:00:00Z",
		"GIT_COMMITTER_DATE=2000-01-01T00:00:00Z",
	)
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("git commit: %v\n%s", err, out)
	}
	return repo
}

// TestRepoKeyLocalIsNotGloballyUnique pins the boundary of the contract doctor
// now publishes: only the gh/ half of the rule is globally unique. Two
// unrelated repositories that share a directory basename and have no
// supported GitHub remote publish the SAME repo_key, so a consumer that treats
// repo_key match as proof of repository identity is wrong. Measured, not
// assumed — this is the property the RepoKey doc comment states, and the test
// exists so the doc cannot quietly start claiming uniqueness.
func TestRepoKeyLocalIsNotGloballyUnique(t *testing.T) {
	t.Parallel()

	left := sameNamedRepo(t, t.TempDir(), "tools", "alpha.go", "package alpha\n\nfunc Alpha() string { return \"a\" }\n")
	right := sameNamedRepo(t, t.TempDir(), "tools", "beta.go", "package beta\n\nfunc Beta() string { return \"b\" }\n")

	leftKey := sem.RepoKey(t.Context(), left)
	rightKey := sem.RepoKey(t.Context(), right)
	if leftKey != "local/tools" || rightKey != "local/tools" {
		t.Fatalf("local repo keys = %q and %q, want both %q", leftKey, rightKey, "local/tools")
	}

	// The gh/ half of the same rule DOES separate two owners, which is why the
	// contract distinguishes the halves instead of condemning the whole key.
	orgA := t.TempDir()
	initDoctorRepo(t, orgA, "git@github.com:org-a/tools.git")
	orgB := t.TempDir()
	initDoctorRepo(t, orgB, "git@github.com:org-b/tools.git")
	if a, b := sem.RepoKey(t.Context(), orgA), sem.RepoKey(t.Context(), orgB); a == b {
		t.Fatalf("github repo keys collided: both %q", a)
	} else if a != "gh/org-a/tools" || b != "gh/org-b/tools" {
		t.Fatalf("github repo keys = %q and %q, want gh/org-a/tools and gh/org-b/tools", a, b)
	}
}

// TestCollidingRepoKeysShareEntriesUnderTheirOwnRoot is the guard that makes the
// collision inert now that both persistent cache families are path-free. Two
// repositories that publish the same `local/tools` AND stand at a byte-identical
// tree and commit — the only configuration in which every keyed term agrees —
// produce byte-identical graphs apart from where they live, so the second is
// served the first's entry. What must NOT be shared is the checkout: each run
// must report its OWN repo_root, or the entry hands a consumer a foreign
// snapshot under a matching repo_key (and def/neighbors/impact would read the
// other checkout's files through it).
//
// ADR 0002 deferred identity-only keying until the root could be restamped on a
// hit; loadCachedSearchSnapshot and restampProviderRecordsRepoRoot are that
// restamp, and this test is what holds them to it.
func TestCollidingRepoKeysShareEntriesUnderTheirOwnRoot(t *testing.T) {
	t.Parallel()

	const source = "package fixture\n\nfunc Shared() string { return \"s\" }\n"
	left := sameNamedRepo(t, t.TempDir(), "tools", "shared.go", source)
	right := sameNamedRepo(t, t.TempDir(), "tools", "shared.go", source)

	// The premise: same key, same tree, different repository.
	if leftKey, rightKey := sem.RepoKey(t.Context(), left), sem.RepoKey(t.Context(), right); leftKey != rightKey {
		t.Fatalf("premise lost: repo keys %q and %q no longer collide; update this test with the new rule", leftKey, rightKey)
	}
	if leftTree, rightTree := rev(t, left, "HEAD^{tree}"), rev(t, right, "HEAD^{tree}"); leftTree != rightTree {
		t.Fatalf("premise lost: trees %q and %q differ", leftTree, rightTree)
	}
	if leftCommit, rightCommit := rev(t, left, "HEAD"), rev(t, right, "HEAD"); leftCommit != rightCommit {
		t.Fatalf("premise lost: commits %q and %q differ", leftCommit, rightCommit)
	}

	cacheDir := t.TempDir()
	for index, repo := range []string{left, right} {
		var out bytes.Buffer
		if err := Run(t.Context(), Options{
			Version: "0.1.0",
			Env:     EntireEnv{RepoRoot: repo, PluginDataDir: cacheDir},
			Stdout:  &out,
		}, []string{"index", "--repo", repo, "--cache-dir", cacheDir, "--format", "json"}); err != nil {
			t.Fatalf("index %s: %v\n%s", repo, err, out.String())
		}
		var summary struct {
			RepoRoot string `json:"repo_root"`
			CacheHit bool   `json:"index_cache_hit"`
		}
		if err := json.Unmarshal(out.Bytes(), &summary); err != nil {
			t.Fatalf("index summary invalid:\n%s\n%v", out.String(), err)
		}
		if wantHit := index == 1; summary.CacheHit != wantHit {
			t.Fatalf("index %s cache hit = %v, want %v: a byte-identical tree must share one entry", repo, summary.CacheHit, wantHit)
		}
		if summary.RepoRoot != repo {
			t.Fatalf("index repo_root = %q, want %q: a foreign repository's root was served under a matching repo_key", summary.RepoRoot, repo)
		}
	}

	if entries := countCacheEntries(t, cacheDir); entries != 1 {
		t.Fatalf("search cache holds %d entries for one tree, want 1", entries)
	}

	// Full streams replay the shared index. Fast has no matching index and
	// must share a separate provider-record entry for each encoding. Neither
	// path may include the name of either checkout.
	checkStreams := func(profile, firstHit, secondHit string) {
		t.Helper()
		for _, format := range []string{"ndjson", "compact-ndjson"} {
			for i, repo := range []string{left, right} {
				var out, progress bytes.Buffer
				if err := Run(t.Context(), Options{
					Version: "0.1.0",
					Env:     EntireEnv{RepoRoot: repo, PluginDataDir: cacheDir},
					Stdout:  &out,
					Stderr:  &progress,
				}, []string{"snapshot", "--repo", repo, "--cache-dir", cacheDir, "--profile", profile, "--format", format, "--progress"}); err != nil {
					t.Fatalf("snapshot %s %s %s: %v", profile, format, repo, err)
				}
				log := progress.String()
				if want := [2]string{firstHit, secondHit}[i]; want == "" {
					if strings.Contains(log, "phase=cache-hit") {
						t.Fatalf("%s %s snapshot for %s: unexpected hit: %s", profile, format, repo, log)
					}
				} else if !strings.Contains(log, "phase=cache-hit source="+want) || strings.Contains(log, "phase=parse") {
					t.Fatalf("%s %s snapshot for %s: want cache source %q, got %s", profile, format, repo, want, log)
				}
				// Compare JSON spellings: a Windows path's separators are escaped.
				jsonPath := func(path string) string {
					encoded, err := json.Marshal(path)
					if err != nil {
						t.Fatal(err)
					}
					return string(encoded)
				}
				firstLine, _, _ := strings.Cut(out.String(), "\n")
				if !strings.Contains(firstLine, `"repo_root":`+jsonPath(sem.PortableRepoRoot)) {
					t.Fatalf("%s snapshot header for %s does not carry the portable repo_root: %s", format, repo, firstLine)
				}
				for _, checkout := range []string{left, right} {
					if strings.Contains(out.String(), strings.Trim(jsonPath(checkout), `"`)) {
						t.Fatalf("%s snapshot for %s carries the checkout path %s", format, repo, checkout)
					}
				}
			}
		}
	}
	checkStreams("full", "index", "index")
	if entries := countCacheEntries(t, cacheDir); entries != 1 {
		t.Fatalf("index replay left %d cache entries, want 1", entries)
	}
	checkStreams("fast", "", "records")
	if entries := countCacheEntries(t, cacheDir); entries != 3 {
		t.Fatalf("search and provider-record caches hold %d entries for one tree in two encodings, want 3", entries)
	}
}

func countCacheEntries(t *testing.T, cacheDir string) int {
	t.Helper()
	count := 0
	if err := filepath.WalkDir(cacheDir, func(path string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if !entry.IsDir() && strings.HasSuffix(path, ".json.gz") {
			count++
		}
		return nil
	}); err != nil {
		t.Fatalf("walk cache dir: %v", err)
	}
	return count
}

// TestDoctorRepoKeyIsIndependentOfHowTheRepoRootIsSpelled closes the gap the
// handshake left open. resolveRepo returns --repo and ENTIRE_REPO_ROOT verbatim
// once they name a directory, and falls back to ".", while every path that BUILDS a snapshot derives both
// repo_root and repo_key from filepath.Abs of the same input. Doctor must do the
// same so the pair it advertises is the pair the snapshot will actually carry.
func TestDoctorRepoKeyIsIndependentOfHowTheRepoRootIsSpelled(t *testing.T) {
	repo := t.TempDir()
	initDoctorRepo(t, repo, "")
	wantKey := "local/" + filepath.Base(repo)

	// The uncleaned spelling passes through sub, which has to exist: a
	// repository path that names no directory is refused.
	if err := os.Mkdir(filepath.Join(repo, "sub"), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Chdir(repo)
	for _, spelling := range []struct {
		name string
		root string
	}{
		{"absolute", repo},
		{"working directory", "."},
		{"uncleaned absolute", repo + string(filepath.Separator) + "sub" + string(filepath.Separator) + ".."},
		{"trailing dot", repo + string(filepath.Separator) + "."},
	} {
		t.Run(spelling.name, func(t *testing.T) {
			var out bytes.Buffer
			if err := Run(t.Context(), Options{
				Version: "0.1.0",
				Env:     EntireEnv{RepoRoot: spelling.root, PluginDataDir: t.TempDir()},
				Stdout:  &out,
			}, []string{"doctor", "--json"}); err != nil {
				t.Fatalf("doctor: %v", err)
			}
			var report map[string]any
			if err := json.Unmarshal(out.Bytes(), &report); err != nil {
				t.Fatalf("doctor json invalid:\n%s\n%v", out.String(), err)
			}
			if got := report["repo_key"]; got != wantKey {
				t.Fatalf("doctor repo_key for root %q = %v, want %q (report: %s)", spelling.root, got, wantKey, out.String())
			}
			if got := report["repo_root"]; got != repo {
				t.Fatalf("doctor repo_root for root %q = %v, want %q (report: %s)", spelling.root, got, repo, out.String())
			}
		})
	}
}
