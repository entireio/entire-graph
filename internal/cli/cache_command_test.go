package cli

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/entireio/entire-graph/internal/sem"
)

var plantedStagingName = ".snapshot-" + strings.Repeat("0a", 16) + ".json.gz"

func plantAged(t *testing.T, path string, age time.Duration) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte("left by a killed run"), 0o600); err != nil {
		t.Fatal(err)
	}
	when := time.Now().Add(-age)
	if err := os.Chtimes(path, when, when); err != nil {
		t.Fatal(err)
	}
}

// singleSubdir names the one directory below dir, failing otherwise.
func singleSubdir(t *testing.T, dir string) string {
	t.Helper()
	entries, err := os.ReadDir(dir)
	if err != nil {
		t.Fatal(err)
	}
	var dirs []string
	for _, entry := range entries {
		if entry.IsDir() {
			dirs = append(dirs, entry.Name())
		}
	}
	if len(dirs) != 1 {
		t.Fatalf("%s holds directories %v, want exactly one", dir, dirs)
	}
	return dirs[0]
}

// The trail's third fixture: staging files a killed run left in the cache are
// gone after one `index`, while a fresh one (a live writer's) stays.
func TestIndexSweepsPlantedStaleStagingFiles(t *testing.T) {
	repo := cacheLocationRepo(t)
	// Learn this build's version directory name from a throwaway cache.
	probe := t.TempDir()
	runIndexJSON(t, EntireEnv{}, "--repo", repo, "--head", "--cache-dir", probe, "--format", "json")
	version := singleSubdir(t, filepath.Join(probe, "search"))

	// A fresh cache root, so this process's maintenance throttle has not seen it.
	cacheDir := t.TempDir()
	stale := filepath.Join(cacheDir, "search", version, plantedStagingName)
	staleGroup := filepath.Join(cacheDir, "search", version, strings.Repeat("ab", 32), ".index-"+strings.Repeat("0b", 16)+".json.gz")
	fresh := filepath.Join(cacheDir, "search", version, ".counts-"+strings.Repeat("0c", 16)+".json.gz")
	plantAged(t, stale, 48*time.Hour)
	plantAged(t, staleGroup, 48*time.Hour)
	plantAged(t, fresh, time.Minute)

	runIndexJSON(t, EntireEnv{}, "--repo", repo, "--head", "--cache-dir", cacheDir, "--format", "json")
	for _, path := range []string{stale, staleGroup} {
		if _, err := os.Lstat(path); !os.IsNotExist(err) {
			t.Fatalf("stale staging file %s survived one index: %v", path, err)
		}
	}
	if _, err := os.Lstat(fresh); err != nil {
		t.Fatalf("control: a fresh staging file must survive: %v", err)
	}
}

func TestCachePruneCommandRemovesOldEntries(t *testing.T) {
	cacheDir := t.TempDir()
	old := filepath.Join(cacheDir, "search", "search-snapshot-v1-1", strings.Repeat("ab", 32)+".json.gz")
	fresh := filepath.Join(cacheDir, "search", "search-snapshot-v1-1", strings.Repeat("cd", 32)+".json.gz")
	plantAged(t, old, 10*24*time.Hour)
	plantAged(t, fresh, time.Hour)

	var out bytes.Buffer
	if err := Run(t.Context(), Options{Version: "test", Stdout: &out},
		[]string{"cache", "prune", "--cache-dir", cacheDir, "--older-than", "7d", "--json"}); err != nil {
		t.Fatal(err)
	}
	var result sem.CachePruneResult
	if err := json.Unmarshal(out.Bytes(), &result); err != nil {
		t.Fatalf("decode %q: %v", out.String(), err)
	}
	if result.RemovedFiles != 1 || result.Dir != cacheDir {
		t.Fatalf("prune result = %+v", result)
	}
	if _, err := os.Lstat(old); !os.IsNotExist(err) {
		t.Fatalf("old entry survived prune: %v", err)
	}
	if _, err := os.Lstat(fresh); err != nil {
		t.Fatalf("fresh entry was pruned: %v", err)
	}

	for _, args := range [][]string{
		{"cache"},
		{"cache", "drop"},
		{"cache", "prune", "--cache-dir", cacheDir, "--older-than", "all"},
		{"cache", "prune", "--cache-dir", cacheDir, "stray"},
	} {
		if err := Run(t.Context(), Options{Version: "test", Stdout: &bytes.Buffer{}}, args); err == nil {
			t.Errorf("%q was accepted", args)
		}
	}
}

// The command refuses a cache inside a checkout whose Git metadata the
// provider refuses, and removes nothing there.
func TestCachePruneCommandRefusesHostileCheckout(t *testing.T) {
	repo := cacheLocationRepo(t)
	configPath := filepath.Join(repo, ".git", "config")
	config, err := os.ReadFile(configPath)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(configPath, append(config, []byte("[include]\n\tpath = ../other\n")...), 0o644); err != nil {
		t.Fatal(err)
	}
	old := filepath.Join(repo, "graphcache", "search", "search-snapshot-v1-1", strings.Repeat("ab", 32)+".json.gz")
	plantAged(t, old, 60*24*time.Hour)
	err = Run(t.Context(), Options{Version: "test", Stdout: &bytes.Buffer{}},
		[]string{"cache", "prune", "--repo", repo, "--cache-dir", "graphcache", "--older-than", "1d"})
	if err == nil || !strings.Contains(err.Error(), "refused") {
		t.Fatalf("prune in a refused checkout returned %v, want a refusal", err)
	}
	if _, err := os.Lstat(old); err != nil {
		t.Fatalf("a refused prune removed a file: %v", err)
	}
}

func TestDoctorReportsCacheLocationAndSize(t *testing.T) {
	repo := cacheLocationRepo(t)
	t.Chdir(repo)
	runIndexJSON(t, EntireEnv{}, "--repo", ".", "--head", "--cache-dir", "graphcache", "--format", "json")
	plantAged(t, filepath.Join(repo, "graphcache", "records", "provider-records-v1-1", plantedStagingName), time.Minute)

	var out bytes.Buffer
	if err := Run(t.Context(), Options{Version: "test", Stdout: &out}, []string{"doctor", "--json", "--cache-dir", "graphcache"}); err != nil {
		t.Fatal(err)
	}
	var report struct {
		Cache sem.CacheUsage `json:"cache"`
	}
	if err := json.Unmarshal(out.Bytes(), &report); err != nil {
		t.Fatalf("decode %q: %v", out.String(), err)
	}
	wantDir, err := filepath.EvalSymlinks(filepath.Join(repo, "graphcache"))
	if err != nil {
		t.Fatal(err)
	}
	gotDir, err := filepath.EvalSymlinks(report.Cache.Dir)
	if err != nil {
		t.Fatalf("doctor reported cache dir %q: %v", report.Cache.Dir, err)
	}
	if gotDir != wantDir || !report.Cache.Exists || report.Cache.Bytes <= 0 || report.Cache.Families["search"] <= 0 || report.Cache.StagingFiles != 1 {
		t.Fatalf("doctor cache report = %+v, want %s with its size", report.Cache, wantDir)
	}

	out.Reset()
	if err := Run(t.Context(), Options{Version: "test", Stdout: &out}, []string{"doctor", "--cache-dir", "graphcache"}); err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"cache_dir=", "cache_exists=true", "cache_bytes=", "cache_files=", "cache_staging_files=1"} {
		if !strings.Contains(out.String(), want) {
			t.Fatalf("doctor text lacks %q:\n%s", want, out.String())
		}
	}
}

// One `index` removes a stale staging file even when an earlier command has
// just refreshed the version use marker, which is what holds back the
// hit-path sweep for an hour.
func TestIndexSweepsStaleStagingAfterTheMarkerWasRefreshed(t *testing.T) {
	repo := cacheLocationRepo(t)
	cacheDir := t.TempDir()
	runIndexJSON(t, EntireEnv{}, "--repo", repo, "--head", "--cache-dir", cacheDir, "--format", "json")
	version := singleSubdir(t, filepath.Join(cacheDir, "search"))
	// Another command recorded a use moments ago, as a query served a hit does.
	plantAged(t, filepath.Join(cacheDir, "search", version, "last-used.marker"), time.Minute)
	stale := filepath.Join(cacheDir, "search", version, ".index-"+strings.Repeat("0d", 16)+".json.gz")
	plantAged(t, stale, 72*time.Hour)

	runIndexJSON(t, EntireEnv{}, "--repo", repo, "--head", "--cache-dir", cacheDir, "--format", "json")
	if _, err := os.Lstat(stale); !os.IsNotExist(err) {
		t.Fatalf("a 72h-old staging file survived an index run within the marker interval: %v", err)
	}
}
