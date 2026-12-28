package sem

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"os"
	"sort"

	"github.com/entireio/entire-graph/internal/membudget"
)

// PreindexProviderSummary publishes the same complete artifacts as
// PreindexProviderSnapshot. Callers that need only counts and diagnostics let
// us spool the two largest record families to disk during a cold build.
func PreindexProviderSummary(ctx context.Context, repo, version string, options ProviderSnapshotOptions, cacheDir string) (SnapshotHeader, bool, error) {
	return PreindexProviderReport(ctx, repo, version, options, cacheDir, nil)
}

// PreindexProviderReport additionally collects symbol counts for the index
// report. Each attempt replaces any counts left by an earlier call.
func PreindexProviderReport(ctx context.Context, repo, version string, options ProviderSnapshotOptions, cacheDir string, counts *IndexSymbolCounts) (SnapshotHeader, bool, error) {
	if counts != nil {
		*counts = IndexSymbolCounts{}
	}
	spool := &indexSpool{ctx: ctx, growth: membudget.Growth, counts: counts}
	defer spool.close()
	options.indexSpool = spool
	snapshot, hit, err := PreindexProviderSnapshot(ctx, repo, version, options, cacheDir)
	if counts != nil && err == nil && !spool.active() {
		for _, symbol := range snapshot.Symbols {
			counts.Add(symbol.Kind, symbol.FilePath)
		}
	}
	return snapshot.Header, hit, err
}

// The provider emits all symbols in final order, followed by relations that
// must be sorted before publication. Keep the public records on disk. Retain
// private cache metadata and only the keys and offsets needed for ordering.
type indexSpool struct {
	scratchFailed     bool
	queryStore        *searchSelectionStore
	published         string
	counts            *IndexSymbolCounts
	entry             cacheEntry
	directory         *os.Root
	name              string
	ctx               context.Context
	growth            func() int64
	file              *os.File
	out               *bufio.Writer
	row               bytes.Buffer
	offset, symbolEnd int64
	symbols           int
	meta              cachedSearchSnapshot
	byID              map[string]int
	types             map[string]uint32
	typeNames         []string
	ids               indexBlocks[indexEndpoint]
	refs              indexBlocks[indexRelation]
}

type indexEndpoint struct {
	id           string
	symbolOffset int64 // -1 for file and external endpoints
}

type indexRelation struct {
	offset        int64
	length        int
	from, to      int
	typ           uint32 // index in the small relation type vocabulary
	emptyEvidence bool   // SQLite distinguishes an empty array from null
}

// Fixed-size blocks avoid holding old and new backing arrays of millions of
// sort keys during growth. Indices and offsets remain native width.
const indexBlockSize = 1 << 14

type indexBlocks[T any] struct {
	blocks [][]T
	n      int
}

func (b *indexBlocks[T]) at(i int) *T {
	return &b.blocks[i/indexBlockSize][i%indexBlockSize]
}

func (b *indexBlocks[T]) append(v T) {
	if b.n%indexBlockSize == 0 {
		b.blocks = append(b.blocks, make([]T, indexBlockSize))
	}
	*b.at(b.n) = v
	b.n++
}

func (s *indexSpool) active() bool { return s != nil && s.file != nil }

func (s *indexSpool) start(files int) {
	s.close()
	if s.counts != nil {
		*s.counts = IndexSymbolCounts{}
	}
	// Source count is available before either engine starts parsing. Use
	// a conservative estimate for retained rows, strings and slice growth,
	// leaving room for the resolver, sidecar and other processes. Never cap
	// the input, even if a single repository exceeds the estimated budget.
	const bytesPerFile = 96 << 10
	growth := s.growth()
	if growth <= 0 || int64(files) <= growth/bytesPerFile {
		return
	}
	s.open()
}

func (s *indexSpool) open() {
	// Keep derived data inside the same confined directory as the finished
	// entry. The system temp directory can itself be memory-backed. If the
	// scratch file is unavailable, the ordinary path can still try to build
	// and will report any cache publication failure as usual.
	directory, err := openCacheEntryDirectory(s.entry)
	if err != nil {
		return
	}
	file, name, err := createRootTemp(directory, "index")
	if err != nil {
		_ = directory.Close()
		return
	}
	// Remove the directory entry immediately where supported. Otherwise
	// retain the checked handle for cleanup on every exit path.
	if directory.Remove(name) == nil {
		_ = directory.Close()
	} else {
		s.directory, s.name = directory, name
	}
	s.file, s.out = file, bufio.NewWriterSize(file, 1<<20)
	s.byID = make(map[string]int)
	s.types = make(map[string]uint32)
}

func (s *indexSpool) close() {
	if s.active() {
		_ = s.file.Close()
		if s.directory != nil {
			_ = s.directory.Remove(s.name)
			_ = s.directory.Close()
		}
		*s = indexSpool{ctx: s.ctx, growth: s.growth, entry: s.entry, counts: s.counts}
	}
}

func (s *indexSpool) intern(id string) int {
	if i, ok := s.byID[id]; ok {
		return i
	}
	i := s.ids.n
	s.byID[id] = i
	s.ids.append(indexEndpoint{id: id, symbolOffset: -1})
	return i
}

func (s *indexSpool) writeRow(record any) error {
	s.row.Reset()
	if err := encodeCacheValue(&s.row, record); err != nil {
		return err
	}
	n, err := s.out.Write(s.row.Bytes())
	s.offset += int64(n)
	if err != nil {
		s.scratchFailed = true
	}
	return err
}

func (s *indexSpool) addSymbol(symbol SymbolRecord) error {
	id := s.intern(symbol.ID)
	s.ids.at(id).symbolOffset = s.offset
	if err := s.writeRow(&symbol); err != nil {
		return err
	}
	s.symbolEnd = s.offset
	s.symbols++
	s.counts.Add(symbol.Kind, symbol.FilePath)
	s.meta.addSymbolMetadata(symbol)
	return nil
}

func (s *indexSpool) addRelation(r RelationRecord) error {
	offset := s.offset
	if err := s.writeRow(&r); err != nil {
		return err
	}
	typ, ok := s.types[r.Type]
	if !ok {
		typ = uint32(len(s.typeNames))
		s.types[r.Type] = typ
		s.typeNames = append(s.typeNames, r.Type)
	}
	// The row length excludes encodeCacheValue's trailing newline.
	s.refs.append(indexRelation{offset: offset, length: int(s.offset - offset - 1),
		typ: typ, from: s.intern(r.FromID), to: s.intern(r.ToID),
		emptyEvidence: r.Evidence != nil && len(r.Evidence) == 0})
	return nil
}

func (s *indexSpool) boundarySymbols(r RelationRecord, externalID string) (map[string]*SymbolRecord, error) {
	source := r.FromID
	if source == externalID {
		source = r.ToID
	}
	i, ok := s.byID[source]
	if !ok || s.ids.at(i).symbolOffset < 0 {
		return nil, nil
	}
	offset := s.ids.at(i).symbolOffset
	if s.symbolEnd > s.offset-int64(s.out.Buffered()) {
		if err := s.out.Flush(); err != nil {
			s.scratchFailed = true
			return nil, err
		}
	}
	var symbol SymbolRecord
	if err := json.NewDecoder(io.NewSectionReader(s.file, offset, s.symbolEnd-offset)).Decode(&symbol); err != nil {
		s.scratchFailed = true
		return nil, err
	}
	return map[string]*SymbolRecord{source: &symbol}, nil
}

func (s *indexSpool) Len() int { return s.refs.n }

func (s *indexSpool) Less(i, j int) bool {
	a, b := s.refs.at(i), s.refs.at(j)
	return snapshotRelationKeyLess(
		[]string{s.typeNames[a.typ], s.ids.at(a.from).id, s.ids.at(a.to).id},
		[]string{s.typeNames[b.typ], s.ids.at(b.from).id, s.ids.at(b.to).id},
	)
}

func (s *indexSpool) Swap(i, j int) {
	a, b := s.refs.at(i), s.refs.at(j)
	*a, *b = *b, *a
	if order := s.meta.StreamOrder; order != nil {
		order[i], order[j] = order[j], order[i]
	}
}

func (s *indexSpool) finish(stats ProviderStats) error {
	if err := s.ctx.Err(); err != nil {
		return err
	}
	if err := s.out.Flush(); err != nil {
		s.scratchFailed = true
		return err
	}
	if s.symbols != stats.Symbols || s.refs.n != stats.Relations {
		return errors.New("index spool record counts disagree with provider summary")
	}
	s.byID = nil
	// Use the same unstable comparison sort as sortSnapshotRelations, even
	// for distinct composite keys that compare equal after concatenation.
	s.meta.StreamOrder = initialStreamOrder(s.refs.n)
	sort.Sort(s)
	s.ids = indexBlocks[indexEndpoint]{}
	return s.ctx.Err()
}

func (s *indexSpool) relations(ctx context.Context, visit func([]byte) error) error {
	for i := 0; i < s.refs.n; i++ {
		if err := ctx.Err(); err != nil {
			return err
		}
		ref := s.refs.at(i)
		s.row.Reset()
		s.row.Grow(ref.length)
		data := s.row.AvailableBuffer()[:ref.length]
		if _, err := s.file.ReadAt(data, ref.offset); err != nil {
			return err
		}
		if err := visit(data); err != nil {
			return err
		}
	}
	return nil
}

func (cache *cachedSearchSnapshot) forEachIndexSymbol(ctx context.Context, visit func(*SymbolRecord) error) error {
	s := cache.indexSpool
	if !s.active() {
		for i := range cache.Snapshot.Symbols {
			if err := visit(&cache.Snapshot.Symbols[i]); err != nil {
				return err
			}
		}
		return nil
	}
	decoder := json.NewDecoder(io.NewSectionReader(s.file, 0, s.symbolEnd))
	for range s.symbols {
		if err := ctx.Err(); err != nil {
			return err
		}
		var symbol SymbolRecord
		if err := decoder.Decode(&symbol); err != nil {
			return err
		}
		if err := visit(&symbol); err != nil {
			return err
		}
	}
	return nil
}

func (cache *cachedSearchSnapshot) forEachIndexRelation(ctx context.Context, visit func(*RelationRecord) error) error {
	s := cache.indexSpool
	if !s.active() {
		for i := range cache.Snapshot.Relations {
			if err := visit(&cache.Snapshot.Relations[i]); err != nil {
				return err
			}
		}
		return nil
	}
	i := 0
	return s.relations(ctx, func(data []byte) error {
		var r RelationRecord
		if err := json.Unmarshal(data, &r); err != nil {
			return err
		}
		// The public cache omits empty evidence, whereas the SQLite
		// extra column preserves the difference between [] and null.
		if s.refs.at(i).emptyEvidence {
			r.Evidence = []Evidence{}
		}
		i++
		return visit(&r)
	})
}

func newQuerySpool(ctx context.Context) *indexSpool {
	return &indexSpool{ctx: ctx, growth: membudget.Growth}
}

// querySnapshot hands the freshly built graph to scoring. Use exactly the
// sidecar we published, not a concurrent replacement. Both artifacts are
// best effort: replay scratch if either failed or the store isn't usable.
func (cache *cachedSearchSnapshot) querySnapshot(ctx context.Context) (ProviderSnapshot, error) {
	s := cache.indexSpool
	if s.published != "" {
		exact, db, err := openExactSearchStoreForEntry(ctx, s.entry, cache.Tree, cacheEntry.digest, false)
		if err == nil {
			store := &searchSelectionStore{db: db, symbolsTotal: s.symbols}
			if exact.entryDigest == s.published && store.supportsBatchedSearch(ctx) {
				s.queryStore = store
				return cache.Snapshot, nil
			}
			_ = db.Close()
		}
	}
	cache.Snapshot.Symbols = make([]SymbolRecord, 0, s.symbols)
	if err := cache.forEachIndexSymbol(ctx, func(symbol *SymbolRecord) error {
		cache.Snapshot.Symbols = append(cache.Snapshot.Symbols, *symbol)
		return nil
	}); err != nil {
		return ProviderSnapshot{}, err
	}
	cache.Snapshot.Relations = make([]RelationRecord, 0, s.refs.n)
	if err := cache.forEachIndexRelation(ctx, func(relation *RelationRecord) error {
		cache.Snapshot.Relations = append(cache.Snapshot.Relations, *relation)
		return nil
	}); err != nil {
		return ProviderSnapshot{}, err
	}
	restoreCachedSearchInternals(cache)
	return cache.Snapshot, nil
}
