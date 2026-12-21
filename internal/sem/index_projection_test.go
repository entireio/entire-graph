package sem

import (
	"database/sql"
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

func TestIndexProjectionReplaysInvalidStore(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	ctx, repo, dir := t.Context(), selectiveFilterFixture(t), t.TempDir()
	options := ProviderSnapshotOptions{Profile: ProfileFull}
	full, hit, err := PreindexProviderSnapshot(ctx, repo, "dev", options, dir)
	if err != nil || hit || len(full.Symbols) == 0 || len(full.Relations) == 0 {
		t.Fatalf("fixture hit=%v err=%v", hit, err)
	}
	var want, counts IndexSymbolCounts
	for _, row := range full.Symbols {
		want.Add(row.Kind, row.FilePath)
	}
	check := func() {
		t.Helper()
		counts.Add("old", "old")
		got, hit, err := PreindexProviderReport(ctx, repo, "dev", options, dir, &counts)
		if err != nil || !hit || !reflect.DeepEqual(got, full.Header) || !reflect.DeepEqual(counts, want) {
			t.Fatalf("hit=%v err=%v counts=%+v want=%+v stats=%+v want=%+v warnings=%+v", hit, err, counts, want, got.Stats, full.Header.Stats, got.Warnings)
		}
	}
	check()
	desc, err := DescribeSearchStore(ctx, repo, "dev", dir, options)
	if err != nil {
		t.Fatal(err)
	}
	wantStore, err := loadSearchStore(ctx, desc.Path, desc.EntryDigest)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(desc.Path); err != nil {
		t.Fatal(err)
	}
	t.Setenv(searchStoreEnv, "0")
	check()
	if _, err := os.Stat(desc.Path); !os.IsNotExist(err) {
		t.Fatalf("disabled store recreated, err=%v", err)
	}
	t.Setenv(searchStoreEnv, "1")
	check()
	for _, stmt := range []string{
		"UPDATE symbols SET param_names='{' WHERE rowid=(SELECT max(rowid) FROM symbols)",
		"UPDATE relations SET extra='{' WHERE rowid=(SELECT max(rowid) FROM relations)",
		"UPDATE meta SET value='0' WHERE key='store_version'",
	} {
		db, err := sql.Open("sqlite", "file:"+sqliteURLPath(desc.Path)+"?mode=rw")
		if err != nil {
			t.Fatal(err)
		}
		_, err = db.Exec(stmt)
		_ = db.Close()
		if err != nil {
			t.Fatal(err)
		}
		check()
		repaired, err := loadSearchStore(ctx, desc.Path, desc.EntryDigest)
		if err != nil || !reflect.DeepEqual(repaired, wantStore) {
			t.Fatalf("repair after %q changed stored graph or metadata, err=%v", stmt, err)
		}
	}
}

func TestIndexProjectionColdQuery(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	ctx, repo := t.Context(), selectiveFilterFixture(t)
	options := ProviderSnapshotOptions{Profile: ProfileFull}
	normal, hit, err := loadOrBuildSearchGraphSnapshot(ctx, repo, "dev", options, t.TempDir(), false)
	if err != nil || hit || len(normal.Symbols) == 0 || len(normal.Relations) == 0 {
		t.Fatalf("fixture hit=%v err=%v", hit, err)
	}
	var storePath string
	for _, fail := range []bool{false, true} {
		dir := t.TempDir()
		if fail {
			// A directory at the exact sidecar path prevents publication even as root.
			if err := os.MkdirAll(filepath.Join(dir, storePath), 0700); err != nil {
				t.Fatal(err)
			}
		}
		spool := newQuerySpool(ctx)
		defer spool.close()
		spool.growth = func() int64 { return 1 }
		options.indexSpool = spool
		got, hit, err := loadOrBuildSearchGraphSnapshot(ctx, repo, "dev", options, dir, false)
		if err != nil || hit || !spool.active() || got.Header.Stats != normal.Header.Stats {
			t.Fatalf("cold hit=%v spill=%v stats=%+v err=%v", hit, spool.active(), got.Header.Stats, err)
		}
		if !fail {
			storePath = searchStoreEntryFor(spool.entry).relative
			if spool.queryStore == nil {
				t.Fatal("expected pinned store")
			}
			defer spool.queryStore.db.Close()
			if len(got.Symbols)+len(got.Relations) != 0 || spool.queryStore.symbolsTotal != len(normal.Symbols) {
				t.Fatal("cold query retained the graph or lost symbol count")
			}
			continue
		}
		if spool.queryStore != nil || len(got.Header.Warnings) != len(normal.Header.Warnings)+1 || got.Header.Warnings[len(got.Header.Warnings)-1].Code != SearchStoreUnavailableCode {
			t.Fatalf("missing sidecar warning: %+v", got.Header.Warnings)
		}
		if !reflect.DeepEqual(got.Symbols, normal.Symbols) || !reflect.DeepEqual(got.Relations, normal.Relations) {
			t.Fatalf("failed sidecar changed graph, symbols=%d relations=%d", len(got.Symbols), len(got.Relations))
		}
	}
}
