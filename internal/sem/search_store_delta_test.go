package sem

import (
	"crypto/sha256"
	"database/sql"
	"encoding/binary"
	"math"
	"os"
	"path/filepath"
	"reflect"
	"strconv"
	"strings"
	"testing"
)

func openPublishedStore(t *testing.T, path string) *sql.DB {
	t.Helper()
	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(path)+"?mode=ro&immutable=1")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { db.Close() })
	return db
}

// Compare every bound graph column in snapshot order, including private
// metadata. The entry stamp contains the mtime of a different file in each
// cache. Physical rowids may differ, but the public relation ID must match.
func publishedRows(t *testing.T, db *sql.DB, query string) [][]any {
	t.Helper()
	rows, err := db.QueryContext(t.Context(), query)
	if err != nil {
		t.Fatal(err)
	}
	defer rows.Close()
	cols, err := rows.Columns()
	if err != nil {
		t.Fatal(err)
	}
	var out [][]any
	args := make([]any, len(cols))
	for rows.Next() {
		row := make([]any, len(cols))
		for i := range row {
			args[i] = &row[i]
		}
		if err := rows.Scan(args...); err != nil {
			t.Fatal(err)
		}
		out = append(out, row)
	}
	if err := rows.Err(); err != nil {
		t.Fatal(err)
	}
	return out
}

func comparePublishedStores(t *testing.T, actual, forced string) {
	t.Helper()
	db, ref := openPublishedStore(t, actual), openPublishedStore(t, forced)
	for _, q := range []string{
		"SELECT * FROM meta WHERE key!='entry_stamp' ORDER BY key",
		"SELECT * FROM files ORDER BY rowid",
		"SELECT * FROM externals ORDER BY rowid",
		"SELECT * FROM symbols ORDER BY rowid",
		"SELECT * FROM relations ORDER BY rowid",
		"SELECT * FROM brain_relations_v1 ORDER BY id",
	} {
		got, want := publishedRows(t, db, q), publishedRows(t, ref, q)
		if !reflect.DeepEqual(got, want) {
			t.Fatalf("store differs from --force for %s (got %d rows, want %d)", q, len(got), len(want))
		}
	}
	for _, id := range []string{"from_id", "to_id"} {
		plan := publishedRows(t, db, "EXPLAIN QUERY PLAN SELECT * FROM brain_relations_v1 WHERE "+id+"='x'")
		found := false
		for _, step := range plan {
			found = found || strings.Contains(step[3].(string), "SEARCH relations USING INDEX")
		}
		if !found {
			t.Fatalf("lost endpoint index in plan %v", plan)
		}
	}
	// The view exposes dense computed IDs, not physical rowids. Keep its
	// documented scan and sort costs visible if the access path changes.
	for query, want := range map[string]string{
		"WHERE id=1":  "SCAN relations",
		"ORDER BY id": "USE TEMP B-TREE FOR ORDER BY",
	} {
		plan := publishedRows(t, db, "EXPLAIN QUERY PLAN SELECT * FROM brain_relations_v1 "+query)
		found := false
		for _, step := range plan {
			found = found || strings.Contains(step[3].(string), want)
		}
		if !found {
			t.Fatalf("review documented plan for %s: %v", query, plan)
		}
	}
}

// Keep a live reader across publication, and also verify the original
// bytes so SQLite's page cache cannot mask an in-place write.
func holdPublishedStore(t *testing.T, path string) func() {
	t.Helper()
	db := openPublishedStore(t, path)
	const query = "SELECT * FROM brain_relations_v1 ORDER BY id"
	rows := publishedRows(t, db, query)
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return func() {
		if !reflect.DeepEqual(rows, publishedRows(t, db, query)) {
			t.Fatal("previous reader changed during publication")
		}
		if current, err := os.ReadFile(path); err != nil || !reflect.DeepEqual(current, data) {
			t.Fatalf("previous store changed: %v", err)
		}
	}
}

func TestIndexStoreDamagedBase(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	repo, dir := cacheTestRepo(t), t.TempDir()
	var stats IndexStoreStats
	run := func(want string) {
		t.Helper()
		opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexStore: &stats}
		_, hit, err := PreindexProviderSummary(t.Context(), repo, "test", opts, dir)
		if err != nil || hit || stats.Mode != want {
			t.Fatalf("hit=%v err=%v stats=%+v want %s", hit, err, stats, want)
		}
	}
	run("full")
	paths, err := filepath.Glob(filepath.Join(dir, "search", "*", "*.sqlite"))
	if err != nil || len(paths) != 1 {
		t.Fatalf("stores %v: %v", paths, err)
	}
	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(paths[0]))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := db.Exec("DELETE FROM files"); err != nil {
		t.Fatal(err)
	}
	if err := db.Close(); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "second.go", "package app\nfunc Extra(){}\n")
	ancestorTestCommit(t, repo, "after damage")
	run("full")
	write(t, repo, "second.go", "package app\nfunc Other(){}\n")
	ancestorTestCommit(t, repo, "after repair")
	run("incremental")
}

func TestStoreRowKeyBoundaries(t *testing.T) {
	var rows storeRows
	seen := map[[32]byte]bool{}
	for _, values := range [][]any{{"a", "bc"}, {"ab", "c"}, {nil, 1}, {0, 1}, {"", 1}, {uint32(0), 1}, {float64(0), 1}, {float64(1), 1}, {uint32(1), 1}, {1, 1}} {
		key, err := rows.digest(values)
		if err != nil || seen[key] {
			t.Fatalf("indistinguishable bound values: %v, %v", values, err)
		}
		seen[key] = true
	}
}

// Identical relations may repeat. An insertion before a repeated pair
// must preserve both old rows, along with their dense IDs in the view.
func TestStoreRowsDuplicateRelations(t *testing.T) {
	ctx := t.Context()
	db, err := sql.Open("sqlite", ":memory:")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.Exec(searchStoreSchema); err != nil {
		t.Fatal(err)
	}
	var previous []byte
	prior := 0
	// Repeated prepends followed by a single long run of insertions.
	for step := range 33 {
		n := step
		if step == 32 {
			n = 256
		}
		pub := &storePublication{marker: "test", old: previous}
		if n != 0 {
			pub.stats.Mode = "incremental"
		}
		tx, err := db.BeginTx(ctx, nil)
		if err != nil {
			t.Fatal(err)
		}
		rows, err := pub.table(ctx, tx, "relations", "from_id,to_id,type,confidence,reason,relation_scope,resolution,target_kind,evidence_dropped,extra")
		if err != nil {
			t.Fatal(err)
		}
		for i := n; i >= -1; i-- {
			from := "a"
			if i > 0 {
				from = strings.Repeat("x", i)
			}
			if err := rows.put(ctx, from, "b", "CALLS", 1.0, "", "", "", "", 0, nil); err != nil {
				t.Fatal(err)
			}
		}
		if err := rows.finish(ctx); err != nil {
			t.Fatal(err)
		}
		if err := tx.Commit(); err != nil {
			t.Fatal(err)
		}
		if n > 0 && (pub.stats.Written != n-prior || pub.stats.Kept != prior+2 || pub.stats.Deleted != 0) {
			t.Fatalf("insert %d: %+v", n, pub.stats)
		}
		ids := publishedRows(t, db, "SELECT id FROM brain_relations_v1 ORDER BY id")
		if len(ids) != n+2 {
			t.Fatalf("wrong IDs: %v", ids)
		}
		for i, row := range ids {
			if row[0] != int64(i+1) {
				t.Fatalf("non-dense IDs: %v", ids)
			}
		}
		prior = n
		previous = pub.next
	}
}

// Editing the same record must not consume space between its neighbors.
func TestStoreHotRow(t *testing.T) {
	ctx := t.Context()
	db, err := sql.Open("sqlite", ":memory:")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.Exec(searchStoreSchema); err != nil {
		t.Fatal(err)
	}
	var previous []byte
	for i := range 62 {
		pub := &storePublication{marker: "test", old: previous}
		if i > 0 {
			pub.stats.Mode = "incremental"
		}
		tx, err := db.BeginTx(ctx, nil)
		if err != nil {
			t.Fatal(err)
		}
		rows, err := pub.table(ctx, tx, "externals", "id,record")
		if err != nil {
			t.Fatal(err)
		}
		ids := []string{"before", "hot", "after"}
		if i == 61 {
			ids = []string{"before", "new", "hot", "after"}
		}
		for _, id := range ids {
			value := id
			if id == "hot" {
				value = strconv.Itoa(min(60, i))
			}
			if err := rows.put(ctx, id, value); err != nil {
				t.Fatal(err)
			}
		}
		if err := rows.finish(ctx); err != nil {
			t.Fatal(err)
		}
		if err := tx.Commit(); err != nil {
			t.Fatal(err)
		}
		if i > 0 && (pub.stats.Written != 1 || pub.stats.Kept != len(ids)-1) {
			t.Fatalf("edit %d: %+v", i, pub.stats)
		}
		previous = pub.next
	}
}

func TestStoreRowIDOverflow(t *testing.T) {
	rows := storeRows{last: math.MaxInt64 - 1}
	if err := rows.put(t.Context(), "a"); err != errStoreRowIDOverflow {
		t.Fatalf("full write: %v", err)
	}
	rows.last, rows.pending = math.MaxInt64-storeRowGap, 2
	if err := rows.placePending(t.Context(), 0); err != errStoreRowIDOverflow {
		t.Fatalf("append: %v", err)
	}
}

// Keep the manifest checksum valid after injecting obsolete metadata,
// a write failure, or an exhausted rowid range. Every result must
// match the corresponding fresh database.
func TestStoreTransactionFallback(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	repo, dir := cacheTestRepo(t), t.TempDir()
	var stats IndexStoreStats
	run := func(root string, force bool) {
		t.Helper()
		opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexStore: &stats, ForceRebuild: force}
		if _, hit, err := PreindexProviderSummary(t.Context(), repo, "test", opts, root); err != nil || hit {
			t.Fatalf("hit=%v err=%v", hit, err)
		}
	}
	run(dir, false)
	markers, err := filepath.Glob(filepath.Join(dir, "search", "*", "*.store-base"))
	if err != nil || len(markers) != 1 {
		t.Fatalf("markers %v: %v", markers, err)
	}
	marker := markers[0]
	root, err := os.OpenRoot(filepath.Dir(marker))
	if err != nil {
		t.Fatal(err)
	}
	defer root.Close()
	for i, tc := range []struct{ sql, path, reason string }{
		{"INSERT INTO meta VALUES ('retired_key','true')", "changed.go", ""},
		{"CREATE TRIGGER fail_store BEFORE UPDATE ON meta BEGIN SELECT RAISE(ABORT,'injected failure'); END", "changed.go", "injected failure"},
		{"UPDATE files SET rowid=9223372036854775807 WHERE rowid=(SELECT max(rowid) FROM files)", "zzzz.go", errStoreRowIDOverflow.Error()},
	} {
		data, err := os.ReadFile(marker)
		if err != nil {
			t.Fatal(err)
		}
		store := string(data[:64]) + ".sqlite"
		db, err := sql.Open("sqlite", "file:"+sqliteURLPath(filepath.Join(root.Name(), store)))
		if err != nil {
			t.Fatal(err)
		}
		if _, err := db.Exec(tc.sql); err != nil {
			t.Fatal(err)
		}
		if err := db.Close(); err != nil {
			t.Fatal(err)
		}
		payload := data[:len(data)-sha256.Size]
		if tc.reason == errStoreRowIDOverflow.Error() {
			// Files are the first stream after the store key.
			files := payload[64:]
			n := binary.LittleEndian.Uint64(files)
			binary.LittleEndian.PutUint64(files[8+(n-1)*storeRowSize:], math.MaxInt64)
		}
		pub := storePublication{marker: filepath.Base(marker)}
		sum := pub.checksum(t.Context(), root, store, payload)
		if len(sum) != sha256.Size {
			t.Fatal("checksum failed")
		}
		if err := os.WriteFile(marker, append(payload, sum...), 0600); err != nil {
			t.Fatal(err)
		}
		write(t, repo, tc.path, "package app\nfunc F"+strconv.Itoa(i)+"(){}\n")
		ancestorTestCommit(t, repo, "edit")
		run(dir, false)
		if tc.reason == "" && stats.Mode != "incremental" {
			t.Fatalf("stale metadata: %+v", stats)
		}
		if tc.reason != "" && (stats.Mode != "full" || stats.Kept != 0 || !strings.Contains(stats.Reason, tc.reason)) {
			t.Fatalf("fallback: %+v", stats)
		}
		fresh := t.TempDir()
		run(fresh, true)
		matches, err := filepath.Glob(filepath.Join(fresh, "search", "*", "*.sqlite"))
		if err != nil || len(matches) != 1 {
			t.Fatalf("stores %v: %v", matches, err)
		}
		comparePublishedStores(t, filepath.Join(root.Name(), filepath.Base(matches[0])), matches[0])
	}
}
