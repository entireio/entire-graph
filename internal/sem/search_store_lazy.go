package sem

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"iter"
	"maps"
	"path/filepath"
	"slices"
	"strings"
	"unicode/utf8"
)

// lazySearchGraph is for an exhaustive warm query. The lexical selection
// limits only the scoring batches. Callers, expansion, declarations and
// evidence still see the entire pinned graph. A failed read invalidates the
// answer and the caller retries through the ordinary full loader.
type lazySearchGraph struct {
	ctx    context.Context
	store  *searchSelectionStore
	pool   snapshotStrings
	groups map[string][]SymbolRecord
	loaded map[string]bool
	batch  *searchSymbolIndex
	err    error
}

var errLazySearchGraph = errors.New("cannot read query graph from search store")

// Earlier v5 stores lack the file path index. A selective query can
// tolerate one scan there, but one scan per scoring batch would be
// quadratic. Require the leading columns and collations used by the
// batched probes before taking this route. Any miss leaves a v5 store
// usable by the ordinary full reader without a rebuild.
func (s *searchSelectionStore) supportsBatchedSearch(ctx context.Context) bool {
	const query = `WITH required(tbl, idx, col) AS (VALUES
		('symbols', 'symbols_file_path', 'file_path'),
		('symbols', 'symbols_name_fold', 'name_fold'),
		('symbols', 'symbols_qname_fold', 'qname_fold'),
		('symbols', 'symbols_container', 'container_id'),
		('relations', 'relations_from', 'from_id'),
		('relations', 'relations_to', 'to_id'))
	SELECT count(*) = (SELECT count(*) FROM required)
	FROM required r
	JOIN pragma_index_list(r.tbl) AS i ON i.name = r.idx
	JOIN pragma_index_xinfo(i.name) AS c ON c.seqno = 0 AND c.name = r.col
	WHERE i.partial = 0 AND c.coll = 'BINARY'`
	var ok bool
	return s.db.QueryRowContext(ctx, query).Scan(&ok) == nil && ok
}

// chunk supplies a read-only view to the scoring workers. Only the ordered
// reducer calls retain, copying matching symbols before the next batch
// releases this one. SQLite's symbols.id primary key guarantees uniqueness.
// A graph with duplicate IDs cannot have a store and takes the eager path.
func (index *searchSymbolIndex) chunk(paths []string, eager map[string][]SymbolRecord) (map[string][]SymbolRecord, error) {
	if index == nil {
		return eager, nil
	}
	g := index.lazy
	if g == nil {
		return eager, nil
	}
	g.batch = nil
	groups, batch, err := g.loadFiles(paths)
	if err != nil {
		return nil, errLazySearchGraph
	}
	g.batch = batch
	return groups, nil
}

func (index *searchSymbolIndex) retain(id string) {
	if index == nil || index.lazy == nil || id == "" {
		return
	}
	if _, ok := index.byID[id]; ok {
		return
	}
	if symbol, ok := index.lazy.batch.lookup(id); ok {
		index.byID[id] = len(index.rows)
		index.rows = append(index.rows, symbol)
	}
}

func (g *lazySearchGraph) loadFiles(paths []string) (map[string][]SymbolRecord, *searchSymbolIndex, error) {
	// JSON binds must not silently replace invalid path bytes.
	for _, path := range paths {
		if !utf8.ValidString(path) {
			return nil, nil, errLazySearchGraph
		}
	}
	data, err := json.Marshal(paths)
	if err != nil {
		return nil, nil, err
	}
	symbols, err := g.store.symbols(g.ctx, string(data), g.pool)
	if err != nil {
		return nil, nil, err
	}
	symbols = rankedSymbols(symbols)
	groups, err := searchSymbolGroups(g.ctx, symbols)
	if err != nil {
		return nil, nil, err
	}
	index, err := indexSearchSymbols(g.ctx, symbols, groups)
	return groups, index, err
}

// files populates the per-file view for the small number of files needed
// after scoring (siblings, enclosures, snippets and evidence).
func (g *lazySearchGraph) files(paths ...string) {
	if g == nil || g.err != nil {
		return
	}
	if g.loaded == nil {
		g.loaded = make(map[string]bool)
	}
	var missing []string
	for _, path := range paths {
		if !g.loaded[path] && path != "" {
			g.loaded[path] = true
			missing = append(missing, path)
		}
	}
	for batch := range slices.Chunk(missing, 128) {
		groups, _, err := g.loadFiles(batch)
		if err != nil {
			g.err = err
			return
		}
		maps.Copy(g.groups, groups)
	}
}

// Retain full records only for matching lexical candidates. Other global
// lookups (e.g. graph neighbors outside the lexical selection) use the
// primary key of the pinned store. Search does those after worker fan-in.
func (index *searchSymbolIndex) fetch(id string) (SymbolRecord, bool) {
	g := index.lazy
	if g.err != nil || id == "" {
		return SymbolRecord{}, false
	}
	if excluded, _, err := g.store.excludedSymbols(g.ctx); err != nil || excluded[id] {
		if err != nil {
			g.err = err
		}
		return SymbolRecord{}, false
	}
	row, err := scanSearchStoreSymbolRow(g.store.db.QueryRowContext(g.ctx, "SELECT "+searchStoreSymbolColumns+" FROM symbols WHERE id=?", id).Scan)
	if errors.Is(err, sql.ErrNoRows) {
		return SymbolRecord{}, false
	}
	if err != nil {
		g.err = err
		return SymbolRecord{}, false
	}
	var cache cachedSearchSnapshot
	if err := decodeSearchStoreSymbols(&cache, []searchStoreSymbolRow{row}); err != nil {
		g.err = err
		return SymbolRecord{}, false
	}
	restoreCachedSearchInternals(&cache)
	symbol := cache.Snapshot.Symbols[0]
	if symbol.ID != id {
		g.err = errLazySearchGraph
		return SymbolRecord{}, false
	}
	g.pool.symbol(&symbol)
	index.byID[id] = len(index.rows)
	index.rows = append(index.rows, symbol)
	return symbol, true
}

// matching uses the store's name, qualified name or container index for
// workspace-wide declaration queries. The caller still applies the exact
// predicate after the folded lookup. Eager snapshots visit all winning IDs.
func (index *searchSymbolIndex) matching(column string, wanted map[string]bool) iter.Seq[SymbolRecord] {
	if index == nil || index.lazy == nil {
		return index.all
	}
	return func(yield func(SymbolRecord) bool) {
		g := index.lazy
		if g.err != nil || len(wanted) == 0 {
			return
		}
		keys := make([]string, 0, len(wanted))
		for key := range wanted {
			if column != "container_id" {
				key = foldSymbolName(key)
			}
			keys = append(keys, key)
		}
		switch column {
		case "name_fold", "qname_fold", "container_id":
		default:
			panic("unrecognized search index")
		}
		// Collect only integer rowids, then close each cursor before yield.
		// The visitor may issue a nested lookup on the pinned connection.
		data, err := json.Marshal(keys)
		if err != nil {
			g.err = err
			return
		}
		var ids []int64
		err = scanSearchStoreRows(g.ctx, g.store.db, "SELECT rowid FROM symbols WHERE "+column+" IN (SELECT value FROM json_each(?))", func(scan rowScanner) error {
			var id int64
			if err := scan(&id); err != nil {
				return err
			}
			ids = append(ids, id)
			return nil
		}, string(data))
		if err != nil {
			g.err = err
			return
		}
		for batch := range slices.Chunk(ids, 512) {
			rows, err := g.loadRows(batch)
			if err != nil {
				g.err = err
				return
			}
			for _, symbol := range rows {
				if !yield(symbol) {
					return
				}
			}
		}
	}
}

func (g *lazySearchGraph) loadRows(ids []int64) ([]SymbolRecord, error) {
	data, err := json.Marshal(ids)
	if err != nil {
		return nil, err
	}
	rows := make([]searchStoreSymbolRow, 0, len(ids))
	err = scanSearchStoreRows(g.ctx, g.store.db, "SELECT "+searchStoreSymbolColumns+" FROM symbols WHERE rowid IN (SELECT value FROM json_each(?))", func(scan rowScanner) error {
		row, err := scanSearchStoreSymbolRow(scan)
		if err != nil {
			return err
		}
		rows = append(rows, row)
		return nil
	}, string(data))
	if err != nil {
		return nil, err
	}
	var cache cachedSearchSnapshot
	if err := decodeSearchStoreSymbols(&cache, rows); err != nil {
		return nil, err
	}
	restoreCachedSearchInternals(&cache)
	return rankedSymbols(cache.Snapshot.Symbols), nil
}

// incident retrieves both directions in the snapshot's original order.
// A union of rowids avoids duplicates for edges joining two selected IDs
// without asking SQLite to sort the full records. Refreshed history is
// file-to-file only and never incident to any of these symbol IDs.
func (g *lazySearchGraph) incident(ids map[string]bool) []RelationRecord {
	return g.incidentLimit(ids, -1)
}

// A common name can match a production symbol with thousands of callers.
// Fetch only outgoing test evidence. The map value admits direct calls
// from a test declaration as well as explicit TESTS edges.
func (g *lazySearchGraph) testNameRelations(sources map[string]bool) []RelationRecord {
	if g.err != nil || len(sources) == 0 {
		return nil
	}
	data, err := json.Marshal(sources)
	if err != nil {
		g.err = err
		return nil
	}
	const query = "SELECT " + searchStoreRelationColumns + ` FROM relations
		WHERE from_id IN (SELECT key FROM json_each(?1))
		AND (type = 'TESTS' OR (target_kind = 'symbol' AND type IN ('CALLS','ASYNC_CALLS')
			AND from_id IN (SELECT key FROM json_each(?1) WHERE value)))`
	var rows []RelationRecord
	g.err = scanSearchStoreRows(g.ctx, g.store.db, query, func(scan rowScanner) error {
		r, err := scanSearchStoreRelation(scan)
		if err == nil {
			rows = append(rows, r)
		}
		return err
	}, string(data))
	return rows
}

// SQLite treats a negative limit as unbounded. A ranking request reads
// one extra row to detect overflow without materializing the remaining rows.
func (g *lazySearchGraph) incidentLimit(ids map[string]bool, limit int) []RelationRecord {
	if len(ids) == 0 || g.err != nil {
		return nil
	}
	data, err := json.Marshal(slices.Collect(maps.Keys(ids)))
	if err != nil {
		g.err = err
		return nil
	}
	_, excluded, err := g.store.excludedSymbols(g.ctx)
	if err != nil {
		g.err = err
		return nil
	}
	// Relations touching a symbol search never ranks are not read at all, so
	// they cannot count toward the limit either.
	// Filter self-calls before the ranking limit and its overflow row.
	// Unbounded incident reads still return every relation.
	query := "SELECT " + searchStoreRelationColumns + ` FROM relations WHERE rowid IN (
		SELECT rowid FROM relations WHERE from_id IN (SELECT value FROM json_each(?1))
		UNION
		SELECT rowid FROM relations WHERE to_id IN (SELECT value FROM json_each(?1))
	) AND from_id NOT IN (SELECT value FROM json_each(?3))
	  AND to_id NOT IN (SELECT value FROM json_each(?3))
	  AND (?2 < 0 OR NOT ` + recursiveCallSQL + `) ORDER BY rowid LIMIT ?2`
	var relations []RelationRecord
	g.err = scanSearchStoreRows(g.ctx, g.store.db, query, func(scan rowScanner) error {
		r, err := scanSearchStoreRelation(scan)
		if err != nil {
			return err
		}
		g.pool.relation(&r)
		relations = append(relations, r)
		return nil
	}, string(data), limit, excluded)
	return relations
}

// boosts counts distinct production callers from the complete graph, including
// files Git did not select. Fetch only the edges that vote for a candidate.
// The indexed to_id probes are batched to bound both SQLite temporaries and
// the set of (target, caller) pairs. The caller set saturates at the cap.
func (g *lazySearchGraph) boosts(ids map[string]bool, boosts map[string]float64) {
	if g.err != nil {
		return
	}
	const query = `SELECT r.to_id, r.from_id, source.file_path
		FROM relations AS r INDEXED BY relations_to
		JOIN symbols AS source ON source.id=r.from_id
		JOIN symbols AS target ON target.id=r.to_id
		WHERE r.to_id IN (SELECT value FROM json_each(?))
		  AND r.type IN ('CALLS','ASYNC_CALLS','CONSTRUCTS')
		  AND r.confidence>=? AND r.from_id<>r.to_id`
	keys := slices.Sorted(maps.Keys(ids))
	for batch := range slices.Chunk(keys, 1024) {
		data, err := json.Marshal(batch)
		if err != nil {
			g.err = err
			return
		}
		callers := map[string]map[string]struct{}{}
		err = scanSearchStoreRows(g.ctx, g.store.db, query, func(scan rowScanner) error {
			var to, from, path string
			if err := scan(&to, &from, &path); err != nil {
				return err
			}
			if searchTestArtifactPath("/" + strings.ToLower(filepath.ToSlash(path))) {
				return nil
			}
			if callers[to] == nil {
				callers[to] = map[string]struct{}{}
			}
			if searchCallerBoost(len(callers[to])) < searchCallerBoostCap {
				callers[to][from] = struct{}{}
			}
			return nil
		}, string(data), searchCallerBoostMinConfidence)
		if err != nil {
			g.err = err
			return
		}
		for id, set := range callers {
			boosts[id] = searchCallerBoost(len(set))
		}
	}
}

// Called for each phase of expansion, after that phase has selected its
// own anchors. Never reuse the previous phase's neighborhood.
func (g *lazySearchGraph) anchors(anchors []SymbolRecord) []RelationRecord {
	ids := map[string]bool{}
	for _, a := range anchors {
		ids[a.ID] = true
		if a.ContainerID != "" {
			ids[a.ContainerID] = true
		}
	}
	return g.incident(ids)
}

// Include the inherited/overridden targets needed by the second pass in
// scopeSearchRelatedRelations. Requery the union to retain row order.
func (g *lazySearchGraph) related(anchors []SymbolRecord) []RelationRecord {
	rows := g.anchors(anchors)
	supers := map[string]bool{}
	for _, r := range rows {
		if searchRelatedOverrideRelation(r.Type) || searchRelatedInheritRelation(r.Type) {
			supers[r.ToID] = true
		}
	}
	if len(supers) == 0 {
		return rows
	}
	for _, a := range anchors {
		supers[a.ID] = true
		if a.ContainerID != "" {
			supers[a.ContainerID] = true
		}
	}
	return g.incident(supers)
}

func (g *lazySearchGraph) prepareCandidates(candidates, sparse []searchCandidate) map[string]float64 {
	g.batch = nil
	wanted := map[string]bool{}
	for i := range candidates {
		r := &candidates[i].result
		if r.SymbolID != "" {
			wanted[r.SymbolID] = true
		}
	}
	if len(sparse) > 0 {
		paths := make([]string, 0, len(sparse))
		for i := range sparse {
			paths = append(paths, sparse[i].result.FilePath)
		}
		g.files(paths...)
		attachSparseCandidateSymbols(sparse, g.groups)
		for i := range sparse {
			if id := sparse[i].result.SymbolID; id != "" {
				wanted[id] = true
			}
		}
	}
	boosts := map[string]float64{}
	g.boosts(wanted, boosts)
	return boosts
}

func (g *lazySearchGraph) expansion(candidates []searchCandidate, boosts map[string]float64) []RelationRecord {
	ids := map[string]bool{}
	for id := range searchGraphSeedScores(candidates) {
		ids[id] = true
	}
	rows := g.incident(ids)
	wanted := map[string]bool{}
	for _, r := range rows {
		if r.Confidence < 0.7 || !searchExpansionRelation(r.Type) {
			continue
		}
		if ids[r.FromID] {
			wanted[r.ToID] = true
		}
		if ids[r.ToID] {
			wanted[r.FromID] = true
		}
	}
	g.boosts(wanted, boosts)
	return rows
}

// Expansion may introduce a file from outside the lexical selection.
func (g *lazySearchGraph) results(results []SearchResult) {
	if g == nil {
		return
	}
	paths := make([]string, 0, len(results))
	for _, result := range results {
		paths = append(paths, result.FilePath)
	}
	g.files(paths...)
}

// Covering tests include mirror files and tests anywhere whose declaration
// names mention an anchor. Probe just the indexed paths' name and kind
// columns first, leaving unmatched test records in the store. Above the
// existing scan limit, preserve the original bounded walk over all tests.
func (g *lazySearchGraph) tests(anchors []SymbolRecord, files []FileRecord) {
	if g.err != nil {
		return
	}
	// searchNamedTestFiles declines short names. Mirrors are independent
	// of the name check and still need their complete symbol groups.
	scanNames := slices.ContainsFunc(anchors, func(a SymbolRecord) bool { return len(a.Name) >= 4 })
	var tests, paths []string
	for _, f := range files {
		if scanNames && searchTestArtifactPath(searchLowerPath(f.Path)) {
			tests = append(tests, f.Path)
		}
		for _, a := range anchors {
			if searchCoveringTestMirror(a.FilePath, f.Path) {
				paths = append(paths, f.Path)
				break
			}
		}
	}
	count := 0
	for batch := range slices.Chunk(tests, 512) {
		data, err := json.Marshal(batch)
		if err != nil {
			g.err = err
			return
		}
		const query = "SELECT id, file_path, name, kind FROM symbols WHERE file_path IN (SELECT value FROM json_each(?))"
		err = scanSearchStoreRows(g.ctx, g.store.db, query, func(scan rowScanner) error {
			var id, path, name, kind string
			if err := scan(&id, &path, &name, &kind); err != nil {
				return err
			}
			if kind == "annotation" || searchExcludedID(id) {
				return nil
			}
			count++
			if searchEnclosableSymbolKind(kind) {
				for _, a := range anchors {
					if searchNameMentions(name, a.Name) {
						paths = append(paths, path)
						break
					}
				}
			}
			return nil
		}, string(data))
		if err != nil {
			g.err = err
			return
		}
		if count >= searchCoveringTestNameScanLimit {
			paths = append(paths, tests...)
			break
		}
	}
	g.files(paths...)
}
