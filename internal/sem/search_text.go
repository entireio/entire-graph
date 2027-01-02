package sem

import (
	"bytes"
	"compress/gzip"
	"context"
	"crypto/sha256"
	"encoding/base64"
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
const maxTextFilter = 1024

type searchTextRow struct {
	Path   []byte // Git paths need not be UTF-8
	End    int64
	Size   int
	Filter []byte
	start  int64
}

type searchTextWriter struct {
	reuse       *searchTextReuse
	dst         io.Writer
	buf         bytes.Buffer
	zip         *gzip.Writer
	end         int64
	directory   []byte
	filterBytes int
	err         error
}

// Reserve the encoded paths and worst-case JSON metadata before compressing
// any bodies. Divide the remaining space among the filters. Even a zero-byte
// filter is safe: it means the matcher must check the member.
func textFilterBudget(paths []string) (int, error) {
	const overhead = len(`{"Path":"","End":9223372036854775807,"Size":9223372036854775807,"Filter":null},`)
	remaining := maxTextDirectory - 2 // array brackets
	for _, path := range paths {
		remaining -= overhead + base64.StdEncoding.EncodedLen(len(path))
		if remaining < 0 {
			return 0, errors.New("search text directory too large")
		}
	}
	return min(maxTextFilter, remaining/max(1, len(paths))/4*3), nil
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
	var writer *searchTextWriter
	_, textErr := searchTextEntry(entry).writeEncoded("search-text", false, func(dst io.Writer) error {
		built = true
		writer = &searchTextWriter{dst: dst, reuse: newSearchTextReuse(opts, entry, version)}
		defer writer.reuse.close()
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
	if textErr == nil {
		writer.reuse.publish(writer.filterBytes)
	}
	return snapshot, err
}

// Called by the ordered file reducer, before it drops the worker's input.
// A file routed out by its prefix still participates in lexical search.
func (w *searchTextWriter) add(sc sourceContext, result providerFileResult) {
	if w.err != nil {
		return
	}
	if len(w.directory) == 0 {
		w.filterBytes, w.err = textFilterBudget(sc.paths)
		if w.err != nil {
			return
		}
		w.directory = append(w.directory, '[')
	}
	start := w.end
	row, input, member := w.writeMember(sc, result)
	if w.err != nil {
		return
	}
	// Keep just the encoded directory, never all the filters and a second
	// base64 copy. Check each row in case the inventory or encoding changes.
	data, err := json.Marshal(row)
	if err != nil {
		w.err = err
		return
	}
	if len(w.directory) > 1 {
		w.directory = append(w.directory, ',')
	}
	if len(w.directory)+len(data)+1 > maxTextDirectory {
		w.err = errors.New("search text directory too large")
		return
	}
	if row.Size >= 0 {
		w.reuse.remember(input, start, member, data, len(w.directory))
	}
	w.directory = append(w.directory, data...)
}

func (w *searchTextWriter) writeMember(sc sourceContext, result providerFileResult) (searchTextRow, cacheDigest, []byte) {
	row := searchTextRow{Path: []byte(result.path), End: w.end, Size: -1}
	var raw string
	if result.searchContent != nil {
		raw = *result.searchContent
	} else if result.file == nil && (len(result.failures) == 0 || result.failures[0].Code == "E_UNSUPPORTED_LANGUAGE") {
		var ok bool
		raw, ok = sc.read(result.path)
		if !ok {
			return row, cacheDigest{}, nil
		}
	} else {
		return row, cacheDigest{}, nil
	}
	if len(raw) > defaultMaxParseBytes {
		return row, cacheDigest{}, nil
	}
	p := result.prepared
	if p == nil && w.reuse != nil {
		p = w.prepare(result.path, raw)
	}
	var input cacheDigest
	if p != nil {
		input = p.input
		if p.member != nil && w.reuse != nil && w.reuse.filterBytes == w.filterBytes {
			_, w.err = w.dst.Write(p.member)
			w.end += int64(len(p.member))
			row.End, row.Size, row.Filter = w.end, p.row.Size, p.row.Filter
			return row, input, p.member
		}
	}
	var decoded string
	if p == nil || p.member != nil {
		// No speculative result, or inventory growth changed the filter budget.
		raw, decoded = searchTextContent(result.path, raw)
	} else {
		raw, decoded = p.raw, p.decoded
	}
	if strings.IndexByte(decoded, 0) >= 0 {
		// Binary data cannot be masked reliably. Never persist its trigrams.
		return row, cacheDigest{}, nil
	}
	row.Filter = searchTextFilter(decoded, w.filterBytes)
	// Decoding a marked or legacy encoding can expand the stored text.
	if len(raw) <= defaultMaxParseBytes {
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
	return row, input, w.buf.Bytes()
}

// Use the same whole-file mask for the lexical index and Git reads. Keep
// the original encoding for unchanged files and the original line breaks
// for masked text so every route quotes the same source windows.
func searchTextContent(path, raw string) (string, string) {
	decoded := decodeSourceText(raw)
	if strings.IndexByte(decoded, 0) < 0 {
		if masked, spans := redact.SearchSourceIn(path, decoded); len(spans) != 0 {
			return masked, masked
		}
	}
	return raw, decoded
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
	if len(w.directory) == 0 {
		w.directory = append(w.directory, '[')
	}
	data := append(w.directory, ']')
	if _, err := w.dst.Write(data); err != nil {
		return err
	}
	footer := binary.LittleEndian.AppendUint32(textDirectoryDigest(entry, data), uint32(len(data)))
	_, err := w.dst.Write(footer)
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
	if err != nil || !info.Mode().IsRegular() || !os.SameFile(expected, info) {
		return false
	}
	data, membersEnd, ok := readTextDirectory(index.file, entry, info.Size(), maxTextDirectory)
	if !ok {
		return false
	}
	var rows []searchTextRow
	if json.Unmarshal(data, &rows) != nil {
		return false
	}
	index.rows = make(map[string]searchTextRow, len(rows))
	var start int64
	for _, row := range rows {
		if row.End < start || row.End > membersEnd || row.Size < -1 || row.Size > defaultMaxParseBytes || (row.Size < 0) != (row.End == start) {
			return false
		}
		row.start, start = start, row.End
		index.rows[string(row.Path)] = row
	}
	return start == membersEnd && len(rows) == len(index.rows)
}

func readTextDirectory(file *os.File, entry cacheEntry, length, limit int64) ([]byte, int64, bool) {
	var footer [sha256.Size + 4]byte
	if length < int64(len(footer)) {
		return nil, 0, false
	}
	end := length - int64(len(footer))
	if _, err := file.ReadAt(footer[:], end); err != nil {
		return nil, 0, false
	}
	n := int64(binary.LittleEndian.Uint32(footer[sha256.Size:]))
	if n > limit || n > end {
		return nil, 0, false
	}
	data := make([]byte, n)
	if _, err := file.ReadAt(data, end-n); err != nil || !bytes.Equal(footer[:sha256.Size], textDirectoryDigest(entry, data)) {
		return nil, 0, false
	}
	return data, end - n, true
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
	return func(path string) (string, bool) {
		if index != nil {
			if content, ok := index.read(path); ok {
				return content, true
			}
		}
		content, ok := fallback(path)
		if ok {
			if index != nil {
				index.fallbacks.Add(1)
			}
			content, _ = searchTextContent(path, content)
		}
		return content, ok
	}
}

// Hash ASCII trigrams into a per-file bit set. The filter can only rule
// paths out. Short terms and Unicode (including case and accent folding)
// use the normal matcher on the indexed text.
func searchTextFilter(text string, limit int) []byte {
	if limit == 0 || !asciiString(text) {
		return nil
	}
	filter := make([]byte, min(limit, max(32, len(text)/2)))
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
	s.files = s.bridgeRegistrationHandlerFiles(ctx, source, files, searchRegistrationBridgeMaxHandlers)
	s.sparseFiles = append([]string(nil), s.files...)
	s.preselectionBackend = backend
	if exhaustive {
		s.corpusFiles, s.corpusFromSelected = len(source.paths), true
	}
}
