package sem

import (
	"context"
	"errors"
)

// indexedRelations keeps the search index sorted exactly as before while
// remembering the position each edge had in the provider stream. An ordinal
// avoids a second copy of the records and survives a local ID rebind.
type indexedRelations struct {
	rows  []RelationRecord
	order []int
}

func initialStreamOrder(n int) []int {
	order := make([]int, n)
	for i := range order {
		order[i] = i
	}
	return order
}

func (r indexedRelations) Len() int           { return len(r.rows) }
func (r indexedRelations) Less(i, j int) bool { return snapshotRelationLess(&r.rows[i], &r.rows[j]) }
func (r indexedRelations) Swap(i, j int) {
	r.rows[i], r.rows[j] = r.rows[j], r.rows[i]
	r.order[i], r.order[j] = r.order[j], r.order[i]
}

// restoreStreamOrder validates the permutation before any output. Each
// swap seats one row at its destination. A destination already occupied by
// its own row means a duplicate, so a damaged entry cannot cause a loop.
func (c *cachedSearchSnapshot) restoreStreamOrder() bool {
	n, symbols := len(c.Snapshot.Relations), len(c.Snapshot.Symbols)
	s := c.indexSpool
	if s.active() {
		n, symbols = s.refs.n, s.symbols
	}
	stats := c.Snapshot.Header.Stats
	order := c.StreamOrder
	if n != len(order) || n != stats.Relations || symbols != stats.Symbols || len(c.Snapshot.Files) != stats.Files {
		return false
	}
	for i := range order {
		for order[i] != i {
			j := order[i]
			if j < 0 || j >= n || order[j] == j {
				return false
			}
			if s.active() {
				s.Swap(i, j)
			} else {
				rows := c.Snapshot.Relations
				rows[i], rows[j] = rows[j], rows[i]
			}
			order[i], order[j] = order[j], order[i]
		}
	}
	return true
}

// ReplayIndex serves a records-cache miss from a complete committed search
// entry. The caller uses the ordinary encoders, filters and warning handling.
// A miss emits nothing. Once output starts an error must reach the caller,
// never fall through to a second header.
func (t *ProviderRecordsCacheTransaction) ReplayIndex(emit func(any) error) (bool, error) {
	if t == nil || t.indexRoot == "" || len(t.options.OnlyFiles) != 0 || t.options.scip != nil || t.options.ProjectVersion != nil {
		return false, nil
	}
	key, err := searchSnapshotKey(t.absRepo, t.repositoryKey, t.providerVersion, t.tree, t.options, t.ctx)
	if err != nil {
		return false, nil
	}
	entry, err := newCacheEntry(t.indexRoot, "search", searchSnapshotCacheVersion(), key)
	if err != nil {
		return false, nil
	}
	// A cold stream must not create a search cache directory or scratch
	// spool just to discover that the snapshot does not exist.
	if !entry.exists() {
		return false, t.ctx.Err()
	}
	// Use the same disk-backed projection as store repair. This bounds the
	// live symbol and relation data even on a large streaming export.
	spool := &indexSpool{ctx: t.ctx, entry: entry}
	defer spool.close()
	cache, err := readIndexRepairSnapshot(t.ctx, entry, t.repositoryKey, spool)
	if err != nil || cache.DerivedFrom != "" {
		return false, t.ctx.Err()
	}
	cache, ok := bindSearchIdentity(cache, t.absRepo, t.commit, t.repositoryKey, t.providerVersion, t.tree, t.options, t.ctx)
	if !ok || !cache.restoreStreamOrder() {
		return false, nil
	}
	header := &cache.Snapshot.Header
	if partialFailuresTruncated(header.PartialFailures) || partialFailuresRunDependent(header.PartialFailures) {
		return false, nil
	}
	var history []RelationRecord
	spec := resolveProfile(t.options.Profile)
	if spec.emits("FILE_CHANGES_WITH") {
		history, err = fileChangesWithRelations(t.ctx, t.absRepo, t.commit, t.repositoryKey, cache.Snapshot.Files, t.options.historyCochanges)
		if err != nil {
			return false, t.ctx.Err()
		}
		refreshHistoryCounts(header, storedRelationCounts{total: header.Stats.Relations,
			fileChangesWith: header.Completeness.Relations["FILE_CHANGES_WITH"]}, len(history))
	}
	noteCacheVersionRead(entry.root, "search", searchSnapshotCacheVersion())
	source := sourceContext{
		absRepo: t.absRepo, key: t.repositoryKey, commit: t.commit, tree: t.tree,
		checkouts: header.Checkouts,
	}
	// Replay has no source listing. Keep the profile metadata computed for
	// this exact selection when the index was built.
	preamble := leanHeader(source, t.providerVersion, spec)
	preamble.RelationSet = header.RelationSet
	preamble.SkippedRelations = header.SkippedRelations
	return true, cache.emitStream(t.ctx, preamble, history, emit)
}

func (c *cachedSearchSnapshot) emitStream(ctx context.Context, header SnapshotHeader, history []RelationRecord, emit func(any) error) error {
	write := func(record any) error {
		if err := ctx.Err(); err != nil {
			return err
		}
		return emit(record)
	}
	if err := write(header); err != nil {
		return err
	}
	// File records include files with no symbols. Interleave them with
	// their symbol groups, then emit relations, history, and externals.
	files := c.Snapshot.Files
	next := 0
	if err := c.forEachIndexSymbol(ctx, func(symbol *SymbolRecord) error {
		for next == 0 || files[next-1].Path != symbol.FilePath {
			if next == len(files) {
				return errors.New("index symbol without a matching file")
			}
			if err := write(files[next]); err != nil {
				return err
			}
			next++
		}
		return write(*symbol)
	}); err != nil {
		return err
	}
	for _, file := range files[next:] {
		if err := write(file); err != nil {
			return err
		}
	}
	if err := c.forEachIndexRelation(ctx, func(r *RelationRecord) error {
		if r.Type == "FILE_CHANGES_WITH" {
			return nil
		}
		return write(*r)
	}); err != nil {
		return err
	}
	for _, relation := range history {
		if err := write(relation); err != nil {
			return err
		}
	}
	for _, external := range c.Snapshot.Externals {
		if err := write(external); err != nil {
			return err
		}
	}
	h := c.Snapshot.Header
	return write(SnapshotSummary{
		RecordType: "summary", Languages: h.Languages, LanguageTiers: h.LanguageTiers,
		Warnings: h.Warnings, PartialFailures: h.PartialFailures, Stats: h.Stats, Completeness: h.Completeness,
	})
}
