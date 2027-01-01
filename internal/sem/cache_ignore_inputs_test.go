package sem

import (
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

type ignoreInputKeyer struct {
	name string
	key  func(ProviderSnapshotOptions) (string, error)
}

func ignoreInputKeyers(repo string) []ignoreInputKeyer {
	return []ignoreInputKeyer{
		{
			name: "search snapshot",
			key: func(options ProviderSnapshotOptions) (string, error) {
				return searchSnapshotKey(repo, "repo", "version", "tree", options)
			},
		},
		{
			name: "provider records",
			key: func(options ProviderSnapshotOptions) (string, error) {
				return providerRecordsKey(repo, "repo", "version", "commit", "tree", "snapshot", options)
			},
		},
	}
}

func TestCacheKeysRequireExplicitIgnoreInputs(t *testing.T) {
	repo := t.TempDir()
	inputs := []struct {
		name    string
		options ProviderSnapshotOptions
	}{
		{"ignore", ProviderSnapshotOptions{IgnoreFiles: []string{"missing.ignore"}}},
		{"include", ProviderSnapshotOptions{IncludeFiles: []string{"missing.include"}}},
	}
	for _, input := range inputs {
		for _, keyer := range ignoreInputKeyers(repo) {
			t.Run(input.name+"/"+keyer.name, func(t *testing.T) {
				_, err := keyer.key(input.options)
				if err == nil {
					t.Fatal("missing explicit input was treated as optional")
				}
				if !strings.Contains(err.Error(), "does not exist") {
					t.Fatalf("error = %v, want required-input wording", err)
				}
			})
		}
	}
}

func TestCacheKeysRejectOversizedIgnoreInputs(t *testing.T) {
	repo := t.TempDir()
	ignore := filepath.Join(repo, "oversized.ignore")
	if err := os.WriteFile(ignore, bytes.Repeat([]byte{'#'}, maxIgnoreFileBytes+1), 0o600); err != nil {
		t.Fatal(err)
	}
	options := ProviderSnapshotOptions{IgnoreFiles: []string{ignore}}
	for _, keyer := range ignoreInputKeyers(repo) {
		t.Run(keyer.name, func(t *testing.T) {
			_, err := keyer.key(options)
			if err == nil || !strings.Contains(err.Error(), "exceeds") {
				t.Fatalf("oversized cache-key input error = %v, want size refusal", err)
			}
		})
	}
}

func TestCaptureProviderCachePolicyBoundsAggregateInputs(t *testing.T) {
	repo := t.TempDir()
	comments := filepath.Join(repo, "comments.ignore")
	if err := os.WriteFile(comments, bytes.Repeat([]byte("#\n"), maxIgnoreFileBytes/2), 0o600); err != nil {
		t.Fatal(err)
	}
	tooManyBytes := ProviderSnapshotOptions{IgnoreFiles: []string{
		comments, comments, comments, comments, comments,
	}}
	if _, err := CaptureProviderCachePolicy(repo, tooManyBytes); err == nil || !strings.Contains(err.Error(), "captured bytes") {
		t.Fatalf("aggregate byte limit error = %v", err)
	}

	empty := filepath.Join(repo, "empty.ignore")
	if err := os.WriteFile(empty, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	tooManyInputs := ProviderSnapshotOptions{IgnoreFiles: make([]string, maxCapturedIgnoreInputs+1)}
	for index := range tooManyInputs.IgnoreFiles {
		tooManyInputs.IgnoreFiles[index] = empty
	}
	if _, err := CaptureProviderCachePolicy(repo, tooManyInputs); err == nil || !strings.Contains(err.Error(), "captured inputs") {
		t.Fatalf("aggregate input limit error = %v", err)
	}
}

func TestSearchCacheCaptureBudgetFallsBackToUncachedBuild(t *testing.T) {
	repo := cacheTestRepo(t)
	comments := filepath.Join(repo, "comments.ignore")
	if err := os.WriteFile(comments, bytes.Repeat([]byte("#\n"), maxIgnoreFileBytes/2), 0o600); err != nil {
		t.Fatal(err)
	}
	options := ProviderSnapshotOptions{
		Profile:     ProfileFull,
		IgnoreFiles: []string{comments, comments, comments, comments, comments},
	}
	cacheDir := t.TempDir()
	snapshot, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", options, cacheDir, false)
	if err != nil {
		t.Fatalf("optional cache changed valid uncached behavior: %v", err)
	}
	if hit {
		t.Fatal("aggregate policy overflow unexpectedly produced a cache hit")
	}
	if !hasSymbolNamed(snapshot.Symbols, "Alpha") {
		t.Fatal("uncached fallback omitted the repository snapshot")
	}
	response, err := SearchRepository(t.Context(), repo, "test", "Alpha", SearchOptions{
		Profile:     ProfileFull,
		TopK:        5,
		CacheDir:    cacheDir,
		IgnoreFiles: append([]string(nil), options.IgnoreFiles...),
	})
	if err != nil {
		t.Fatalf("search cache capture changed valid uncached behavior: %v", err)
	}
	if len(response.Results) == 0 || response.Results[0].SymbolName != "Alpha" {
		t.Fatalf("uncached search fallback lost Alpha: %#v", response.Results)
	}
}

func TestCacheKeysDistinguishMissingGraphIgnoreFromMarkerContent(t *testing.T) {
	repo := t.TempDir()
	for _, keyer := range ignoreInputKeyers(repo) {
		t.Run(keyer.name, func(t *testing.T) {
			missing, err := keyer.key(ProviderSnapshotOptions{})
			if err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(repo, graphIgnoreFileName), []byte("missing"), 0o600); err != nil {
				t.Fatal(err)
			}
			present, err := keyer.key(ProviderSnapshotOptions{})
			if err != nil {
				t.Fatal(err)
			}
			if missing == present {
				t.Fatal("absent .graphignore collided with a present file containing the old missing marker")
			}
			if err := os.Remove(filepath.Join(repo, graphIgnoreFileName)); err != nil {
				t.Fatal(err)
			}
		})
	}
}

func TestCacheKeysFrameRawIgnoreContent(t *testing.T) {
	repo := t.TempDir()
	first := filepath.Join(repo, "first.ignore")
	second := filepath.Join(repo, "second.ignore")
	if err := os.WriteFile(second, []byte("right"), 0o600); err != nil {
		t.Fatal(err)
	}

	// Under NUL-delimited, untyped framing these two inputs serialize identically:
	// the one-file content can impersonate the delimiter, second path, delimiter,
	// and second content of the two-file form.
	crafted := append([]byte("left\x00"+filepath.Clean(second)+"\x00"), []byte("right")...)
	if err := os.WriteFile(first, crafted, 0o600); err != nil {
		t.Fatal(err)
	}
	oneFile := ProviderSnapshotOptions{IgnoreFiles: []string{first}}

	for _, keyer := range ignoreInputKeyers(repo) {
		t.Run(keyer.name, func(t *testing.T) {
			if err := os.WriteFile(first, crafted, 0o600); err != nil {
				t.Fatal(err)
			}
			oneKey, err := keyer.key(oneFile)
			if err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(first, []byte("left"), 0o600); err != nil {
				t.Fatal(err)
			}
			twoKey, err := keyer.key(ProviderSnapshotOptions{IgnoreFiles: []string{first, second}})
			if err != nil {
				t.Fatal(err)
			}
			if oneKey == twoKey {
				t.Fatal("raw NUL content crossed field boundaries in the cache key")
			}
		})
	}
}

func TestProviderRecordsKeyIncludesGraphIgnore(t *testing.T) {
	repo := t.TempDir()
	key := func() string {
		t.Helper()
		got, err := providerRecordsKey(repo, "repo", "version", "commit", "tree", "snapshot", ProviderSnapshotOptions{})
		if err != nil {
			t.Fatal(err)
		}
		return got
	}
	absent := key()
	if err := os.WriteFile(filepath.Join(repo, graphIgnoreFileName), []byte("vendor/\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	present := key()
	if absent == present {
		t.Fatal("adding .graphignore did not invalidate provider records")
	}
	if err := os.WriteFile(filepath.Join(repo, graphIgnoreFileName), []byte("dist/\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if edited := key(); edited == present {
		t.Fatal("editing .graphignore did not invalidate provider records")
	}
}

func TestSearchSnapshotKeyRejectsWorktree(t *testing.T) {
	repo := t.TempDir()
	if _, err := searchSnapshotKey(repo, "repo", "version", "tree", ProviderSnapshotOptions{Worktree: true}); err == nil {
		t.Fatal("working-tree snapshot received a persistent cache key")
	}
}

func TestWorktreeSnapshotAppliesGitInfoExcludeBeforeComparison(t *testing.T) {
	repo := cacheTestRepo(t)
	cacheDir := t.TempDir()
	options := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull, NoNetwork: true}

	first, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", options, cacheDir, false)
	if err != nil {
		t.Fatal(err)
	}
	if hit {
		t.Fatal("cold worktree cache reported a hit")
	}
	if !hasSymbolNamed(first.Symbols, "Alpha") {
		t.Fatal("cold snapshot did not include app.go")
	}

	exclude, err := gitInfoExcludePath(repo)
	if err != nil {
		t.Fatal(err)
	}
	if exclude == "" {
		t.Fatal("test repository did not resolve info/exclude")
	}
	if err := os.WriteFile(exclude, []byte("/app.go\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	second, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", options, cacheDir, false)
	if err != nil {
		t.Fatal(err)
	}
	if !hit {
		t.Fatal("local exclude matching only tracked files changed the provider inventory")
	}
	// app.go is TRACKED (cacheTestRepo commits it), and Git applies
	// .git/info/exclude only while discovering UNTRACKED files: with `/app.go` in
	// info/exclude, `git ls-files --cached --others --exclude-standard` still
	// lists app.go and `git check-ignore -v app.go` exits 1, i.e. not ignored
	// (verified against git 2.54.0). Reapplying the operator's local exclude list
	// on top of Git's own listing deleted tracked source Git would have shown, and
	// because that list is the operator's rather than the repository's the
	// deletion carried no disclosure — the file left the corpus in silence. The
	// snapshot must keep it. info/exclude remains a policy input for untracked
	// content, which is why the key checks above still hold.
	if !hasSymbolNamed(second.Symbols, "Alpha") {
		t.Fatal("snapshot dropped a TRACKED file merely named in info/exclude; git still lists it")
	}

	write(t, repo, "extra.go", "package app\nfunc Extra() {}\n")
	third, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", options, cacheDir, false)
	if err != nil {
		t.Fatal(err)
	}
	if hit {
		t.Fatal("untracked file should have prevented reuse")
	}
	if !hasSymbolNamed(third.Symbols, "Alpha") {
		t.Fatal("second rebuilt snapshot dropped the tracked file git still lists")
	}
	if err := os.WriteFile(exclude, []byte("/extra.go\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	fourth, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", options, cacheDir, false)
	if err != nil || !hit || hasSymbolNamed(fourth.Symbols, "Extra") {
		t.Fatalf("excluded file changed the graph: hit=%v err=%v", hit, err)
	}
}

func TestPrivateIgnoreCaptureAndIsolation(t *testing.T) {
	repo, other, config := t.TempDir(), t.TempDir(), t.TempDir()
	t.Setenv("XDG_CONFIG_HOME", config)
	initRepo(t, repo)
	initRepo(t, other)
	write(t, repo, ".graphignore", "reopened.go\n")
	const user = "entire/graphignore"
	const local = ".git/info/graphignore"

	keys := func(options ProviderSnapshotOptions) [2]string {
		t.Helper()
		var keys [2]string
		for i, keyer := range ignoreInputKeyers(repo) {
			k, err := keyer.key(options)
			if err != nil {
				t.Fatal(err)
			}
			keys[i] = k
		}
		return keys
	}
	options := ProviderSnapshotOptions{Profile: ProfileFull}
	absent := keys(options)
	write(t, config, user, "user.go\nshared.go\n!reopened.go\n")
	global := keys(options)
	write(t, repo, local, "local.go\n!shared.go\n!.env\n")
	pinned, err := CaptureProviderCachePolicy(repo, options)
	if err != nil {
		t.Fatal(err)
	}
	both := keys(pinned)
	for i, keyer := range ignoreInputKeyers(repo) {
		if absent[i] == global[i] || global[i] == both[i] {
			t.Fatalf("%s key ignored a private file", keyer.name)
		}
	}
	m, err := loadWorktreeIgnoreMatcher(other, nil, nil)
	if err != nil || !m.Ignored("user.go", false) || m.Ignored("local.go", false) {
		t.Fatalf("wrong policy in second repository: %v", err)
	}
	write(t, config, user, "new.go\n")
	write(t, repo, local, "changed.go\n")
	if keys(pinned) != both {
		t.Fatal("capture reread private inputs")
	}
	fresh := keys(options)
	for i, keyer := range ignoreInputKeyers(repo) {
		if fresh[i] == both[i] {
			t.Fatalf("%s reused stale policy", keyer.name)
		}
	}
	m, err = pinned.cachePolicy.matcher()
	if err != nil {
		t.Fatal(err)
	}
	for path, ignored := range map[string]bool{
		"user.go": true, "local.go": true, "shared.go": false, "reopened.go": false,
		".env": true, "new.go": false, "changed.go": false,
	} {
		if m.Ignored(path, false) != ignored {
			t.Errorf("captured ignore for %s, want %v", path, ignored)
		}
		if _, disclosed := m.repoExclusion(path, false); disclosed {
			t.Errorf("disclosed private rule for %s", path)
		}
	}
}

func TestPrivateIgnoreHomeAndLinkedCheckout(t *testing.T) {
	home, repo, common := t.TempDir(), t.TempDir(), t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("XDG_CONFIG_HOME", "relative")
	write(t, home, ".config/entire/graphignore", "global.go\n")
	write(t, repo, ".git", "gitdir: "+filepath.ToSlash(filepath.Join(common, "worktrees", "other"))+"\n")
	write(t, common, "worktrees/other/commondir", "../..\n")
	write(t, common, "info/graphignore", "shared.go\n")
	for _, load := range []func(string, []string, []string) (ignoreMatcher, error){loadWorktreeIgnoreMatcher, loadExplicitIgnoreMatcher} {
		m, err := load(repo, nil, nil)
		if err != nil || !m.Ignored("shared.go", false) || !m.Ignored("global.go", false) {
			t.Fatalf("missing home or common policy: %v", err)
		}
	}
}

func TestPrivateIgnoreRejectsInvalidInputs(t *testing.T) {
	for _, user := range []bool{false, true} {
		repo, config := t.TempDir(), t.TempDir()
		t.Setenv("XDG_CONFIG_HOME", config)
		dir := filepath.Join(repo, ".git", "info", "graphignore")
		if user {
			dir = filepath.Join(config, "entire", "graphignore")
		}
		if err := os.MkdirAll(dir, 0o700); err != nil {
			t.Fatal(err)
		}
		index := 1
		if user {
			index = 0
		}
		options, err := CaptureProviderCachePolicy(repo, ProviderSnapshotOptions{})
		if err != nil {
			t.Fatal(err)
		}
		input := options.cachePolicy.privateFiles[index]
		if !input.skipped || input.present || len(input.content) != 0 {
			t.Fatalf("captured non-file %s as policy", dir)
		}
		check := func(m ignoreMatcher, err error) {
			t.Helper()
			warnings := m.withPolicyWarnings(nil)
			if err != nil || len(warnings) != 1 || warnings[0] != skippedInput(privatePolicyName(index), false) {
				t.Fatalf("non-file %s must be refused with one warning: %v %v", dir, err, warnings)
			}
		}
		check(options.cachePolicy.matcher())
		check(loadWorktreeIgnoreMatcher(repo, nil, nil))
		check(loadExplicitIgnoreMatcher(repo, nil, nil))
		root, err := os.OpenRoot(repo)
		if err != nil {
			t.Fatal(err)
		}
		if writeHeadPrivateIgnores(&bytes.Buffer{}, root) {
			t.Errorf("fast path treated skipped policy as absent: %s", dir)
		}
		root.Close()
	}
}

func TestPrivateIgnoreStatuslineKey(t *testing.T) {
	config, repo := t.TempDir(), t.TempDir()
	t.Setenv("XDG_CONFIG_HOME", config)
	root, err := os.OpenRoot(repo)
	if err != nil {
		t.Fatal(err)
	}
	defer root.Close()
	key := func() string {
		t.Helper()
		var b bytes.Buffer
		if !writeHeadPrivateIgnores(&b, root) {
			t.Fatal("refused ordinary private policy")
		}
		return b.String()
	}
	absent := key()
	write(t, config, "entire/graphignore", "a.go\n")
	user := key()
	write(t, repo, ".git/info/graphignore", "b.go\n")
	both := key()
	write(t, repo, ".git/info/graphignore", "c.go\n")
	if absent == user || user == both || both == key() {
		t.Fatal("statusline failed to invalidate after private policy change")
	}
}

func TestStatuslineFollowsLinkedUserIgnore(t *testing.T) {
	for _, tc := range []struct {
		name string
		link func(string, string) error
	}{
		{"symlink", os.Symlink},
		{"hard link", os.Link},
	} {
		t.Run(tc.name, func(t *testing.T) {
			config, repo := t.TempDir(), t.TempDir()
			t.Setenv("XDG_CONFIG_HOME", config)
			root, err := os.OpenRoot(repo)
			if err != nil {
				t.Fatal(err)
			}
			defer root.Close()
			write(t, config, "rules", "old.go\n")
			dir := filepath.Join(config, "entire")
			if err := os.Mkdir(dir, 0o700); err != nil {
				t.Fatal(err)
			}
			if err := tc.link(filepath.Join(config, "rules"), filepath.Join(dir, "graphignore")); err != nil {
				t.Skipf("cannot create %s: %v", tc.name, err)
			}
			key := func(rule string) string {
				t.Helper()
				policy, err := captureIgnorePolicy(repo, nil, nil)
				if err != nil {
					t.Fatal(err)
				}
				m, err := policy.matcher()
				if err != nil || !m.Ignored(rule, false) {
					t.Fatalf("user rule %s missing from policy: %v", rule, err)
				}
				var b bytes.Buffer
				if !writeHeadPrivateIgnores(&b, root) {
					t.Fatal("statusline rejected linked user policy")
				}
				return b.String()
			}
			before := key("old.go")
			write(t, config, "rules", "new.go\n")
			if key("new.go") == before {
				t.Fatal("statusline reused key after linked policy changed")
			}
		})
	}
}

func TestCheckoutIgnoreScope(t *testing.T) {
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	repo, common := t.TempDir(), t.TempDir()
	write(t, repo, ".git", "gitdir: "+filepath.ToSlash(filepath.Join(common, "worktrees", "other"))+"\n")
	write(t, common, "worktrees/other/commondir", "../..\n")
	write(t, common, "info/graphignore", "/pkg/**/hidden.go\n/pkg/blocked/\n!/pkg/blocked/keep.go\n/other/keep.go\n")
	write(t, repo, "pkg/deep/overrides", "!/hidden.go\n")
	write(t, repo, "pkg/blocked/restore", "/keep.go\n")
	write(t, repo, "pkg/nested/.git/info/graphignore", "inner.go\n")
	write(t, repo, "pkg/nested/src/keep.go", "package probe\n")
	load := func(dir string, ignores, includes []string) ignoreMatcher {
		t.Helper()
		policy, err := captureIgnorePolicy(filepath.Join(repo, dir), ignores, includes)
		if err != nil {
			t.Fatal(err)
		}
		m, err := policy.matcher()
		if err != nil {
			t.Fatal(err)
		}
		return m
	}
	m := load("pkg/deep", nil, nil)
	other := load("pkg", nil, nil)
	if searchReplayPolicyFingerprint(searchReplayViewHead, m) == searchReplayPolicyFingerprint(searchReplayViewHead, other) {
		t.Fatal("replay fingerprint ignored checkout prefix")
	}
	if !m.Ignored("hidden.go", false) || m.Ignored("keep.go", false) {
		t.Fatal("linked worktree rules lost their checkout-relative paths")
	}
	if load("pkg/deep", []string{"overrides"}, nil).Ignored("hidden.go", false) {
		t.Fatal("explicit negation did not override checkout file")
	}
	if !load("pkg/blocked", nil, nil).Ignored("keep.go", false) ||
		load("pkg/blocked", nil, []string{"restore"}).Ignored("keep.go", false) {
		t.Fatal("only an explicit include may reopen an excluded parent")
	}
	inner := load("pkg/nested/src", nil, nil)
	if inner.Ignored("hidden.go", false) || !inner.Ignored("inner.go", false) {
		t.Fatal("crossed nested checkout boundary")
	}
}
