package sem

import (
	"compress/gzip"
	"context"
	"database/sql"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"
)

const retentionTestVersion = "retention-test"

// retentionTestCache builds one small real snapshot and returns a factory for
// caches that differ only in the identity retention groups and protects by.
func retentionTestCache(t *testing.T) func(repoKey, scope, tree string) *cachedSearchSnapshot {
	t.Helper()
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "widget.go"), []byte("package sample\n\nfunc Render() string { return \"x\" }\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), dir, "store-test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	base := newCachedSearchSnapshot("store-test", "commit", "tree", ProviderSnapshotOptions{}, snapshot, t.Context())
	return func(repoKey, scope, tree string) *cachedSearchSnapshot {
		cache := base
		cache.Tree = tree
		cache.RepoScope = scope
		cache.Snapshot.Header.RepoKey = repoKey
		return &cache
	}
}

func retentionTestKey(index int) string {
	return fmt.Sprintf("%064x", index)
}

// publishRetentionTestStore writes the gz entry and publishes its sidecar the
// way production does, and returns the sidecar's path.
func publishRetentionTestStore(t *testing.T, cacheDir, key string, cache *cachedSearchSnapshot, digest string) string {
	t.Helper()
	entry, err := newCacheEntry(cacheDir, "search", retentionTestVersion, key)
	if err != nil {
		t.Fatal(err)
	}
	if err := writeSearchSnapshot(entry, *cache); err != nil {
		t.Fatal(err)
	}
	if err := writeSearchStoreSidecar(t.Context(), entry, digest, cache); err != nil {
		t.Fatal(err)
	}
	return retentionTestStorePath(cacheDir, key)
}

func retentionTestStorePath(cacheDir, key string) string {
	return filepath.Join(cacheDir, "search", retentionTestVersion, key+".sqlite")
}

func ageRetentionTestStore(t *testing.T, path string, at time.Time) {
	t.Helper()
	if err := os.Chtimes(path, at, at); err != nil {
		t.Fatal(err)
	}
}

func retentionTestStores(t *testing.T, cacheDir string) []string {
	t.Helper()
	matches, err := filepath.Glob(filepath.Join(cacheDir, "search", retentionTestVersion, "*.sqlite"))
	if err != nil {
		t.Fatal(err)
	}
	names := make([]string, 0, len(matches))
	for _, match := range matches {
		names = append(names, filepath.Base(match))
	}
	sort.Strings(names)
	return names
}

func retentionTestNames(keys ...string) []string {
	names := make([]string, 0, len(keys))
	for _, key := range keys {
		names = append(names, key+".sqlite")
	}
	sort.Strings(names)
	return names
}

func openRetentionTestDirectory(t *testing.T, cacheDir string) (*os.Root, string) {
	t.Helper()
	entry, err := newCacheEntry(cacheDir, "search", retentionTestVersion, retentionTestKey(0))
	if err != nil {
		t.Fatal(err)
	}
	directory, err := openCacheEntryDirectory(entry)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = directory.Close() })
	return directory, filepath.Join(cacheDir, "search", retentionTestVersion)
}

// Writing K+1 stores into one repository/scope group leaves the newest K. A
// store of another group is never touched. Snapshots follow their stores.
func TestSearchStoreRetentionKeepsNewestKPerGroup(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "2")
	newCache := retentionTestCache(t)
	cacheDir := t.TempDir()
	base := time.Now().Add(-time.Hour)

	other := publishRetentionTestStore(t, cacheDir, retentionTestKey(100), newCache("gh/acme/other", "prefix:", "tree-o"), "digest-o")
	ageRetentionTestStore(t, other, base)
	for index := 1; index <= 2; index++ {
		path := publishRetentionTestStore(t, cacheDir, retentionTestKey(index), newCache("gh/acme/widget", "prefix:", fmt.Sprintf("tree-%d", index)), "digest")
		ageRetentionTestStore(t, path, base.Add(time.Duration(index)*time.Minute))
	}
	if got, want := retentionTestStores(t, cacheDir), retentionTestNames(retentionTestKey(1), retentionTestKey(2), retentionTestKey(100)); !equalStrings(got, want) {
		t.Fatalf("premise: K stores must all survive, got %v want %v", got, want)
	}

	publishRetentionTestStore(t, cacheDir, retentionTestKey(3), newCache("gh/acme/widget", "prefix:", "tree-3"), "digest")
	if got, want := retentionTestStores(t, cacheDir), retentionTestNames(retentionTestKey(2), retentionTestKey(3), retentionTestKey(100)); !equalStrings(got, want) {
		t.Fatalf("after K+1 stores: got %v, want the newest two of the group plus the other group's store %v", got, want)
	}
	if _, err := os.Stat(filepath.Join(cacheDir, "search", retentionTestVersion, retentionTestKey(1)+".json.gz")); !errors.Is(err, fs.ErrNotExist) {
		t.Fatalf("evicted snapshot survived: %v", err)
	}
	for _, index := range []int{2, 3, 100} {
		if _, err := os.Stat(filepath.Join(cacheDir, "search", retentionTestVersion, retentionTestKey(index)+".json.gz")); err != nil {
			t.Fatalf("retained entry %d lost its snapshot: %v", index, err)
		}
	}
}

// The store being published is kept even when a newer store already fills the
// window (another writer's, or one with a skewed clock), and every store built
// for the publishing checkout's current HEAD tree survives a publish for
// another tree.
func TestSearchStoreRetentionNeverEvictsPublishedOrHeadStore(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "1")
	newCache := retentionTestCache(t)

	t.Run("published", func(t *testing.T) {
		cacheDir := t.TempDir()
		newer := publishRetentionTestStore(t, cacheDir, retentionTestKey(1), newCache("gh/acme/widget", "prefix:", "tree-1"), "digest")
		ageRetentionTestStore(t, newer, time.Now().Add(time.Hour))
		publishRetentionTestStore(t, cacheDir, retentionTestKey(2), newCache("gh/acme/widget", "prefix:", "tree-2"), "digest")
		if got, want := retentionTestStores(t, cacheDir), retentionTestNames(retentionTestKey(1), retentionTestKey(2)); !equalStrings(got, want) {
			t.Fatalf("the newest store and the one just published must both survive: got %v want %v", got, want)
		}
	})

	t.Run("head", func(t *testing.T) {
		repo := t.TempDir()
		initDiffPolicyRepo(t, repo)
		if err := os.WriteFile(filepath.Join(repo, "main.go"), []byte("package main\n"), 0o600); err != nil {
			t.Fatal(err)
		}
		git(t, repo, "add", "main.go")
		git(t, repo, "commit", "-q", "-m", "seed")
		headTree := gitInput(t, repo, "", "rev-parse", "HEAD^{tree}")
		inRepo := func(tree string) *cachedSearchSnapshot {
			cache := newCache("gh/acme/widget", "prefix:", tree)
			cache.Snapshot.Header.RepoRoot = repo
			return cache
		}
		cacheDir := t.TempDir()
		base := time.Now().Add(-time.Hour)
		head := publishRetentionTestStore(t, cacheDir, retentionTestKey(1), inRepo(headTree), "digest")
		ageRetentionTestStore(t, head, base)
		older := publishRetentionTestStore(t, cacheDir, retentionTestKey(2), inRepo("tree-older"), "digest")
		ageRetentionTestStore(t, older, base.Add(time.Minute))
		publishRetentionTestStore(t, cacheDir, retentionTestKey(3), inRepo("tree-elsewhere"), "digest")
		if got, want := retentionTestStores(t, cacheDir), retentionTestNames(retentionTestKey(1), retentionTestKey(3)); !equalStrings(got, want) {
			t.Fatalf("HEAD's store must survive a publish for another tree: got %v want %v", got, want)
		}
	})
}

// The recency window is a prefix of the newest stores bounded by count and by
// bytes, and the single newest store is admitted even when it alone exceeds
// the byte budget.
func TestSearchStoreRetentionByteBudget(t *testing.T) {
	now := time.Now()
	candidate := func(name string, age time.Duration, size int64) searchStoreCandidate {
		return searchStoreCandidate{name: name, size: size, modTime: now.Add(-age)}
	}
	retention := searchStoreRetention{keep: 3, maxBytes: 1000}

	keep, evict := planSearchStoreEviction([]searchStoreCandidate{
		candidate("c.sqlite", 3*time.Minute, 100),
		candidate("a.sqlite", time.Minute, 600),
		candidate("b.sqlite", 2*time.Minute, 500),
	}, retention)
	if !equalStrings(keep, []string{"a.sqlite"}) || !equalStrings(evict, []string{"b.sqlite", "c.sqlite"}) {
		t.Fatalf("budget: kept %v evicted %v; want the window closed at the first store over budget", keep, evict)
	}

	keep, evict = planSearchStoreEviction([]searchStoreCandidate{
		candidate("big.sqlite", time.Minute, 5000),
		candidate("small.sqlite", 2*time.Minute, 10),
	}, retention)
	if !equalStrings(keep, []string{"big.sqlite"}) || !equalStrings(evict, []string{"small.sqlite"}) {
		t.Fatalf("newest over budget: kept %v evicted %v; the newest store is always kept", keep, evict)
	}
}

// A reader holding a store open keeps reading it across an eviction. POSIX
// unlinks the name and leaves the open inode readable; Windows refuses to
// delete an open file, and the pass skips that store without failing.
func TestSearchStoreRetentionReaderHoldingStoreKeepsReading(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "0")
	newCache := retentionTestCache(t)
	cacheDir := t.TempDir()
	heldCache := newCache("gh/acme/widget", "prefix:", "tree-1")
	held := publishRetentionTestStore(t, cacheDir, retentionTestKey(1), heldCache, "digest")
	ageRetentionTestStore(t, held, time.Now().Add(-time.Hour))
	publishRetentionTestStore(t, cacheDir, retentionTestKey(2), newCache("gh/acme/widget", "prefix:", "tree-2"), "digest")

	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(held)+"?immutable=1&mode=ro")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = db.Close() })
	// One connection, opened before the eviction by reading only the meta
	// table, so the symbol rows read afterwards come from the open file and
	// not from a fresh open or the connection's page cache.
	db.SetMaxOpenConns(1)
	var version string
	if err := readSearchStoreMetaKey(t.Context(), db, "store_version", &version); err != nil || version != searchStoreVersion {
		t.Fatalf("premise: reader must open the store, got %q (%v)", version, err)
	}

	directory, directoryPath := openRetentionTestDirectory(t, cacheDir)
	result, err := evictSearchStoreSidecars(t.Context(), directory, directoryPath, searchStoreRetention{
		keep: 1, maxBytes: searchStoreRetainBytes,
		group:  searchStoreRetentionGroup("gh/acme/widget", "prefix:"),
		remove: removeSearchStoreSidecar,
	})
	if err != nil {
		t.Fatalf("eviction must not fail on a store a reader holds: %v", err)
	}
	_, statErr := os.Stat(held)
	if runtime.GOOS == "windows" {
		if statErr != nil || result.Skipped[filepath.Base(held)] == nil {
			t.Fatalf("windows: an open store must be skipped and survive, stat=%v result=%+v", statErr, result)
		}
	} else if !errors.Is(statErr, fs.ErrNotExist) || len(result.Evicted) != 1 {
		t.Fatalf("posix: the held store's name must be unlinked, stat=%v result=%+v", statErr, result)
	}
	var symbols int
	if err := db.QueryRowContext(t.Context(), "SELECT count(*) FROM brain_symbols_v1").Scan(&symbols); err != nil || symbols != len(heldCache.Snapshot.Symbols) || symbols == 0 {
		t.Fatalf("a reader holding the store must keep reading it after eviction: got %d symbols (%v), want %d", symbols, err, len(heldCache.Snapshot.Symbols))
	}
}

// A removal the platform refuses (Windows: another process has the store open)
// skips that store, evicts the rest, and never fails the publish.
func TestSearchStoreRetentionSkipsStoreThePlatformCannotDelete(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "0")
	newCache := retentionTestCache(t)
	cacheDir := t.TempDir()
	base := time.Now().Add(-time.Hour)
	oldest := publishRetentionTestStore(t, cacheDir, retentionTestKey(1), newCache("gh/acme/widget", "prefix:", "tree-1"), "digest")
	ageRetentionTestStore(t, oldest, base)
	held := publishRetentionTestStore(t, cacheDir, retentionTestKey(2), newCache("gh/acme/widget", "prefix:", "tree-2"), "digest")
	ageRetentionTestStore(t, held, base.Add(time.Minute))

	sharingViolation := errors.New("The process cannot access the file because it is being used by another process.")
	var refused atomic.Int32
	removeSearchStoreSidecar = func(directory *os.Root, name string) error {
		if name == filepath.Base(held) {
			refused.Add(1)
			return &fs.PathError{Op: "remove", Path: name, Err: sharingViolation}
		}
		return directory.Remove(name)
	}
	t.Cleanup(func() { removeSearchStoreSidecar = (*os.Root).Remove })

	// The undeletable store sorts first among those evicted, so the pass has
	// to carry on past the refusal to evict the oldest.
	t.Setenv(searchStoreKeepEnv, "1")
	publishRetentionTestStore(t, cacheDir, retentionTestKey(3), newCache("gh/acme/widget", "prefix:", "tree-3"), "digest")
	if refused.Load() == 0 {
		t.Fatal("premise: the pass never tried to remove the held store")
	}
	if got, want := retentionTestStores(t, cacheDir), retentionTestNames(retentionTestKey(2), retentionTestKey(3)); !equalStrings(got, want) {
		t.Fatalf("the undeletable store must survive and the pass must still evict the rest: got %v want %v", got, want)
	}
}

// A publish that cannot take the retention lock still publishes, and evicts
// nothing: removal is only safe while no other publish can rename under it.
func TestSearchStoreRetentionWithoutLockPublishesButNeverEvicts(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "1")
	newCache := retentionTestCache(t)
	cacheDir := t.TempDir()
	oldest := publishRetentionTestStore(t, cacheDir, retentionTestKey(1), newCache("gh/acme/widget", "prefix:", "tree-1"), "digest")
	ageRetentionTestStore(t, oldest, time.Now().Add(-time.Hour))

	directory, _ := openRetentionTestDirectory(t, cacheDir)
	holder, err := openCacheLockFileIn(directory, searchStoreRetentionLockName)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = holder.Close() })
	if err := tryLockBuildLockFile(holder); err != nil {
		t.Skipf("platform has no cache lock: %v", err)
	}
	previous := searchStoreRetentionLockWait
	searchStoreRetentionLockWait = 50 * time.Millisecond
	t.Cleanup(func() { searchStoreRetentionLockWait = previous })

	publishRetentionTestStore(t, cacheDir, retentionTestKey(2), newCache("gh/acme/widget", "prefix:", "tree-2"), "digest")
	if got, want := retentionTestStores(t, cacheDir), retentionTestNames(retentionTestKey(1), retentionTestKey(2)); !equalStrings(got, want) {
		t.Fatalf("a publish without the lock must publish and evict nothing: got %v want %v", got, want)
	}
}

// A writer republishing a store while another process's eviction pass has
// already chosen to remove that name must win: the pass holds the retention
// lock from listing to removal, so the rename lands only after it. The fixture
// forces the interleaving: the writer reaches its publish while the pass sits
// between choosing and removing.
func TestSearchStoreRetentionRepublishDuringEvictionSurvives(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "1")
	newCache := retentionTestCache(t)
	cacheDir := t.TempDir()
	base := time.Now().Add(-time.Hour)
	target := publishRetentionTestStore(t, cacheDir, retentionTestKey(1), newCache("gh/acme/widget", "prefix:", "tree-1"), "digest-old")
	ageRetentionTestStore(t, target, base)

	var armed atomic.Bool
	aboutToPublish := make(chan struct{})
	published := make(chan struct{})
	beforeSearchStorePublish = func() {
		if armed.Load() {
			close(aboutToPublish)
		}
	}
	afterSearchStorePublish = func() {
		if armed.Load() {
			close(published)
		}
	}
	writerDone := make(chan error, 1)
	var once sync.Once
	beforeSearchStoreEvictionRemove = func() {
		once.Do(func() {
			armed.Store(true)
			go func() {
				entry, err := newCacheEntry(cacheDir, "search", retentionTestVersion, retentionTestKey(1))
				if err == nil {
					err = writeSearchStoreSidecar(t.Context(), entry, "digest-new", newCache("gh/acme/widget", "prefix:", "tree-1"))
				}
				writerDone <- err
			}()
			select {
			case <-aboutToPublish:
			case <-time.After(10 * time.Second):
			}
			select {
			case <-published:
			case <-time.After(500 * time.Millisecond):
			}
		})
	}
	t.Cleanup(func() {
		beforeSearchStorePublish, afterSearchStorePublish, beforeSearchStoreEvictionRemove = nil, nil, nil
	})

	publishRetentionTestStore(t, cacheDir, retentionTestKey(2), newCache("gh/acme/widget", "prefix:", "tree-2"), "digest")
	if err := <-writerDone; err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(target); err != nil {
		t.Fatalf("the store republished during the eviction pass was removed by it: %v", err)
	}
	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(target)+"?immutable=1&mode=ro")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	var digest string
	if err := readSearchStoreMetaKey(t.Context(), db, "entry_digest", &digest); err != nil || digest != "digest-new" {
		t.Fatalf("surviving store must be the republished one: digest %q (%v)", digest, err)
	}
}

// Concurrent publishers into one group, run under -race in CI's local gate:
// every pass is serialized, nothing fails, no temporary is left behind, and the
// newest K stores by publish time are all present.
func TestSearchStoreRetentionConcurrentPublishers(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "2")
	newCache := retentionTestCache(t)
	cacheDir := t.TempDir()

	var mu sync.Mutex
	publishedAt := map[string]time.Time{}
	afterSearchStorePublish = func() {
		mu.Lock()
		defer mu.Unlock()
		for index := 1; index <= 6; index++ {
			name := retentionTestKey(index) + ".sqlite"
			if _, seen := publishedAt[name]; seen {
				continue
			}
			if info, err := os.Stat(filepath.Join(cacheDir, "search", retentionTestVersion, name)); err == nil {
				publishedAt[name] = info.ModTime()
			}
		}
	}
	t.Cleanup(func() { afterSearchStorePublish = nil })

	var group sync.WaitGroup
	errs := make(chan error, 6)
	for index := 1; index <= 6; index++ {
		group.Go(func() {
			entry, err := newCacheEntry(cacheDir, "search", retentionTestVersion, retentionTestKey(index))
			if err == nil {
				err = writeSearchStoreSidecar(t.Context(), entry, "digest", newCache("gh/acme/widget", "prefix:", fmt.Sprintf("tree-%d", index)))
			}
			errs <- err
		})
	}
	group.Wait()
	close(errs)
	for err := range errs {
		if err != nil {
			t.Fatal(err)
		}
	}
	if len(publishedAt) != 6 {
		t.Fatalf("premise: every publish must be observed, got %d", len(publishedAt))
	}
	names := make([]string, 0, len(publishedAt))
	for name := range publishedAt {
		names = append(names, name)
	}
	sort.Slice(names, func(i, j int) bool {
		if !publishedAt[names[i]].Equal(publishedAt[names[j]]) {
			return publishedAt[names[i]].After(publishedAt[names[j]])
		}
		return names[i] < names[j]
	})
	survivors := retentionTestStores(t, cacheDir)
	if len(survivors) < 2 || len(survivors) > 3 {
		t.Fatalf("want K stores plus at most the last publisher's own, got %v", survivors)
	}
	present := map[string]bool{}
	for _, name := range survivors {
		present[name] = true
	}
	for _, name := range names[:2] {
		if !present[name] {
			t.Fatalf("newest store %s was evicted; survivors %v, newest-first %v", name, survivors, names)
		}
	}
	temporaries, _ := filepath.Glob(filepath.Join(cacheDir, "search", retentionTestVersion, ".store-*"))
	if len(temporaries) != 0 {
		t.Fatalf("temporaries left behind: %v", temporaries)
	}
}

// ENTIRE_GRAPH_SEARCH_STORE_KEEP follows the repository's override convention:
// unset or unparseable keeps the default, 0 or negative turns retention off.
func TestSearchStoreRetentionKeepOverride(t *testing.T) {
	for _, tc := range []struct {
		value string
		set   bool
		want  int
	}{
		{set: false, want: defaultSearchStoreKeep},
		{value: "5", set: true, want: 5},
		{value: " 2 ", set: true, want: 2},
		{value: "0", set: true, want: 0},
		{value: "-1", set: true, want: 0},
		{value: "three", set: true, want: defaultSearchStoreKeep},
	} {
		if tc.set {
			t.Setenv(searchStoreKeepEnv, tc.value)
		} else {
			t.Setenv(searchStoreKeepEnv, "")
			if err := os.Unsetenv(searchStoreKeepEnv); err != nil {
				t.Fatal(err)
			}
		}
		if got := resolveSearchStoreKeep(); got != tc.want {
			t.Fatalf("%s=%q (set=%v): got %d want %d", searchStoreKeepEnv, tc.value, tc.set, got, tc.want)
		}
	}

	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "0")
	newCache := retentionTestCache(t)
	cacheDir := t.TempDir()
	for index := 1; index <= 4; index++ {
		publishRetentionTestStore(t, cacheDir, retentionTestKey(index), newCache("gh/acme/widget", "prefix:", fmt.Sprintf("tree-%d", index)), "digest")
	}
	if got := retentionTestStores(t, cacheDir); len(got) != 4 {
		t.Fatalf("retention off must evict nothing, got %v", got)
	}
}

func TestStoreRetentionDiscardsEarlyValidation(t *testing.T) {
	t.Setenv(searchStoreKeepEnv, "1")
	path := t.TempDir()
	dir, err := os.OpenRoot(path)
	if err != nil {
		t.Fatal(err)
	}
	defer dir.Close()
	var wg sync.WaitGroup
	if prepareStoreRetention(t.Context(), dir, path, &wg) != nil {
		t.Fatal("empty directory scheduled validation")
	}
	if err := os.WriteFile(filepath.Join(path, retentionTestKey(1)+".sqlite"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	result := prepareStoreRetention(t.Context(), dir, path, &wg)
	if result == nil {
		t.Fatal("expected validation")
	}
	wg.Wait()
	if _, ok := <-result; ok {
		t.Fatal("completed validation survived until a later Git operation")
	}
}

// Use real linked repositories: synthetic headers alone cannot prove the
// local grouping, the slot exceptions or the warm index cleanup path.
func retentionRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	initDiffPolicyRepo(t, repo)
	for i := range 5 {
		if err := os.WriteFile(filepath.Join(repo, fmt.Sprintf("unit%d.go", i)), fmt.Appendf(nil, "package p\nfunc F%d() {}\n", i), 0600); err != nil {
			t.Fatal(err)
		}
	}
	return repo
}

func retentionCommit(t *testing.T, repo string, i int) {
	t.Helper()
	if err := os.WriteFile(filepath.Join(repo, "note.md"), fmt.Appendf(nil, "%s %d", filepath.Base(repo), i), 0600); err != nil {
		t.Fatal(err)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-qm", "step")
}

func retentionIndex(t *testing.T, repo, cache string, wantHit bool) {
	t.Helper()
	_, hit, err := PreindexProviderSnapshot(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull}, cache)
	if err != nil || hit != wantHit {
		t.Fatalf("index hit %v, want %v: %v", hit, wantHit, err)
	}
}

// retentionIndexForCleanup is for assertions that require cleanup to make
// progress within a fixed number of index calls. Start at wall time to
// preserve fixture ages, then keep slow I/O from consuming the time budget.
// The file budget still applies. Deadline tests use the real clock.
func retentionIndexForCleanup(t *testing.T, repo, cache string, wantHit bool) {
	t.Helper()
	now := time.Now()
	synctest.Test(t, func(t *testing.T) {
		time.Sleep(now.Sub(time.Now()))
		retentionIndex(t, repo, cache, wantHit)
	})
}

func retentionCount(t *testing.T, cache string, low, high int) {
	t.Helper()
	for _, suffix := range []string{".json.gz", ".counts.json", ".text", ".sqlite"} {
		files, err := filepath.Glob(filepath.Join(cache, "search", searchSnapshotCacheVersion(), "*"+suffix))
		files = slices.DeleteFunc(files, func(path string) bool { return cacheStagingName(filepath.Base(path)) })
		if err != nil || len(files) < low || len(files) > high {
			t.Fatalf("%s: got %d, want %d..%d: %v", suffix, len(files), low, high, err)
		}
	}
}

func TestSearchStoreRetentionLocalWorktrees(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "3")
	repo, cache := retentionRepo(t), t.TempDir()
	for i := range 6 {
		retentionCommit(t, repo, i)
		retentionIndexForCleanup(t, repo, cache, false)
	}
	retentionCount(t, cache, 3, 3)
	retentionIndex(t, repo, cache, true)
	retentionIndex(t, repo, cache, true)
	retentionCount(t, cache, 3, 3)
	var linked []string
	for _, name := range []string{"b", "c"} {
		path := filepath.Join(t.TempDir(), name)
		git(t, repo, "worktree", "add", "-q", "--detach", path)
		linked = append(linked, path)
		for i := range 3 {
			retentionCommit(t, path, i)
			retentionIndexForCleanup(t, path, cache, false)
		}
	}
	retentionCount(t, cache, 3, 5)
	for _, path := range append(linked, repo) {
		retentionIndex(t, path, cache, true)
	}
	for _, path := range linked {
		git(t, repo, "worktree", "remove", path)
	}
	retentionIndexForCleanup(t, repo, cache, true)
	retentionCount(t, cache, 1, 1)
}

func TestSearchStoreRetentionStorelessAndBusy(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "2")
	newCache := retentionTestCache(t)
	cache := t.TempDir()
	dir, _ := openRetentionTestDirectory(t, cache)
	for i := range 3 {
		key := retentionTestKey(i)
		entry, err := newCacheEntry(cache, "search", retentionTestVersion, key)
		if err != nil {
			t.Fatal(err)
		}
		if err := writeSearchSnapshot(entry, *newCache("gh/acme/widget", "prefix:", fmt.Sprint(i))); err != nil {
			t.Fatal(err)
		}
		ageRetentionTestStore(t, filepath.Join(cache, entry.relative), time.Now().Add(time.Duration(i-5)*time.Hour))
		for _, ext := range []string{".text", ".counts.json", ".extra"} {
			if err := dir.WriteFile(key+ext, []byte("ok"), 0600); err != nil {
				t.Fatal(err)
			}
		}
	}
	lock, err := acquireCompleteBuildLock(t.Context(), cache, "search", retentionTestVersion, retentionTestKey(0))
	if err != nil || lock == nil {
		t.Fatalf("lock: %v", err)
	}
	defer lock.release()
	publishRetentionTestStore(t, cache, retentionTestKey(3), newCache("gh/acme/widget", "prefix:", "3"), "digest")
	for i := range 3 {
		for _, ext := range []string{".json.gz", ".text", ".counts.json", ".extra"} {
			_, err := dir.Stat(retentionTestKey(i) + ext)
			if (i == 1 && !errors.Is(err, fs.ErrNotExist)) || (i != 1 && err != nil) {
				t.Fatalf("key %d%s: %v", i, ext, err)
			}
		}
	}
}

// A separate process is necessary here: it owns independent OS locks and
// SQLite connections. Hold a real reader across both publication streams.
func TestSearchStoreRetentionProcesses(t *testing.T) {
	const worker = "GRAPH_RETENTION_TEST_WORKER"
	if repo := os.Getenv(worker); repo != "" {
		cache := os.Getenv("GRAPH_RETENTION_TEST_DIR")
		for i := range 3 {
			retentionCommit(t, repo, i)
			retentionIndex(t, repo, cache, false)
		}
		return
	}
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "1")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 10)
	retentionIndex(t, repo, cache, false)
	stores, err := filepath.Glob(filepath.Join(cache, "search", searchSnapshotCacheVersion(), "*.sqlite"))
	if err != nil || len(stores) != 1 {
		t.Fatalf("seed store: %v", err)
	}
	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(stores[0])+"?immutable=1&mode=ro")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	db.SetMaxOpenConns(1)
	read := func() {
		var count int
		if err := db.QueryRow("SELECT count(*) FROM brain_symbols_v1").Scan(&count); err != nil || count != 5 {
			t.Fatalf("reader: %d %v", count, err)
		}
	}
	read()
	other := filepath.Join(t.TempDir(), "linked")
	git(t, repo, "worktree", "add", "-q", "--detach", other)
	cmd := exec.CommandContext(t.Context(), os.Args[0], "-test.run=^TestSearchStoreRetentionProcesses$")
	cmd.Env = append(os.Environ(), worker+"="+other, "GRAPH_RETENTION_TEST_DIR="+cache)
	var log strings.Builder
	cmd.Stderr = &log
	cmd.Stdout = &log
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if cmd.ProcessState == nil {
			_ = cmd.Wait()
		}
	})
	for i := range 3 {
		retentionCommit(t, repo, i)
		retentionIndex(t, repo, cache, false)
		read()
	}
	if err := cmd.Wait(); err != nil {
		t.Fatalf("publisher: %v %s", err, log.String())
	}
	read()
	retentionIndex(t, repo, cache, true)
	retentionIndex(t, other, cache, true)
}

func TestSearchStoreRetentionReclaim(t *testing.T) {
	repo, cache := retentionRepo(t), t.TempDir()
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "0")
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	linked := filepath.Join(t.TempDir(), "gone")
	git(t, repo, "worktree", "add", "-q", "--detach", linked)
	retentionCommit(t, linked, 1)
	retentionIndex(t, linked, cache, false)
	git(t, repo, "worktree", "remove", linked)
	retentionIndex(t, repo, cache, true)
	retentionCount(t, cache, 2, 2)
	t.Setenv(searchStoreKeepEnv, "3")
	version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
	stale := plantCacheFile(t, version, testStagingName, 48*time.Hour)
	fresh := plantCacheFile(t, version, testStagingName2, time.Minute)
	report, err := PruneCache(t.Context(), cache, CachePruneOptions{OlderThan: 30 * 24 * time.Hour, DryRun: true})
	if err != nil || report.ReclaimableFiles != 5 || report.RemovedFiles != 1 {
		t.Fatalf("prune report: %+v %v", report, err)
	}
	retentionCount(t, cache, 2, 2)
	assertCacheFile(t, stale, true)
	retentionCommit(t, repo, 2)
	retentionIndexForCleanup(t, repo, cache, false)
	assertCacheFile(t, stale, false)
	assertCacheFile(t, fresh, true)
	if err := os.Remove(fresh); err != nil {
		t.Fatal(err)
	}
	retentionCount(t, cache, 2, 2)
}

func TestSearchStoreRetentionBudget(t *testing.T) {
	b := newReclaimBudget()
	b.left = 1
	if !b.take() || b.take() {
		t.Fatal("file limit ignored")
	}
	b = newReclaimBudget()
	b.until = time.Now().Add(-time.Second)
	if b.take() {
		t.Fatal("expired pass ran")
	}
}

func TestSearchStoreRetentionDisabledStores(t *testing.T) {
	repo, cache := retentionRepo(t), t.TempDir()
	t.Setenv(searchStoreEnv, "0")
	t.Setenv(searchStoreKeepEnv, "1")
	for i := range 3 {
		retentionCommit(t, repo, i)
		retentionIndexForCleanup(t, repo, cache, false)
	}
	files, err := filepath.Glob(filepath.Join(cache, "search", searchSnapshotCacheVersion(), "*.json.gz"))
	if err != nil || len(files) != 1 {
		t.Fatalf("storeless snapshots: %d, %v", len(files), err)
	}
	retentionIndex(t, repo, cache, true)
}

// A process can replace a snapshot before acquiring the store retention
// lock. Reusing its name is insufficient evidence that it is still ours.
func TestSearchStoreRetentionReplacedSnapshot(t *testing.T) {
	dir, _ := openRetentionTestDirectory(t, t.TempDir())
	key := retentionTestKey(1)
	name := key + ".json.gz"
	if err := dir.WriteFile(name, []byte("old"), 0600); err != nil {
		t.Fatal(err)
	}
	info, err := dir.Stat(name)
	if err != nil {
		t.Fatal(err)
	}
	candidate := searchStoreCandidate{name: name, modTime: info.ModTime(), info: info}
	if err := dir.WriteFile("new", []byte("new"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := dir.Rename("new", name); err != nil {
		t.Fatal(err)
	}
	if err := removeSearchCandidate(dir, candidate, nil, (*os.Root).Remove); !errors.Is(err, errBuildLockBusy) {
		t.Fatalf("replacement: %v", err)
	}
	if data, err := dir.ReadFile(name); err != nil || string(data) != "new" {
		t.Fatalf("replacement lost: %q %v", data, err)
	}
}

func TestSearchStoreRetentionSharedTreeProjection(t *testing.T) {
	repo, cache := retentionRepo(t), t.TempDir()
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "1")
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	other := filepath.Join(t.TempDir(), "linked")
	git(t, repo, "worktree", "add", "-q", "--detach", other)
	retentionIndex(t, other, cache, true)
	retentionCount(t, cache, 1, 2)
	git(t, repo, "worktree", "remove", other)
	retentionIndexForCleanup(t, repo, cache, true)
	retentionCount(t, cache, 1, 1)
}

func TestSearchStoreRetentionSharedConsumers(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "3")
	for _, move := range []bool{true, false} {
		t.Run(fmt.Sprintf("move=%t", move), func(t *testing.T) {
			repo, cache := retentionRepo(t), t.TempDir()
			retentionCommit(t, repo, 1)
			old := filepath.Join(t.TempDir(), "review")
			git(t, repo, "worktree", "add", "-q", "--detach", old)
			retentionIndex(t, old, cache, false)
			current := repo
			if move {
				current = filepath.Join(t.TempDir(), "review")
				git(t, repo, "worktree", "move", old, current)
			}
			retentionIndex(t, current, cache, true)
			if !move {
				git(t, repo, "worktree", "remove", old)
			}
			report, err := PruneCache(t.Context(), cache, CachePruneOptions{OlderThan: 30 * 24 * time.Hour, DryRun: true})
			if err != nil || report.ReclaimableFiles != 0 {
				t.Errorf("live snapshot reported missing: %+v %v", report, err)
			}
			other := retentionRepo(t)
			retentionCommit(t, other, 2)
			retentionIndex(t, other, cache, false)
			retentionIndex(t, current, cache, true)
			retentionCommit(t, current, 3)
			retentionIndex(t, current, cache, false)
			git(t, current, "checkout", "-q", "--detach", "HEAD~1")
			retentionIndex(t, current, cache, true)
		})
	}
}

func TestSearchStoreRetentionIndexBudget(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "3")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	linked := filepath.Join(t.TempDir(), "gone")
	git(t, repo, "worktree", "add", "-q", "--detach", linked)
	retentionCommit(t, linked, 1)
	retentionIndex(t, linked, cache, false)
	git(t, repo, "worktree", "remove", linked)
	version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
	for i := range 255 {
		plantCacheFile(t, version, fmt.Sprintf(".snapshot-%04x7fffffff%020x.json.gz", stagingOwnerTag, i), 48*time.Hour)
	}
	before, err := os.ReadDir(version)
	if err != nil {
		t.Fatal(err)
	}
	retentionIndexForCleanup(t, repo, cache, true)
	removed := 0
	for _, f := range before {
		if _, err := os.Stat(filepath.Join(version, f.Name())); errors.Is(err, fs.ErrNotExist) {
			removed++
		}
	}
	if removed == 0 || removed > 256 {
		t.Errorf("one warm index removed %d files", removed)
	}
	retentionIndexForCleanup(t, repo, cache, true)
	retentionCount(t, cache, 1, 1)
}

func TestSearchStoreRetentionPausedWriter(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "3")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 1)
	retentionIndex(t, repo, cache, false)
	version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
	dir, err := os.OpenRoot(version)
	if err != nil {
		t.Fatal(err)
	}
	defer dir.Close()
	file, name, err := createRootTemp(dir, "snapshot")
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	if _, err := file.WriteString("partial"); err != nil {
		t.Fatal(err)
	}
	active := filepath.Join(version, name)
	ageRetentionTestStore(t, active, time.Now().Add(-48*time.Hour))
	dead := plantCacheFile(t, version, testStagingName2, 48*time.Hour)
	retentionIndexForCleanup(t, repo, cache, true)
	assertCacheFile(t, dead, false)
	assertCacheFile(t, active, true)
	if _, err := file.WriteString("more"); err != nil {
		t.Fatal(err)
	}
	if err := file.Close(); err != nil {
		t.Fatal(err)
	}
	if err := dir.Rename(name, "published"); err != nil {
		t.Fatal(err)
	}
}

func TestSearchStoreRetentionProjectionWindow(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "2")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	linked := filepath.Join(t.TempDir(), "projection")
	git(t, repo, "worktree", "add", "-q", "--detach", linked)
	retentionIndex(t, linked, cache, true)
	git(t, linked, "checkout", "-q", "--detach")
	retentionCommit(t, linked, 1)
	retentionCommit(t, repo, 2)
	retentionIndexForCleanup(t, repo, cache, false)
	retentionCount(t, cache, 2, 3)
	retentionCommit(t, repo, 3)
	retentionIndexForCleanup(t, repo, cache, false)
	retentionCount(t, cache, 2, 2)
}

func TestSearchStoreRetentionFallbackScope(t *testing.T) {
	repo := retentionRepo(t)
	nested := filepath.Join(repo, "a", "b")
	if err := os.MkdirAll(nested, 0700); err != nil {
		t.Fatal(err)
	}
	for _, scope := range []string{"path:" + nested, "prefix:a/b/"} {
		if got := retentionCheckout(nested, scope); got != repo {
			t.Fatalf("checkout for %q: %s", scope, got)
		}
	}
	if got := retentionCheckout(nested, "path:"+repo); got != "" {
		t.Fatalf("mismatched scope: %s", got)
	}
}

func TestSearchStoreRetentionExpiredDuringRemoval(t *testing.T) {
	dir, _ := openRetentionTestDirectory(t, t.TempDir())
	key := retentionTestKey(4)
	files := []string{key + ".sqlite", key + ".json.gz", key + ".text"}
	for _, name := range files {
		if err := dir.WriteFile(name, []byte("entry"), 0600); err != nil {
			t.Fatal(err)
		}
	}
	info, err := dir.Lstat(files[0])
	if err != nil {
		t.Fatal(err)
	}
	budget := newReclaimBudget()
	budget.until = time.Now().Add(time.Hour)
	c := searchStoreCandidate{name: files[0], info: info, files: files, modTime: info.ModTime(), reclaim: true}
	calls := 0
	err = removeSearchCandidate(dir, c, &budget, func(dir *os.Root, name string) error {
		calls++
		budget.until = time.Now().Add(-time.Second)
		return dir.Remove(name)
	})
	if !errors.Is(err, context.DeadlineExceeded) || calls != 1 {
		t.Fatalf("removal after deadline: %d %v", calls, err)
	}
}

func TestSearchStoreRetentionOversizedOrphan(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "3")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	linked := filepath.Join(t.TempDir(), "large")
	git(t, repo, "worktree", "add", "-q", "--detach", linked)
	retentionCommit(t, linked, 1)
	retentionIndex(t, linked, cache, false)
	git(t, repo, "worktree", "remove", linked)
	version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
	dir, err := os.OpenRoot(version)
	if err != nil {
		t.Fatal(err)
	}
	defer dir.Close()
	missing := missingSearchKeys(t.Context(), dir)
	if len(missing) != 1 {
		t.Fatalf("missing keys: %v", missing)
	}
	for key := range missing {
		for i := range 300 {
			plantCacheFile(t, version, fmt.Sprintf("%s.extra%d", key, i), time.Hour)
		}
		retentionIndex(t, repo, cache, true)
		files, err := filepath.Glob(filepath.Join(version, key+".*"))
		if err != nil {
			t.Fatal(err)
		}
		if got := len(slices.DeleteFunc(files, func(name string) bool { return !cacheArtifactName(filepath.Base(name)) })); got != 304 {
			t.Fatalf("oversized key split across publications: %d", got)
		}
	}
}

func TestSearchStoreRetentionLegacyWriter(t *testing.T) {
	if runtime.GOOS != "darwin" && runtime.GOOS != "linux" && runtime.GOOS != "windows" {
		return
	}
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "3")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 1)
	retentionIndex(t, repo, cache, false)
	version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
	name := filepath.Join(version, testStagingName)
	file, err := os.Create(name)
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	if _, err := file.WriteString("partial"); err != nil {
		t.Fatal(err)
	}
	ageRetentionTestStore(t, name, time.Now().Add(-48*time.Hour))
	retentionIndexForCleanup(t, repo, cache, true)
	assertCacheFile(t, name, true)
	if err := file.Close(); err != nil {
		t.Fatal(err)
	}
	retentionIndexForCleanup(t, repo, cache, true)
	assertCacheFile(t, name, false)
}

// A warm hit must progress past permanent build locks and unrelated keys.
func TestSearchStoreRetentionLargeDirectory(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "3")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	other := filepath.Join(t.TempDir(), "other")
	git(t, repo, "worktree", "add", "-q", "--detach", other)
	retentionCommit(t, other, 1)
	retentionIndex(t, other, cache, false)
	git(t, repo, "worktree", "remove", other)
	version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
	for i := range 260 {
		plantCacheFile(t, version, retentionTestKey(i)+".build.lock", time.Hour)
	}
	var stale []string
	for _, dir := range []string{version, filepath.Join(cache, "records", providerRecordsCacheVersion()), filepath.Join(cache, "stats", "v5"), filepath.Join(cache, "extraction", extractionVersion())} {
		stale = append(stale, plantCacheFile(t, dir, testStagingName, 48*time.Hour))
	}
	retentionIndexForCleanup(t, repo, cache, true)
	retentionCount(t, cache, 1, 1)
	for _, name := range stale {
		assertCacheFile(t, name, false)
	}
	for i := range 260 {
		assertCacheFile(t, filepath.Join(version, retentionTestKey(i)+".build.lock"), true)
	}
}

// A second common directory can reuse the exact same snapshot key.
// Each group drops its own claim only after the tree leaves its window.
func TestSearchStoreRetentionIndependentWindows(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "2")
	for _, same := range []bool{false, true} {
		t.Run(fmt.Sprintf("same-prefix=%t", same), func(t *testing.T) {
			a, b, cache := retentionRepo(t), retentionRepo(t), t.TempDir()
			if same {
				renamed := filepath.Join(t.TempDir(), filepath.Base(a))
				if err := os.Rename(b, renamed); err != nil {
					t.Fatal(err)
				}
				b = renamed
			}
			step := func(repo string, n int, hit bool) {
				if err := os.WriteFile(filepath.Join(repo, "note.md"), fmt.Appendf(nil, "step %d", n), 0600); err != nil {
					t.Fatal(err)
				}
				git(t, repo, "add", ".")
				git(t, repo, "commit", "-qm", "step")
				retentionIndexForCleanup(t, repo, cache, hit)
			}
			for i := range 5 {
				step(a, i, false)
				step(b, i, true)
			}
			if same {
				retentionCount(t, cache, 2, 2)
			} else {
				retentionCount(t, cache, 2, 4)
			}
			for i := range 3 {
				step(a, i+5, false)
			}
			retentionIndex(t, b, cache, true)
		})
	}
}

func TestSearchStoreRetentionRetryCompanion(t *testing.T) {
	dir, _ := openRetentionTestDirectory(t, t.TempDir())
	key := retentionTestKey(3)
	files := []string{key + ".sqlite", key + ".json.gz", key + ".counts.json", key + ".text"}
	for _, name := range files {
		if err := dir.WriteFile(name, []byte("data"), 0600); err != nil {
			t.Fatal(err)
		}
	}
	info, err := dir.Lstat(files[0])
	if err != nil {
		t.Fatal(err)
	}
	counts, err := dir.Lstat(files[2])
	if err != nil {
		t.Fatal(err)
	}
	c := searchStoreCandidate{name: files[0], info: info, modTime: info.ModTime(), files: files, counts: counts}
	err = removeSearchCandidate(dir, c, nil, func(dir *os.Root, name string) error {
		if name == key+".text" {
			return fs.ErrPermission
		}
		return dir.Remove(name)
	})
	if !errors.Is(err, fs.ErrPermission) {
		t.Fatalf("companion error: %v", err)
	}
	for _, ext := range []string{".json.gz", ".counts.json", ".text"} {
		if _, err := dir.Lstat(key + ext); err != nil {
			t.Errorf("lost %s before retry: %v", ext, err)
		}
	}
}

func TestSearchStoreRetentionLegacyWorktree(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "1")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	linked := filepath.Join(t.TempDir(), "linked")
	git(t, repo, "worktree", "add", "-q", "--detach", linked)
	retentionIndex(t, linked, cache, true)
	version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
	counts, err := filepath.Glob(filepath.Join(version, "*.counts.json"))
	if err != nil || len(counts) != 1 {
		t.Fatalf("counts %v: %v", counts, err)
	}
	if err := os.WriteFile(counts[0], []byte(`{"symbols":5,"relations":0}`), 0600); err != nil {
		t.Fatal(err)
	}
	git(t, repo, "worktree", "remove", linked)
	retentionCommit(t, repo, 1)
	retentionIndexForCleanup(t, repo, cache, false)
	retentionCount(t, cache, 1, 1)
}

// Only the identity should be needed to place a legacy local snapshot.
// A reader which continues into the array will fail on the incomplete tail.
func TestSearchStoreRetentionLegacyPrefix(t *testing.T) {
	dir, _ := openRetentionTestDirectory(t, t.TempDir())
	name := retentionTestKey(17) + ".json.gz"
	file, err := dir.OpenFile(name, os.O_CREATE|os.O_WRONLY, 0600)
	if err != nil {
		t.Fatal(err)
	}
	w := gzip.NewWriter(file)
	if _, err := w.Write([]byte(`{"tree":"old","snapshot":{"header":{"repo_key":"local/source","repo_root":"/source"},"symbols":[`)); err != nil {
		t.Fatal(err)
	}
	if err := w.Close(); err != nil {
		t.Fatal(err)
	}
	if err := file.Close(); err != nil {
		t.Fatal(err)
	}
	h, _, tree, err := snapshotIdentity(t.Context(), dir, name, false)
	if err != nil || tree != "old" || h.RepoKey != "local/source" {
		t.Fatalf("identity %v %s: %v", h, tree, err)
	}
}

func TestSearchStoreRetentionOverflow(t *testing.T) {
	dir, _ := openRetentionTestDirectory(t, t.TempDir())
	var owners []snapshotConsumer
	for i := range 64 {
		owners = append(owners, snapshotConsumer{Group: dir.Name(), Admin: filepath.Join(dir.Name(), "worktrees", fmt.Sprint(i)), Key: fmt.Sprintf("local/review-%d", i)})
	}
	name := retentionTestKey(2) + ".counts.json"
	n := 7
	if err := publishCounts(dir, name, searchSnapshotCounts{Symbols: &n, Relations: &n, Retention: &snapshotRetention{Consumers: owners}}); err != nil {
		t.Fatal(err)
	}
	if info, err := dir.Lstat(name); err != nil || info.Size() > searchSnapshotCountsMaxBytes {
		t.Fatalf("unbounded counts %v %v", info, err)
	}
	if meta := readSnapshotRetention(dir, name); meta == nil || !slices.Equal(meta.Consumers, owners) {
		t.Fatalf("incomplete ownership: %+v", meta)
	}
}

func TestSearchStoreRetentionWarmDeadline(t *testing.T) {
	repo, cache := retentionRepo(t), t.TempDir()
	t.Setenv(searchStoreKeepEnv, "3")
	t.Setenv(searchStoreEnv, "1")
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	linked := filepath.Join(t.TempDir(), "gone")
	git(t, repo, "worktree", "add", "-q", "--detach", linked)
	retentionCommit(t, linked, 1)
	retentionIndex(t, linked, cache, false)
	git(t, repo, "worktree", "remove", linked)
	dir := filepath.Join(cache, "search", searchSnapshotCacheVersion())
	entries, err := filepath.Glob(filepath.Join(dir, "*.json.gz"))
	if err != nil || len(entries) != 2 {
		t.Fatal(entries, err)
	}
	entry, err := newCacheEntry(cache, "search", searchSnapshotCacheVersion(), filepath.Base(entries[0])[:64])
	if err != nil {
		t.Fatal(err)
	}
	var cached cachedSearchSnapshot
	cached.Snapshot.Header.RepoKey = "local/" + filepath.Base(repo)
	cached.Snapshot.Header.RepoRoot = repo
	command := &indexReclaim{files: 256, remaining: -time.Second}
	retainSearchSnapshot(context.WithValue(t.Context(), reclaimBudgetKey{}, command), entry, &cached, true)
	if command.pass == nil || command.pass.left != 256 {
		t.Fatal("an expired warm pass examined another file")
	}
	retentionCount(t, cache, 2, 2)
	retentionIndexForCleanup(t, repo, cache, true)
	retentionCount(t, cache, 1, 1)
}

func TestSearchStoreRetentionCountsReuse(t *testing.T) {
	entry := truncationTestEntry(t)
	counts := searchSnapshotCountsEntryFor(entry)
	var cached cachedSearchSnapshot
	write := func() fs.FileInfo {
		if err := writeSearchSnapshotCounts(entry, cached); err != nil {
			t.Fatal(err)
		}
		info, err := os.Stat(filepath.Join(counts.root, counts.relative))
		if err != nil {
			t.Fatal(err)
		}
		return info
	}
	first := write()
	if !os.SameFile(first, write()) {
		t.Fatal("identical counts replaced")
	}
	cached.Snapshot.Header.Stats.Symbols++
	if os.SameFile(first, write()) {
		t.Fatal("changed counts reused")
	}
	if got, _, ok := readSearchSnapshotCounts(entry); !ok || got != 1 {
		t.Fatalf("symbols %d, valid %v", got, ok)
	}
}

func TestSearchStoreRetentionScanProgress(t *testing.T) {
	dir, _ := openRetentionTestDirectory(t, t.TempDir())
	for i := range 300 {
		if err := dir.WriteFile(retentionTestKey(i)+".counts.json", []byte("{}"), 0600); err != nil {
			t.Fatal(err)
		}
	}
	seen := map[string]bool{}
	for range 12 {
		b := newReclaimBudget()
		b.left = 32
		b.scan(dir, "reclaim.cursor", func(name string) bool { return strings.HasSuffix(name, ".counts.json") }, func(name string) { seen[name] = true })
	}
	if len(seen) != 300 {
		t.Fatalf("repeated discovery reached %d of 300 files", len(seen))
	}
}

func TestSearchStoreRetentionMissingLegacyCounts(t *testing.T) {
	t.Setenv(searchStoreKeepEnv, "3")
	t.Setenv(searchStoreEnv, "0")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	linked := filepath.Join(t.TempDir(), "legacy")
	git(t, repo, "worktree", "add", "-q", "--detach", linked)
	retentionCommit(t, linked, 1)
	retentionIndex(t, linked, cache, false)
	git(t, repo, "worktree", "remove", linked)
	version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
	dir, err := os.OpenRoot(version)
	if err != nil {
		t.Fatal(err)
	}
	defer dir.Close()
	missing := missingSearchKeys(t.Context(), dir)
	if len(missing) != 1 {
		t.Fatal(missing)
	}
	for key := range missing {
		if err := bumpCacheGeneration(cache, "search", searchSnapshotCacheVersion(), key); err != nil {
			t.Fatal(err)
		}
		if err := dir.Remove(key + ".counts.json"); err != nil {
			t.Fatal(err)
		}
		report, err := PruneCache(t.Context(), cache, CachePruneOptions{OlderThan: 30 * 24 * time.Hour, DryRun: true})
		if err != nil || report.ReclaimableFiles != 2 || report.RemovedFiles != 0 {
			t.Fatalf("legacy report: %+v %v", report, err)
		}
		retentionIndexForCleanup(t, repo, cache, true)
		assertCacheFile(t, filepath.Join(version, key+".json.gz"), false)
		assertCacheFile(t, cacheGenerationMarkerPath(t, cache, key), true)
	}
}

// A retired publisher is not enough to remove a tree checked out by
// another worktree which has not run its first index yet.
func TestSearchStoreRetentionLinkedHead(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "3")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	a, b := filepath.Join(t.TempDir(), "a"), filepath.Join(t.TempDir(), "b")
	git(t, repo, "worktree", "add", "-q", "--detach", a)
	retentionCommit(t, a, 1)
	retentionIndex(t, a, cache, false)
	git(t, a, "worktree", "add", "-q", "--detach", b)
	git(t, repo, "worktree", "remove", a)
	retentionIndex(t, repo, cache, true)
	retentionCount(t, cache, 2, 2)
	retentionIndex(t, b, cache, true)
}

func TestSearchStoreRetentionBusyDirectory(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "3")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	dir, err := os.OpenRoot(filepath.Join(cache, "search", searchSnapshotCacheVersion()))
	if err != nil {
		t.Fatal(err)
	}
	defer dir.Close()
	lock := tryCacheLock(dir, searchStoreRetentionLockName)
	if lock == nil {
		t.Fatal("could not hold publication lock")
	}
	defer lock.release()
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	done := make(chan error, 1)
	go func() {
		_, hit, err := PreindexProviderSnapshot(ctx, repo, "test", ProviderSnapshotOptions{Profile: ProfileFull}, cache)
		if !hit && err == nil {
			err = errors.New("expected warm hit")
		}
		done <- err
	}()
	select {
	case err := <-done:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(4 * time.Second):
		cancel()
		<-done
		t.Fatal("warm hit waited for directory lock")
	}
}

func TestSearchStoreRetentionBusyHitReportsDeferredRepair(t *testing.T) {
	t.Setenv(searchStoreEnv, "0")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
	files, err := filepath.Glob(filepath.Join(version, "*.json.gz"))
	if err != nil || len(files) != 1 {
		t.Fatalf("snapshots %v: %v", files, err)
	}
	key := strings.TrimSuffix(filepath.Base(files[0]), ".json.gz")
	dir := mustOpenRoot(t, version)
	lock := tryCacheLock(dir, key+".build.lock")
	if lock == nil {
		t.Fatal("pin failed")
	}
	defer lock.release()
	t.Setenv(searchStoreEnv, "1")
	var stats IndexStoreStats
	snapshot, hit, err := PreindexProviderSnapshot(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull, IndexStore: &stats}, cache)
	if err != nil || !hit || stats.Mode != "failed" || !slices.ContainsFunc(snapshot.Header.Warnings, func(w ProviderWarning) bool {
		return w.Code == SearchStoreUnavailableCode && strings.Contains(w.Detail, "deferred")
	}) {
		t.Fatalf("hit %v err %v stats %+v warnings %+v", hit, err, stats, snapshot.Header.Warnings)
	}
	lock.release()
	retentionIndex(t, repo, cache, true)
	assertCacheFile(t, filepath.Join(version, key+".sqlite"), true)
}

func TestSearchStoreRetentionLegacyLimit(t *testing.T) {
	dir, path := openRetentionTestDirectory(t, t.TempDir())
	key := retentionTestKey(90)
	f, err := dir.Create(key + ".json.gz")
	if err != nil {
		t.Fatal(err)
	}
	w := gzip.NewWriter(f)
	if _, err := w.Write([]byte(`{"tree":"old","snapshot":{"header":{"repo_key":"gh/a/b"},"symbols":["` + strings.Repeat("a", 128<<10) + `"]},"repo_scope":"prefix:"}`)); err != nil {
		t.Fatal(err)
	}
	if err := w.Close(); err != nil {
		t.Fatal(err)
	}
	if err := f.Close(); err != nil {
		t.Fatal(err)
	}
	n := 11
	counts := key + ".counts.json"
	if err := publishCounts(dir, counts, searchSnapshotCounts{Symbols: &n}); err != nil {
		t.Fatal(err)
	}
	list := func(b *reclaimBudget, want int) {
		t.Helper()
		entries, err := listPublishedSearchEntries(t.Context(), dir, searchStoreRetention{group: searchStoreRetentionGroup("gh/a/b", "prefix:")}, b)
		if err != nil || len(entries) != want {
			t.Fatalf("unexpected entries in %s: %v %v", path, entries, err)
		}
	}
	b := newReclaimBudget()
	b.left = 0
	list(&b, 0)
	if record := readRetentionCounts(dir, counts); record == nil || record.Retention != nil {
		t.Fatal("exhausted budget attempted conversion")
	}
	b = newReclaimBudget()
	list(&b, 1)
	record := readRetentionCounts(dir, counts)
	if record == nil || record.Retention == nil || record.Retention.Scope != "prefix:" || record.Symbols == nil || *record.Symbols != n {
		t.Fatalf("legacy counts %+v", record)
	}
	b = newReclaimBudget()
	list(&b, 1)
	if b.left != reclaimFiles {
		t.Fatal("repeated a completed conversion")
	}
}

func TestSearchStoreRetentionLegacyScopeBackfill(t *testing.T) {
	t.Setenv(searchStoreEnv, "0")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 0)
	git(t, repo, "remote", "add", "origin", "https://github.com/entireio/entire-graph.git")
	retentionIndex(t, repo, cache, false)
	version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
	files, err := filepath.Glob(filepath.Join(version, "*.counts.json"))
	if err != nil || len(files) != 1 {
		t.Fatalf("counts %v: %v", files, err)
	}
	dir := mustOpenRoot(t, version)
	name := filepath.Base(files[0])
	record := readRetentionCounts(dir, name)
	if record == nil || record.Retention == nil || record.Retention.Scope == "" || strings.HasPrefix(record.Retention.Header.RepoKey, "local/") {
		t.Fatalf("hosted identity missing: %+v", record)
	}
	want := record.Retention
	record.Retention = nil
	if err := publishCounts(dir, name, *record); err != nil {
		t.Fatal(err)
	}
	retentionIndex(t, repo, cache, true)
	got := readRetentionCounts(dir, name)
	if got == nil || got.Retention == nil || got.Retention.Scope != want.Scope || got.Retention.Tree != want.Tree || got.Retention.Header != want.Header {
		t.Fatalf("recovered %+v, want %+v", got, want)
	}
}

func TestSearchStoreRetentionLegacyClone(t *testing.T) {
	for _, enabled := range []string{"0", "1"} {
		for _, mode := range []string{"hit", "force", "damaged"} {
			t.Run("store="+enabled+"/"+mode, func(t *testing.T) {
				t.Setenv(searchStoreEnv, enabled)
				t.Setenv(searchStoreKeepEnv, "3")
				a, other, cache := retentionRepo(t), retentionRepo(t), t.TempDir()
				b := filepath.Join(t.TempDir(), filepath.Base(a))
				if err := os.Rename(other, b); err != nil {
					t.Fatal(err)
				}
				retentionCommit(t, a, 0)
				retentionCommit(t, b, 0)
				retentionIndex(t, a, cache, false)
				version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
				dir := mustOpenRoot(t, version)
				names, err := filepath.Glob(filepath.Join(version, "*.counts.json"))
				if err != nil || len(names) != 1 {
					t.Fatal(names, err)
				}
				name := filepath.Base(names[0])
				record := readRetentionCounts(dir, name)
				first := record.Retention.Consumers[0]
				record.Retention = nil
				if err := publishCounts(dir, name, *record); err != nil {
					t.Fatal(err)
				}
				if mode == "damaged" {
					if err := dir.WriteFile(name, []byte("{"), 0600); err != nil {
						t.Fatal(err)
					}
				}
				if mode == "hit" {
					retentionIndex(t, b, cache, true)
				} else {
					snapshot, hit, err := PreindexProviderSnapshot(t.Context(), b, "test", ProviderSnapshotOptions{Profile: ProfileFull, ForceRebuild: true}, cache)
					if err != nil || hit {
						t.Fatal(hit, err)
					}
					got := readRetentionCounts(dir, name)
					stats := snapshot.Header.Stats
					if got == nil || got.Symbols == nil || *got.Symbols != stats.Symbols || got.Relations == nil || *got.Relations != stats.Relations {
						t.Fatalf("lost totals: %+v", got)
					}
				}
				meta := readSnapshotRetention(dir, name)
				if meta == nil || len(meta.Consumers) != 2 || !slices.Contains(meta.Consumers, first) {
					t.Fatalf("lost original claim: %+v", meta)
				}
				if mode == "damaged" {
					// The rebuilt snapshot now names B. A second damaged counts
					// file must retain A from the surviving shared list.
					if err := dir.WriteFile(name, []byte("{"), 0600); err != nil {
						t.Fatal(err)
					}
					retentionIndex(t, b, cache, true)
					if got := readSnapshotRetention(dir, name); got == nil || !slices.Equal(got.Consumers, meta.Consumers) {
						t.Fatalf("lost shared claims: %+v", got)
					}
				}
				for i := 1; i <= 4; i++ {
					retentionCommit(t, b, i)
					retentionIndexForCleanup(t, b, cache, false)
				}
				meta = readSnapshotRetention(dir, name)
				if meta == nil || !slices.Equal(meta.Consumers, []snapshotConsumer{first}) {
					t.Fatalf("wrong surviving claim: %+v", meta)
				}
				if saved := readCountsFile(dir, name[:64]+".owners.json", maxRetentionBytes); saved == nil || saved.Retention == nil || !slices.Equal(saved.Retention.Consumers, meta.Consumers) {
					t.Fatalf("stale saved claim: %+v", saved)
				}
				assertCacheFile(t, filepath.Join(version, name[:64]+".sqlite"), enabled == "1")
				retentionIndex(t, a, cache, true)
			})
		}
	}
}

func TestSearchStoreRetentionBusyAvailable(t *testing.T) {
	for _, hosted := range []bool{true, false} {
		t.Run(fmt.Sprintf("hosted=%t", hosted), func(t *testing.T) {
			t.Setenv(searchStoreEnv, "1")
			repo, cache := retentionRepo(t), t.TempDir()
			if hosted {
				git(t, repo, "remote", "add", "origin", "https://github.com/entireio/entire-graph.git")
			}
			retentionCommit(t, repo, 0)
			retentionIndex(t, repo, cache, false)
			version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
			dir := mustOpenRoot(t, version)
			files, err := filepath.Glob(filepath.Join(version, "*.sqlite"))
			if err != nil || len(files) != 1 {
				t.Fatal(files, err)
			}
			lock := tryCacheLock(dir, filepath.Base(files[0])[:64]+".build.lock")
			if lock == nil {
				t.Fatal("pin failed")
			}
			defer lock.release()
			for enabled, want := range map[string]string{"1": "cache_hit", "0": "disabled"} {
				t.Setenv(searchStoreEnv, enabled)
				var stats IndexStoreStats
				snapshot, hit, err := PreindexProviderSnapshot(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull, IndexStore: &stats}, cache)
				if err != nil || !hit || stats.Mode != want || slices.ContainsFunc(snapshot.Header.Warnings, func(w ProviderWarning) bool {
					return w.Code == SearchStoreUnavailableCode
				}) {
					t.Fatalf("hit %v err %v want %s stats %+v warnings %+v", hit, err, want, stats, snapshot.Header.Warnings)
				}
			}
		})
	}
}

func TestSearchStoreRetentionOwnerProgress(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "3")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	linked := filepath.Join(t.TempDir(), "retired")
	git(t, repo, "worktree", "add", "-q", "--detach", linked)
	retentionCommit(t, linked, 1)
	retentionIndex(t, linked, cache, false)
	git(t, repo, "worktree", "remove", linked)
	version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
	dir := mustOpenRoot(t, version)
	missing := missingSearchKeys(t.Context(), dir)
	if len(missing) != 1 {
		t.Fatal(missing)
	}
	for key := range missing {
		name := key + ".counts.json"
		record := readRetentionCounts(dir, name)
		owner := record.Retention.Consumers[0]
		for i := range 259 {
			owner.Admin = filepath.Join(owner.Group, "worktrees", fmt.Sprint(i))
			record.Retention.Consumers = append(record.Retention.Consumers, owner)
		}
		if err := publishCounts(dir, name, *record); err != nil {
			t.Fatal(err)
		}
		retentionIndexForCleanup(t, repo, cache, true)
		meta := readSnapshotRetention(dir, name)
		if meta == nil || len(meta.Consumers) == 0 || len(meta.Consumers) >= 260 {
			t.Fatalf("expected a smaller nonempty owner list: %+v", meta)
		}
		for range 2 {
			retentionIndexForCleanup(t, repo, cache, true)
		}
		for _, suffix := range []string{".json.gz", ".counts.json", ".text", ".owners.json", ".sqlite"} {
			assertCacheFile(t, filepath.Join(version, key+suffix), false)
		}
	}
	retentionCount(t, cache, 1, 1)
}

// A large owner's file can change before the counts pointer is replaced.
// A stale compaction or removal must not erase the new checkout's claim.
func TestSearchStoreRetentionOwnerGeneration(t *testing.T) {
	dir, _ := openRetentionTestDirectory(t, t.TempDir())
	key := retentionTestKey(10)
	name := key + ".counts.json"
	meta := &snapshotRetention{Tree: "tree"}
	for i := range 260 {
		meta.Consumers = append(meta.Consumers, snapshotConsumer{Group: dir.Name(), Admin: filepath.Join(dir.Name(), "worktrees", fmt.Sprint(i)), Key: "local/shared"})
	}
	if err := publishCounts(dir, name, searchSnapshotCounts{Retention: meta}); err != nil {
		t.Fatal(err)
	}
	info, err := dir.Lstat(name)
	if err != nil {
		t.Fatal(err)
	}
	c := searchStoreCandidate{name: name, counts: info, info: info, modTime: info.ModTime(), owners: meta.Consumers}
	meta.Consumers = append(meta.Consumers, snapshotConsumer{Group: dir.Name(), Admin: dir.Name(), Key: "local/shared"})
	other := retentionTestKey(11)
	if err := publishCounts(dir, other+".counts.json", searchSnapshotCounts{Retention: meta}); err != nil {
		t.Fatal(err)
	}
	if err := dir.Rename(other+".owners.json", key+".owners.json"); err != nil {
		t.Fatal(err)
	}
	if err := removeSearchCandidate(dir, c, nil, (*os.Root).Remove); !errors.Is(err, errBuildLockBusy) {
		t.Fatalf("new claim did not prevent removal: %v", err)
	}
	b := newReclaimBudget()
	retired, kept := meta.retirement(&b, func(string) bool { return true })
	if retired[""] || retired["local/shared"] || !slices.Contains(kept, meta.Consumers[260]) || len(kept) >= 261 {
		t.Fatalf("unchecked claim lost or pass stalled: %v, kept %d", retired, len(kept))
	}
}

func TestSearchStoreRetentionRepairCounts(t *testing.T) {
	for _, hosted := range []bool{false, true} {
		t.Run(fmt.Sprint("hosted=", hosted), func(t *testing.T) {
			repo, cache := retentionRepo(t), t.TempDir()
			retentionCommit(t, repo, 1)
			if hosted {
				git(t, repo, "remote", "add", "origin", "https://github.com/entireio/entire-graph.git")
			}
			retentionIndex(t, repo, cache, false)
			version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
			dir := mustOpenRoot(t, version)
			files, err := filepath.Glob(filepath.Join(version, "*.counts.json"))
			if err != nil || len(files) != 1 {
				t.Fatal(files, err)
			}
			name := filepath.Base(files[0])
			want := readRetentionCounts(dir, name)
			for _, data := range []string{"{", `{"padding":"` + strings.Repeat("x", 5000) + `"}`, `{"external_retention":true}`} {
				for _, force := range []bool{true, false} {
					if err := dir.WriteFile(name, []byte(data), 0600); err != nil {
						t.Fatal(err)
					}
					_, hit, err := PreindexProviderSnapshot(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull, ForceRebuild: force}, cache)
					if err != nil || hit == force {
						t.Fatal(hit, err)
					}
					got := readRetentionCounts(dir, name)
					if got == nil || got.Symbols == nil || got.Relations == nil || *got.Symbols != *want.Symbols || *got.Relations != *want.Relations || got.Retention == nil || got.Retention.Tree != want.Retention.Tree || got.Retention.Scope != want.Retention.Scope || !slices.Equal(got.Retention.Consumers, want.Retention.Consumers) {
						t.Fatalf("force %v, damaged bytes %d, repaired %+v", force, len(data), got)
					}
				}
			}
		})
	}
}

// Force the race between validation and pinning without depending on
// scheduling. A surviving lock file alone cannot prove a durable hit.
func TestSearchStoreRetentionHitGeneration(t *testing.T) {
	for _, enabled := range []string{"0", "1"} {
		for _, replace := range []bool{false, true} {
			t.Run(fmt.Sprintf("store=%s/replace=%t", enabled, replace), func(t *testing.T) {
				t.Setenv(searchStoreEnv, enabled)
				repo, cache := retentionRepo(t), t.TempDir()
				retentionCommit(t, repo, 0)
				retentionIndex(t, repo, cache, false)
				version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
				dir := mustOpenRoot(t, version)
				files, err := filepath.Glob(filepath.Join(version, "*.json.gz"))
				if err != nil || len(files) != 1 {
					t.Fatal(files, err)
				}
				key := filepath.Base(files[0])[:64]
				entry, err := newCacheEntry(cache, "search", searchSnapshotCacheVersion(), key)
				if err != nil {
					t.Fatal(err)
				}
				ran := false
				t.Cleanup(func() { beforeSearchHitPin = nil })
				beforeSearchHitPin = func() {
					ran = true
					if replace {
						lock := tryCacheLock(dir, key+".build.lock")
						if lock == nil {
							t.Fatal("could not replace snapshot")
						}
						defer lock.release()
						cached, err := readSearchSnapshot(entry)
						if err != nil {
							t.Fatal(err)
						}
						cached.Snapshot.Symbols[0].Name = "Replacement"
						if err := writeSearchSnapshot(entry, cached); err != nil {
							t.Fatal(err)
						}
						return
					}
					names := []string{key + ".json.gz", key + ".counts.json", key + ".text"}
					if enabled == "1" {
						names = append(names, key+".sqlite")
					}
					info, err := dir.Lstat(key + ".counts.json")
					if err != nil {
						t.Fatal(err)
					}
					c, ok := listedSearchEntry(dir, key, names, info)
					if !ok {
						t.Fatal("entry not listed")
					}
					if err := removeSearchCandidate(dir, c, nil, (*os.Root).Remove); err != nil {
						t.Fatal(err)
					}
				}
				got, hit, err := PreindexProviderSnapshot(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull}, cache)
				beforeSearchHitPin = nil
				if err != nil || !ran || hit != replace || len(got.Symbols) == 0 || (got.Symbols[0].Name == "Replacement") != replace {
					t.Fatalf("ran %v hit %v err %v symbols %+v", ran, hit, err, got.Symbols)
				}
				assertCacheFile(t, files[0], true)
				assertCacheFile(t, filepath.Join(version, key+".sqlite"), enabled == "1")
				again, hit, err := PreindexProviderSnapshot(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull}, cache)
				if err != nil || !hit || len(again.Symbols) == 0 || again.Symbols[0].Name != got.Symbols[0].Name {
					t.Fatalf("durable hit %v err %v symbols %+v", hit, err, again.Symbols)
				}
			})
		}
	}
}

// A single long string would miss the cost of skipping thousands of
// separate objects and the risk of accepting a nested scope.
func TestSearchStoreRetentionLegacyProgress(t *testing.T) {
	dir, _ := openRetentionTestDirectory(t, t.TempDir())
	key := retentionTestKey(95)
	write := func(key, scope string, n int) {
		t.Helper()
		f, err := dir.Create(key + ".json.gz")
		if err != nil {
			t.Fatal(err)
		}
		w, err := gzip.NewWriterLevel(f, gzip.BestSpeed)
		if err != nil {
			t.Fatal(err)
		}
		w.Comment = "snapshot"
		if _, err = fmt.Fprintf(w, `{"tree":"old","snapshot":{"Header":{"repo_key":"gh/a/b","stats":{"symbols":30001,"relations":30001}},"Symbols":[%s{}]},"repo_scope":%q}`, strings.Repeat(`{"tree":"other","repo_scope":"prefix:wrong/"},`, n), scope); err != nil {
			t.Fatal(err)
		}
		if err = w.Close(); err != nil {
			t.Fatal(err)
		}
		if err = f.Close(); err != nil {
			t.Fatal(err)
		}
	}
	name := key + ".counts.json"
	write(key, "prefix:first/", (8<<20)/40)
	if err := dir.WriteFile(name, []byte("{"), 0600); err != nil {
		t.Fatal(err)
	}
	before, err := dir.Lstat(name)
	if err != nil {
		t.Fatal(err)
	}
	b := newReclaimBudget()
	info := before
	got := upgradeLegacySnapshot(t.Context(), dir, key, &b, &info, true)
	if got == nil || got.Retention.Scope != "prefix:first/" || got.Retention.Tree != "old" || got.Symbols == nil || *got.Symbols != 30001 || got.Relations == nil || *got.Relations != 30001 {
		t.Fatalf("wrong identity or totals: %+v", got)
	}
	committed, err := dir.Lstat(name)
	if err != nil || !os.SameFile(info, committed) || os.SameFile(info, before) {
		t.Fatal("wrong committed generation", err)
	}
	b = newReclaimBudget()
	r := searchStoreRetention{group: searchStoreRetentionGroup("gh/a/b", "prefix:first/"), keep: 1, maxBytes: searchStoreRetainBytes, remove: (*os.Root).Remove}
	entries, err := listPublishedSearchEntries(t.Context(), dir, r, &b)
	snapshot, statErr := dir.Lstat(key + ".json.gz")
	if err != nil || statErr != nil || len(entries) != 1 || !entries[0].modTime.Equal(snapshot.ModTime()) || b.left != reclaimFiles {
		t.Fatal("expected reuse and snapshot modification time", entries, err, statErr)
	}

	// The oversized entry has a newer counts file than its peer's snapshot.
	// A different outer scope must never displace either of them.
	other, newer := retentionTestKey(96), retentionTestKey(97)
	write(other, "prefix:wrong/", 1)
	write(newer, "prefix:first/", 1)
	for i, k := range []string{key, newer, other} {
		ageRetentionTestStore(t, filepath.Join(dir.Name(), k+".json.gz"), time.Now().Add(time.Duration(i-4)*time.Hour))
	}
	// Start eviction with no usable metadata for the unchanged large file.
	snapshot, err = dir.Lstat(key + ".json.gz")
	if err != nil {
		t.Fatal(err)
	}
	hint := fmt.Appendf(nil, `{"deferred":{"Size":%d,"Modified":%d}}`, snapshot.Size(), snapshot.ModTime().UnixNano())
	if err := dir.WriteFile(name, hint, 0600); err != nil {
		t.Fatal(err)
	}
	for range 3 {
		if _, err := evictSearchStoreSidecars(t.Context(), dir, dir.Name(), r); err != nil {
			t.Fatal(err)
		}
		if _, err := dir.Lstat(key + ".json.gz"); errors.Is(err, fs.ErrNotExist) {
			break
		}
	}
	assertCacheFile(t, filepath.Join(dir.Name(), key+".json.gz"), false)
	assertCacheFile(t, filepath.Join(dir.Name(), name), false)
	for _, k := range []string{other, newer} {
		assertCacheFile(t, filepath.Join(dir.Name(), k+".json.gz"), true)
	}
}

func TestSearchStoreRetentionLegacyIntegrity(t *testing.T) {
	dir, _ := openRetentionTestDirectory(t, t.TempDir())
	key := retentionTestKey(98)
	name := key + ".json.gz"
	writeCachedSnapshotFile(t, filepath.Join(dir.Name(), name), *retentionTestCache(t)("gh/a/b", "prefix:", "old"))
	data, err := dir.ReadFile(name)
	if err != nil {
		t.Fatal(err)
	}
	cancelled, cancel := context.WithCancel(t.Context())
	cancel()
	check := func(ctx context.Context) {
		t.Helper()
		b := newReclaimBudget()
		var info fs.FileInfo
		if upgradeLegacySnapshot(ctx, dir, key, &b, &info, true) != nil || info != nil {
			t.Fatal("accepted incomplete identity")
		}
		assertCacheFile(t, filepath.Join(dir.Name(), key+".counts.json"), false)
	}
	check(cancelled)
	data[len(data)-8] ^= 1
	if err := dir.WriteFile(name, data, 0600); err != nil {
		t.Fatal(err)
	}
	check(t.Context())
}

// retentionReader checks cancellation on each read. Count those checks
// to distinguish reusing a verification result from decoding the stream again.
type legacyReadProbe struct {
	context.Context
	checks int
}

func (p *legacyReadProbe) Err() error {
	p.checks++
	return p.Context.Err()
}

func TestSearchStoreRetentionFailedGeneration(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	newCache := retentionTestCache(t)
	for _, repair := range []string{"modified", "size", "store"} {
		t.Run(repair, func(t *testing.T) {
			root := t.TempDir()
			dir, path := openRetentionTestDirectory(t, root)
			key := retentionTestKey(99)
			name, store := key+".json.gz", key+".sqlite"
			cache := newCache("gh/a/b", "prefix:", "old")
			if repair == "store" {
				publishRetentionTestStore(t, root, key, cache, "digest")
				if err := dir.Rename(store, "pending"); err != nil {
					t.Fatal(err)
				}
				if err := dir.Remove(key + ".counts.json"); err != nil {
					t.Fatal(err)
				}
			}
			file := filepath.Join(path, name)
			writeCachedSnapshotFile(t, file, *cache)
			good, err := dir.ReadFile(name)
			if err != nil {
				t.Fatal(err)
			}
			bad := slices.Clone(good)
			if repair == "size" {
				bad = bad[:len(bad)-4]
			} else {
				bad[len(bad)-8] ^= 1
			}
			if err := dir.WriteFile(name, bad, 0600); err != nil {
				t.Fatal(err)
			}
			stamp := time.Unix(1700000000, 0)
			ageRetentionTestStore(t, file, stamp)
			upgrade := func(ctx context.Context) *searchSnapshotCounts {
				b := newReclaimBudget()
				var info fs.FileInfo
				return upgradeLegacySnapshot(ctx, dir, key, &b, &info, true)
			}
			cancelled, cancel := context.WithCancel(t.Context())
			cancel()
			if upgrade(cancelled) != nil {
				t.Fatal("accepted cancelled read")
			}
			first, again := &legacyReadProbe{Context: t.Context()}, &legacyReadProbe{Context: t.Context()}
			if upgrade(first) != nil || first.checks == 0 || upgrade(again) != nil || again.checks != 0 {
				t.Fatalf("expected one failed verification after cancellation, checks %d then %d", first.checks, again.checks)
			}
			assertCacheFile(t, filepath.Join(path, key+".identity.json"), true)
			if repair == "store" {
				if err := dir.Rename("pending", store); err != nil {
					t.Fatal(err)
				}
			} else {
				if err := dir.WriteFile(name, good, 0600); err != nil {
					t.Fatal(err)
				}
				if repair == "modified" {
					stamp = stamp.Add(time.Hour)
				}
				ageRetentionTestStore(t, file, stamp)
			}
			got := upgrade(t.Context())
			if got == nil || got.Retention.Tree != "old" || got.Retention.Scope != "prefix:" {
				t.Fatalf("repair missed: %+v", got)
			}
			assertCacheFile(t, filepath.Join(path, key+".identity.json"), false)
		})
	}
}

func TestSearchStoreRetentionVerifiedGeneration(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	newCache := retentionTestCache(t)
	for _, repair := range []string{"counts", "checkout", "replacement", "store"} {
		t.Run(repair, func(t *testing.T) {
			root, repo := t.TempDir(), retentionRepo(t)
			dir, path := openRetentionTestDirectory(t, root)
			key := retentionTestKey(101)
			counts, store := key+".counts.json", key+".sqlite"
			file := filepath.Join(path, key+".json.gz")
			hosted := newCache("gh/a/b", "prefix:", "new")
			if repair == "store" {
				publishRetentionTestStore(t, root, key, hosted, "digest")
				if err := dir.Rename(store, "pending"); err != nil {
					t.Fatal(err)
				}
			}
			local := newCache("local/old", "", "old")
			local.Snapshot.Header.RepoRoot = repo
			writeCachedSnapshotFile(t, file, *local)
			admin := filepath.Join(repo, ".git")
			if repair == "checkout" {
				if err := os.Rename(admin, admin+".saved"); err != nil {
					t.Fatal(err)
				}
			} else if err := dir.WriteFile(counts, []byte("{"), 0600); err != nil {
				t.Fatal(err)
			}
			upgrade := func(ctx context.Context) *searchSnapshotCounts {
				b := newReclaimBudget()
				var info fs.FileInfo
				return upgradeLegacySnapshot(ctx, dir, key, &b, &info, true)
			}
			first, again := &legacyReadProbe{Context: t.Context()}, &legacyReadProbe{Context: t.Context()}
			if upgrade(first) != nil || first.checks == 0 || upgrade(again) != nil || again.checks != 0 {
				t.Fatalf("expected one verification while ownership is unavailable, checks %d then %d", first.checks, again.checks)
			}
			if repair == "checkout" {
				assertCacheFile(t, filepath.Join(path, counts), false)
			} else if data, err := dir.ReadFile(counts); err != nil || string(data) != "{" {
				t.Fatal("damaged claims overwritten", string(data), err)
			}
			switch repair {
			case "counts":
				if err := dir.Remove(counts); err != nil {
					t.Fatal(err)
				}
			case "checkout":
				if err := os.Rename(admin+".saved", admin); err != nil {
					t.Fatal(err)
				}
			case "replacement":
				writeCachedSnapshotFile(t, file+".new", *hosted)
				if err := dir.Rename(key+".json.gz.new", key+".json.gz"); err != nil {
					t.Fatal(err)
				}
			case "store":
				if err := dir.Rename("pending", store); err != nil {
					t.Fatal(err)
				}
			}
			got := upgrade(t.Context())
			if got == nil || got.Retention == nil {
				t.Fatal("ownership recovery did not retry")
			}
			assertCacheFile(t, filepath.Join(path, key+".identity.json"), false)
			meta := got.Retention
			if repair == "counts" || repair == "checkout" {
				if meta.Tree != "old" || meta.Scope != "path:"+repo || len(meta.Consumers) != 1 || got.Symbols == nil || *got.Symbols != local.Snapshot.Header.Stats.Symbols {
					t.Fatalf("lost local identity or totals: %+v", got)
				}
			} else if meta.Tree != "new" || meta.Scope != "prefix:" || meta.Header.RepoKey != "gh/a/b" {
				t.Fatalf("stale identity: %+v", meta)
			}
		})
	}
}

func TestSearchStoreRetentionHostedLocalFallback(t *testing.T) {
	dir, _ := openRetentionTestDirectory(t, t.TempDir())
	repo := retentionRepo(t)
	key := retentionTestKey(100)
	f, err := dir.Create(key + ".json.gz")
	if err != nil {
		t.Fatal(err)
	}
	w := gzip.NewWriter(f)
	if _, err := fmt.Fprintf(w, `{"tree":"old","snapshot":{"header":{"repo_key":"local/old","repo_root":%q}}}`, repo); err != nil {
		t.Fatal(err)
	}
	if err := w.Close(); err != nil {
		t.Fatal(err)
	}
	if err := f.Close(); err != nil {
		t.Fatal(err)
	}
	r := searchStoreRetention{group: searchStoreRetentionGroup("gh/a/b", "prefix:")}
	for pass := range 2 {
		b := newReclaimBudget()
		entries, err := listPublishedSearchEntries(t.Context(), dir, r, &b)
		if err != nil || len(entries) != 0 || (pass == 1 && b.left != reclaimFiles) {
			t.Fatalf("pass %d: entries %v, remaining %d, err %v", pass, entries, b.left, err)
		}
		meta := readSnapshotRetention(dir, key+".counts.json")
		if meta == nil || meta.Scope != "path:"+repo || len(meta.Consumers) != 1 {
			t.Fatalf("missing local ownership: %+v", meta)
		}
	}
}

func TestSearchStoreRetentionSelectiveGeneration(t *testing.T) {
	t.Setenv(searchStoreKeepEnv, "1")
	for _, retired := range []bool{false, true} {
		t.Run(fmt.Sprintf("retired=%t", retired), func(t *testing.T) {
			f := newGenerationMarkerFixture(t)
			index := func(force bool) {
				t.Helper()
				options := f.complete()
				options.ForceRebuild = force
				if _, hit, err := PreindexProviderSnapshot(t.Context(), f.repo, "v", options, f.cacheDir); err != nil || hit {
					t.Fatal(hit, err)
				}
			}
			if retired {
				late := readCachedSnapshotFile(t, f.derivedPath)
				for i := range late.Snapshot.Symbols {
					late.Snapshot.Symbols[i].Name = "EarlierView"
				}
				index(true)
				if err := os.MkdirAll(filepath.Dir(f.derivedPath), 0700); err != nil {
					t.Fatal(err)
				}
				writeCachedSnapshotFile(t, f.derivedPath, late)
			}
			retentionCommit(t, f.repo, 1)
			index(false)
			assertCacheFile(t, filepath.Join(filepath.Dir(f.markerPath), f.completeKey+".json.gz"), false)
			assertCacheFile(t, f.derivedPath, true)
			git(t, f.repo, "checkout", "-q", "--detach", "HEAD^")
			got, hit, err := loadOrBuildSearchSnapshot(t.Context(), f.repo, "v", f.selective(), f.cacheDir, false, nil)
			if err != nil || snapshotHasSymbolNamed(got, "EarlierView") || !snapshotHasSymbolNamed(got, "Alpha") || (!retired && !hit) {
				t.Fatalf("hit %v err %v symbols %+v", hit, err, got.Symbols)
			}
			assertCacheFile(t, f.markerPath, retired)
		})
	}
}
