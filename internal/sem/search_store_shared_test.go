package sem

import (
	"database/sql"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

// A shared snapshot can translate IDs on load. The SQL views have to carry
// the right IDs on disk because consumers open the descriptor themselves.
func TestSearchStoreSharedCheckoutIdentity(t *testing.T) {
	ctx := t.Context()
	source := ancestorTestRepo(t)
	clone := filepath.Join(t.TempDir(), "local-clone")
	git(t, source, "clone", "-q", source, clone)
	git(t, clone, "config", "user.name", "Clone Test")
	git(t, clone, "config", "user.email", "test@example.invalid")
	shared, cold := t.TempDir(), t.TempDir()
	const version = ancestorTestVersion
	opts := ancestorTestOptions
	index := func(repo, dir string, wantHit bool) {
		t.Helper()
		if _, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir); err != nil || hit != wantHit {
			t.Fatalf("index %s: hit=%v err=%v", repo, hit, err)
		}
	}
	checkContext := func(stale bool) {
		t.Helper()
		query := func(dir string) SearchStoreContext {
			t.Helper()
			got, err := LoadSearchStoreContextAllowingAncestor(ctx, clone, version, dir, "RenderWidget", opts, 12, 4, 200, 1)
			if err != nil {
				t.Fatal(err)
			}
			if (got.Stale != nil) != stale || len(got.Symbols) == 0 || len(got.Tests) == 0 || len(got.Relations) == 0 {
				t.Fatalf("incomplete fixture: %+v", got)
			}
			return got
		}
		if got, want := query(shared), query(cold); !reflect.DeepEqual(got, want) {
			t.Fatalf("shared context %+v differs from cold %+v", got, want)
		}
	}
	describe := func(repo, dir string) SearchStoreDescriptor {
		t.Helper()
		d, err := DescribeSearchStore(ctx, repo, version, dir, opts)
		if err != nil {
			t.Fatal(err)
		}
		var header SnapshotHeader
		if err := json.Unmarshal(d.Header, &header); err != nil {
			t.Fatal(err)
		}
		key := repoKey(ctx, repo)
		if header.RepoRoot != repo || header.RepoKey != key {
			t.Fatalf("wrong descriptor for %s: %s %s", repo, header.RepoRoot, header.RepoKey)
		}
		db, err := sql.Open("sqlite", "file:"+sqliteURLPath(d.Path)+"?mode=ro&immutable=1")
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		rows, err := db.Query("SELECT id FROM brain_symbols_v1 UNION SELECT from_id FROM brain_relations_v1 UNION SELECT to_id FROM brain_relations_v1")
		if err != nil {
			t.Fatal(err)
		}
		defer rows.Close()
		count := 0
		for rows.Next() {
			var id string
			if err := rows.Scan(&id); err != nil {
				t.Fatal(err)
			}
			if !strings.HasPrefix(id, key+":") && !strings.HasPrefix(id, "external:") {
				t.Fatalf("wrong id %q in store for %s", id, key)
			}
			count++
		}
		if err := rows.Err(); err != nil || count < d.Symbols {
			t.Fatalf("read %d IDs for %d symbols, error %v", count, d.Symbols, err)
		}
		return d
	}
	index(source, shared, false)
	index(clone, cold, false)
	checkContext(false)
	if _, err := DescribeSearchStore(ctx, clone, version, shared, opts); !errors.Is(err, ErrSearchStoreMissing) {
		t.Fatalf("foreign descriptor error = %v", err)
	}
	index(clone, shared, true)
	a, b := describe(source, shared), describe(clone, shared)
	if a.Path == b.Path || a.EntryDigest != b.EntryDigest {
		t.Fatal("want separate stores for a shared entry")
	}
	fresh := describe(clone, cold)
	load := func(d SearchStoreDescriptor) cachedSearchSnapshot {
		t.Helper()
		got, err := loadSearchStore(ctx, d.Path, d.EntryDigest)
		if err != nil {
			t.Fatal(err)
		}
		return got
	}
	if got, want := load(b), load(fresh); !reflect.DeepEqual(got, want) {
		t.Fatal(diffSearchStoreCaches(t, got, want))
	}
	index(source, shared, true)
	checkContext(false)
	if err := os.Remove(b.Path); err != nil {
		t.Fatal(err)
	}
	checkContext(false)
	index(clone, shared, true)
	describe(clone, shared)
	describe(source, shared)
	if err := os.Remove(b.Path); err != nil {
		t.Fatal(err)
	}
	write(t, clone, "gadget.go", "package sample\n")
	ancestorTestCommit(t, clone, "change one file")
	checkContext(true)
}
