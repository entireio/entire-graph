package sem

import (
	"compress/gzip"
	"encoding/json"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// selectiveCacheArtifacts lists every persisted search artifact except the
// complete entry's own file. It walks the cache instead of rebuilding the path
// so the test pins the BEHAVIOR of `--force`, not the layout the fix happens to
// use to get there.
func selectiveCacheArtifacts(t *testing.T, cacheDir, completeKey string) []string {
	t.Helper()
	root := filepath.Join(cacheDir, "search", searchSnapshotCacheVersion())
	var found []string
	err := filepath.WalkDir(root, func(path string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if entry.IsDir() || !strings.HasSuffix(entry.Name(), ".json.gz") {
			return nil
		}
		if entry.Name() == completeKey+".json.gz" {
			return nil
		}
		found = append(found, path)
		return nil
	})
	if err != nil && !os.IsNotExist(err) {
		t.Fatal(err)
	}
	return found
}

func readCachedSnapshotFile(t *testing.T, path string) cachedSearchSnapshot {
	t.Helper()
	file, err := os.Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	reader, err := gzip.NewReader(file)
	if err != nil {
		t.Fatal(err)
	}
	defer reader.Close()
	var cache cachedSearchSnapshot
	if err := json.NewDecoder(reader).Decode(&cache); err != nil {
		t.Fatal(err)
	}
	return cache
}

func writeCachedSnapshotFile(t *testing.T, path string, cache cachedSearchSnapshot) {
	t.Helper()
	file, err := os.Create(path)
	if err != nil {
		t.Fatal(err)
	}
	writer := gzip.NewWriter(file)
	if err := json.NewEncoder(writer).Encode(cache); err != nil {
		t.Fatal(err)
	}
	if err := writer.Close(); err != nil {
		t.Fatal(err)
	}
	if err := file.Close(); err != nil {
		t.Fatal(err)
	}
}

// selectiveSearchEntryPath is where a selective snapshot is persisted: beneath a
// directory named by the complete entry it was derived from, which is what makes
// the dependent set nameable when that entry is rebuilt. Tests that assert
// persistence ask for the path here rather than spelling it, so the layout lives
// in one place.
func selectiveSearchEntryPath(t *testing.T, cacheDir, absRepo, repositoryKey, providerVersion, tree string, options ProviderSnapshotOptions) string {
	t.Helper()
	completeOptions := options
	completeOptions.OnlyFiles = nil
	completeKey, err := searchSnapshotKey(absRepo, repositoryKey, providerVersion, tree, completeOptions)
	if err != nil {
		t.Fatal(err)
	}
	selectiveKey, err := searchSnapshotKey(absRepo, repositoryKey, providerVersion, tree, options)
	if err != nil {
		t.Fatal(err)
	}
	entry, err := newDerivedCacheEntry(cacheDir, "search", searchSnapshotCacheVersion(), completeKey, selectiveKey)
	if err != nil {
		t.Fatal(err)
	}
	return filepath.Join(entry.root, entry.relative)
}

// persistSelectiveSnapshot plants the one selective entry the query path still
// writes: a selection BUILT because no complete snapshot of the tree existed to
// derive it from and the cold complete build was not allowed. A view derived from
// a complete snapshot is not persisted, so a test that needs a selective entry on
// disk makes it this way, before the complete entry exists.
func persistSelectiveSnapshot(t *testing.T, repo, providerVersion, cacheDir string, options ProviderSnapshotOptions) {
	t.Helper()
	options.coldComplete.disabled = true
	if _, hit, err := loadOrBuildSearchSnapshot(t.Context(), repo, providerVersion, options, cacheDir, false, nil); err != nil || hit {
		t.Fatalf("cold selective build: hit=%v err=%v", hit, err)
	}
}

func snapshotHasSymbolNamed(snapshot ProviderSnapshot, name string) bool {
	for _, symbol := range snapshot.Symbols {
		if symbol.Name == name {
			return true
		}
	}
	return false
}

// `index --force` exists for exactly one situation: a persisted entry is wrong
// and the operator wants it gone. Refreshing the complete entry did not achieve
// that, because a selective search reads its OWN entry before the complete one
// is ever consulted — so the query that motivated the rebuild kept being
// answered from the artifact the rebuild was supposed to replace, for as long as
// HEAD did not move, with nothing in the output to say so.
//
// The two states that must not share an answer here are "before --force" and
// "after --force". The corrupt entry is installed directly, which is the only
// way to reach the state --force is for: a correct build never writes one.
func TestPreindexForceInvalidatesDerivedSelectiveSnapshots(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "a.go", "package a\n\nfunc Alpha() int { return 1 }\n")
	write(t, repo, "b.go", "package a\n\nfunc Beta() int { return 2 }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")

	cacheDir := t.TempDir()
	complete := func() ProviderSnapshotOptions { return ProviderSnapshotOptions{Profile: ProfileFull} }
	selective := func() ProviderSnapshotOptions {
		options := complete()
		options.OnlyFiles = []string{"a.go"}
		return options
	}

	// Persist the selective entry, then preindex the complete one it sits beneath.
	persistSelectiveSnapshot(t, repo, "v", cacheDir, selective())
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "v", complete(), cacheDir); err != nil {
		t.Fatal(err)
	}
	if _, hit, err := loadOrBuildSearchSnapshot(t.Context(), repo, "v", selective(), cacheDir, false, nil); err != nil {
		t.Fatal(err)
	} else if !hit {
		t.Fatal("second selective query should be served from its own persisted entry")
	}

	absRepo, err := filepath.Abs(repo)
	if err != nil {
		t.Fatal(err)
	}
	repositoryKey := repoKey(t.Context(), absRepo)
	_, tree, err := resolveCommittedHEAD(t.Context(), absRepo)
	if err != nil {
		t.Fatal(err)
	}
	completeKey, err := searchSnapshotKey(absRepo, repositoryKey, "v", tree, complete())
	if err != nil {
		t.Fatal(err)
	}

	artifacts := selectiveCacheArtifacts(t, cacheDir, completeKey)
	if len(artifacts) != 1 {
		t.Fatalf("expected exactly one persisted selective artifact, got %v", artifacts)
	}
	corrupted := readCachedSnapshotFile(t, artifacts[0])
	for index := range corrupted.Snapshot.Symbols {
		corrupted.Snapshot.Symbols[index].Name = "CorruptedByAPreviousBuild"
	}
	writeCachedSnapshotFile(t, artifacts[0], corrupted)

	// The corrupt entry really is what the query is answered from; without this
	// the rest of the test could pass for the wrong reason.
	served, hit, err := loadOrBuildSearchSnapshot(t.Context(), repo, "v", selective(), cacheDir, false, nil)
	if err != nil {
		t.Fatal(err)
	}
	if !hit || !snapshotHasSymbolNamed(served, "CorruptedByAPreviousBuild") {
		t.Fatalf("corrupt selective entry was not being served (hit=%v); the test cannot show --force clearing it", hit)
	}

	forced := complete()
	forced.ForceRebuild = true
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "v", forced, cacheDir); err != nil {
		t.Fatal(err)
	}

	served, _, err = loadOrBuildSearchSnapshot(t.Context(), repo, "v", selective(), cacheDir, false, nil)
	if err != nil {
		t.Fatal(err)
	}
	if snapshotHasSymbolNamed(served, "CorruptedByAPreviousBuild") {
		t.Fatal("selective search still served the corrupt entry after index --force rebuilt the snapshot it derives from")
	}
	if !snapshotHasSymbolNamed(served, "Alpha") {
		t.Fatalf("selective search after --force lost the real symbol; got %d symbols", len(served.Symbols))
	}
	// The selective scope is still a scope: --force must not widen it.
	if snapshotHasSymbolNamed(served, "Beta") {
		t.Fatal("selective search after --force returned a file outside OnlyFiles")
	}
}

// Removing the derived directory cannot stop a derivation that is already in
// flight: it read the OUTGOING complete snapshot before the rebuild published,
// and persists afterwards. That artifact agrees with the key about tree,
// options, schema and identity, so nothing the entry already carried separates
// it from a current one — it would go on defeating --force for as long as HEAD
// did not move, which is the same silence the invalidation was added to end.
//
// The late write is replayed here rather than raced for, so the assertion is
// deterministic: the bytes are exactly what such a deriver produces, replanted
// at exactly the path it would write them to, after the rebuild has finished.
func TestPreindexForceRetiresLateWritesFromPreForceDerivations(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "a.go", "package a\n\nfunc Alpha() int { return 1 }\n")
	write(t, repo, "b.go", "package a\n\nfunc Beta() int { return 2 }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")

	cacheDir := t.TempDir()
	complete := func() ProviderSnapshotOptions { return ProviderSnapshotOptions{Profile: ProfileFull} }
	selective := func() ProviderSnapshotOptions {
		options := complete()
		options.OnlyFiles = []string{"a.go"}
		return options
	}

	persistSelectiveSnapshot(t, repo, "v", cacheDir, selective())
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "v", complete(), cacheDir); err != nil {
		t.Fatal(err)
	}

	absRepo, err := filepath.Abs(repo)
	if err != nil {
		t.Fatal(err)
	}
	repositoryKey := repoKey(t.Context(), absRepo)
	_, tree, err := resolveCommittedHEAD(t.Context(), absRepo)
	if err != nil {
		t.Fatal(err)
	}
	derivedPath := selectiveSearchEntryPath(t, cacheDir, repo, repositoryKey, "v", tree, selective())

	// What the in-flight deriver is holding: a view of the outgoing snapshot,
	// stamped with the generation it read before the rebuild started.
	inFlight := readCachedSnapshotFile(t, derivedPath)
	for index := range inFlight.Snapshot.Symbols {
		inFlight.Snapshot.Symbols[index].Name = "DerivedFromTheOutgoingSnapshot"
	}

	forced := complete()
	forced.ForceRebuild = true
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "v", forced, cacheDir); err != nil {
		t.Fatal(err)
	}

	// The late write lands after the rebuild has invalidated and removed.
	if err := os.MkdirAll(filepath.Dir(derivedPath), 0o700); err != nil {
		t.Fatal(err)
	}
	writeCachedSnapshotFile(t, derivedPath, inFlight)

	served, _, err := loadOrBuildSearchSnapshot(t.Context(), repo, "v", selective(), cacheDir, false, nil)
	if err != nil {
		t.Fatal(err)
	}
	if snapshotHasSymbolNamed(served, "DerivedFromTheOutgoingSnapshot") {
		t.Fatal("a derivation that read the pre-force snapshot was served after --force completed")
	}
	if !snapshotHasSymbolNamed(served, "Alpha") {
		t.Fatalf("selective search lost the real symbol; got %d symbols", len(served.Symbols))
	}

	// Warm caching must still work on the far side of the rebuild: the query is
	// derived from the rebuilt complete entry, a hit, and the retired view stays
	// retired because the derivation is not persisted over it.
	if again, hit, err := loadOrBuildSearchSnapshot(t.Context(), repo, "v", selective(), cacheDir, false, nil); err != nil {
		t.Fatal(err)
	} else if !hit || !snapshotHasSymbolNamed(again, "Alpha") || snapshotHasSymbolNamed(again, "DerivedFromTheOutgoingSnapshot") {
		t.Fatalf("selective query after --force was not derived from the rebuilt complete entry (hit=%v)", hit)
	}
	if late := readCachedSnapshotFile(t, derivedPath); !snapshotHasSymbolNamed(late.Snapshot, "DerivedFromTheOutgoingSnapshot") {
		t.Fatal("a warm derivation persisted its selective view")
	}
}
