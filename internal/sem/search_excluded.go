package sem

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"strings"
)

// searchExcludedMetaKey holds, in a search store, the IDs of the symbols
// search never ranks, so a lazy query reads them without scanning symbols.
const searchExcludedMetaKey = "search_excluded_symbols"

// searchExcluded reports the symbols search never ranks, by language and
// kind: Java annotation types and Python fields.
//
// A Java annotation type (`@interface NonNull`) is a bodyless marker whose name is
// the noun issue prose repeats: on a 43-instance Java locate measurement,
// ranking it took rank 1 from the fix site on 6 instances and improved none.
// It stays a symbol for def, neighbors, impact and the relation streams, so
// `@NonNull` relates to it, but search reads the graph as if it were absent:
// no candidate, graph expansion, caller boost or symbol count sees it.
//
// A Python field is the assignment `self.x = x` or a line of a class body,
// which search already reads as part of the method or class around it.
// Ranked as well, the fields of one class took the slots and the graph
// weight of the methods that answer the question.
func searchExcluded(language, kind string) bool {
	return kind == "annotation" || kind == "field" && language == "Python"
}

// searchExcludedID is searchExcluded for a stable ID, when the symbol itself
// is not at hand. A compound-v1 ID ends with `:<kind>:<qualified name>`, and
// neither a Java nor a Python qualified name holds a colon, so the kind is
// the segment before the last colon.
func searchExcludedID(id string) bool {
	head, _, ok := cutLast(id, ":")
	return ok && (strings.HasSuffix(head, ":annotation") && strings.Contains(head, ":Java:") ||
		strings.HasSuffix(head, ":field") && strings.Contains(head, ":Python:"))
}

func cutLast(s, sep string) (string, string, bool) {
	i := strings.LastIndex(s, sep)
	if i < 0 {
		return s, "", false
	}
	return s[:i], s[i+len(sep):], true
}

// searchRankedView returns the symbols and relations search ranks: every
// excluded symbol and every relation touching one removed, order
// kept. The slices are returned unchanged when nothing is excluded.
func searchRankedView(symbols []SymbolRecord, relations []RelationRecord) ([]SymbolRecord, []RelationRecord) {
	excluded := map[string]bool{}
	for i := range symbols {
		if searchExcluded(symbols[i].Language, symbols[i].Kind) {
			excluded[symbols[i].ID] = true
		}
	}
	touches := func(r *RelationRecord) bool {
		return excluded[r.FromID] || excluded[r.ToID] || searchExcludedID(r.FromID) || searchExcludedID(r.ToID)
	}
	dropRelations := false
	for i := range relations {
		if touches(&relations[i]) {
			dropRelations = true
			break
		}
	}
	if len(excluded) == 0 && !dropRelations {
		return symbols, relations
	}
	if len(excluded) > 0 {
		symbols = rankedSymbols(symbols)
	}
	if dropRelations {
		kept := make([]RelationRecord, 0, len(relations))
		for i := range relations {
			if !touches(&relations[i]) {
				kept = append(kept, relations[i])
			}
		}
		relations = kept
	}
	return symbols, relations
}

// rankedSymbols drops the excluded symbols, order kept.
func rankedSymbols(symbols []SymbolRecord) []SymbolRecord {
	kept := symbols[:0:0]
	for _, symbol := range symbols {
		if !searchExcluded(symbol.Language, symbol.Kind) {
			kept = append(kept, symbol)
		}
	}
	return kept
}

// excludedSymbols returns, as stored, the IDs of the store's symbols that
// search never ranks, as a set and as a JSON array for SQL binds. It reads
// them once from the store's metadata; a store written without that key
// falls back to one scan.
func (s *searchSelectionStore) excludedSymbols(ctx context.Context) (map[string]bool, string, error) {
	if s.excludedLoaded {
		return s.excludedIDs, s.excludedJSON, nil
	}
	var ids []string
	var stored string
	err := s.db.QueryRowContext(ctx, `SELECT value FROM meta WHERE key = ?`, searchExcludedMetaKey).Scan(&stored)
	switch {
	case err == nil:
		if err := json.Unmarshal([]byte(stored), &ids); err != nil {
			return nil, "", err
		}
	case !errors.Is(err, sql.ErrNoRows):
		return nil, "", err
	default:
		err = scanSearchStoreRows(ctx, s.db, "SELECT id FROM symbols WHERE kind='annotation' OR kind='field' AND json_extract(record,'$.language')='Python'", func(scan rowScanner) error {
			var id string
			if err := scan(&id); err != nil {
				return err
			}
			ids = append(ids, id)
			return nil
		})
		if err != nil {
			return nil, "", err
		}
	}
	if ids == nil {
		ids = []string{}
	}
	encoded, err := json.Marshal(ids)
	if err != nil {
		return nil, "", err
	}
	s.excludedIDs = make(map[string]bool, len(ids))
	for _, id := range ids {
		s.excludedIDs[id] = true
	}
	s.excludedJSON, s.excludedLoaded = string(encoded), true
	return s.excludedIDs, s.excludedJSON, nil
}
