package sem

import (
	"database/sql"
	"os"
	"path/filepath"
	"reflect"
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
	for _, values := range [][]any{{"a", "bc"}, {"ab", "c"}, {nil, 1}, {0, 1}, {"", 1}} {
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
