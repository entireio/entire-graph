package sem

import (
	"context"
	"slices"
	"sort"
)

// searchSymbolIndex borrows the search's snapshot. Each ID stores one row
// number, even when several symbols share an ID.
type searchSymbolIndex struct {
	lazy *lazySearchGraph
	rows []SymbolRecord
	byID map[string]int
}

// indexSearchSymbols sorts the per-file views before recording offsets.
// A borrowed run can be reordered in place unless doing so could change the
// last occurrence of a repeated ID. In that case sort a private view. Runs
// gathered from several parts of the snapshot are already private.
func indexSearchSymbols(ctx context.Context, rows []SymbolRecord, byFile map[string][]SymbolRecord) (*searchSymbolIndex, error) {
	for path, group := range byFile {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		less := func(i, j int) bool {
			if group[i].StartLine != group[j].StartLine {
				return group[i].StartLine < group[j].StartLine
			}
			return group[i].EndLine < group[j].EndLine
		}
		if sort.SliceIsSorted(group, less) {
			continue
		}
		seen := make(map[string]struct{}, len(group))
		for i := range group {
			id := group[i].ID
			if _, duplicate := seen[id]; duplicate {
				group = slices.Clone(group)
				byFile[path] = group
				break
			}
			seen[id] = struct{}{}
		}
		sort.Slice(group, less)
	}
	index := &searchSymbolIndex{rows: rows, byID: make(map[string]int, len(rows))}
	for i := range rows {
		if i%stopPollStride == 0 && ctx.Err() != nil {
			return nil, ctx.Err()
		}
		index.byID[rows[i].ID] = i
	}
	return index, nil
}

func (index *searchSymbolIndex) lookup(id string) (SymbolRecord, bool) {
	if index != nil {
		if row, ok := index.byID[id]; ok {
			return index.rows[row], true
		}
		if index.lazy != nil {
			return index.fetch(id)
		}
	}
	return SymbolRecord{}, false
}

// all visits each winning row exactly once, with the same unspecified
// iteration order as the ID map it replaces.
func (index *searchSymbolIndex) all(yield func(SymbolRecord) bool) {
	if index == nil {
		return
	}
	for _, row := range index.byID {
		if !yield(index.rows[row]) {
			return
		}
	}
}
