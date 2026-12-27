package sem

import (
	"bytes"
	"compress/gzip"
	"context"
	"crypto/sha256"
	"encoding/binary"
	"encoding/json"
	"errors"
	"io"
	"os"
	"strings"
	"sync/atomic"

	"github.com/entireio/entire-graph/internal/redact"
)

// Complete committed entries have a private lexical index. Symbol names
// alone cannot find comments, strings, or files without a parser. Each file
// gets a negative filter and an independently readable gzip member, so
// ranking and literal expansion can inspect matches without opening source
// blobs. The directory at EOF is bound to the cache variant and checked
// before trusting any negative answer. Members have their own gzip CRC.
const maxTextDirectory = 64 << 20

type searchTextRow struct {
	Path   []byte // Git paths need not be UTF-8
	End    int64
	Size   int
	Filter []byte
	start  int64
}

type searchTextWriter struct {
	dst  io.Writer
	buf  bytes.Buffer
	zip  *gzip.Writer
	end  int64
	rows []searchTextRow
	err  error
}

func searchTextEntry(entry cacheEntry) cacheEntry {
	entry.relative = strings.TrimSuffix(entry.relative, ".json.gz") + ".text"
	return entry
}

// Write through the ordinary confined, atomic cache path. A sidecar failure
// must neither fail the graph build nor cause a second provider invocation.
func buildSearchSnapshot(ctx context.Context, repo, version string, opts ProviderSnapshotOptions, entry cacheEntry, key, tree string) (snapshot ProviderSnapshot, err error) {
	if opts.streamOrder == nil || opts.Worktree || len(opts.OnlyFiles) != 0 {
		return BuildProviderSnapshotWithOptions(ctx, repo, version, opts)
	}
	built := false
	_, _ = searchTextEntry(entry).writeEncoded("search-text", false, func(dst io.Writer) error {
		built = true
		writer := &searchTextWriter{dst: dst}
		opts.searchText = writer
		snapshot, err = BuildProviderSnapshotWithOptions(ctx, repo, version, opts)
		if err != nil {
			return err
		}
		if err := validateBuiltSearchSnapshot(snapshot, key, version, tree, opts); err != nil {
			return err
		}
		return writer.finish(entry)
	})
	if !built {
		return BuildProviderSnapshotWithOptions(ctx, repo, version, opts)
	}
	return snapshot, err
}

// Called by the ordered file reducer, before it drops the worker's input.
// A file routed out by its prefix still participates in lexical search.
func (w *searchTextWriter) add(sc sourceContext, result providerFileResult) {
	if w.err != nil {
		return
	}
	row := searchTextRow{Path: []byte(result.path), End: w.end, Size: -1}
	var raw string
	if result.searchContent != nil {
		raw = *result.searchContent
	} else if result.file == nil && (len(result.failures) == 0 || result.failures[0].Code == "E_UNSUPPORTED_LANGUAGE") {
		var ok bool
		raw, ok = sc.read(result.path)
		if !ok {
			w.rows = append(w.rows, row)
			return
		}
	} else {
		w.rows = append(w.rows, row)
		return
	}
	if len(raw) > defaultMaxParseBytes {
		w.rows = append(w.rows, row)
		return
	}
	decoded := decodeSourceText(raw)
	// A missing member makes a possible match fall back to Git, even if
	// the file will never be returned. Keep the whole-file redaction for
	// ranking and literal lookup, including its original line breaks.
	// The filter must not encode trigrams from a withheld value either.
	isBinary := strings.IndexByte(decoded, 0) >= 0
	if !isBinary {
		if masked, spans := redact.SearchSourceIn(result.path, decoded); len(spans) != 0 {
			raw, decoded = masked, masked
		}
	}
	row.Filter = searchTextFilter(decoded)
	// Decoding a marked or legacy encoding can expand the stored text.
	if !isBinary && len(raw) <= defaultMaxParseBytes {
		w.buf.Reset()
		if w.zip == nil {
			w.zip, _ = gzip.NewWriterLevel(&w.buf, gzip.BestSpeed)
		} else {
			w.zip.Reset(&w.buf)
		}
		if _, w.err = io.WriteString(w.zip, raw); w.err == nil {
			w.err = w.zip.Close()
		}
		if w.err == nil {
			_, w.err = w.dst.Write(w.buf.Bytes())
		}
		w.end += int64(w.buf.Len())
		row.End, row.Size = w.end, len(raw)
	}
	w.rows = append(w.rows, row)
}

func textDirectoryDigest(entry cacheEntry, data []byte) []byte {
	h := sha256.New()
	writeCacheKeyString(h, "entry", entry.relative)
	h.Write(data)
	return h.Sum(nil)
}

func (w *searchTextWriter) finish(entry cacheEntry) error {
	if w.err != nil {
		return w.err
	}
	data, err := json.Marshal(w.rows)
	if err != nil {
		return err
	}
	if len(data) > maxTextDirectory {
		return errors.New("search text directory too large")
	}
	data = append(data, textDirectoryDigest(entry, data)...)
	data = binary.LittleEndian.AppendUint32(data, uint32(len(data)-sha256.Size))
	_, err = w.dst.Write(data)
	return err
}

type searchTextIndex struct {
	file      *os.File
	rows      map[string]searchTextRow
	members   atomic.Int64
	fallbacks atomic.Int64
}

func (index *searchTextIndex) membersRead() int {
	if index == nil {
		return 0
	}
	return int(index.members.Load())
}

func openSearchText(entry cacheEntry) *searchTextIndex {
	path := searchTextEntry(entry)
	root, err := os.OpenRoot(path.root)
	if err != nil {
		return nil
	}
	defer root.Close()
	info, err := root.Lstat(path.relative)
	if err != nil || !info.Mode().IsRegular() {
		return nil
	}
	f, err := openRootBoundedRegularFile(root, path.relative)
	if err != nil {
		return nil
	}
	index := &searchTextIndex{file: f}
	if !index.load(entry, info) {
		f.Close()
		return nil
	}
	return index
}

func (index *searchTextIndex) load(entry cacheEntry, expected os.FileInfo) bool {
	info, err := index.file.Stat()
	var footer [sha256.Size + 4]byte
	if err != nil || !info.Mode().IsRegular() || !os.SameFile(expected, info) || info.Size() < int64(len(footer)) {
		return false
	}
	end := info.Size() - int64(len(footer))
	if _, err := index.file.ReadAt(footer[:], end); err != nil {
		return false
	}
	n := int64(binary.LittleEndian.Uint32(footer[sha256.Size:]))
	if n > maxTextDirectory || n > end {
		return false
	}
	data := make([]byte, n)
	if _, err := index.file.ReadAt(data, end-n); err != nil || !bytes.Equal(footer[:sha256.Size], textDirectoryDigest(entry, data)) {
		return false
	}
	var rows []searchTextRow
	if json.Unmarshal(data, &rows) != nil {
		return false
	}
	index.rows = make(map[string]searchTextRow, len(rows))
	var start int64
	for _, row := range rows {
		if row.End < start || row.End > end-n || row.Size < -1 || row.Size > defaultMaxParseBytes || (row.Size < 0) != (row.End == start) {
			return false
		}
		row.start, start = start, row.End
		index.rows[string(row.Path)] = row
	}
	return start == end-n && len(rows) == len(index.rows)
}

func (index *searchTextIndex) read(path string) (string, bool) {
	row, ok := index.rows[path]
	if !ok || row.Size < 0 {
		return "", false
	}
	z, err := gzip.NewReader(io.NewSectionReader(index.file, row.start, row.End-row.start))
	if err != nil {
		return "", false
	}
	defer z.Close()
	data, err := io.ReadAll(io.LimitReader(z, int64(row.Size)+1))
	if err != nil || len(data) != row.Size {
		return "", false
	}
	index.members.Add(1)
	return string(data), true
}

func (index *searchTextIndex) reader(fallback contentReader) contentReader {
	if index == nil {
		return fallback
	}
	return func(path string) (string, bool) {
		if content, ok := index.read(path); ok {
			return content, true
		}
		content, ok := fallback(path)
		if ok {
			index.fallbacks.Add(1)
		}
		return content, ok
	}
}

// Hash ASCII trigrams into a per-file bit set. The filter can only rule
// paths out. Short terms and Unicode (including case and accent folding)
// use the normal matcher on the indexed text.
func searchTextFilter(text string) []byte {
	if !asciiString(text) {
		return nil
	}
	filter := make([]byte, min(1024, max(32, len(text)/2)))
	lower := strings.ToLower(text)
	for i := 2; i < len(lower); i++ {
		pos, bit := searchTextBit(lower[i-2:], len(filter))
		filter[pos] |= bit
	}
	return filter
}

func searchTextBit(s string, size int) (uint32, byte) {
	v := uint32(s[0])<<16 | uint32(s[1])<<8 | uint32(s[2])
	h := v * 2654435761
	return (h >> 8) % uint32(size), 1 << (h >> 29)
}

func (index *searchTextIndex) possible(path string, lower string) bool {
	filter := index.rows[path].Filter
	if len(filter) == 0 {
		return true
	}
	for i := 2; i < len(lower); i++ {
		pos, bit := searchTextBit(lower[i-2:], len(filter))
		if filter[pos]&bit == 0 {
			return false
		}
	}
	return true
}

// A filter hit is never evidence of a match. Apply the caller's actual
// predicate to the decoded text. Only candidates that could not be verified
// need a second reader. A single oversize file must not trigger a tree scan.
func (index *searchTextIndex) matches(ctx context.Context, paths, terms []string, match func(string) bool) (matches, unchecked []string) {
	for _, path := range paths {
		if ctx.Err() != nil {
			return nil, paths
		}
		for _, term := range terms {
			if !index.possible(path, term) {
				continue
			}
			text, ok := index.read(path)
			if !ok {
				unchecked = append(unchecked, path)
			} else if match(decodeSourceText(text)) {
				matches = append(matches, path)
			}
			break
		}
	}
	return matches, unchecked
}

// Both the direct tree scan and the exact index keep every matching file.
// The cold parser cap therefore does not limit the registration bridge.
func (s *searchFileSelection) selectCommitted(ctx context.Context, source sourceContext, q searchQuery, matches []string, backend string, exhaustive bool) {
	files := committedSearchFiles(source.paths, matches, q)
	s.files = bridgeRegistrationHandlerFiles(ctx, source, files, searchRegistrationBridgeMaxHandlers)
	s.sparseFiles = append([]string(nil), s.files...)
	s.preselectionBackend = backend
	if exhaustive {
		s.corpusFiles, s.corpusFromSelected = len(source.paths), true
	}
}
