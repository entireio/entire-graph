package sem

import (
	"bytes"
	"compress/gzip"
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

func TestIndexSpoolParity(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	repo := selectiveFilterFixture(t)
	write(t, repo, "api.ts", "function parse(value:string): string;\nfunction parse(value:any) { return value && value < 42 }\napp.get('/hello', parse);\n")
	write(t, repo, "flags.c", "typedef struct Flags { unsigned ready:1; } Alias;\n")
	ancestorTestCommit(t, repo, "routes and overloads")
	for _, profile := range []Profile{ProfileFull, ProfileFast, ProfileSyntaxOnly} {
		t.Run(string(profile), func(t *testing.T) {
			ctx := t.Context()
			opts := ProviderSnapshotOptions{Profile: profile}
			normal, disk := t.TempDir(), t.TempDir()
			cold, hit, err := PreindexProviderSnapshot(ctx, repo, "dev", opts, normal)
			if err != nil || hit {
				t.Fatalf("ordinary index hit=%v err=%v", hit, err)
			}
			spool := &indexSpool{ctx: ctx, growth: func() int64 { return 1 }}
			defer spool.close()
			opts.indexSpool = spool
			thin, hit, err := PreindexProviderSnapshot(ctx, repo, "dev", opts, disk)
			if err != nil || hit || !spool.active() || len(thin.Symbols)+len(thin.Relations) != 0 || thin.Header.Stats != cold.Header.Stats {
				t.Fatalf("spooled index hit=%v active=%v stats=%+v err=%v", hit, spool.active(), thin.Header.Stats, err)
			}
			want, got := indexSpoolPayload(t, normal), indexSpoolPayload(t, disk)
			if !bytes.Equal(want, got) {
				i := 0
				for i < min(len(want), len(got)) && want[i] == got[i] {
					i++
				}
				t.Fatalf("index byte %d ordinary %s spooled %s", i, want[max(0, i-60):min(len(want), i+100)], got[max(0, i-60):min(len(got), i+100)])
			}
			opts.indexSpool = nil
			load := func(dir string) cachedSearchSnapshot {
				t.Helper()
				desc, err := DescribeSearchStore(ctx, repo, "dev", dir, opts)
				if err != nil {
					t.Fatal(err)
				}
				stored, err := loadSearchStore(ctx, desc.Path, desc.EntryDigest)
				if err != nil {
					t.Fatal(err)
				}
				return stored
			}
			if !reflect.DeepEqual(load(disk), load(normal)) {
				t.Fatal("SQLite records or private metadata differ")
			}
			warm, hit, err := PreindexProviderSnapshot(ctx, repo, "dev", opts, disk)
			if err != nil || !hit || len(warm.Symbols) != len(cold.Symbols) || len(warm.Relations) != len(cold.Relations) {
				t.Fatalf("warm hit=%v err=%v", hit, err)
			}
		})
	}
}

func indexSpoolPayload(t *testing.T, dir string) []byte {
	t.Helper()
	var data []byte
	err := filepath.WalkDir(dir, func(path string, d os.DirEntry, err error) error {
		if err != nil || !strings.HasSuffix(path, ".json.gz") || strings.HasPrefix(d.Name(), ".") {
			return err
		}
		f, err := os.Open(path)
		if err != nil {
			return err
		}
		defer f.Close()
		z, err := gzip.NewReader(f)
		if err != nil {
			return err
		}
		defer z.Close()
		raw, err := io.ReadAll(z)
		if bytes.Contains(raw, []byte(`"snapshot":`)) {
			data = raw
		}
		return err
	})
	if err != nil || len(data) == 0 {
		t.Fatalf("missing cache payload: %v", err)
	}
	return data
}

func testIndexSpool(t *testing.T, ctx context.Context, growth func() int64) *indexSpool {
	t.Helper()
	entry, err := newCacheEntry(t.TempDir(), "search", searchSnapshotCacheVersion(), strings.Repeat("a", 64))
	if err != nil {
		t.Fatal(err)
	}
	return &indexSpool{ctx: ctx, entry: entry, growth: growth}
}

func TestIndexSpoolRows(t *testing.T) {
	s := testIndexSpool(t, t.Context(), func() int64 { return 1 })
	defer s.close()
	s.start(1)
	if !s.active() {
		t.Fatal("expected spill")
	}
	symbols := []SymbolRecord{
		{ID: "first", Signature: strings.Repeat("x", 1<<20)},
		{ID: "second", Signature: "<T> & \u2028", Local: true, nameLine: 8},
	}
	for _, symbol := range symbols {
		if err := s.addSymbol(symbol); err != nil {
			t.Fatal(err)
		}
	}
	// The first row exceeds a complete buffer and the second is unflushed.
	boundary, err := s.boundarySymbols(RelationRecord{FromID: "external:http:route", ToID: "second"}, "external:http:route")
	if err != nil || boundary["second"] == nil || boundary["second"].Signature != symbols[1].Signature {
		t.Fatalf("boundary lookup %v err=%v", boundary, err)
	}
	relations := []RelationRecord{
		{Type: "CALLS", FromID: "a", ToID: "z", Evidence: []Evidence{}, WarningCodes: []string{}},
		{Type: "CALLS", FromID: "ab", ToID: "c", WarningCodes: []string{"warn"}},
		{Type: "CALLS", FromID: "a", ToID: "bc", Evidence: []Evidence{{Kind: "read"}}},
		{Type: "HANDLES_ROUTE", FromID: "first", ToID: "external:http:route"},
	}
	for _, r := range relations {
		if err := s.addRelation(r); err != nil {
			t.Fatal(err)
		}
	}
	if err := s.finish(ProviderStats{Symbols: len(symbols), Relations: len(relations)}); err != nil {
		t.Fatal(err)
	}
	sortSnapshotRelations(relations)
	want := s.meta
	want.Snapshot.Symbols = symbols
	want.Snapshot.Relations = relations
	cache := s.meta
	cache.indexSpool = s
	var ordinary bytes.Buffer
	if err := encodeCacheValue(&ordinary, want); err != nil {
		t.Fatal(err)
	}
	// A mismatched cache digest can legitimately retry the entire encoding.
	for range 2 {
		var spooled bytes.Buffer
		if err := encodePersistedCacheValue(&spooled, cache); err != nil {
			t.Fatal(err)
		}
		if !bytes.Equal(ordinary.Bytes(), spooled.Bytes()) {
			t.Fatal("spooled records changed the envelope")
		}
	}
	var sqlRows []RelationRecord
	err = cache.forEachIndexRelation(t.Context(), func(r *RelationRecord) error {
		sqlRows = append(sqlRows, *r)
		return nil
	})
	if err != nil || !reflect.DeepEqual(sqlRows, relations) {
		t.Fatalf("SQLite rows %+v err=%v", sqlRows, err)
	}
	if err := s.file.Truncate(s.symbolEnd); err != nil {
		t.Fatal(err)
	}
	if err := encodePersistedCacheValue(io.Discard, cache); err == nil {
		t.Fatal("accepted a truncated spool")
	}
}

func TestIndexSpoolAdmissionAndCancellation(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	var growth int64
	s := testIndexSpool(t, ctx, func() int64 { return growth })
	defer s.close()
	s.start(100000)
	if s.active() {
		t.Fatal("unknown headroom should preserve normal behavior")
	}
	growth = 1 << 30
	s.start(10)
	if s.active() {
		t.Fatal("small build should stay in memory")
	}
	s.start(100000)
	if !s.active() {
		t.Fatal("large build should spill")
	}
	path := s.file.Name()
	if err := s.addSymbol(SymbolRecord{ID: "s"}); err != nil {
		t.Fatal(err)
	}
	s.start(100000)
	if !s.active() || s.symbols != 0 || s.offset != 0 {
		t.Fatal("restart retained the previous attempt")
	}
	if _, err := os.Stat(path); !os.IsNotExist(err) {
		t.Fatalf("old spool remains: %v", err)
	}
	cancel()
	if err := s.finish(ProviderStats{}); !errors.Is(err, context.Canceled) {
		t.Fatalf("cancel returned %v", err)
	}
}

func TestIndexSpoolRefusesRedirectedCache(t *testing.T) {
	s := testIndexSpool(t, t.Context(), func() int64 { return 1 })
	defer s.close()
	dst := t.TempDir()
	if err := os.Symlink(dst, filepath.Join(s.entry.root, "search")); err != nil {
		t.Skipf("symlinks unsupported: %v", err)
	}
	s.start(1000)
	if s.active() {
		t.Fatal("spool followed a cache directory symlink")
	}
	files, err := os.ReadDir(dst)
	if err != nil || len(files) != 0 {
		t.Fatalf("redirect target changed: %v %v", files, err)
	}
}
