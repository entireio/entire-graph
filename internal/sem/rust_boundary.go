package sem

import (
	"context"
	"strings"
)

func symbolBoundarySource(symbol *SymbolRecord) boundarySource {
	return boundarySource{
		FilePath:     symbol.FilePath,
		StartLine:    symbol.StartLine,
		EndLine:      symbol.EndLine,
		Signature:    symbol.Signature,
		Language:     symbol.Language,
		SourceSymbol: symbol.QualifiedName,
	}
}

// The provider sends every symbol before the first relation. Keep just
// enough to locate a boundary when either endpoint is external. A typical
// file has a long repeated "repo:language:path:" prefix on every ID.
// Both map keys together match the complete ID, including any disambiguator.
type rustBoundaryIndex map[string]map[string]boundarySource

// Splitting at three colons is only a storage optimization. Embedded colons
// and even opaque IDs with fewer separators still round-trip exactly.
func splitBoundaryID(id string) (string, string) {
	offset := 0
	for range 3 {
		i := strings.IndexByte(id[offset:], ':')
		if i < 0 {
			return "", id
		}
		offset += i + 1
	}
	return id[:offset], id[offset:]
}

func (index rustBoundaryIndex) add(ctx context.Context, file *FileRecord, symbols []SymbolRecord) error {
	for i := range symbols {
		if i%stopPollStride == 0 {
			if err := ctx.Err(); err != nil {
				return err
			}
		}
		s := &symbols[i]
		prefix, suffix := splitBoundaryID(s.ID)
		group := index[prefix]
		if group == nil {
			// A normal file uses a single group. Avoid reserving the
			// entire file again for each unexpected prefix.
			size := 0
			if i == 0 {
				size = len(symbols)
			}
			group = make(map[string]boundarySource, size)
			index[strings.Clone(prefix)] = group
		}
		suffix = strings.Clone(suffix) // release the original full ID
		source := symbolBoundarySource(s)
		if source.FilePath == file.Path {
			source.FilePath = file.Path
		}
		if source.Language == file.Language {
			source.Language = file.Language
		}
		if strings.HasSuffix(suffix, source.SourceSymbol) {
			source.SourceSymbol = suffix[len(suffix)-len(source.SourceSymbol):]
		}
		group[suffix] = source
	}
	return nil
}

func (index rustBoundaryIndex) lookup(id string) (boundarySource, bool) {
	prefix, suffix := splitBoundaryID(id)
	source, ok := index[prefix][suffix]
	return source, ok
}
