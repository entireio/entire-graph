package sem

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

var (
	testStagingName  = ".snapshot-" + strings.Repeat("0a", 16) + ".json.gz"
	testStagingName2 = ".index-" + strings.Repeat("0b", 16) + ".json.gz"
)

var testArtifactKey = strings.Repeat("ab", 32)

// plantCacheFile writes name under dir and backdates it by age.
func plantCacheFile(t *testing.T, dir, name string, age time.Duration) string {
	t.Helper()
	path := filepath.Join(dir, name)
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte("cached bytes"), 0o600); err != nil {
		t.Fatal(err)
	}
	when := time.Now().Add(-age)
	if err := os.Chtimes(path, when, when); err != nil {
		t.Fatal(err)
	}
	return path
}

func assertCacheFile(t *testing.T, path string, want bool) {
	t.Helper()
	_, err := os.Lstat(path)
	if exists := err == nil; exists != want {
		t.Fatalf("%s exists=%v, want %v (err %v)", path, exists, want, err)
	}
}

func cacheSymlinkOrSkip(t *testing.T, target, link string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(link), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(target, link); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
}

func TestCacheStagingNameMatchesOnlyTheTemporaryShape(t *testing.T) {
	for name, want := range map[string]bool{
		testStagingName:  true,
		testStagingName2: true,
		".snapshot-" + strings.Repeat("0a", 16) + ".json":     false,
		".snapshot-" + strings.Repeat("0a", 15) + "0.json.gz": false,
		".snapshot-" + strings.Repeat("0A", 16) + ".json.gz":  false,
		"snapshot-" + strings.Repeat("0a", 16) + ".json.gz":   false,
		".-" + strings.Repeat("0a", 16) + ".json.gz":          false,
		".notes.json.gz":                                      false,
		testArtifactKey + ".json.gz":                          false,
		".write-test-" + strings.Repeat("0a", 16) + ".tmp.gz": false,
	} {
		if got := cacheStagingName(name); got != want {
			t.Errorf("cacheStagingName(%q) = %v, want %v", name, got, want)
		}
	}
}

// The sweep removes staging files past the cutoff in every maintained family,
// version and derived group, and nothing else.
func TestSweepStaleCacheStagingRemovesOnlyStaleStagingFiles(t *testing.T) {
	cacheDir := t.TempDir()
	version := filepath.Join(cacheDir, "search", "search-snapshot-v1-1")
	stale := plantCacheFile(t, version, testStagingName, 48*time.Hour)
	staleGroup := plantCacheFile(t, filepath.Join(version, testArtifactKey), testStagingName2, 48*time.Hour)
	staleRecords := plantCacheFile(t, filepath.Join(cacheDir, "records", "provider-records-v1-1"), testStagingName, 48*time.Hour)
	fresh := plantCacheFile(t, version, testStagingName2, time.Minute)
	artifact := plantCacheFile(t, version, testArtifactKey+".json.gz", 48*time.Hour)
	foreign := plantCacheFile(t, version, ".notes.json.gz", 48*time.Hour)
	unowned := plantCacheFile(t, filepath.Join(cacheDir, "mine"), testStagingName, 48*time.Hour)

	if got := sweepStaleCacheStaging(cacheDir, time.Now()); got != 3 {
		t.Fatalf("swept %d files, want 3", got)
	}
	for _, path := range []string{stale, staleGroup, staleRecords} {
		assertCacheFile(t, path, false)
	}
	for _, path := range []string{fresh, artifact, foreign, unowned} {
		assertCacheFile(t, path, true)
	}
}

// A link inside the cache is never followed: neither a staging-named link to
// an outside file nor a linked family or version directory loses its target.
func TestSweepStaleCacheStagingNeverFollowsLinksOutOfTheCache(t *testing.T) {
	cacheDir := t.TempDir()
	outside := t.TempDir()
	outsideFile := plantCacheFile(t, outside, testStagingName, 48*time.Hour)
	outsideVersion := filepath.Join(t.TempDir(), "version")
	outsideInVersion := plantCacheFile(t, outsideVersion, testStagingName, 48*time.Hour)
	outsideFamily := t.TempDir()
	outsideInFamily := plantCacheFile(t, filepath.Join(outsideFamily, "provider-records-v1-1"), testStagingName, 48*time.Hour)

	cacheSymlinkOrSkip(t, outsideFile, filepath.Join(cacheDir, "search", "search-snapshot-v1-1", testStagingName2))
	cacheSymlinkOrSkip(t, outsideVersion, filepath.Join(cacheDir, "search", "search-snapshot-v2-1"))
	cacheSymlinkOrSkip(t, outsideFamily, filepath.Join(cacheDir, "records"))
	control := plantCacheFile(t, filepath.Join(cacheDir, "search", "search-snapshot-v1-1"), testStagingName, 48*time.Hour)

	sweepStaleCacheStaging(cacheDir, time.Now())
	for _, path := range []string{outsideFile, outsideInVersion, outsideInFamily} {
		assertCacheFile(t, path, true)
	}
	assertCacheFile(t, control, false)
}

// A cache inside a checkout whose Git metadata the provider refuses is not
// swept; the same cache in an accepted checkout is.
func TestSweepStaleCacheStagingSkipsCacheInRefusedCheckout(t *testing.T) {
	for _, tc := range []struct {
		name    string
		extra   string
		survive bool
	}{
		{"accepted", "", false},
		{"refused", "[include]\n\tpath = ../other\n", true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo, gitDir := gitConfigPreflightFixture(t)
			if err := os.WriteFile(filepath.Join(gitDir, "config"), []byte("[core]\n\tbare = false\n"+tc.extra), 0o644); err != nil {
				t.Fatal(err)
			}
			cacheDir := filepath.Join(repo, "graphcache")
			stale := plantCacheFile(t, filepath.Join(cacheDir, "search", "search-snapshot-v1-1"), testStagingName, 48*time.Hour)
			sweepStaleCacheStaging(cacheDir, time.Now())
			assertCacheFile(t, stale, tc.survive)
		})
	}
}

func TestPruneCacheRemovesOldGraphArtifactsAndKeepsEverythingElse(t *testing.T) {
	cacheDir := t.TempDir()
	version := filepath.Join(cacheDir, "search", "search-snapshot-v1-1")
	oldEntry := plantCacheFile(t, version, testArtifactKey+".json.gz", 60*24*time.Hour)
	oldCounts := plantCacheFile(t, version, testArtifactKey+".counts.json", 60*24*time.Hour)
	oldDerived := plantCacheFile(t, filepath.Join(version, testArtifactKey), strings.Repeat("cd", 32)+".json.gz", 60*24*time.Hour)
	oldStaging := plantCacheFile(t, version, testStagingName, 48*time.Hour)
	freshEntry := plantCacheFile(t, version, strings.Repeat("ef", 32)+".json.gz", time.Hour)
	freshStaging := plantCacheFile(t, version, testStagingName2, time.Minute)
	oldLock := plantCacheFile(t, version, strings.Repeat("ef", 32)+".build.lock", 60*24*time.Hour)
	marker := plantCacheFile(t, version, cacheVersionUseMarkerName, 60*24*time.Hour)
	foreignInVersion := plantCacheFile(t, version, "notes.txt", 60*24*time.Hour)
	foreignAtRoot := plantCacheFile(t, cacheDir, testArtifactKey+".json.gz", 60*24*time.Hour)
	foreignFamily := plantCacheFile(t, filepath.Join(cacheDir, "mine", "v1"), testArtifactKey+".json.gz", 60*24*time.Hour)

	dry, err := PruneCache(cacheDir, CachePruneOptions{OlderThan: 30 * 24 * time.Hour, DryRun: true})
	if err != nil {
		t.Fatal(err)
	}
	if dry.RemovedFiles != 4 || dry.RemovedStagingFiles != 1 || !dry.DryRun {
		t.Fatalf("dry run = %+v, want 4 files of which 1 staging", dry)
	}
	assertCacheFile(t, oldEntry, true)

	result, err := PruneCache(cacheDir, CachePruneOptions{OlderThan: 30 * 24 * time.Hour})
	if err != nil {
		t.Fatal(err)
	}
	if result.RemovedFiles != 4 || result.BytesAfter >= result.BytesBefore {
		t.Fatalf("prune = %+v, want 4 files removed and fewer bytes after", result)
	}
	for _, path := range []string{oldEntry, oldCounts, oldDerived, oldStaging} {
		assertCacheFile(t, path, false)
	}
	assertCacheFile(t, filepath.Dir(oldDerived), false)
	for _, path := range []string{freshEntry, freshStaging, oldLock, marker, foreignInVersion, foreignAtRoot, foreignFamily} {
		assertCacheFile(t, path, true)
	}
}

func TestPruneCacheNeverFollowsLinksOutOfTheCache(t *testing.T) {
	cacheDir := t.TempDir()
	outsideFile := plantCacheFile(t, t.TempDir(), "target", 60*24*time.Hour)
	outsideVersion := filepath.Join(t.TempDir(), "version")
	outsideInVersion := plantCacheFile(t, outsideVersion, testArtifactKey+".json.gz", 60*24*time.Hour)
	outsideGroup := filepath.Join(t.TempDir(), "group")
	outsideInGroup := plantCacheFile(t, outsideGroup, testArtifactKey+".json.gz", 60*24*time.Hour)
	outsideFamily := t.TempDir()
	outsideInFamily := plantCacheFile(t, filepath.Join(outsideFamily, "provider-records-v1-1"), testArtifactKey+".json.gz", 60*24*time.Hour)

	version := filepath.Join(cacheDir, "search", "search-snapshot-v1-1")
	cacheSymlinkOrSkip(t, outsideFile, filepath.Join(version, testArtifactKey+".json.gz"))
	cacheSymlinkOrSkip(t, outsideGroup, filepath.Join(version, strings.Repeat("cd", 32)))
	cacheSymlinkOrSkip(t, outsideVersion, filepath.Join(cacheDir, "search", "search-snapshot-v2-1"))
	cacheSymlinkOrSkip(t, outsideFamily, filepath.Join(cacheDir, "records"))
	control := plantCacheFile(t, version, strings.Repeat("ef", 32)+".json.gz", 60*24*time.Hour)

	if _, err := PruneCache(cacheDir, CachePruneOptions{OlderThan: 24 * time.Hour}); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{outsideFile, outsideInVersion, outsideInGroup, outsideInFamily} {
		assertCacheFile(t, path, true)
	}
	assertCacheFile(t, control, false)
}

func TestPruneCacheRefusesCacheInRefusedCheckout(t *testing.T) {
	repo := writeRepoConfig(t, "[include]\n\tpath = ../other\n")
	cacheDir := filepath.Join(repo, "graphcache")
	old := plantCacheFile(t, filepath.Join(cacheDir, "search", "search-snapshot-v1-1"), testArtifactKey+".json.gz", 60*24*time.Hour)
	_, err := PruneCache(cacheDir, CachePruneOptions{OlderThan: 24 * time.Hour})
	if !errors.Is(err, ErrCacheInRefusedCheckout) {
		t.Fatalf("prune error = %v, want ErrCacheInRefusedCheckout", err)
	}
	assertCacheFile(t, old, true)
}

// A version directory whose lock another holder has taken is skipped whole.
func TestPruneCacheSkipsVersionWithLiveLock(t *testing.T) {
	cacheDir := t.TempDir()
	version := filepath.Join(cacheDir, "search", "search-snapshot-v1-1")
	old := plantCacheFile(t, version, testArtifactKey+".json.gz", 60*24*time.Hour)
	lockPath := plantCacheFile(t, version, testArtifactKey+".build.lock", time.Minute)
	lock, err := os.OpenFile(lockPath, os.O_RDWR, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer lock.Close()
	if err := tryLockBuildLockFile(lock); err != nil {
		t.Skipf("build locks unavailable: %v", err)
	}
	defer func() { _ = unlockBuildLockFile(lock) }()
	if !cacheVersionHoldsLiveLock(mustOpenRoot(t, version)) {
		t.Skip("this platform cannot observe a lock held by the same process")
	}
	result, err := PruneCache(cacheDir, CachePruneOptions{OlderThan: 24 * time.Hour})
	if err != nil {
		t.Fatal(err)
	}
	if result.SkippedLockedDirs != 1 {
		t.Fatalf("prune = %+v, want one locked directory skipped", result)
	}
	assertCacheFile(t, old, true)
}

func mustOpenRoot(t *testing.T, dir string) *os.Root {
	t.Helper()
	root, err := os.OpenRoot(dir)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = root.Close() })
	return root
}

func TestMeasureCacheReportsSizeAndStaging(t *testing.T) {
	missing := MeasureCache(filepath.Join(t.TempDir(), "absent"))
	if missing.Exists || missing.Bytes != 0 {
		t.Fatalf("missing cache = %+v", missing)
	}
	cacheDir := t.TempDir()
	plantCacheFile(t, filepath.Join(cacheDir, "search", "search-snapshot-v1-1"), testArtifactKey+".json.gz", time.Hour)
	plantCacheFile(t, filepath.Join(cacheDir, "records", "provider-records-v1-1"), testStagingName, time.Hour)
	plantCacheFile(t, filepath.Join(cacheDir, "mine"), "big", time.Hour)
	outside := plantCacheFile(t, t.TempDir(), "outside", time.Hour)
	cacheSymlinkOrSkip(t, filepath.Dir(outside), filepath.Join(cacheDir, "stats"))
	usage := MeasureCache(cacheDir)
	size := int64(len("cached bytes"))
	if !usage.Exists || usage.Files != 2 || usage.Bytes != 2*size || usage.StagingFiles != 1 ||
		usage.Families["search"] != size || usage.Families["records"] != size || usage.Truncated {
		t.Fatalf("usage = %+v", usage)
	}
}

// The write path walks a cache root at most once per interval across
// processes: a fresh stamp makes the next one-shot command skip the walk,
// and a stale stamp lets it sweep again.
func TestSweepStaleCacheStagingThrottledAcrossProcesses(t *testing.T) {
	cacheDir := t.TempDir()
	version := filepath.Join(cacheDir, "search", "search-snapshot-v1-1")
	first := plantCacheFile(t, version, testStagingName, 48*time.Hour)
	if !sweepStaleCacheStagingThrottled(cacheDir, time.Now()) {
		t.Fatal("the first sweep of a root without a stamp must walk")
	}
	assertCacheFile(t, first, false)

	second := plantCacheFile(t, version, testStagingName2, 48*time.Hour)
	if sweepStaleCacheStagingThrottled(cacheDir, time.Now()) {
		t.Fatal("a sweep within the interval must not walk the cache again")
	}
	assertCacheFile(t, second, true)

	stamp := filepath.Join(cacheDir, cacheStagingSweepStamp)
	old := time.Now().Add(-2 * cacheStagingSweepEvery)
	if err := os.Chtimes(stamp, old, old); err != nil {
		t.Fatal(err)
	}
	if !sweepStaleCacheStagingThrottled(cacheDir, time.Now()) {
		t.Fatal("a stale stamp must let the next sweep walk")
	}
	assertCacheFile(t, second, false)
}

// A link planted at the stamp name is replaced, not written through.
func TestSweepStampNeverWritesThroughALink(t *testing.T) {
	cacheDir := t.TempDir()
	target := plantCacheFile(t, t.TempDir(), "target", 48*time.Hour)
	before, err := os.Stat(target)
	if err != nil {
		t.Fatal(err)
	}
	cacheSymlinkOrSkip(t, target, filepath.Join(cacheDir, cacheStagingSweepStamp))
	sweepStaleCacheStagingThrottled(cacheDir, time.Now())
	after, err := os.Stat(target)
	if err != nil || !after.ModTime().Equal(before.ModTime()) || after.Size() != before.Size() {
		t.Fatalf("the stamp link's target changed: %v %v", after, err)
	}
	if info, err := os.Lstat(filepath.Join(cacheDir, cacheStagingSweepStamp)); err != nil || !info.Mode().IsRegular() {
		t.Fatalf("the stamp must be a regular file after the sweep: %v %v", info, err)
	}
}
