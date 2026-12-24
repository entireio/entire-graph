package sem

import (
	"context"
	"strings"
)

// searchExcludedKind reports the symbol kinds search never ranks. A Java
// annotation type (`@interface NonNull`) is a bodyless marker whose name is
// the noun issue prose repeats: on a 43-instance Java locate measurement,
// ranking it took rank 1 from the fix site on 6 instances and improved none.
// It stays a symbol for def, neighbors, impact and the relation streams, so
// `@NonNull` relates to it, but search reads the graph as if it were absent:
// no candidate, preselection signal, graph expansion or symbol count sees it.
func searchExcludedKind(kind string) bool {
	return kind == "annotation"
}

// searchExcludedID reports whether a stable symbol ID names an excluded kind.
// A compound-v1 ID spells its kind between the path and the qualified name.
func searchExcludedID(id string) bool {
	return strings.Contains(id, ":annotation:")
}

// searchExcludedIDSQL is the SQL form of searchExcludedID for a column.
func searchExcludedIDSQL(column string) string {
	return "instr(" + column + ",':annotation:')=0"
}

// searchRankedView returns the symbols and relations search ranks: every
// excluded symbol and every relation touching one removed, order kept. The
// slices are returned unchanged, without a copy, when nothing is excluded.
func searchRankedView(symbols []SymbolRecord, relations []RelationRecord) ([]SymbolRecord, []RelationRecord) {
	excluded := false
	for i := range symbols {
		if searchExcludedKind(symbols[i].Kind) {
			excluded = true
			break
		}
	}
	if !excluded {
		for i := range relations {
			if searchExcludedID(relations[i].FromID) || searchExcludedID(relations[i].ToID) {
				excluded = true
				break
			}
		}
	}
	if !excluded {
		return symbols, relations
	}
	keptSymbols := make([]SymbolRecord, 0, len(symbols))
	for _, symbol := range symbols {
		if !searchExcludedKind(symbol.Kind) {
			keptSymbols = append(keptSymbols, symbol)
		}
	}
	keptRelations := make([]RelationRecord, 0, len(relations))
	for _, relation := range relations {
		if !searchExcludedID(relation.FromID) && !searchExcludedID(relation.ToID) {
			keptRelations = append(keptRelations, relation)
		}
	}
	return keptSymbols, keptRelations
}

// rankedSymbols drops excluded symbols from a batch read for search.
func rankedSymbols(symbols []SymbolRecord) []SymbolRecord {
	kept, _ := searchRankedView(symbols, nil)
	return kept
}

// excludedSymbols counts the store's symbols search never ranks, so the
// count search reports matches a graph without them.
func (s *searchSelectionStore) excludedSymbols(ctx context.Context) (int, error) {
	var count int
	err := s.db.QueryRowContext(ctx, "SELECT count(*) FROM symbols WHERE kind='annotation'").Scan(&count)
	return count, err
}
