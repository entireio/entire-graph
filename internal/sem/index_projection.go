package sem

import "context"

// A warm index needs files and current history for the header, plus two
// optional symbol distributions. Consume and validate the rest in order.
type indexProjection struct {
	ctx       context.Context
	counts    *IndexSymbolCounts
	relations storedRelationCounts
	spool     *indexSpool // only for replay into a missing or damaged sidecar
}

func (p *indexProjection) recordRelation(kind string) {
	p.relations.total++
	if kind == "FILE_CHANGES_WITH" {
		p.relations.fileChangesWith++
	}
}

func readIndexSummary(ctx context.Context, entry cacheEntry, absRepo, commit, repositoryKey, providerVersion, tree string, options ProviderSnapshotOptions) (cachedSearchSnapshot, bool) {
	var counts IndexSymbolCounts
	projection := indexProjection{ctx: ctx}
	if options.indexSpool.counts != nil {
		projection.counts = &counts
	}
	cached, ok := readSearchStoreForEntry(ctx, entry, localSearchStoreEntry(entry, repositoryKey), &projection)
	if !ok {
		counts = IndexSymbolCounts{}
		projection.relations = storedRelationCounts{}
		cached, ok = readSearchStoreForEntry(ctx, entry, searchStoreEntryFor(entry), &projection)
	}
	if !ok {
		// The store may have failed on its very last row.
		counts = IndexSymbolCounts{}
		projection.relations = storedRelationCounts{}
		var err error
		cached, err = readSearchSnapshotProjection(entry, &projection)
		if err != nil {
			options.cacheDamage.record(err)
			return cachedSearchSnapshot{}, false
		}
	}
	bound, ok := bindCachedSearchSnapshot(cached, projection.relations, absRepo, commit, repositoryKey, providerVersion, tree, options, ctx)
	if ok && options.indexSpool.counts != nil {
		*options.indexSpool.counts = counts
	}
	return bound, ok
}

// The repair writes the original persisted rows, before any history refresh
// or ID rebinding. A namespace rewrite needs all records, so use the ordinary
// reader in that case, or when scratch space isn't available.
func readIndexRepairSnapshot(ctx context.Context, entry cacheEntry, key string, spool *indexSpool) (cachedSearchSnapshot, error) {
	if cacheEncodeStreams {
		spool.open()
		if spool.active() {
			cache, err := readSearchSnapshotProjection(entry, &indexProjection{ctx: ctx, spool: spool})
			if err == nil && cache.Snapshot.Header.RepoKey == key && spool.out.Flush() == nil {
				cache.indexSpool = spool
				return cache, nil
			}
			spool.close()
			if ctx.Err() != nil {
				return cachedSearchSnapshot{}, ctx.Err()
			}
		}
	}
	return readSearchSnapshot(entry)
}
