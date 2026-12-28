package sem

import (
	"context"
	"path/filepath"
	"runtime"
	"sort"
	"strings"

	"github.com/entireio/entire-graph/internal/membudget"
)

type searchFileScan struct {
	fileDF, contentDF                       map[string]int
	selectedInspected, selectedReadFailures int
	rereadFiles                             int
	rereadBytes                             int64
	candidates                              []searchCandidate
}

// A source read and its statistics refer to the same committed blob. Score
// those bytes while they are still in the worker batch rather than reopening
// every blob that did not fit in the query's content memo. Mutable views keep
// their original read order. The ordered reducer owns all shared state.
func scanSearchFiles(ctx context.Context, q searchQuery, paths []string, files []FileRecord, languages map[string]string,
	index *searchSymbolIndex, byFile map[string][]SymbolRecord, options SearchOptions,
	read contentReader, tracker *searchContentReadTracker, singlePass bool,
) (searchFileScan, error) {
	scan := searchFileScan{fileDF: make(map[string]int, len(q.terms)), contentDF: make(map[string]int, len(q.terms))}
	matcher := newSearchQueryTermMatcher(q)
	inspect := func(content string, ok bool) bool {
		if !ok {
			scan.selectedReadFailures++ // Unknown for IDF, unlike an inspected binary.
			return false
		}
		scan.selectedInspected++
		return strings.IndexByte(content, 0) < 0
	}
	count := func(path string, matches []bool) {
		pathMatches := matcher.matchFile(path, filepath.ToSlash(path), false)
		for i, term := range q.terms {
			if matches[i] || pathMatches[i] {
				scan.fileDF[term]++
			}
			if matches[i] {
				scan.contentDF[term]++
			}
		}
	}
	if !singlePass {
		indexable := make([]string, 0, len(paths))
		for _, path := range paths {
			if err := ctx.Err(); err != nil {
				return searchFileScan{}, err
			}
			content, ok := read(path)
			if inspect(content, ok) {
				indexable = append(indexable, path)
				count(path, matcher.matchFile(path, content, true))
			}
		}
		paths = indexable
		q = q.withCorpusPresence(scan.fileDF)
	} else if len(q.wordSequence) > 2 && len(q.matchableWords) > 1 {
		// At least three words are needed for removal to create a new pair.
		// Score only unconditional exact forms until all frequencies are known.
		q.pendingWords, q.matchableWords = q.matchableWords, nil
	}
	beforeFiles, beforeBytes := tracker.files, tracker.bytes
	type fileMatches struct {
		content    []bool
		candidates []searchCandidate
		fallback   *searchCandidate
	}
	var pending []pendingSearchFile
	workers := runtime.GOMAXPROCS(0)
	chunkSize := max(workers*8, 64)
	// Reuse sorted inventory for size hints without building another map.
	// Other inventories and mutable sources use the actual read sizes alone.
	if !singlePass || !sort.SliceIsSorted(files, func(i, j int) bool { return files[i].Path < files[j].Path }) {
		files = nil
	}
	for len(paths) > 0 {
		source, ready, parallel, err := readSearchBatch(ctx, paths[:min(chunkSize, len(paths))], files, read, workers, membudget.Growth())
		if err != nil {
			return searchFileScan{}, err
		}
		chunk := paths[:len(source)]
		paths = paths[len(source):]
		if singlePass {
			for i := range source {
				ready[i] = inspect(source[i], ready[i])
			}
		}
		groups, err := index.chunk(chunk, byFile)
		if err != nil {
			return searchFileScan{}, err
		}
		err = runIndexedPipeline(ctx, len(chunk), parallel, func(ctx context.Context, i int) fileMatches {
			var m fileMatches
			if !ready[i] {
				return m
			}
			path := chunk[i]
			if singlePass {
				m.content = matcher.matchFile(path, source[i], true)
			}
			m.candidates, m.fallback = candidatesForFile(ctx, q, path, languages[path], strings.Split(source[i], "\n"), groups[path], options)
			return m
		}, func(i int, m fileMatches) error {
			if singlePass && ready[i] {
				count(chunk[i], m.content)
			}
			begin := len(scan.candidates)
			for j := range m.candidates {
				index.retain(m.candidates[j].result.SymbolID)
			}
			scan.candidates = append(scan.candidates, m.candidates...)
			if len(q.pendingWords) > 0 && len(m.candidates) > 0 {
				pending = append(pending, pendingSearchFile{begin, len(scan.candidates), m.fallback})
			}
			return nil
		})
		if index != nil && index.lazy != nil {
			// retain has copied the matches. Release the rest before reading
			// the next batch of source strings.
			index.lazy.batch = nil
		}
		if err != nil {
			return searchFileScan{}, err
		}
		if len(q.pendingWords) > 0 {
			// Once every possible word has been seen the sequence is final.
			// Later batches can score directly, even on a very large corpus.
			final := q.withCorpusPresence(scan.fileDF)
			if len(paths) == 0 || len(final.matchableWords) == len(q.pendingWords) {
				final.pendingWords = nil
				if err := scan.resolvePending(ctx, final, pending); err != nil {
					return searchFileScan{}, err
				}
				q = final
				pending = nil
			}
		}
	}
	if !singlePass {
		// The statistics pass already counted these successful reads.
		scan.rereadFiles = tracker.files - beforeFiles
		scan.rereadBytes = tracker.bytes - beforeBytes
	}
	return scan, nil
}

// readSearchBatch reserves a quarter of available growth for source strings,
// half for worker scratch (roughly two copies of the largest file per worker)
// and the rest for symbols and results. These are scheduling estimates. A file
// without a size hint may cross the target, and even an oversized file must
// make progress. Unknown headroom keeps the original batch and worker counts.
func readSearchBatch(ctx context.Context, paths []string, files []FileRecord, read contentReader, workers int, growth int64) ([]string, []bool, int, error) {
	target := growth / 4
	if growth > 0 && target == 0 {
		paths = paths[:min(len(paths), 1)]
	}
	var total, largest int64
	source := make([]string, 0, len(paths))
	ready := make([]bool, 0, len(paths))
	for i, path := range paths {
		if err := ctx.Err(); err != nil {
			return nil, nil, 0, err
		}
		if growth > 0 && i > 0 {
			if total >= target {
				break
			}
			j := sort.Search(len(files), func(j int) bool { return files[j].Path >= path })
			if j < len(files) && files[j].Path == path && int64(files[j].Bytes) > target-total {
				break
			}
		}
		content, ok := read(path)
		source = append(source, content)
		ready = append(ready, ok)
		total += int64(len(content))
		largest = max(largest, int64(len(content)))
	}
	if growth > 0 && largest > 0 {
		workers = int(min(int64(workers), max(1, target/largest)))
	}
	return source, ready, workers, nil
}

type pendingSearchFile struct {
	start, end int
	fallback   *searchCandidate
}

// Each provisional symbol keeps its original position. Dropping all of a
// file's symbols may expose the ordinary path-only candidate in their place.
func (scan *searchFileScan) resolvePending(ctx context.Context, final searchQuery, pending []pendingSearchFile) error {
	kept := scan.candidates[:0]
	for _, file := range pending {
		if err := ctx.Err(); err != nil {
			return err
		}
		before := len(kept)
		for i := file.start; i < file.end; i++ {
			candidate := &scan.candidates[i]
			finishExactName(final, candidate)
			if len(candidate.result.Signals) > 0 {
				if len(kept) == i {
					kept = kept[:i+1]
				} else {
					kept = append(kept, *candidate)
				}
			}
		}
		if before == len(kept) && file.fallback != nil {
			kept = append(kept, *file.fallback)
		}
	}
	clear(scan.candidates[len(kept):])
	scan.candidates = kept
	return nil
}

// Only a run of at least two surviving words could give an otherwise
// rejected symbol its first signal. A prefix and suffix are necessary;
// the final test below checks the actual word sequence.
func possibleExactName(words []string, symbol SymbolRecord) bool {
	if len(words) < 2 || symbol.ID == "" {
		return false
	}
	name := compactSearchIdentifier(symbol.Name)
	prefix := false
	for _, word := range words {
		if prefix && strings.HasSuffix(name, word) {
			return true
		}
		if len(word) < len(name) && strings.HasPrefix(name, word) {
			prefix = true
		}
	}
	return false
}

func onlyPendingCandidates(rows []searchCandidate) bool {
	for i := range rows {
		if len(rows[i].result.Signals) > 0 {
			return false
		}
	}
	return true
}

func finishExactName(q searchQuery, c *searchCandidate) {
	r := &c.result
	if r.SymbolID == "" || len(q.matchableWords) < 2 || !spellsCompactIdentifier(q.matchableWords, compactSearchIdentifier(r.SymbolName)) {
		return
	}
	// Replay the original accumulation order, including for constructor
	// bonuses worth zero. Adding the bonus last changes floating point scores.
	score, signals := c.scoreSymbol(q, SymbolRecord{FilePath: r.FilePath, Kind: r.Kind, Name: r.SymbolName, QualifiedName: r.QualifiedName, Signature: r.Signature, Aliases: c.aliases})
	path := pathSearchScore(q, r.FilePath)
	r.Signals = searchCandidateSignals(path, c.termCounts, signals)
	c.baseScore = path + score + searchPathPrior(q, r.FilePath)
}

func searchCandidateSignals(pathScore float64, counts map[string]int, nameSignals []string) []string {
	var prefix []string
	if pathScore > 0 {
		prefix = append(prefix, "path")
	}
	if len(counts) > 0 {
		prefix = append(prefix, "body")
	}
	return appendUnique(prefix, nameSignals...)
}
