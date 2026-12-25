package sem

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"unicode/utf8"
)

// searchSelectionStore pins the same immutable database from preselection
// through derivation. Its rows have the writer's IDs. The file inventory,
// refreshed history and all IDs used by the search have the reader's IDs.
type searchSelectionStore struct {
	db             *sql.DB
	rename         func(string) string
	symbolsTotal   int
	refreshHistory bool
	// The IDs of symbols search never ranks, read once (see excludedSymbols).
	excludedIDs    map[string]bool
	excludedJSON   string
	excludedLoaded bool
}

func openSearchSelectionStore(ctx context.Context, entry cacheEntry, absRepo, commit, repositoryKey, providerVersion, tree string, options ProviderSnapshotOptions) (preloadedCompleteSnapshot, bool) {
	// Unlike a focused lookup, query always verifies the digest of the gz entry.
	store, db, err := openExactSearchStoreForEntry(ctx, entry, tree, cacheEntry.digest, false)
	if err != nil {
		return preloadedCompleteSnapshot{}, false
	}
	miss := func() (preloadedCompleteSnapshot, bool) {
		_ = db.Close()
		return preloadedCompleteSnapshot{}, false
	}
	if store.meta.DerivedFrom != "" {
		return miss()
	}
	var cache cachedSearchSnapshot
	cache.applySearchStoreMeta(store.meta)
	if err := readSearchStoreMetaKey(ctx, db, "header", &cache.Snapshot.Header); err != nil {
		return miss()
	}
	storedKey := cache.Snapshot.Header.RepoKey
	counts, err := readSearchStoreRelationCounts(ctx, db, &cache)
	if err != nil || readSearchStoreFiles(ctx, db, &cache) != nil || readSearchStoreGenerated(ctx, db, store.meta, &cache) != nil {
		return miss()
	}
	// The binder needs every file to compute history and whole-graph stats.
	// Give it no stored edges: its output is exactly the current history to
	// use instead of the persisted FILE_CHANGES_WITH block.
	restoreCachedSearchInternals(&cache)
	bound, ok := bindCachedSearchSnapshot(cache, counts, absRepo, commit, repositoryKey, providerVersion, tree, options, ctx)
	if !ok {
		return miss()
	}
	reader := &searchSelectionStore{
		db:             db,
		symbolsTotal:   bound.Snapshot.Header.Stats.Symbols,
		refreshHistory: options.Profile == ProfileFull,
	}
	if storedKey != repositoryKey {
		reader.rename = localIDRewriter(storedKey, repositoryKey)
	}
	return preloadedCompleteSnapshot{snapshot: bound.Snapshot, store: reader, byteOrderMarksRecorded: cache.ByteOrderMarksRecorded}, true
}

// Pass paths, never the (potentially much larger) set of IDs, as one bind.
// Fall back if a path could change in JSON.
func searchSelectionPaths(files map[string]bool) (string, error) {
	paths := make([]string, 0, len(files))
	for path := range files {
		if !utf8.ValidString(path) {
			return "", errors.New("invalid UTF-8 in selected file path")
		}
		paths = append(paths, path)
	}
	data, err := json.Marshal(paths)
	return string(data), err
}

// Keep only a batch of serialized rows and the private side maps alongside
// the result. Reuse the full decoder so every internal field survives.
func (s *searchSelectionStore) symbols(ctx context.Context, paths string, pool snapshotStrings) ([]SymbolRecord, error) {
	const filter = " FROM symbols WHERE file_path IN (SELECT value FROM json_each(?))"
	var count int
	if err := s.db.QueryRowContext(ctx, "SELECT count(*)"+filter, paths).Scan(&count); err != nil {
		return nil, err
	}
	if count > s.symbolsTotal {
		return nil, errors.New("selected symbols exceed search store total")
	}
	if count == 0 {
		return nil, nil
	}
	symbols := make([]SymbolRecord, 0, count)
	batch := make([]searchStoreSymbolRow, 0, min(1024, count))
	flush := func() error {
		var cache cachedSearchSnapshot
		if err := decodeSearchStoreSymbols(&cache, batch); err != nil {
			return err
		}
		restoreCachedSearchInternals(&cache)
		for i := range cache.Snapshot.Symbols {
			symbol := &cache.Snapshot.Symbols[i]
			pool.symbol(symbol)
			if s.rename != nil {
				symbol.ID = s.rename(symbol.ID)
				symbol.ContainerID = s.rename(symbol.ContainerID)
			}
		}
		symbols = append(symbols, cache.Snapshot.Symbols...)
		batch = batch[:0]
		return ctx.Err()
	}
	// When most rows are wanted, preserve row order with a sequential
	// scan. Seeking by path would require SQLite to sort the JSON records.
	query := "SELECT " + searchStoreSymbolColumns + filter
	if count > s.symbolsTotal/2 {
		query = "SELECT " + searchStoreSymbolColumns + " FROM symbols NOT INDEXED WHERE file_path IN (SELECT value FROM json_each(?))"
	}
	err := scanSearchStoreRows(ctx, s.db, query+" ORDER BY rowid", func(scan rowScanner) error {
		row, err := scanSearchStoreSymbolRow(scan)
		if err != nil {
			return err
		}
		batch = append(batch, row)
		if len(batch) == cap(batch) {
			return flush()
		}
		return nil
	}, paths)
	if err != nil {
		return nil, err
	}
	if len(batch) > 0 {
		if err := flush(); err != nil {
			return nil, err
		}
	}
	return symbols, nil
}

// Stream edges directly into the selective builder in snapshot order. A
// narrow selection can seek via relations_from. For broad selections a
// sequential pass avoids building and sorting a second graph in SQLite.
func (s *searchSelectionStore) relations(ctx context.Context, paths string, selected map[string]*string, pool snapshotStrings, emit func(RelationRecord)) error {
	query := "SELECT " + searchStoreRelationColumns + " FROM relations"
	var args []any
	if len(selected) < s.symbolsTotal/4 {
		query += ` WHERE from_id IN (
			SELECT id FROM symbols WHERE file_path IN (SELECT value FROM json_each(?1))
			UNION ALL
			SELECT json_extract(record,'$.id') FROM files WHERE path IN (SELECT value FROM json_each(?1))
		)`
		args = []any{paths}
	}
	return scanSearchStoreRows(ctx, s.db, query+" ORDER BY rowid", func(scan rowScanner) error {
		relation, extra, err := scanSearchStoreRelationFields(scan)
		if err != nil {
			return err
		}
		if s.refreshHistory && relation.Type == "FILE_CHANGES_WITH" {
			return nil
		}
		if s.rename != nil {
			relation.FromID = s.rename(relation.FromID)
			relation.ToID = s.rename(relation.ToID)
		}
		if !bindSelectedRelation(&relation, selected) {
			return nil
		}
		relation, err = decodeSearchStoreRelation(relation, extra)
		if err != nil {
			return err
		}
		pool.relation(&relation)
		emit(relation)
		return nil
	}, args...)
}
