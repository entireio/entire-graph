package sem

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"path/filepath"
	"sort"
	"strings"
	"unicode"
	"unicode/utf8"
)

// The store context query is the surface a downstream consumer (Entire Brain's
// brief) calls instead of maintaining its own copy of the graph: task text in,
// ranked task-relevant symbols plus their relation fan-out and test
// suggestions out, served from the sqlite sidecar with indexed reads. It is
// deliberately NOT the hybrid search pipeline — no corpus content pass, no
// snippet rendering — because the brief joins these facts with its own history
// and git signals; it needs the graph's rows, not prose.

// StoreContextSymbol is one task-relevant symbol. Signature and the line range
// come from the symbol's stored record; Score is the match strength the
// ranking used, kept so a consumer can weigh symbols against its own signals.
type StoreContextSymbol struct {
	ID            string  `json:"id"`
	Name          string  `json:"name"`
	QualifiedName string  `json:"qualified_name"`
	Kind          string  `json:"kind"`
	FilePath      string  `json:"file_path"`
	StartLine     int     `json:"start_line"`
	EndLine       int     `json:"end_line"`
	Signature     string  `json:"signature,omitempty"`
	Language      string  `json:"language,omitempty"`
	Score         float64 `json:"score"`
}

// StoreContextRelation is one edge touching a returned symbol.
type StoreContextRelation struct {
	FromID     string  `json:"from_id"`
	ToID       string  `json:"to_id"`
	Type       string  `json:"type"`
	Confidence float64 `json:"confidence"`
	// targetKind is the stored target_kind, kept off the wire: it tells a
	// TESTS scope marker onto a file from a TESTS edge onto a unit.
	targetKind string
}

type SearchStoreContext struct {
	Commit    string                 `json:"commit"`
	Tree      string                 `json:"tree"`
	Symbols   []StoreContextSymbol   `json:"symbols"`
	Relations []StoreContextRelation `json:"relations"`
	// RelationsTruncated reports that the relation fan-out was cut at the
	// caller's cap: the kept rows are the highest-confidence ones, and an
	// absent relation is not evidence of no relation.
	RelationsTruncated bool                 `json:"relations_truncated,omitempty"`
	Tests              []StoreContextSymbol `json:"tests"`
	// Stale is set only when the answer came from an ancestor commit's store
	// (LoadSearchStoreContextAllowingAncestor). Nil means the store was keyed
	// by the requested tree exactly; see StoreContextStale.
	Stale *StoreContextStale `json:"stale,omitempty"`
}

// defaultStoreContextRelationsLimit bounds the relation fan-out of one context
// response. Observed fan-out for 12 symbols on this repository is 120-170
// rows; the cap exists for hub symbols, whose fan-out is unbounded.
const defaultStoreContextRelationsLimit = 200

// storeContextStopwords are prose function words a task sentence carries that
// say nothing about code ("add a kind filter flag to the recall command" —
// only kind/filter/flag/recall/command discriminate). Three-letter tokens stay
// allowed in general ("api", "fts", "sql" are valuable), so the generic ones
// must be named: without this, "the" scores every path containing "other".
var storeContextStopwords = map[string]struct{}{
	"the": {}, "and": {}, "for": {}, "not": {}, "with": {}, "from": {}, "into": {},
	"that": {}, "this": {}, "are": {}, "was": {}, "has": {}, "have": {}, "when": {},
	"where": {}, "what": {}, "how": {}, "why": {}, "can": {}, "all": {}, "its": {},
	"should": {}, "must": {}, "does": {}, "use": {}, "add": {}, "make": {}, "then": {},
}

// storeContextTokens reduces task text to lowercase match tokens: runs of
// letters, marks, digits and underscores in any script, stopwords dropped,
// deduplicated, capped so a pasted paragraph cannot turn the scan quadratic.
// An ASCII token needs three or more characters: two-character tokens match
// half the corpus ("go", "db", "id") and drown the discriminative terms. A
// token outside ASCII needs two letters, and a run of Chinese, Japanese or
// Korean letters also yields its two-letter segments, as query reads them
// (search_script.go).
func storeContextTokens(task string) []string {
	return storeContextReadingTokens(readSearchQuery(task))
}

// storeContextReadingTokens is storeContextTokens over a reading that query
// shares (readSearchQuery): its words split at punctuation, and its
// one-letter words when nothing longer remains.
func storeContextReadingTokens(reading searchQueryReading) []string {
	var fields []string
	for _, word := range reading.typedTokens {
		fields = append(fields, strings.FieldsFunc(strings.ToLower(word), func(r rune) bool {
			return !(unicode.IsLetter(r) || unicode.IsDigit(r) || unicode.IsMark(r) || r == '_')
		})...)
	}
	seen := make(map[string]struct{}, len(fields))
	var tokens []string
	keep := func(token string) {
		if asciiString(token) && len(token) < 3 || utf8.RuneCountInString(token) < 2 {
			return
		}
		if _, ok := storeContextStopwords[token]; ok {
			return
		}
		if _, ok := seen[token]; ok {
			return
		}
		seen[token] = struct{}{}
		tokens = append(tokens, token)
	}
	// Words first, segments in the slots left, so a long sentence in an
	// unspaced script cannot crowd out an identifier typed after it.
	for _, field := range fields {
		if keep(field); len(tokens) == 16 {
			return tokens
		}
	}
	for _, field := range fields {
		for _, segment := range searchUnspacedSegments(field) {
			if keep(segment); len(tokens) == 16 {
				return tokens
			}
		}
	}
	if len(tokens) == 0 {
		return searchOneLetterTerms(reading.typedTokens)
	}
	return tokens
}

// QuerySearchStoreContext answers a task-context request from the store at
// path. The symbol scan is a single pass over the typed name columns with
// Go-side scoring (52k short rows scan in tens of milliseconds); the relation
// fan-out is indexed. wantEntryDigest carries the same coherence contract as
// loadSearchStore.
func QuerySearchStoreContext(ctx context.Context, path, wantEntryDigest, task string, limit, testsLimit, relationsLimit int) (SearchStoreContext, error) {
	result, _, err := querySearchStoreContext(ctx, path, wantEntryDigest, "", task, limit, testsLimit, relationsLimit, nil)
	return result, err
}

// querySearchStoreContext is QuerySearchStoreContext plus the two inputs only
// the ancestor path supplies. wantTree, when set, must equal the tree the
// store records. excludeFiles, when non-nil, withholds every symbol, test and
// relation that belongs to a file in the set, and the int counts what was
// withheld (see StoreContextStale.ExcludedRecords). A nil excludeFiles runs
// the exact query unchanged: the same scan and the same SQL.
func querySearchStoreContext(ctx context.Context, path, wantEntryDigest, wantTree, task string, limit, testsLimit, relationsLimit int, excludeFiles map[string]struct{}) (SearchStoreContext, int, error) {
	if limit <= 0 {
		limit = 12
	}
	if testsLimit < 0 {
		testsLimit = 0
	}
	if relationsLimit <= 0 {
		relationsLimit = defaultStoreContextRelationsLimit
	}
	reading := readSearchQuery(task)
	tokens := storeContextReadingTokens(reading)
	if len(tokens) == 0 {
		return SearchStoreContext{}, 0, fmt.Errorf("task %q yields no searchable tokens", task)
	}
	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(path)+"?immutable=1&mode=ro")
	if err != nil {
		return SearchStoreContext{}, 0, err
	}
	defer db.Close()

	var result SearchStoreContext
	var storeVersion string
	if err := readSearchStoreMetaKey(ctx, db, "store_version", &storeVersion); err != nil {
		return SearchStoreContext{}, 0, err
	}
	if storeVersion != searchStoreVersion {
		// A store at another version is a stale artifact, not a caller error:
		// consumers degrade exactly as they would with no store at all.
		return SearchStoreContext{}, 0, fmt.Errorf("%w (store version %q, want %q)", ErrSearchStoreMissing, storeVersion, searchStoreVersion)
	}
	if wantEntryDigest != "" {
		var entryDigest string
		if err := readSearchStoreMetaKey(ctx, db, "entry_digest", &entryDigest); err != nil {
			return SearchStoreContext{}, 0, err
		}
		if entryDigest != wantEntryDigest {
			return SearchStoreContext{}, 0, fmt.Errorf("%w (store does not match the current snapshot entry)", ErrSearchStoreMissing)
		}
	}
	var meta searchStoreMeta
	if err := readSearchStoreMetaKey(ctx, db, "envelope", &meta); err != nil {
		return SearchStoreContext{}, 0, err
	}
	if wantTree != "" && meta.Tree != wantTree {
		return SearchStoreContext{}, 0, searchStoreTreeMismatch(wantTree, meta.Tree)
	}
	result.Commit, result.Tree = meta.Commit, meta.Tree

	type scored struct {
		symbol StoreContextSymbol
		isTest bool
	}
	var matched []scored
	// excludedIDs collects every relation endpoint that belongs to an excluded
	// file, matched or not: a returned symbol's edge into a changed file is as
	// stale as the changed file's own symbols.
	var excludedIDs []string
	excludedRecords := 0
	if err := scanSearchStoreRows(ctx, db, `SELECT id, name, qualified_name, kind, file_path, record FROM symbols ORDER BY rowid`, func(scan rowScanner) error {
		var id, name, qualified, kind, filePath, record string
		if err := scan(&id, &name, &qualified, &kind, &filePath, &record); err != nil {
			return err
		}
		_, excluded := excludeFiles[filePath]
		if excluded {
			excludedIDs = append(excludedIDs, id)
		}
		// Task ranking is search: it never ranks the kinds search never ranks.
		if searchExcludedKind(kind) {
			return nil
		}
		// An accent-free token (`impot`) names an accented name (`impôt`).
		lowerName := strings.ToLower(name)
		lowerQualified := strings.ToLower(qualified)
		lowerPath := strings.ToLower(filePath)
		foldedName, foldedQualified := FoldLatinAccents(lowerName), FoldLatinAccents(lowerQualified)
		// Token weight scales with token length in characters: in "render the widget name",
		// "render" and "widget" are the content words and "name" matches half
		// the corpus — a flat per-slot score let one generic exact-name hit
		// outrank a symbol matching every content word (caught by the fixture
		// pin: a `Name` field beat `RenderWidget`).
		score := 0.0
		for _, token := range tokens {
			weight := float64(utf8.RuneCountInString(token))
			switch {
			case lowerName == token || foldedName == token:
				score += 4 * weight
			case strings.Contains(lowerName, token) || strings.Contains(foldedName, token):
				score += 3 * weight
			case strings.Contains(lowerQualified, token) || strings.Contains(foldedQualified, token):
				score += 2 * weight
			case strings.Contains(lowerPath, token):
				score += weight
			}
		}
		if score == 0 {
			return nil
		}
		if kind == "section" && NonProgramTextPath(filePath) {
			// A document heading named like a code symbol documents it: the
			// code symbol ranks first, the heading is still listed.
			score /= 2
		}
		if excluded {
			excludedRecords++
			return nil
		}
		var full SymbolRecord
		if err := json.Unmarshal([]byte(record), &full); err != nil {
			return err
		}
		matched = append(matched, scored{
			symbol: StoreContextSymbol{
				ID:            id,
				Name:          name,
				QualifiedName: qualified,
				Kind:          kind,
				FilePath:      filePath,
				StartLine:     full.StartLine,
				EndLine:       full.EndLine,
				Signature:     full.Signature,
				Language:      full.Language,
				Score:         score,
			},
			isTest: storeContextTestPath(lowerPath),
		})
		return nil
	}); err != nil {
		return SearchStoreContext{}, 0, err
	}
	if excludeFiles != nil {
		fileIDs, err := searchStoreFileIDsForPaths(ctx, db, excludeFiles)
		if err != nil {
			return SearchStoreContext{}, 0, err
		}
		excludedIDs = append(excludedIDs, fileIDs...)
		// A non-nil, empty list still selects the filtering SQL, so an
		// ancestor answer never silently takes the exact query's path.
		if excludedIDs == nil {
			excludedIDs = []string{}
		}
	}
	// The ranking rules query applies after scoring, through the same code.
	liftNamedRanking(len(matched), func(index int) (string, string, string, *float64) {
		symbol := &matched[index].symbol
		return symbol.Name, symbol.Kind, symbol.FilePath, &symbol.Score
	}, reading.searchNamedReading)
	sort.SliceStable(matched, func(i, j int) bool {
		if matched[i].symbol.Score != matched[j].symbol.Score {
			return matched[i].symbol.Score > matched[j].symbol.Score
		}
		return matched[i].symbol.ID < matched[j].symbol.ID
	})
	for _, entry := range matched {
		if entry.isTest {
			if len(result.Tests) < testsLimit {
				result.Tests = append(result.Tests, entry.symbol)
			}
			continue
		}
		if len(result.Symbols) < limit {
			result.Symbols = append(result.Symbols, entry.symbol)
		}
		if len(result.Symbols) == limit && len(result.Tests) == testsLimit {
			break
		}
	}

	ids := make([]string, 0, len(result.Symbols))
	for _, symbol := range result.Symbols {
		ids = append(ids, symbol.ID)
	}
	relations, relationsTruncated, excludedRelations, err := searchStoreRelationsForIDs(ctx, db, ids, relationsLimit, excludedIDs)
	if err != nil {
		return SearchStoreContext{}, 0, err
	}
	excludedRecords += excludedRelations
	result.Relations = relations
	result.RelationsTruncated = relationsTruncated

	// A test that exercises a returned symbol belongs in the suggestions even
	// when the task text never names it: TESTS edges and test-file callers of
	// the top symbols fill remaining slots.
	if testsLimit > len(result.Tests) {
		// Retain a selected target for the evidence lookup. Never hydrate
		// an unrelated edge omitted by the cap or the ancestor filter.
		testIDs := map[string]string{}
		for _, relation := range relations {
			// A TESTS edge onto a file is a scope marker (a Rust #[cfg(test)]
			// function and its file): it names no returned unit a test exercises.
			if relation.Type == "TESTS" && relation.targetKind != "file" && testIDs[relation.FromID] == "" {
				testIDs[relation.FromID] = relation.ToID
			}
		}
		if len(testIDs) > 0 {
			already := map[string]struct{}{}
			for _, test := range result.Tests {
				already[test.ID] = struct{}{}
			}
			extra, err := searchStoreTestSources(ctx, db, testIDs, already, testsLimit-len(result.Tests))
			if err != nil {
				return SearchStoreContext{}, 0, err
			}
			result.Tests = append(result.Tests, extra...)
		}
	}
	return result, excludedRecords, nil
}

// ErrSearchStoreMissing reports that the committed tree has no store sidecar.
// A consumer treats this as "graph context unavailable" and degrades, exactly
// as it would with the plugin absent; the remedy is one indexed build with the
// store enabled.
var ErrSearchStoreMissing = fmt.Errorf(
	"search store not built for this commit: run `entire graph index --head` (with %s unset or 1)", searchStoreEnv)

// LoadSearchStoreContext resolves the committed tree's complete search entry
// and answers the context query from its sqlite sidecar. It never builds: a
// missing sidecar (or one that does not match the current entry) returns
// ErrSearchStoreMissing so the caller can degrade instead of paying a parse.
func LoadSearchStoreContext(ctx context.Context, repo, providerVersion, cacheDir, task string, options ProviderSnapshotOptions, limit, testsLimit, relationsLimit int) (SearchStoreContext, error) {
	store, db, err := resolveSearchStore(ctx, repo, providerVersion, cacheDir, options)
	if err != nil {
		return SearchStoreContext{}, err
	}
	_ = db.Close()
	result, err := QuerySearchStoreContext(ctx, store.path, store.entryDigest, task, limit, testsLimit, relationsLimit)
	if err != nil {
		return SearchStoreContext{}, err
	}
	result.rebindIDs(store.header.RepoKey, store.repositoryKey)
	return result, nil
}

// Translate after all joins and exclusions, which use the stored IDs.
func (result *SearchStoreContext) rebindIDs(from, to string) {
	if from == to {
		return
	}
	rename := localIDRewriter(from, to)
	for i := range result.Symbols {
		result.Symbols[i].ID = rename(result.Symbols[i].ID)
	}
	for i := range result.Tests {
		result.Tests[i].ID = rename(result.Tests[i].ID)
	}
	for i := range result.Relations {
		result.Relations[i].FromID = rename(result.Relations[i].FromID)
		result.Relations[i].ToID = rename(result.Relations[i].ToID)
	}
}

func storeContextTestPath(lowerPath string) bool {
	base := lowerPath
	if index := strings.LastIndexByte(base, '/'); index >= 0 {
		base = base[index+1:]
	}
	return strings.Contains(base, "_test.") || strings.HasPrefix(base, "test_") ||
		strings.Contains(base, ".spec.") || strings.Contains(base, ".test.")
}

// searchStoreRelationsForIDs returns the relations touching one of ids,
// chunked to stay under sqlite's bind-variable ceiling. This is the read the
// relations_from/relations_to indexes exist for: O(fan-out), not O(total
// relations).
//
// The fan-out is capped at limit, highest confidence first (rowid breaks
// ties, so the order is deterministic for a given store), and the bool
// reports whether anything was cut: a hub symbol — a widely called helper, a
// ubiquitous type — can touch thousands of relations, and an uncapped list
// would make the response unbounded. Each chunk's SQL carries the same order
// and a limit+1 bound, which keeps memory bounded per chunk and is lossless:
// a relation in the global top-limit ranks within the top limit+1 of every
// chunk that matches it.
//
// excluded, when non-nil, withholds every relation with an endpoint in it,
// inside the SQL so the cap and the truncation flag describe what remains,
// and the int counts the withheld relations (each once). A nil excluded runs
// the original query text unchanged.
func searchStoreRelationsForIDs(ctx context.Context, db *sql.DB, ids []string, limit int, excluded []string) ([]StoreContextRelation, bool, int, error) {
	if len(ids) == 0 || limit <= 0 {
		return nil, false, 0, nil
	}
	var excludedJSON string
	if excluded != nil {
		for _, id := range excluded {
			// json_each must hand back the exact bytes the relation rows hold;
			// json.Marshal would replace invalid UTF-8 and the filter would
			// silently stop matching that endpoint.
			if !utf8.ValidString(id) {
				return nil, false, 0, fmt.Errorf("%w: excluded endpoint %q is not valid UTF-8", errStoreContextExclusionUnrepresentable, id)
			}
		}
		encoded, err := json.Marshal(excluded)
		if err != nil {
			return nil, false, 0, err
		}
		excludedJSON = string(encoded)
	}
	type rankedRelation struct {
		relation StoreContextRelation
		rowid    int64
	}
	const chunkSize = 400
	seen := map[int64]struct{}{}
	withheld := map[int64]struct{}{}
	var out []rankedRelation
	for start := 0; start < len(ids); start += chunkSize {
		chunk := ids[start:min(start+chunkSize, len(ids))]
		placeholders := strings.TrimSuffix(strings.Repeat("?,", len(chunk)), ",")
		binds := make([]any, 0, len(chunk)*2+3)
		for _, id := range chunk {
			binds = append(binds, id)
		}
		for _, id := range chunk {
			binds = append(binds, id)
		}
		// A recursive self-call is no relation to another symbol and takes
		// no slot.
		touching := `(from_id IN (` + placeholders + `) OR to_id IN (` + placeholders + `)) AND NOT ` + recursiveCallSQL
		query := `SELECT from_id, to_id, type, confidence, target_kind, rowid FROM relations WHERE ` + touching +
			` ORDER BY confidence DESC, rowid LIMIT ?`
		if excluded != nil {
			query = `SELECT from_id, to_id, type, confidence, target_kind, rowid FROM relations WHERE (` + touching +
				`) AND from_id NOT IN (SELECT value FROM json_each(?)) AND to_id NOT IN (SELECT value FROM json_each(?))` +
				` ORDER BY confidence DESC, rowid LIMIT ?`
			if err := collectSearchStoreRowids(ctx, db, `SELECT rowid FROM relations WHERE (`+touching+
				`) AND (from_id IN (SELECT value FROM json_each(?)) OR to_id IN (SELECT value FROM json_each(?)))`,
				append(append([]any(nil), binds...), excludedJSON, excludedJSON), withheld); err != nil {
				return nil, false, 0, err
			}
			binds = append(binds, excludedJSON, excludedJSON)
		}
		binds = append(binds, limit+1)
		rows, err := db.QueryContext(ctx, query, binds...)
		if err != nil {
			return nil, false, 0, err
		}
		for rows.Next() {
			var ranked rankedRelation
			if err := rows.Scan(&ranked.relation.FromID, &ranked.relation.ToID,
				&ranked.relation.Type, &ranked.relation.Confidence, &ranked.relation.targetKind, &ranked.rowid); err != nil {
				rows.Close()
				return nil, false, 0, err
			}
			if _, ok := seen[ranked.rowid]; ok {
				continue
			}
			seen[ranked.rowid] = struct{}{}
			out = append(out, ranked)
		}
		if err := rows.Err(); err != nil {
			rows.Close()
			return nil, false, 0, err
		}
		rows.Close()
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].relation.Confidence != out[j].relation.Confidence {
			return out[i].relation.Confidence > out[j].relation.Confidence
		}
		return out[i].rowid < out[j].rowid
	})
	truncated := len(out) > limit
	if truncated {
		out = out[:limit]
	}
	relations := make([]StoreContextRelation, 0, len(out))
	for _, ranked := range out {
		relations = append(relations, ranked.relation)
	}
	return relations, truncated, len(withheld), nil
}

func collectSearchStoreRowids(ctx context.Context, db *sql.DB, query string, binds []any, into map[int64]struct{}) error {
	rows, err := db.QueryContext(ctx, query, binds...)
	if err != nil {
		return err
	}
	defer rows.Close()
	for rows.Next() {
		var rowid int64
		if err := rows.Scan(&rowid); err != nil {
			return err
		}
		into[rowid] = struct{}{}
	}
	return rows.Err()
}

// searchStoreFileIDsForPaths returns the file-node IDs (the endpoints of
// file-level relations such as FILE_CHANGES_WITH) of the stored files whose
// path is in paths. A path the store never indexed has no node and no edges.
func searchStoreFileIDsForPaths(ctx context.Context, db *sql.DB, paths map[string]struct{}) ([]string, error) {
	var ids []string
	err := scanSearchStoreRows(ctx, db, `SELECT path, record FROM files ORDER BY path`, func(scan rowScanner) error {
		var path, record string
		if err := scan(&path, &record); err != nil {
			return err
		}
		if _, ok := paths[path]; !ok {
			return nil
		}
		var file FileRecord
		if err := json.Unmarshal([]byte(record), &file); err != nil {
			return err
		}
		if file.ID != "" {
			ids = append(ids, file.ID)
		}
		return nil
	})
	return ids, err
}

func searchStoreTestSources(ctx context.Context, db *sql.DB, ids map[string]string, exclude map[string]struct{}, limit int) ([]StoreContextSymbol, error) {
	ordered := make([]string, 0, len(ids))
	for id := range ids {
		if _, ok := exclude[id]; ok {
			continue
		}
		ordered = append(ordered, id)
	}
	sort.Strings(ordered)
	var out []StoreContextSymbol
	for _, id := range ordered {
		if len(out) == limit {
			break
		}
		var name, qualified, kind, filePath, record string
		err := db.QueryRowContext(ctx, `SELECT name, qualified_name, kind, file_path, record FROM symbols WHERE id = ?`, id).
			Scan(&name, &qualified, &kind, &filePath, &record)
		if err == sql.ErrNoRows {
			// File-sourced tests have no row in symbols. The indexed endpoint
			// lookup keeps the suggestion anchored to its recorded call line.
			row := db.QueryRowContext(ctx, "SELECT "+searchStoreRelationColumns+" FROM relations WHERE from_id=? AND to_id=? AND type='TESTS' ORDER BY rowid LIMIT 1", id, ids[id])
			relation, err := scanSearchStoreRelation(row.Scan)
			if err != nil {
				return nil, err
			}
			if file, ok := searchTestFileSource(relation); ok {
				out = append(out, StoreContextSymbol{
					ID: file.ID, Name: file.Name, QualifiedName: file.QualifiedName, Kind: file.Kind,
					FilePath: file.FilePath, StartLine: file.StartLine, EndLine: file.EndLine,
				})
			}
			continue
		}
		if err != nil {
			return nil, err
		}
		var full SymbolRecord
		if err := json.Unmarshal([]byte(record), &full); err != nil {
			return nil, err
		}
		out = append(out, StoreContextSymbol{
			ID: id, Name: name, QualifiedName: qualified, Kind: kind, FilePath: filePath,
			StartLine: full.StartLine, EndLine: full.EndLine, Signature: full.Signature, Language: full.Language,
		})
	}
	return out, nil
}

// SearchStoreDescriptor identifies an immutable Graph-owned store. Consumers
// may open it mode=ro, use only the versioned views, and must re-resolve it per
// operation. Paths are local capabilities, not portable manifest entries.
type SearchStoreDescriptor struct {
	ContractVersion int             `json:"contract_version"`
	Path            string          `json:"path"`
	EntryDigest     string          `json:"entry_digest"`
	Commit          string          `json:"commit"`
	Tree            string          `json:"tree"`
	Header          json.RawMessage `json:"header"`
	Files           int             `json:"files"`
	Symbols         int             `json:"symbols"`
	Relations       int             `json:"relations"`
	Externals       int             `json:"externals"`
}

// DescribeSearchStore never builds or scans a snapshot. It verifies the same
// cache identity as context before handing out a read-only store capability.
func DescribeSearchStore(ctx context.Context, repo, providerVersion, cacheDir string, options ProviderSnapshotOptions) (SearchStoreDescriptor, error) {
	store, db, err := resolveSearchStore(ctx, repo, providerVersion, cacheDir, options)
	if err != nil {
		return SearchStoreDescriptor{}, err
	}
	defer db.Close()
	result := SearchStoreDescriptor{ContractVersion: 1, Path: store.path, EntryDigest: store.entryDigest, Commit: store.meta.Commit, Tree: store.meta.Tree}
	// A direct reader cannot translate another checkout's IDs.
	if store.header.RepoKey != store.repositoryKey {
		return SearchStoreDescriptor{}, ErrSearchStoreMissing
	}
	if store.publicStoreKey != "" {
		result.Path = verifiedDescriptorPath(ctx, cacheDir, store)
	}
	result.Header, err = json.Marshal(store.header)
	if err != nil {
		return SearchStoreDescriptor{}, err
	}
	if err := db.QueryRowContext(ctx, "SELECT (SELECT count(*) FROM files), (SELECT count(*) FROM symbols), (SELECT count(*) FROM relations), (SELECT count(*) FROM externals)").Scan(&result.Files, &result.Symbols, &result.Relations, &result.Externals); err != nil {
		return SearchStoreDescriptor{}, err
	}
	return result, nil
}

func resolveSearchStore(ctx context.Context, repo, providerVersion, cacheDir string, options ProviderSnapshotOptions) (exactSearchStore, *sql.DB, error) {
	if cacheDir == "" {
		return exactSearchStore{}, nil, fmt.Errorf("store context requires a cache directory")
	}
	options.Worktree = false
	options.OnlyFiles = nil
	if options.Profile == "" {
		options.Profile = ProfileFull
	}
	absRepo, err := filepath.Abs(repo)
	if err != nil {
		return exactSearchStore{}, nil, err
	}
	options, err = CaptureProviderCachePolicy(absRepo, options)
	if err != nil {
		return exactSearchStore{}, nil, err
	}
	_, tree, err := resolveCommittedHEAD(ctx, absRepo)
	if err != nil {
		return exactSearchStore{}, nil, fmt.Errorf("resolve committed HEAD for store context: %w", err)
	}
	repositoryKey := repoKey(ctx, absRepo)
	key, public, err := searchStoreKeys(ctx, absRepo, repositoryKey, providerVersion, tree, options)
	if err != nil {
		return exactSearchStore{}, nil, err
	}
	store, db, err := openExactSearchStore(ctx, cacheDir, key, tree, repositoryKey)
	store.publicStoreKey = public
	store.header.RepoRoot = absRepo
	return store, db, err
}

// exactSearchStore is a store sidecar verified against the key it was looked
// up by: present, at this build's store version, mirroring its gz entry's
// digest, and recording the very tree the key was derived from.
type exactSearchStore struct {
	publicStoreKey string
	path           string
	entryDigest    string
	meta           searchStoreMeta
	header         SnapshotHeader
	repositoryKey  string
}

// openExactSearchStore resolves the sidecar addressed by key and verifies it
// on the returned connection, which the caller closes. A missing or
// mismatched sidecar is ErrSearchStoreMissing (a quiet, retryable miss).
//
// A sidecar that verifies but records a tree other than the one its key was
// derived from is NOT a miss: no build writes one, so it can only come from
// code that keyed another tree's store under this tree (an ancestor's store
// passed off as the current one). That is refused loudly, with an error that
// is deliberately not ErrSearchStoreMissing, so `graph store` and the exact
// `graph context` path fail instead of serving or describing it.
func openExactSearchStore(ctx context.Context, cacheDir, key, tree, repositoryKey string) (exactSearchStore, *sql.DB, error) {
	entry, err := newCacheEntry(cacheDir, "search", searchSnapshotCacheVersion(), key)
	if err != nil {
		return exactSearchStore{}, nil, err
	}
	open := func(candidate cacheEntry) (exactSearchStore, *sql.DB, error) {
		store, db, err := openExactSearchStoreAt(ctx, entry, candidate, tree, cacheEntry.digest, false)
		if err != nil {
			return exactSearchStore{}, nil, err
		}
		if err := readSearchStoreMetaKey(ctx, db, "header", &store.header); err != nil {
			_ = db.Close()
			return exactSearchStore{}, nil, err
		}
		store.repositoryKey = repositoryKey
		return store, db, nil
	}
	// A missing or unreadable projection need not hide a usable shared
	// store. A verified tree mismatch remains a hard failure on either path.
	if strings.HasPrefix(repositoryKey, "local/") {
		store, db, err := open(localSearchStoreEntry(entry, repositoryKey))
		if err == nil {
			if store.header.RepoKey == repositoryKey {
				return store, db, nil
			}
			_ = db.Close()
		} else if errors.Is(err, errSearchStoreNotExact) || ctx.Err() != nil {
			return exactSearchStore{}, nil, err
		}
	}
	store, db, err := open(searchStoreEntryFor(entry))
	if err != nil {
		return exactSearchStore{}, nil, err
	}
	if store.header.RepoKey != repositoryKey && !(strings.HasPrefix(store.header.RepoKey, "local/") && strings.HasPrefix(repositoryKey, "local/")) {
		_ = db.Close()
		return exactSearchStore{}, nil, ErrSearchStoreMissing
	}
	return store, db, nil
}

// openExactSearchStoreForEntry is openExactSearchStore's check for an entry
// already resolved, reading only the sidecar's meta. entryDigest supplies the
// gz entry's digest and is called only once a sidecar exists; the prebuild's
// repair passes one that reuses the digest its cache hit already hashed.
//
// trustStamp lets an entry whose size and modification time are the ones the
// sidecar recorded stand for the recorded digest without being hashed (see
// searchStoreEntryStamp). Only the lookup verbs' focused load passes it; the
// store descriptor, `graph context` and the prebuild hash the entry.
func openExactSearchStoreForEntry(ctx context.Context, entry cacheEntry, tree string, entryDigest func(cacheEntry) (cacheDigest, error), trustStamp bool) (exactSearchStore, *sql.DB, error) {
	return openExactSearchStoreAt(ctx, entry, searchStoreEntryFor(entry), tree, entryDigest, trustStamp)
}

func openExactSearchStoreAt(ctx context.Context, entry, store cacheEntry, tree string, entryDigest func(cacheEntry) (cacheDigest, error), trustStamp bool) (exactSearchStore, *sql.DB, error) {
	path := filepath.Join(store.root, store.relative)
	if !searchStoreFileIsRegular(path) {
		return exactSearchStore{}, nil, ErrSearchStoreMissing
	}
	// Without trustStamp the entry is hashed before the sidecar is opened, as
	// it always was, so an unreadable entry is a quiet miss whatever state the
	// sidecar is in. With it, the hash waits for the sidecar's recorded stamp.
	var digest cacheDigest
	var err error
	if !trustStamp {
		if digest, err = entryDigest(entry); err != nil {
			return exactSearchStore{}, nil, ErrSearchStoreMissing
		}
	}

	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(path)+"?immutable=1&mode=ro")
	if err != nil {
		return exactSearchStore{}, nil, err
	}
	fail := func(err error) (exactSearchStore, *sql.DB, error) {
		_ = db.Close()
		return exactSearchStore{}, nil, err
	}
	var version, storedDigest string
	if err := readSearchStoreMetaKey(ctx, db, "store_version", &version); err != nil {
		return fail(err)
	}
	if err := readSearchStoreMetaKey(ctx, db, "entry_digest", &storedDigest); err != nil {
		return fail(err)
	}
	if version != searchStoreVersion {
		return fail(ErrSearchStoreMissing)
	}
	// A matching stamp stands for the recorded digest (searchStoreEntryStamp).
	stamped := trustStamp && searchEntryStampMatches(ctx, db, entry)
	if trustStamp && !stamped {
		if digest, err = entryDigest(entry); err != nil {
			return fail(ErrSearchStoreMissing)
		}
	}
	if !stamped && storedDigest != digest.String() {
		return fail(ErrSearchStoreMissing)
	}
	var meta searchStoreMeta
	if err := readSearchStoreMetaKey(ctx, db, "envelope", &meta); err != nil {
		return fail(err)
	}
	if meta.Routed && !nextRequested() {
		return fail(ErrSearchStoreMissing)
	}
	if meta.Tree != tree {
		return fail(searchStoreTreeMismatch(tree, meta.Tree))
	}
	// A store read builds nothing, so the version directory's mtime never shows
	// it. Record the use so a newer build sharing this cache root keeps it.
	noteCacheVersionRead(entry.root, "search", searchSnapshotCacheVersion())
	return exactSearchStore{path: path, entryDigest: storedDigest, meta: meta}, db, nil
}

// errSearchStoreNotExact marks a store whose recorded tree differs from the
// tree it was resolved for. It is never wrapped around ErrSearchStoreMissing.
var errSearchStoreNotExact = errors.New("search store is not exact for the requested tree")

func searchStoreTreeMismatch(want, got string) error {
	return fmt.Errorf("%w: keyed by tree %s but records tree %s; a store is only served for the tree it was built from", errSearchStoreNotExact, want, got)
}
