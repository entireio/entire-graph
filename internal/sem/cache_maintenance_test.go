package sem

import (
	"context"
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

	dry, err := PruneCache(t.Context(), cacheDir, CachePruneOptions{OlderThan: 30 * 24 * time.Hour, DryRun: true})
	if err != nil {
		t.Fatal(err)
	}
	if dry.RemovedFiles != 4 || dry.RemovedStagingFiles != 1 || !dry.DryRun {
		t.Fatalf("dry run = %+v, want 4 files of which 1 staging", dry)
	}
	assertCacheFile(t, oldEntry, true)

	result, err := PruneCache(t.Context(), cacheDir, CachePruneOptions{OlderThan: 30 * 24 * time.Hour})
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

	if _, err := PruneCache(t.Context(), cacheDir, CachePruneOptions{OlderThan: 24 * time.Hour}); err != nil {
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
	_, err := PruneCache(t.Context(), cacheDir, CachePruneOptions{OlderThan: 24 * time.Hour})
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
	result, err := PruneCache(t.Context(), cacheDir, CachePruneOptions{OlderThan: 24 * time.Hour})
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

// The write path sweeps only when it refreshes the version use marker, which
// happens at most once per interval across processes: a fresh marker means a
// one-shot command served a hit walks nothing, a stale or missing one lets it
// sweep. Nothing is written beyond the marker itself.
func TestNoteCacheVersionUseSweepsOnlyWhenItRefreshesTheMarker(t *testing.T) {
	for _, tc := range []struct {
		name    string
		marker  time.Duration // marker age; negative means no marker
		survive bool
	}{
		{"fresh marker", time.Minute, true},
		{"stale marker", 2 * cacheVersionUseMarkInterval, false},
		{"no marker", -1, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			cacheDir := t.TempDir()
			version := filepath.Join(cacheDir, "search", searchSnapshotCacheVersion())
			stale := plantCacheFile(t, version, testStagingName, 48*time.Hour)
			if tc.marker >= 0 {
				plantCacheFile(t, version, cacheVersionUseMarkerName, tc.marker)
			}
			noteCacheVersionUse(cacheDir, "search", searchSnapshotCacheVersion())
			assertCacheFile(t, stale, tc.survive)
			entries, err := os.ReadDir(cacheDir)
			if err != nil || len(entries) != 1 || entries[0].Name() != "search" {
				t.Fatalf("the sweep must write nothing in the cache root: %v %v", entries, err)
			}
		})
	}
}

// Only generated version directories are descended into: a directory a person
// put inside a family keeps aged files that merely look generated, while a
// real stats version directory is still swept.
func TestCacheMaintenanceSkipsDirectoriesThatAreNotGeneratedVersions(t *testing.T) {
	cacheDir := t.TempDir()
	fixtures := filepath.Join(cacheDir, "search", "fixtures")
	fixtureArtifact := plantCacheFile(t, fixtures, testArtifactKey+".json", 60*24*time.Hour)
	fixtureStaging := plantCacheFile(t, fixtures, testStagingName, 60*24*time.Hour)
	unversioned := plantCacheFile(t, filepath.Join(cacheDir, "records", "v1"), testStagingName, 60*24*time.Hour)
	statsStaging := plantCacheFile(t, filepath.Join(cacheDir, "stats", "v5"), testStagingName, 60*24*time.Hour)

	sweepStaleCacheStaging(cacheDir, time.Now())
	if _, err := PruneCache(t.Context(), cacheDir, CachePruneOptions{OlderThan: 24 * time.Hour}); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{fixtureArtifact, fixtureStaging, unversioned} {
		assertCacheFile(t, path, true)
	}
	assertCacheFile(t, statsStaging, false)
	for name, want := range map[string]bool{"search-snapshot-v58-35": true, "search-snapshot-v3": true, "fixtures": false, "v1": false} {
		if got := cacheVersionDirectoryName("search", name); got != want {
			t.Errorf("cacheVersionDirectoryName(search, %q) = %v, want %v", name, got, want)
		}
	}
}

// The index path sweeps whatever the marker says; the hit path keeps the
// marker's hourly limit.
func TestIndexCacheVersionUseSweepsDespiteAFreshMarker(t *testing.T) {
	cacheDir := t.TempDir()
	version := filepath.Join(cacheDir, "search", searchSnapshotCacheVersion())
	plantCacheFile(t, version, cacheVersionUseMarkerName, time.Minute)
	stale := plantCacheFile(t, version, testStagingName2, 72*time.Hour)
	noteCacheVersionUse(cacheDir, "search", searchSnapshotCacheVersion())
	assertCacheFile(t, stale, true)
	noteIndexCacheVersionUse(cacheDir, "search", searchSnapshotCacheVersion())
	assertCacheFile(t, stale, false)
}

func TestPruneCacheCancelled(t *testing.T) {
	cache := t.TempDir()
	name := plantCacheFile(t, filepath.Join(cache, "search", searchSnapshotCacheVersion()), testArtifactKey+".json.gz", 48*time.Hour)
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	result, err := PruneCache(ctx, cache, CachePruneOptions{OlderThan: time.Hour})
	if !errors.Is(err, context.Canceled) || result.RemovedFiles != 0 {
		t.Fatalf("prune %+v: %v", result, err)
	}
	assertCacheFile(t, name, true)
}
