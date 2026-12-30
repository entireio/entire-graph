package sem

import (
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"maps"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"

	_ "modernc.org/sqlite"
)

// The search store is the committed-tree search snapshot persisted as sqlite
// instead of one gzipped JSON document. The JSON form must be decoded in full,
// single-threaded, before the first query can run — measured at 3.1s of an 8s
// warm query on a 52k-symbol repository. The store keeps every record as a
// typed row (id, name, path and relation endpoints are real indexed columns)
// plus the record's canonical JSON, so a full load decodes rows in parallel
// and later consumers can read subsets by index without materializing the
// whole snapshot at all.
//
// Fidelity contract: loading a store must reproduce the cachedSearchSnapshot
// that built it exactly (TestSearchStoreRoundTripsSnapshot pins DeepEqual),
// so the store can substitute for the JSON entry with zero behavior change.
//
// searchStoreVersion follows the same rules as the other cache versions: bump
// it whenever the stored shape or the producer's rules change. The store is a
// derived sibling of the search snapshot entry and shares its key.
// v2 adds the relations_from/relations_to indexes with their first reader
// (the store context query's fan-out); v1 entries lack them and are rebuilt.
// v3 adds the versioned read-only projection used by Brain inspection.
// v4 fixes the file content identity projection to use the indexed Git blob.
// v5 adds the indexed symbol columns name_fold, qname_fold and container_id
// and the relation_type_counts meta key, with their first reader, the focused
// lookup load (search_store_focus.go); v4 stores lack them and are rebuilt.
// v6 adds the symbol column declaration_line (SymbolDeclarationLines), read by
// the type card; v5 stores lack it and are rebuilt.
// v7 removes the redundant table of edges with one-sided flow evidence.
// v8 adds the JS lexical block bounds used by selective call resolution.
// v9 folds name_fold and qname_fold in Unicode Normalization Form D, so the
// focused lookup matches names as exact resolution does; v8 stores folded raw
// names and are rebuilt.
// v10 preserves dense relation IDs while allowing sparse private rowids.
// v11 preserves provider order on a complete round trip. Selective readers
// never need to decode the permutation.
const searchStoreVersion = "search-store-sqlite-v11"

// searchStoreEnv gates automatic sidecar writes and reads. It is ON
// unless the operator opts out: the focused lookup reads depend on the store
// existing without anyone having asked for it. An unset variable means
// enabled; a set value keeps the original parse, so "", 0, false, off and no
// disable it and anything else enables it. Explicit store and context
// requests may still inspect an existing store.
const searchStoreEnv = "ENTIRE_GRAPH_SEARCH_STORE"

func searchStoreEnabled() bool {
	value, ok := os.LookupEnv(searchStoreEnv)
	if !ok {
		return true
	}
	switch strings.TrimSpace(strings.ToLower(value)) {
	case "", "0", "false", "off", "no":
		return false
	}
	return true
}

const searchStoreSchema = `
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE files (
	path TEXT PRIMARY KEY,
	lines INTEGER NOT NULL,
	record TEXT NOT NULL
);
CREATE TABLE externals (id TEXT PRIMARY KEY, record TEXT NOT NULL);
CREATE TABLE symbols (
	id TEXT PRIMARY KEY,
	name TEXT NOT NULL,
	qualified_name TEXT NOT NULL,
	file_path TEXT NOT NULL,
	kind TEXT NOT NULL,
	local INTEGER NOT NULL,
	bodyless INTEGER NOT NULL,
	name_line INTEGER NOT NULL,
	declaration_line INTEGER NOT NULL,
	byte_start INTEGER,
	byte_end INTEGER,
	js_block_start INTEGER NOT NULL DEFAULT 0,
	js_block_end INTEGER NOT NULL DEFAULT 0,
	param_names TEXT,
	param_names_known INTEGER NOT NULL,
	sig_param_types TEXT,
	sig_return_types TEXT,
	has_signature_types INTEGER NOT NULL,
	record TEXT NOT NULL,
	name_fold TEXT NOT NULL,
	qname_fold TEXT NOT NULL,
	container_id TEXT NOT NULL
);
CREATE TABLE relations (
	from_id TEXT NOT NULL,
	to_id TEXT NOT NULL,
	type TEXT NOT NULL,
	confidence REAL NOT NULL,
	reason TEXT NOT NULL,
	relation_scope TEXT NOT NULL,
	resolution TEXT NOT NULL,
	target_kind TEXT NOT NULL,
	evidence_dropped INTEGER NOT NULL,
	extra TEXT
);
CREATE TABLE relation_offsets (boundary INTEGER PRIMARY KEY, adjustment INTEGER NOT NULL);
CREATE INDEX relations_from ON relations(from_id);
CREATE INDEX relations_to ON relations(to_id);
-- Versioned read-only projection for consumers. These views contain no copy
-- of the graph; indexes on the underlying endpoint/id columns still apply.
CREATE VIEW brain_symbols_v1 AS SELECT id, kind, name, qualified_name, file_path,
 coalesce(json_extract(record,'$.start_line'),0) start_line,
 coalesce(json_extract(record,'$.end_line'),0) end_line,
 coalesce(json_extract(record,'$.signature'),'') signature,
 coalesce(json_extract(record,'$.language'),'') language,
 coalesce(json_extract(record,'$.stable_id_version'),'') stable_id_version FROM symbols;
CREATE VIEW brain_relations_v1 AS SELECT
 (relations.rowid >> 36) + coalesce((SELECT adjustment FROM relation_offsets
 WHERE boundary <= relations.rowid ORDER BY boundary DESC LIMIT 1), 0) id,
 from_id, to_id, type, confidence, reason,
 coalesce(json_extract(extra,'$.warning_codes'),'[]') warning_codes FROM relations;
CREATE VIEW brain_files_v1 AS SELECT path,
 coalesce(json_extract(record,'$.blob'),'') blob,
 CASE WHEN coalesce(json_extract(record,'$.blob'),'') = '' THEN ''
 ELSE 'git-blob:' || json_extract(record,'$.blob') END content_hash,
 coalesce(json_extract(record,'$.language'),'') language FROM files;
CREATE VIEW brain_reverse_relations_v1 AS SELECT to_id, from_id, type FROM relations;
CREATE VIEW brain_symbol_fts_v1 AS SELECT id,
 name || ' ' || qualified_name || ' ' || coalesce(json_extract(record,'$.signature'),'') || ' ' || file_path || ' ' || kind || ' ' || coalesce(json_extract(record,'$.language'),'') text FROM symbols;

`

// Secondary indexes land WITH their first reader, never speculatively: the
// relation endpoint indexes serve the store context query's fan-out
// (searchStoreRelationsForIDs) and the focused load's hops. The raw symbol
// name stays unindexed because a B-tree cannot serve the context reader's
// substring match. The folded name
// columns and container_id serve the focused load's starting set and kinship.
// The optional file_path index speeds up selective queries. Earlier v5 stores
// have identical rows and can answer the same SQL without that index.
const searchStoreFocusIndexes = `
CREATE INDEX symbols_name_fold ON symbols(name_fold);
CREATE INDEX symbols_qname_fold ON symbols(qname_fold);
CREATE INDEX symbols_container ON symbols(container_id);
CREATE INDEX symbols_file_path ON symbols(file_path);
`

// searchStoreRelationExtra carries the two composite RelationRecord fields.
// WarningCodes is deliberately NOT omitempty: production relations always
// carry a non-nil (often empty) slice, and the empty-vs-nil distinction must
// round-trip exactly. The column is NULL when both fields are nil, which is
// the common case for evidence-free relations.
type searchStoreRelationExtra struct {
	Evidence     []Evidence `json:"evidence"`
	WarningCodes []string   `json:"warning_codes"`
}

// searchStoreMeta holds the envelope fields that are not record streams. The
// header and the envelope scalars travel as JSON under single meta keys; they
// are tiny and never read selectively.
type searchStoreMeta struct {
	// A public descriptor link is not an ordinary search-cache publication.
	// A default build can create the same gzip bytes later with stores off.
	Routed          bool    `json:"routed,omitempty"`
	DescriptorOwner string  `json:"descriptor_owner,omitempty"`
	ParseMetadata   bool    `json:"parse_metadata,omitempty"`
	HasCPP          bool    `json:"has_cpp,omitempty"`
	HasJSOwners     bool    `json:"has_js_object_owners,omitempty"`
	HasGenerated    bool    `json:"has_generated_files,omitempty"`
	HasStreamOrder  bool    `json:"has_stream_order,omitempty"`
	HasTestMarkers  bool    `json:"has_test_markers,omitempty"`
	CacheVersion    string  `json:"cache_version"`
	ProviderVersion string  `json:"provider_version"`
	Commit          string  `json:"commit"`
	Tree            string  `json:"tree"`
	Profile         Profile `json:"profile"`
	MaxParseBytes   int     `json:"max_parse_bytes"`
	Worktree        bool    `json:"worktree,omitempty"`
	DerivedFrom     string  `json:"derived_from,omitempty"`
	RepoScope       string  `json:"repo_scope,omitempty"`
}

// buildSearchStore writes cache to an empty file or a validated private
// clone of the preceding SQLite store. entryDigest is the digest
// of the gz JSON entry this store mirrors; readers compare it against the
// entry on disk, so a sidecar that survived a later entry rewrite reads as
// absent rather than serving a stale snapshot. The build runs with journaling
// off: the file is a temporary the caller renames into place on success and
// removes on failure, so a crashed build can never be read as an entry.
func buildSearchStore(ctx context.Context, path, entryDigest string, stamp *searchStoreEntryStamp, cache *cachedSearchSnapshot) error {
	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(path)+"?_pragma=journal_mode(OFF)&_pragma=synchronous(OFF)")
	if err != nil {
		return err
	}
	defer db.Close()
	pub := cache.publication
	incremental := pub != nil && pub.stats.Mode == "incremental"
	if !incremental {
		if _, err := db.ExecContext(ctx, searchStoreSchema); err != nil {
			return err
		}
	} else {
		var version string
		if err := readSearchStoreMetaKey(ctx, db, "store_version", &version); err != nil {
			return err
		}
		if version != searchStoreVersion {
			return errors.New("incompatible base store")
		}
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	tx, err := db.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	committed := false
	defer func() {
		if !committed {
			_ = tx.Rollback()
		}
	}()

	putMeta, err := tx.PrepareContext(ctx, `INSERT INTO meta(key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE value<>excluded.value`)
	if err != nil {
		return err
	}
	defer putMeta.Close()
	meta := searchStoreMeta{
		Routed:          nextRequested(),
		DescriptorOwner: cache.descriptorOwner,
		ParseMetadata:   cache.ParseMetadata,
		HasCPP:          len(cache.CPP) > 0,
		HasJSOwners:     len(cache.SymbolJSObjectOwners) > 0,
		HasGenerated:    len(cache.GeneratedFiles) > 0,
		HasStreamOrder:  len(cache.StreamOrder) > 0,
		HasTestMarkers:  len(cache.TestMarkerSymbolIDs) > 0,
		CacheVersion:    cache.CacheVersion,
		ProviderVersion: cache.ProviderVersion,
		Commit:          cache.Commit,
		Tree:            cache.Tree,
		Profile:         cache.Profile,
		MaxParseBytes:   cache.MaxParseBytes,
		Worktree:        cache.Worktree,
		DerivedFrom:     cache.DerivedFrom,
		RepoScope:       cache.RepoScope,
	}
	metaValues := map[string]any{
		"store_version": searchStoreVersion,
		"entry_digest":  entryDigest,
		"envelope":      meta,
		"header":        cache.Snapshot.Header,
		"graph_records": storeRecordCount(cache),
	}
	if meta.HasJSOwners {
		metaValues["js_object_owners"] = cache.SymbolJSObjectOwners
	}
	if meta.HasGenerated {
		metaValues["generated_files"] = cache.GeneratedFiles
	}
	if meta.HasStreamOrder {
		metaValues["stream_order"] = cache.StreamOrder
	}
	if meta.HasTestMarkers {
		metaValues["test_markers"] = cache.TestMarkerSymbolIDs
	}
	if meta.HasCPP {
		// Read only for complete loads so a focused lookup need not decode
		// every out-of-line definition's lexical ownership.
		metaValues["cpp"] = cache.CPP
	}
	if stamp != nil {
		metaValues["entry_stamp"] = stamp
	}
	putFile, err := pub.table(ctx, tx, "files", `path, lines, record`)
	if err != nil {
		return err
	}

	for index := range cache.Snapshot.Files {
		file := &cache.Snapshot.Files[index]
		record, err := json.Marshal(file)
		if err != nil {
			return err
		}
		// FileLines is keyed by the file record's ID, not its path, and only
		// holds nonzero counts (see newCachedSearchSnapshot); the column
		// mirrors that so restoreCachedSearchInternals reproduces records
		// exactly.
		if err := putFile.put(ctx, file.Path, cache.FileLines[file.ID], string(record)); err != nil {
			return err
		}
	}

	if err := putFile.finish(ctx); err != nil {
		return err
	}

	putExternal, err := pub.table(ctx, tx, "externals", `id, record`)
	if err != nil {
		return err
	}

	for index := range cache.Snapshot.Externals {
		external := &cache.Snapshot.Externals[index]
		record, err := json.Marshal(external)
		if err != nil {
			return err
		}
		if err := putExternal.put(ctx, external.ID, string(record)); err != nil {
			return err
		}
	}

	if err := putExternal.finish(ctx); err != nil {
		return err
	}

	local := make(map[string]bool, len(cache.LocalSymbolIDs))
	for _, id := range cache.LocalSymbolIDs {
		local[id] = true
	}
	bodyless := make(map[string]bool, len(cache.BodylessSymbolIDs))
	for _, id := range cache.BodylessSymbolIDs {
		bodyless[id] = true
	}
	paramKnown := make(map[string]bool, len(cache.SymbolParameterNamesKnownIDs))
	for _, id := range cache.SymbolParameterNamesKnownIDs {
		paramKnown[id] = true
	}
	putSymbol, err := pub.table(ctx, tx, "symbols", `
		id, name, qualified_name, file_path, kind, local, bodyless, name_line,
		declaration_line, byte_start, byte_end, js_block_start, js_block_end, param_names, param_names_known,
		sig_param_types, sig_return_types, has_signature_types, record,
		name_fold, qname_fold, container_id
	`)
	if err != nil {
		return err
	}

	symbolValues := func(symbol *SymbolRecord) ([]any, error) {
		record, err := json.Marshal(symbol)
		if err != nil {
			return nil, err
		}
		var byteStart, byteEnd any
		if byteRange, ok := cache.SymbolByteRanges[symbol.ID]; ok {
			byteStart, byteEnd = byteRange.Start, byteRange.End
		}
		block := cache.SymbolJSBlocks[symbol.ID]
		var paramNames any
		if names, ok := cache.SymbolParameterNames[symbol.ID]; ok {
			encoded, err := json.Marshal(names)
			if err != nil {
				return nil, err
			}
			paramNames = string(encoded)
		}
		var sigParams, sigReturns any
		hasSignatureTypes := false
		if types, ok := cache.SymbolSignatureTypes[symbol.ID]; ok {
			sigParams, sigReturns = types.Params, types.Returns
			hasSignatureTypes = true
		}
		return []any{
			symbol.ID, symbol.Name, symbol.QualifiedName, symbol.FilePath, symbol.Kind,
			boolToInt(local[symbol.ID]), boolToInt(bodyless[symbol.ID]), cache.SymbolNameLines[symbol.ID],
			cache.SymbolDeclarationLines[symbol.ID], byteStart, byteEnd, block[0], block[1], paramNames, boolToInt(paramKnown[symbol.ID]),
			sigParams, sigReturns, boolToInt(hasSignatureTypes), string(record),
			foldSymbolName(symbol.Name), foldSymbolName(symbol.QualifiedName), symbol.ContainerID,
		}, nil
	}
	excludedIDs := []string{}
	excluded := func(symbol *SymbolRecord) {
		if searchExcludedKind(symbol.Kind) {
			excludedIDs = append(excludedIDs, symbol.ID)
		}
	}
	if err := writeStoreStream(ctx, putSymbol, cache.Snapshot.Symbols, cache.forEachIndexSymbol, symbolValues, excluded); err != nil {
		return err
	}
	// Search reads these once per query instead of scanning symbols by kind.
	metaValues[searchExcludedMetaKey] = excludedIDs
	if err := putSymbol.finish(ctx); err != nil {
		return err
	}

	putRelation, err := pub.table(ctx, tx, "relations", `
		from_id, to_id, type, confidence, reason, relation_scope, resolution,
		target_kind, evidence_dropped, extra
	`)
	if err != nil {
		return err
	}

	relationTypeCounts := map[string]int{}
	relationValues := func(relation *RelationRecord) ([]any, error) {
		var extra any
		if relation.Evidence != nil || relation.WarningCodes != nil {
			encoded, err := json.Marshal(searchStoreRelationExtra{
				Evidence:     relation.Evidence,
				WarningCodes: relation.WarningCodes,
			})
			if err != nil {
				return nil, err
			}
			extra = string(encoded)
		}
		return []any{
			relation.FromID, relation.ToID, relation.Type, relation.Confidence,
			relation.Reason, relation.RelationScope, relation.Resolution,
			relation.TargetKind, relation.EvidenceDropped, extra,
		}, nil
	}
	if err := writeStoreStream(ctx, putRelation, cache.Snapshot.Relations, cache.forEachIndexRelation, relationValues, func(r *RelationRecord) { relationTypeCounts[r.Type]++ }); err != nil {
		return err
	}
	if err := putRelation.finish(ctx); err != nil {
		return err
	}

	// The per-type counts of exactly the rows published above. A focused load
	// holds only part of the relations, yet must report the whole snapshot's
	// Stats.Relations; reading these is O(1) where counting FILE_CHANGES_WITH
	// rows in SQL would scan the whole relations table on every lookup.
	metaValues["relation_type_counts"] = relationTypeCounts
	if cache.ByteOrderMarksRecorded {
		marked := cache.ByteOrderMarkedFiles
		if marked == nil {
			marked = []string{}
		}
		metaValues[searchStoreByteOrderMarkedKey] = marked
	}
	if incremental {
		keys, err := json.Marshal(slices.Collect(maps.Keys(metaValues)))
		if err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, "DELETE FROM meta WHERE key NOT IN (SELECT value FROM json_each(?))", string(keys)); err != nil {
			return err
		}
	}
	for key, value := range metaValues {
		encoded, err := json.Marshal(value)
		if err != nil {
			return err
		}
		if _, err := putMeta.ExecContext(ctx, key, string(encoded)); err != nil {
			return err
		}
	}

	if !incremental {
		if _, err := tx.ExecContext(ctx, searchStoreFocusIndexes); err != nil {
			return err
		}
	}

	if err := tx.Commit(); err != nil {
		return err
	}
	committed = true
	return nil
}

func boolToInt(value bool) int {
	if value {
		return 1
	}
	return 0
}

// sqliteURLPath encodes a filesystem path for a file: DSN. Query separators in
// a legitimate path would otherwise be parsed as DSN parameters.
func sqliteURLPath(path string) string {
	return (&url.URL{Path: filepath.ToSlash(path)}).EscapedPath()
}

// searchStoreFileIsRegular rejects FIFOs and other non-regular sidecars before SQLite opens
// them. Its filesystem open can block before a query context can cancel it. Stat follows links
// so a link to a FIFO is rejected too, while existing links to regular stores keep working.
func searchStoreFileIsRegular(path string) bool {
	info, err := os.Stat(path)
	return err == nil && info.Mode().IsRegular()
}

// loadSearchStore reads a store written by buildSearchStore back into the
// cachedSearchSnapshot it was built from. wantEntryDigest, when non-empty,
// must match the digest the store was built against. Row JSON decodes on all
// cores: the monolithic JSON entry this replaces decodes single-threaded by
// nature, and the parallel row decode is where the load-time win comes from
// until consumers stop materializing the whole snapshot.
func loadSearchStore(ctx context.Context, path, wantEntryDigest string) (cachedSearchSnapshot, error) {
	return readSearchStore(ctx, path, wantEntryDigest, nil)
}

// A summary still validates every row, including private symbol metadata.
// A damaged store must take the same gzip fallback and repair as a full load.
func readSearchStore(ctx context.Context, path, wantEntryDigest string, summary *indexProjection) (cachedSearchSnapshot, error) {
	if !searchStoreFileIsRegular(path) {
		return cachedSearchSnapshot{}, ErrSearchStoreMissing
	}
	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(path)+"?immutable=1&mode=ro")
	if err != nil {
		return cachedSearchSnapshot{}, err
	}
	defer db.Close()

	var cache cachedSearchSnapshot
	var storeVersion string
	if err := readSearchStoreMetaKey(ctx, db, "store_version", &storeVersion); err != nil {
		return cachedSearchSnapshot{}, err
	}
	if storeVersion != searchStoreVersion {
		return cachedSearchSnapshot{}, fmt.Errorf("search store version %q, want %q", storeVersion, searchStoreVersion)
	}
	if wantEntryDigest != "" {
		var entryDigest string
		if err := readSearchStoreMetaKey(ctx, db, "entry_digest", &entryDigest); err != nil {
			return cachedSearchSnapshot{}, err
		}
		if entryDigest != wantEntryDigest {
			return cachedSearchSnapshot{}, errors.New("search store does not match the current snapshot entry")
		}
	}
	var meta searchStoreMeta
	if err := readSearchStoreMetaKey(ctx, db, "envelope", &meta); err != nil {
		return cachedSearchSnapshot{}, err
	}
	if meta.Routed && !nextRequested() {
		return cachedSearchSnapshot{}, ErrSearchStoreMissing
	}
	cache.applySearchStoreMeta(meta)
	if summary == nil && meta.HasStreamOrder {
		if err := readSearchStoreMetaKey(ctx, db, "stream_order", &cache.StreamOrder); err != nil {
			return cachedSearchSnapshot{}, err
		}
	}
	if summary == nil && meta.HasJSOwners {
		if err := readSearchStoreMetaKey(ctx, db, "js_object_owners", &cache.SymbolJSObjectOwners); err != nil {
			return cachedSearchSnapshot{}, err
		}
	}
	if summary == nil && meta.HasCPP {
		if err := readSearchStoreMetaKey(ctx, db, "cpp", &cache.CPP); err != nil {
			return cachedSearchSnapshot{}, err
		}
	}
	if err := readSearchStoreMetaKey(ctx, db, "header", &cache.Snapshot.Header); err != nil {
		return cachedSearchSnapshot{}, err
	}

	if _, err := readSearchStoreRelationCounts(ctx, db, &cache); err != nil {
		return cachedSearchSnapshot{}, err
	}
	if err := readSearchStoreFiles(ctx, db, &cache); err != nil {
		return cachedSearchSnapshot{}, err
	}
	if err := readSearchStoreGenerated(ctx, db, meta, &cache); err != nil {
		return cachedSearchSnapshot{}, err
	}

	if err := scanSearchStoreRows(ctx, db, `SELECT `+searchStoreExternalColumns+` FROM externals ORDER BY rowid`, func(scan rowScanner) error {
		external, err := scanSearchStoreExternal(scan)
		if err != nil {
			return err
		}
		if summary == nil {
			cache.Snapshot.Externals = append(cache.Snapshot.Externals, external)
		}
		return nil
	}); err != nil {
		return cachedSearchSnapshot{}, err
	}

	var symbolRows []searchStoreSymbolRow
	if err := scanSearchStoreRows(ctx, db, `SELECT `+searchStoreSymbolColumns+` FROM symbols ORDER BY rowid`, func(scan rowScanner) error {
		row, err := scanSearchStoreSymbolRow(scan)
		if err != nil {
			return err
		}
		if summary != nil {
			var symbol SymbolRecord
			if err := json.Unmarshal([]byte(row.record), &symbol); err != nil {
				return err
			}
			if row.paramNames.Valid {
				var names []string
				if err := json.Unmarshal([]byte(row.paramNames.String), &names); err != nil {
					return err
				}
			}
			summary.counts.Add(symbol.Kind, symbol.FilePath)
			return nil
		}
		symbolRows = append(symbolRows, row)
		return nil
	}); err != nil {
		return cachedSearchSnapshot{}, err
	}
	if err := decodeSearchStoreSymbols(&cache, symbolRows); err != nil {
		return cachedSearchSnapshot{}, err
	}

	if err := scanSearchStoreRows(ctx, db, `SELECT `+searchStoreRelationColumns+` FROM relations ORDER BY rowid`, func(scan rowScanner) error {
		relation, err := scanSearchStoreRelation(scan)
		if err != nil {
			return err
		}
		if summary != nil {
			summary.recordRelation(relation.Type)
		} else {
			cache.Snapshot.Relations = append(cache.Snapshot.Relations, relation)
		}
		return nil
	}); err != nil {
		return cachedSearchSnapshot{}, err
	}

	restoreCachedSearchInternals(&cache)
	return cache, nil
}

// applySearchStoreMeta restores the envelope scalars a store keeps under its
// "envelope" meta key.
func (cache *cachedSearchSnapshot) applySearchStoreMeta(meta searchStoreMeta) {
	cache.ParseMetadata = meta.ParseMetadata
	cache.CacheVersion = meta.CacheVersion
	cache.ProviderVersion = meta.ProviderVersion
	cache.Commit = meta.Commit
	cache.Tree = meta.Tree
	cache.Profile = meta.Profile
	cache.MaxParseBytes = meta.MaxParseBytes
	cache.Worktree = meta.Worktree
	cache.DerivedFrom = meta.DerivedFrom
	cache.RepoScope = meta.RepoScope
}

// Both readers check the metadata used to refresh history. A full read
// during index must reject a store that a focused lookup cannot use.
func readSearchStoreRelationCounts(ctx context.Context, db *sql.DB, cache *cachedSearchSnapshot) (storedRelationCounts, error) {
	var counts map[string]int
	if err := readSearchStoreMetaKey(ctx, db, "relation_type_counts", &counts); err != nil {
		return storedRelationCounts{}, err
	}
	header := &cache.Snapshot.Header
	if counts == nil || !maps.Equal(counts, header.Completeness.Relations) {
		return storedRelationCounts{}, errors.New("search store relation counts disagree with header")
	}
	stored := storedRelationCounts{fileChangesWith: counts["FILE_CHANGES_WITH"]}
	for _, count := range counts {
		stored.total += count
	}
	if stored.total != header.Stats.Relations {
		return storedRelationCounts{}, errors.New("search store relation total disagrees with header")
	}
	return stored, nil
}

func readSearchStoreMetaKey(ctx context.Context, db *sql.DB, key string, value any) error {
	var encoded string
	if err := db.QueryRowContext(ctx, `SELECT value FROM meta WHERE key = ?`, key).Scan(&encoded); err != nil {
		if errors.Is(err, sql.ErrNoRows) {
			return fmt.Errorf("search store is missing meta key %q", key)
		}
		return err
	}
	if err := json.Unmarshal([]byte(encoded), value); err != nil {
		return err
	}
	if header, ok := value.(*SnapshotHeader); ok && key == "header" {
		restampIdentityRevision(header)
	}
	return nil
}

// readSearchStoreGenerated restores FileRecord.Generated's source list and the
// symbols that carry a test marker; both
// the full and the focused load read it.
func readSearchStoreGenerated(ctx context.Context, db *sql.DB, meta searchStoreMeta, cache *cachedSearchSnapshot) error {
	if meta.HasTestMarkers {
		if err := readSearchStoreMetaKey(ctx, db, "test_markers", &cache.TestMarkerSymbolIDs); err != nil {
			return err
		}
	}
	if !meta.HasGenerated {
		return nil
	}
	return readSearchStoreMetaKey(ctx, db, "generated_files", &cache.GeneratedFiles)
}

type rowScanner func(dest ...any) error

// The row decoders below are shared by the full load (loadSearchStore) and the
// focused load (search_store_focus.go), so a focused snapshot's records are
// decoded byte for byte as the full snapshot's are. Each *Columns constant is
// the column list its scanner reads, in order.

// searchStoreByteOrderMarkedKey holds the JSON list of file IDs recorded as
// starting with a byte-order mark. A store written without it leaves the marks
// unknown, and search scans for them instead.
const searchStoreByteOrderMarkedKey = "byte_order_marked_files"

// readSearchStoreFiles appends every file row, in snapshot order, with its
// line count restored into FileLines and its byte-order-mark record.
func readSearchStoreFiles(ctx context.Context, db *sql.DB, cache *cachedSearchSnapshot) error {
	var encoded string
	switch err := db.QueryRowContext(ctx, `SELECT value FROM meta WHERE key = ?`, searchStoreByteOrderMarkedKey).Scan(&encoded); {
	case err == nil:
		if err := json.Unmarshal([]byte(encoded), &cache.ByteOrderMarkedFiles); err != nil {
			return err
		}
		if len(cache.ByteOrderMarkedFiles) == 0 {
			// The cache entry omits an empty list; read it back the same way.
			cache.ByteOrderMarkedFiles = nil
		}
		cache.ByteOrderMarksRecorded = true
	case !errors.Is(err, sql.ErrNoRows):
		return err
	}
	return scanSearchStoreRows(ctx, db, `SELECT lines, record FROM files ORDER BY rowid`, func(scan rowScanner) error {
		var record string
		var lines int
		if err := scan(&lines, &record); err != nil {
			return err
		}
		var file FileRecord
		if err := json.Unmarshal([]byte(record), &file); err != nil {
			return err
		}
		cache.Snapshot.Files = append(cache.Snapshot.Files, file)
		if lines != 0 {
			if cache.FileLines == nil {
				cache.FileLines = make(map[string]int)
			}
			cache.FileLines[file.ID] = lines
		}
		return nil
	})
}

const searchStoreExternalColumns = `record`

func scanSearchStoreExternal(scan rowScanner) (ExternalRecord, error) {
	var record string
	if err := scan(&record); err != nil {
		return ExternalRecord{}, err
	}
	var external ExternalRecord
	err := json.Unmarshal([]byte(record), &external)
	return external, err
}

const searchStoreSymbolColumns = `record, local, bodyless, name_line, declaration_line, byte_start, byte_end, js_block_start, js_block_end,
	param_names, param_names_known, sig_param_types, sig_return_types, has_signature_types`

// searchStoreSymbolRow is one symbol row before its record is decoded: the
// record JSON plus the side-map columns the private symbol fields travel in.
type searchStoreSymbolRow struct {
	record            string
	local, bodyless   bool
	nameLine          int
	declarationLine   int
	byteStart         sql.NullInt64
	byteEnd           sql.NullInt64
	jsBlock           [2]uint32
	paramNames        sql.NullString
	paramKnown        bool
	sigParams         sql.NullString
	sigReturns        sql.NullString
	hasSignatureTypes bool
}

func scanSearchStoreSymbolRow(scan rowScanner) (searchStoreSymbolRow, error) {
	var row searchStoreSymbolRow
	err := scan(&row.record, &row.local, &row.bodyless, &row.nameLine, &row.declarationLine, &row.byteStart, &row.byteEnd, &row.jsBlock[0], &row.jsBlock[1],
		&row.paramNames, &row.paramKnown, &row.sigParams, &row.sigReturns, &row.hasSignatureTypes)
	return row, err
}

// decodeSearchStoreSymbols decodes rows, in the order given, into
// cache.Snapshot.Symbols and restores the side maps for exactly those symbols.
func decodeSearchStoreSymbols(cache *cachedSearchSnapshot, symbolRows []searchStoreSymbolRow) error {
	// The side maps allocate lazily, exactly like the producer in
	// newCachedSearchSnapshot: the fidelity pin compares DeepEqual against the
	// JSON round-trip, and an eagerly allocated empty map would differ from the
	// nil the producer leaves behind.
	cache.Snapshot.Symbols = make([]SymbolRecord, len(symbolRows))
	if err := decodeSearchStoreParallel(len(symbolRows), func(index int) error {
		return json.Unmarshal([]byte(symbolRows[index].record), &cache.Snapshot.Symbols[index])
	}); err != nil {
		return err
	}
	for index := range symbolRows {
		row := &symbolRows[index]
		id := cache.Snapshot.Symbols[index].ID
		if row.local {
			cache.LocalSymbolIDs = append(cache.LocalSymbolIDs, id)
		}
		if row.bodyless {
			cache.BodylessSymbolIDs = append(cache.BodylessSymbolIDs, id)
		}
		if row.nameLine != 0 {
			if cache.SymbolNameLines == nil {
				cache.SymbolNameLines = make(map[string]int)
			}
			cache.SymbolNameLines[id] = row.nameLine
		}
		if row.declarationLine != 0 {
			if cache.SymbolDeclarationLines == nil {
				cache.SymbolDeclarationLines = make(map[string]int)
			}
			cache.SymbolDeclarationLines[id] = row.declarationLine
		}
		if row.byteStart.Valid && row.byteEnd.Valid {
			if cache.SymbolByteRanges == nil {
				cache.SymbolByteRanges = make(map[string]cachedSymbolByteRange)
			}
			cache.SymbolByteRanges[id] = cachedSymbolByteRange{Start: int(row.byteStart.Int64), End: int(row.byteEnd.Int64)}
		}
		if row.jsBlock[1] > row.jsBlock[0] {
			if cache.SymbolJSBlocks == nil {
				cache.SymbolJSBlocks = make(map[string][2]uint32)
			}
			cache.SymbolJSBlocks[id] = row.jsBlock
		}
		if row.paramNames.Valid {
			var names []string
			if err := json.Unmarshal([]byte(row.paramNames.String), &names); err != nil {
				return err
			}
			if cache.SymbolParameterNames == nil {
				cache.SymbolParameterNames = make(map[string][]string)
			}
			cache.SymbolParameterNames[id] = names
		}
		if row.paramKnown {
			cache.SymbolParameterNamesKnownIDs = append(cache.SymbolParameterNamesKnownIDs, id)
		}
		if row.hasSignatureTypes {
			if cache.SymbolSignatureTypes == nil {
				cache.SymbolSignatureTypes = make(map[string]cachedSignatureTypes)
			}
			cache.SymbolSignatureTypes[id] = cachedSignatureTypes{
				Params:  row.sigParams.String,
				Returns: row.sigReturns.String,
			}
		}
	}
	return nil
}

const searchStoreRelationColumns = `from_id, to_id, type, confidence, reason,
	relation_scope, resolution, target_kind, evidence_dropped, extra`

// scanSearchStoreRelation decodes one full relation row: every field the
// record carries, Evidence and WarningCodes included.
func scanSearchStoreRelation(scan rowScanner) (RelationRecord, error) {
	relation, extra, err := scanSearchStoreRelationFields(scan)
	if err != nil {
		return RelationRecord{}, err
	}
	return decodeSearchStoreRelation(relation, extra)
}

func scanSearchStoreRelationFields(scan rowScanner) (RelationRecord, sql.NullString, error) {
	relation := RelationRecord{RecordType: "relation"}
	var extra sql.NullString
	err := scan(&relation.FromID, &relation.ToID, &relation.Type, &relation.Confidence,
		&relation.Reason, &relation.RelationScope, &relation.Resolution,
		&relation.TargetKind, &relation.EvidenceDropped, &extra)
	return relation, extra, err
}

func decodeSearchStoreRelation(relation RelationRecord, extra sql.NullString) (RelationRecord, error) {
	if extra.Valid {
		var composite searchStoreRelationExtra
		if err := json.Unmarshal([]byte(extra.String), &composite); err != nil {
			return RelationRecord{}, err
		}
		relation.Evidence = composite.Evidence
		relation.WarningCodes = composite.WarningCodes
	}
	return relation, nil
}

func scanSearchStoreRows(ctx context.Context, db *sql.DB, query string, each func(rowScanner) error, args ...any) error {
	rows, err := db.QueryContext(ctx, query, args...)
	if err != nil {
		return err
	}
	defer rows.Close()
	for rows.Next() {
		if err := each(rows.Scan); err != nil {
			return err
		}
	}
	return rows.Err()
}

// decodeSearchStoreParallel runs decode(i) for every index on all cores. The
// per-row JSON decode dominates a full load, and rows are independent.
func decodeSearchStoreParallel(count int, decode func(int) error) error {
	if count == 0 {
		return nil
	}
	workers := min(count, runtime.GOMAXPROCS(0))
	var group sync.WaitGroup
	errs := make([]error, workers)
	chunk := (count + workers - 1) / workers
	for worker := range workers {
		start := worker * chunk
		end := min(start+chunk, count)
		if start >= end {
			break
		}
		group.Go(func() {
			for index := start; index < end; index++ {
				if err := decode(index); err != nil {
					errs[worker] = fmt.Errorf("search store row %d: %w", index, err)
					return
				}
			}
		})
	}
	group.Wait()
	return errors.Join(errs...)
}

// searchStoreEntryFor derives the shared sidecar name from its
// entry: the entry's relative path with .sqlite replacing .json.gz. Writer and
// reader both address the artifact through this, so the two spellings cannot
// drift into a silent permanent miss.
func searchStoreEntryFor(entry cacheEntry) cacheEntry {
	store := entry
	store.relative = strings.TrimSuffix(entry.relative, ".json.gz") + ".sqlite"
	return store
}

// A local checkout with another basename can share the snapshot but cannot
// hand out the shared SQLite file. Direct SQL readers need its own ID prefix.
// Keep these projections alongside the shared store under digest names so
// the same atomic publish, path confinement and retention rules apply.
func localSearchStoreEntry(entry cacheEntry, repositoryKey string) cacheEntry {
	key := sha256.Sum256([]byte(entry.relative + "\x00" + repositoryKey))
	return cacheEntry{root: entry.root, relative: filepath.Join(filepath.Dir(entry.relative), fmt.Sprintf("%x.sqlite", key))}
}

// writeSearchStoreSidecar builds the sqlite sidecar for an entry that was just
// written with entryDigest. It goes through the same confined directory walk
// every cache write uses, builds into a temporary, and renames into place. On
// ANY failure it removes both the temporary and any previous sidecar: the
// invariant readers rely on is that a sidecar present on disk was written by
// the same call that wrote the current entry (the digest check backstops the
// crash window between the two renames). A successful publish then trims the
// sidecars of the same repository and scope to the newest few
// (search_store_retention.go); the gz entries are never trimmed.
func writeSearchStoreSidecar(ctx context.Context, entry cacheEntry, entryDigest string, cache *cachedSearchSnapshot) error {
	if !searchStoreEnabled() {
		// The write is gated by the same flag as the read: with no reader, a
		// sidecar taxes every complete persist with the build plus ~144MB per
		// cache variant. Re-enabling costs one rebuild (`graph index`, or the
		// next cold build) instead.
		return nil
	}
	return publishSearchStore(ctx, entry, searchStoreEntryFor(entry), entryDigest, cache)
}

func publishSearchStore(ctx context.Context, entry, store cacheEntry, entryDigest string, cache *cachedSearchSnapshot) error {
	directory, err := openCacheEntryDirectory(entry)
	if err != nil {
		return err
	}
	defer directory.Close()
	succeeded := false
	defer func() {
		if !succeeded {
			// A failed build must not leave a previous sidecar behind either:
			// it would mirror an entry that no longer exists.
			_ = directory.Remove(filepath.Base(store.relative))
		}
	}()
	temporary, temporaryName, err := createRootTemp(directory, "store")
	if err != nil {
		return err
	}
	removeTemporary := true
	defer func() {
		if removeTemporary {
			_ = directory.Remove(temporaryName)
		}
	}()
	pub := cache.publication
	directoryPath := filepath.Join(entry.root, filepath.Dir(entry.relative))
	temporaryPath := filepath.Join(directoryPath, temporaryName)
	var validation <-chan context.Context
	if pub != nil && !pub.force && pub.marker != "" {
		var wg sync.WaitGroup
		validation = prepareStoreRetention(ctx, directory, cache.Snapshot.Header.RepoRoot, &wg)
		defer wg.Wait()
	}
	if entry.publicStoreKey != "" {
		// The public descriptor and its private source represent one store.
		// Keep this identity out of the snapshot and its content digest.
		local := *cache
		local.descriptorOwner = filepath.Base(store.relative)
		cache = &local
	}
	stamp := stampSearchEntry(entry, entryDigest)
	if err := pub.build(ctx, directory, temporary, temporaryName, temporaryPath, entryDigest, stamp, cache); err != nil {
		return err
	}
	manifest := pub.stage(ctx, directory, store, temporaryName)
	if manifest != "" {
		defer directory.Remove(manifest)
	}
	if beforeSearchStorePublish != nil {
		beforeSearchStorePublish()
	}
	// Publish and trim under one hold of the retention lock, so no eviction
	// pass in another process can list, then remove, a name this rename has
	// just replaced. Without the lock the store is still published; only the
	// eviction is skipped (see search_store_retention.go).
	retention, lock := lockStorePublication(ctx, directory, directoryPath, temporaryName, store, cache, validation)
	var copyTo string
	defer func() {
		// Copy only on filesystems without hard links. Do not extend the
		// retention lock's critical section by the cost of a second write.
		if copyTo != "" && ctx.Err() == nil {
			copyStoreDescriptor(directory, filepath.Base(store.relative), copyTo)
		}
	}()
	defer lock.release()
	if err := directory.Rename(temporaryName, filepath.Base(store.relative)); err != nil {
		return err
	}
	removeTemporary = false
	succeeded = true
	if entry.publicStoreKey != "" {
		copyTo = publishDescriptorLink(directory, entry, store, cache.Snapshot.Header.RepoKey)
	}
	if manifest != "" {
		// The manifest is a hint. Even if it races a different publication,
		// readers verify the named store against its checksum before reuse.
		_ = directory.Rename(manifest, pub.marker)
	}
	if afterSearchStorePublish != nil {
		afterSearchStorePublish()
	}
	if lock != nil && retention.keep > 0 {
		// Best effort, like the sidecar itself: the publish has succeeded, and a
		// store that could not be trimmed now is trimmed by a later publish.
		_, _ = evictSearchStoreSidecars(ctx, directory, directoryPath, retention)
	}
	return nil
}

// repairSearchStoreSidecarForEntry builds the sidecar for an ALREADY-persisted
// entry when it is missing or does not match the entry. The explicit prebuild
// needs this: a gz entry persisted by a run with the store disabled (or by a
// build before the sidecar was on by default) would otherwise make
// `entire graph index` a cache-hit no-op that never creates the store its own
// degradation message tells the operator to build. The shared sidecar mirrors
// the raw persisted bytes. When its local namespace differs, also publish a
// separate projection with this checkout's IDs for direct SQLite readers.
// Both retain the persisted commit, tree and digest even when the request
// served the same tree at a later commit.
//
// Only a hit that decoded the store can take the metadata-only fast path.
// A hit from gz after a failed decode must repair even a matching envelope.
// Recheck version, digest and tree without loading all rows again: a second
// full decode just to learn it exists made the kernel no-op 104s with the
// store against 51s without. The entry digest is the one that hit already
// hashed, reused through the run's digest memo; a rebuild hashes the entry
// afresh because it stamps the digest into the new sidecar.
func repairSearchStoreSidecarForEntry(ctx context.Context, entry cacheEntry, tree, repoRoot, repositoryKey string, pub *storePublication) error {
	if !searchStoreEnabled() {
		return nil
	}
	shared := searchStoreEntryFor(entry)
	projection := localSearchStoreEntry(entry, repositoryKey)
	// Check only metadata here. The hit already decoded the preferred
	// database, and a failed projection decode must force its repair even
	// when the shared store supplied a valid snapshot.
	verifiedKey := func(store cacheEntry) string {
		memoized := func(entry cacheEntry) (cacheDigest, error) { return memoizedEntryDigest(ctx, entry) }
		_, db, err := openExactSearchStoreAt(ctx, entry, store, tree, memoized, false)
		if err != nil {
			return ""
		}
		defer db.Close()
		var header struct {
			RepoKey string `json:"repo_key"`
		}
		if readSearchStoreMetaKey(ctx, db, "header", &header) != nil {
			return ""
		}
		if header.RepoKey == repositoryKey {
			_ = readSearchStoreMetaKey(ctx, db, "graph_records", &pub.stats.Kept)
		}
		return header.RepoKey
	}
	var sharedOK bool
	decodedProjection := decodedSearchStore(ctx, projection)
	if decodedProjection || decodedSearchStore(ctx, shared) {
		sharedKey := verifiedKey(shared)
		sharedOK = sharedKey != ""
		if sharedKey == repositoryKey || (sharedOK && decodedProjection && verifiedKey(projection) == repositoryKey) {
			return nil
		}
	}
	digest, err := entry.digest()
	if err != nil {
		return err
	}
	spool := &indexSpool{ctx: ctx, entry: entry}
	defer spool.close()
	raw, err := readIndexRepairSnapshot(ctx, entry, repositoryKey, spool)
	if err != nil {
		return err
	}
	if !sharedOK {
		raw.publication = pub
		if err := writeSearchStoreSidecar(ctx, entry, digest.String(), &raw); err != nil {
			return err
		}
	}
	if raw.Snapshot.Header.RepoKey == repositoryKey {
		return nil
	}
	raw = rebindCachedSearchSnapshot(raw, repoRoot, repositoryKey)
	if raw.Snapshot.Header.RepoKey != repositoryKey {
		return fmt.Errorf("incompatible search store repository %q", raw.Snapshot.Header.RepoKey)
	}
	// Rebuild the ID-keyed auxiliary tables (file lines, byte ranges,
	// parameter names, etc.) from the restored records under their new IDs.
	options := ProviderSnapshotOptions{Profile: raw.Profile, MaxParseBytes: raw.MaxParseBytes}
	projected := newCachedSearchSnapshot(raw.ProviderVersion, raw.Commit, raw.Tree, options, raw.Snapshot, ctx)
	// Rebinding changes the ID prefix but preserves relation positions.
	// The sorted records alone cannot recover the provider's original order.
	projected.StreamOrder = raw.StreamOrder
	// Rebinding restores IDs but cannot recover private parser metadata
	// that an older entry never stored. Keep it ineligible for overlays.
	projected.ParseMetadata = raw.ParseMetadata
	projected.publication = pub
	return publishSearchStore(ctx, entry, projection, digest.String(), &projected)
}

// SearchStoreUnavailableCode names the header warning a command carries when
// it tried to write the sqlite sidecar and could not: `index` on a hit (the
// repair) or a miss, and a cold build by a `--head` lookup or `query`. The
// command itself succeeded; the warning says why `graph store` reports
// store_unavailable and why lookups on this tree take the full snapshot load.
const SearchStoreUnavailableCode = "W_SEARCH_STORE_UNAVAILABLE"

// IsRunWarning reports whether code names a warning about one run's own work
// rather than a diagnostic of the graph: SearchStoreUnavailableCode, a sqlite
// store this run could not write while the graph it built is complete;
// CacheEntryRebuiltCode, an unreadable cache entry this run rebuilt; and
// SnapshotNotCachedCode, a snapshot `index` did not store because a parse
// timeout belongs to the run; HeadWorktreeDiffersCode and
// HeadDriftUncheckedCode, a file a `--head` answer quoted that differs in the
// working tree, or a count of such files it could not compare; and
// QuotedSourceRewrittenCode, a file whose quoted lines this run showed
// rewritten. Renderers keep such a warning out of every coverage and
// completeness count and print it after the answer instead: neighbors,
// impact and query through writeRunWarningLines, def with its own lines,
// and explain through its own text path. The prompt hook reads JSON warnings
// and reports possible HEAD drift alongside matching source.
func IsRunWarning(code string) bool {
	return code == SearchStoreUnavailableCode || code == CacheEntryRebuiltCode || code == SnapshotNotCachedCode ||
		code == HeadWorktreeDiffersCode || code == HeadDriftUncheckedCode ||
		code == QuotedSourceRewrittenCode
}

// HeadWorktreeDiffersCode is the run warning a `--head` answer carries for each
// file it located or quoted whose working-tree content differs from the
// committed tree it read. The graph is complete for that tree; the warning says
// the code shown for that file is the committed version, not the one on disk.
const HeadWorktreeDiffersCode = "W_HEAD_WORKTREE_DIFFERS"

// HeadDriftUncheckedCode is the run warning a `--head` answer carries when its
// drift check (HeadWorktreeDiffersCode) could not compare some of the answer's
// files: past its file or byte bound, or unreadable. Detail gives the count.
const HeadDriftUncheckedCode = "W_HEAD_DRIFT_UNCHECKED"

// QuotedSourceRewrittenCode is the run warning def, neighbors and impact add
// when source they quote was rewritten before it was shown: credential values
// masked, bidi controls or chat-template tokens neutralised. The quoted lines
// are then not the file's own bytes, which matters to a reader that copies one
// as an edit anchor.
const QuotedSourceRewrittenCode = "W_QUOTED_SOURCE_REWRITTEN"

// withSearchStoreUnavailable is how every sidecar write site reports its
// failure: snapshot with a SearchStoreUnavailableCode header warning appended,
// or snapshot unchanged when err is nil. The slice is fresh because the
// warnings may share a backing array with a cached or just-persisted snapshot,
// which must not carry a warning about one run's write.
func withSearchStoreUnavailable(snapshot ProviderSnapshot, err error) ProviderSnapshot {
	snapshot.Header.Warnings = appendSearchStoreUnavailable(snapshot.Header.Warnings, err)
	return snapshot
}

// appendSearchStoreUnavailable is withSearchStoreUnavailable for a bare
// warning list, such as a search response's.
func appendSearchStoreUnavailable(warnings []ProviderWarning, err error) []ProviderWarning {
	if err == nil {
		return warnings
	}
	fresh := make([]ProviderWarning, 0, len(warnings)+1)
	fresh = append(fresh, warnings...)
	return append(fresh, searchStoreUnavailableWarning(err))
}

func searchStoreUnavailableWarning(err error) ProviderWarning {
	return ProviderWarning{
		Code:                 SearchStoreUnavailableCode,
		Severity:             "warning",
		EffectOnCompleteness: "none: the graph is complete, but its sqlite search store could not be written, so `graph store` and `graph context` report store_unavailable and lookups fall back to the full snapshot load (correct, slower)",
		// Appended after the header's warnings were stamped, so it is stamped here.
		EffectScope: DiagnosticEffectScope(SearchStoreUnavailableCode, ""),
		Detail:      err.Error(),
	}
}

// entryDigestMemo holds the gz entry digests one run has already hashed, so
// the run's later checks against the same entry do not hash it again. On the
// Linux kernel the entry is about 400 MB and each hash 0.28-0.31 s
// (docs/perf-ledger.md, stamp row). It lives on
// the context of the run that installed it (withEntryDigestMemo) and nowhere
// else, so a digest never outlives the command that computed it. Only callers
// that do not write the entry in between may install one.
type entryDigestMemo struct {
	mu           sync.Mutex
	digests      map[string]cacheDigest
	decodedStore cacheEntry // last successful full read, for preindex repair
}

type entryDigestMemoKey struct{}

func withEntryDigestMemo(ctx context.Context) context.Context {
	return context.WithValue(ctx, entryDigestMemoKey{}, &entryDigestMemo{digests: map[string]cacheDigest{}})
}

func decodedSearchStore(ctx context.Context, store cacheEntry) bool {
	memo, _ := ctx.Value(entryDigestMemoKey{}).(*entryDigestMemo)
	if memo == nil {
		return false
	}
	memo.mu.Lock()
	defer memo.mu.Unlock()
	return memo.decodedStore == store
}

// memoizedEntryDigest is entry.digest(), served from the context's memo when
// that entry was hashed before in this run. Without a memo it always hashes.
func memoizedEntryDigest(ctx context.Context, entry cacheEntry) (cacheDigest, error) {
	memo, _ := ctx.Value(entryDigestMemoKey{}).(*entryDigestMemo)
	if memo == nil {
		return entry.digest()
	}
	path := filepath.Join(entry.root, entry.relative)
	memo.mu.Lock()
	digest, ok := memo.digests[path]
	memo.mu.Unlock()
	if ok {
		return digest, nil
	}
	digest, err := entry.digest()
	if err != nil {
		return cacheDigest{}, err
	}
	memo.mu.Lock()
	memo.digests[path] = digest
	memo.mu.Unlock()
	return digest, nil
}

// searchStoreEntryStamp is the gz entry's size and modification time as they
// were when its sidecar was written, recorded beside the digest (meta key
// entry_stamp). A lookup that finds the entry with the same stamp takes the
// recorded digest instead of hashing the entry (openExactSearchStoreForEntry,
// trustStamp): on the Linux kernel the entry is 400 MB and its hash a fifth of
// a focused lookup.
//
// This is an integrity cache, not a security boundary. The digest check it
// stands in for catches an entry and a sidecar left by different writes, not
// tampering: whoever can rewrite the entry can rewrite the sidecar beside it.
// Every writer replaces the entry by renaming a freshly written file over it,
// which gives it a new modification time; the bytes written under one key are
// deterministic; and `index --force` rewrites the entry and the sidecar
// together. An entry whose size and time to the nanosecond are still the
// recorded ones is therefore the entry the sidecar was written from, and any
// difference brings the hash back. A sidecar written without a stamp (an
// older one, or one whose entry changed while it was stamped) is always
// checked by hash.
//
// "A new modification time" assumes the filesystem's timestamps are finer
// than the gap between two writes of one entry. On a coarse one (FAT's 2 s,
// HFS+'s or ext3's 1 s), two same-size writes within one tick keep the stamp,
// and only the determinism of same-key bytes keeps the recorded digest right.
type searchStoreEntryStamp struct {
	Size      int64 `json:"size"`
	ModTimeNS int64 `json:"mtime_ns"`
}

func searchEntryStampOf(file *os.File) (searchStoreEntryStamp, error) {
	info, err := file.Stat()
	if err != nil {
		return searchStoreEntryStamp{}, err
	}
	return searchStoreEntryStamp{Size: info.Size(), ModTimeNS: info.ModTime().UnixNano()}, nil
}

// stampSearchEntry returns the entry's stamp for a sidecar that records
// entryDigest, or nil. The entry is hashed here, once per sidecar write, so a
// stamp is recorded only for an entry whose bytes are the digest's and whose
// stamp held across the read: a stamp that does not provably belong to the
// digest would let a lookup skip the hash for the wrong bytes.
func stampSearchEntry(entry cacheEntry, entryDigest string) *searchStoreEntryStamp {
	file, err := entry.open()
	if err != nil {
		return nil
	}
	defer file.Close()
	before, err := searchEntryStampOf(file)
	if err != nil {
		return nil
	}
	hash := sha256.New()
	if _, err := io.Copy(hash, file); err != nil {
		return nil
	}
	after, err := searchEntryStampOf(file)
	var digest cacheDigest
	copy(digest[:], hash.Sum(nil))
	if err != nil || after != before || digest.String() != entryDigest {
		return nil
	}
	return &before
}

// searchEntryStampMatches reports whether the sidecar on db recorded a stamp
// and the entry on disk still has it.
func searchEntryStampMatches(ctx context.Context, db *sql.DB, entry cacheEntry) bool {
	var recorded searchStoreEntryStamp
	if err := readSearchStoreMetaKey(ctx, db, "entry_stamp", &recorded); err != nil {
		return false
	}
	file, err := entry.open()
	if err != nil {
		return false
	}
	defer file.Close()
	current, err := searchEntryStampOf(file)
	return err == nil && current == recorded
}

// loadSearchStoreForEntry serves the entry's snapshot from the sqlite sidecar
// when the store is enabled and the sidecar matches the entry on disk. The
// bool reports whether the store answered; every failure is a quiet miss so
// the gz entry stays authoritative.
func loadSearchStoreForEntry(ctx context.Context, entry, store cacheEntry) (cachedSearchSnapshot, bool) {
	return readSearchStoreForEntry(ctx, entry, store, nil)
}

func readSearchStoreForEntry(ctx context.Context, entry, store cacheEntry, summary *indexProjection) (cachedSearchSnapshot, bool) {
	if !searchStoreEnabled() {
		return cachedSearchSnapshot{}, false
	}
	path := filepath.Join(store.root, store.relative)
	if _, err := os.Stat(path); err != nil {
		return cachedSearchSnapshot{}, false
	}
	digest, err := memoizedEntryDigest(ctx, entry)
	if err != nil {
		return cachedSearchSnapshot{}, false
	}
	cache, err := readSearchStore(ctx, path, digest.String(), summary)
	if err != nil {
		return cachedSearchSnapshot{}, false
	}
	if memo, ok := ctx.Value(entryDigestMemoKey{}).(*entryDigestMemo); ok {
		memo.mu.Lock()
		memo.decodedStore = store
		memo.mu.Unlock()
	}
	return cache, true
}

// A public name is a read-only descriptor, never the source of an index
// hit. The routed envelope prevents ordinary readers from accepting it even
// when a matching gzip entry already exists with store writes disabled.
// Return a fallback destination only when linking failed on an unused name.
func publishDescriptorLink(directory *os.Root, entry, store cacheEntry, repositoryKey string) string {
	public, err := newCacheEntry(entry.root, "search", searchSnapshotCacheVersion(), entry.publicStoreKey)
	if err != nil || filepath.Dir(public.relative) != filepath.Dir(store.relative) {
		return ""
	}
	target := searchStoreEntryFor(public)
	if store.relative != searchStoreEntryFor(entry).relative {
		target = localSearchStoreEntry(public, repositoryKey)
	}
	name := filepath.Base(target.relative)
	if err := directory.Link(filepath.Base(store.relative), name); err == nil || errors.Is(err, fs.ErrExist) {
		return ""
	}
	if _, err := directory.Lstat(name); errors.Is(err, fs.ErrNotExist) {
		return name
	}
	return ""
}

// A different route may have published first. Never present its path unless
// it mirrors the independently verified digest and repository of this route.
// Ordinary cache readers reject an alias bearing the routed marker.
func verifiedDescriptorPath(ctx context.Context, cacheDir string, store exactSearchStore) string {
	public, err := newCacheEntry(cacheDir, "search", searchSnapshotCacheVersion(), store.publicStoreKey)
	if err != nil {
		return store.path
	}
	var digest cacheDigest
	if n, err := hex.Decode(digest[:], []byte(store.entryDigest)); err != nil || n != len(digest) {
		return store.path
	}
	verified := func(cacheEntry) (cacheDigest, error) { return digest, nil }
	candidates := []cacheEntry{searchStoreEntryFor(public)}
	if strings.HasPrefix(store.repositoryKey, "local/") {
		candidates = append([]cacheEntry{localSearchStoreEntry(public, store.repositoryKey)}, candidates...)
	}
	for _, candidate := range candidates {
		info, err := os.Lstat(filepath.Join(candidate.root, candidate.relative))
		if err != nil || !info.Mode().IsRegular() || pathMayRedirect(info) {
			continue
		}
		other, db, err := openExactSearchStoreAt(ctx, public, candidate, store.meta.Tree, verified, false)
		if err != nil {
			continue
		}
		err = readSearchStoreMetaKey(ctx, db, "header", &other.header)
		_ = db.Close()
		if err == nil && other.header.RepoKey == store.repositoryKey && other.meta.Commit == store.meta.Commit {
			return other.path
		}
	}
	return store.path
}
