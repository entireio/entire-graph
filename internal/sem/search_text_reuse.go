package sem

import (
	"bytes"
	"crypto/sha256"
	"encoding/binary"
	"encoding/json"
	"io"
	"os"
	"path/filepath"
	"runtime"
	"strings"
)

// Bump this domain when decoding, SearchSourceIn, trigram construction, or
// gzip options change. The extraction variant covers the repository, scope,
// engine, profile, policy files and limits. The provider and search format
// versions also participate, unlike the tree-independent extraction pack.
const searchTextReuseVersion = "text-base-v1/decode-1/mask-1/filter-1"

// The marker contains a search key, a filter budget and fixed-width proofs.
// It never holds source text, paths, or a second copy of the filters. Cap
// this optional work independently of the normal .text directory budget.
const (
	textProofSize     = 2*sha256.Size + 8 + 4 + 4
	textBaseHeader    = 2*sha256.Size + 4
	maxTextProofs     = 32768
	maxReuseDirectory = 16 << 20
)

type preparedSearchText struct {
	raw, decoded string
	input        cacheDigest
	row          searchTextRow
	member       []byte
}

// Only the reducer appends proofs. The old file, directory and map are
// immutable until all workers have returned, including on cancellation.
type searchTextReuse struct {
	base          cacheEntry
	next          []byte
	maxProofBytes int64
	file          *os.File
	directory     []byte
	membersEnd    int64
	proofs        map[cacheDigest][]byte
	filterBytes   int
}

func newSearchTextReuse(opts ProviderSnapshotOptions, entry cacheEntry, version string) *searchTextReuse {
	c := opts.extraction
	if c == nil || c.routedProfile != ProfileFull || c.entry.relative == "" {
		return nil
	}
	key := strings.TrimSuffix(filepath.Base(entry.relative), ".json.gz")
	if !validSHA256Hex(key) {
		return nil
	}
	h := sha256.New()
	writeCacheKeyString(h, "version", searchTextReuseVersion)
	writeCacheKeyString(h, "runtime", runtime.Version())
	writeCacheKeyString(h, "provider", version)
	writeCacheKeyString(h, "variant", c.entry.relative)
	marker := cacheDigest(h.Sum(nil)).String() + ".text-base"
	limit := int64(maxReuseDirectory)
	if s := opts.indexSpool; s != nil && s.growth != nil {
		if growth := s.growth(); growth > 0 {
			limit = min(limit, growth/16)
		}
	}
	if limit/4 < textBaseHeader+textProofSize+sha256.Size {
		return nil
	}
	r := &searchTextReuse{
		base:          cacheEntry{root: entry.root, relative: filepath.Join(filepath.Dir(entry.relative), marker)},
		next:          make([]byte, textBaseHeader),
		maxProofBytes: min(limit/4-sha256.Size, textBaseHeader+maxTextProofs*textProofSize),
	}
	copy(r.next, key)
	if !opts.ForceRebuild && !c.force && !c.retry {
		r.load(limit)
	}
	return r
}

func openTextBaseFile(entry cacheEntry) (*os.File, int64) {
	dir, err := openCacheEntryDirectory(entry)
	if err != nil {
		return nil, 0
	}
	defer dir.Close()
	name := filepath.Base(entry.relative)
	expected, err := dir.Lstat(name)
	if err != nil || !expected.Mode().IsRegular() {
		return nil, 0
	}
	f, err := openRootBoundedRegularFile(dir, name)
	if err != nil {
		return nil, 0
	}
	info, err := f.Stat()
	if err != nil || !info.Mode().IsRegular() || !os.SameFile(expected, info) {
		f.Close()
		return nil, 0
	}
	return f, info.Size()
}

func (r *searchTextReuse) load(limit int64) {
	f, size := openTextBaseFile(r.base)
	if f == nil {
		return
	}
	defer f.Close()
	n := size - textBaseHeader - sha256.Size
	// Reserve for both the proofs and their lookup map, even for tiny
	// inputs with an unusually large number of files.
	if n <= 0 || n%textProofSize != 0 || n > maxTextProofs*textProofSize || size > limit/4 {
		return
	}
	buf := make([]byte, size)
	if _, err := io.ReadFull(f, buf); err != nil {
		return
	}
	data := buf[:size-sha256.Size]
	if !bytes.Equal(textDirectoryDigest(r.base, data), buf[len(data):]) {
		return
	}
	key := string(data[:2*sha256.Size])
	entry, err := newCacheEntry(r.base.root, "search", searchSnapshotCacheVersion(), key)
	if err != nil {
		return
	}
	r.filterBytes = int(binary.LittleEndian.Uint32(data[2*sha256.Size:]))
	if r.filterBytes < 0 || r.filterBytes > maxTextFilter {
		return
	}
	file, length := openTextBaseFile(searchTextEntry(entry))
	if file == nil {
		return
	}
	directory, end, ok := readTextDirectory(file, entry, length, limit)
	if !ok {
		file.Close()
		return
	}
	proofs := make(map[cacheDigest][]byte, n/textProofSize)
	for p := data[textBaseHeader:]; len(p) > 0; p = p[textProofSize:] {
		proofs[cacheDigest(p[:sha256.Size])] = p[sha256.Size:textProofSize]
	}
	r.file, r.directory, r.membersEnd, r.proofs = file, directory, end, proofs
}

func (r *searchTextReuse) close() {
	if r != nil && r.file != nil {
		r.file.Close()
		r.file, r.directory, r.proofs = nil, nil, nil
	}
}

// A marker may race another publisher or outlive its old index. It is
// merely a hint. Install it atomically only after the text file succeeded.
func (r *searchTextReuse) publish(filterBytes int) {
	if r == nil || len(r.next) <= textBaseHeader {
		return
	}
	binary.LittleEndian.PutUint32(r.next[2*sha256.Size:], uint32(filterBytes))
	_, _ = r.base.writeEncoded("search-text-base", false, func(dst io.Writer) error {
		if _, err := dst.Write(r.next); err != nil {
			return err
		}
		_, err := dst.Write(textDirectoryDigest(r.base, r.next))
		return err
	})
}

func (w *searchTextWriter) prepare(path, raw string) *preparedSearchText {
	p := &preparedSearchText{}
	if r := w.reuse; r != nil && len(raw) <= defaultMaxParseBytes {
		h := sha256.New()
		writeCacheKeyString(h, "path", path)
		writeCacheKeyString(h, "source", raw)
		p.input = cacheDigest(h.Sum(nil))
		if proof := r.proofs[p.input]; proof != nil && r.read(path, raw, proof, p) {
			return p
		}
	}
	p.raw, p.decoded = searchTextContent(path, raw)
	return p
}

// Bind the exact directory row (including size, path and filter) to the
// exact member bytes. Verify the same buffer we will write, never reread.
func textMemberDigest(input cacheDigest, row, member []byte) cacheDigest {
	h := sha256.New()
	h.Write(input[:])
	writeCacheKeyField(h, "row", row)
	h.Write(member)
	return cacheDigest(h.Sum(nil))
}

func (r *searchTextReuse) read(path, raw string, proof []byte, p *preparedSearchText) bool {
	span := proof[sha256.Size:]
	start := int64(binary.LittleEndian.Uint64(span))
	offset := int64(binary.LittleEndian.Uint32(span[8:]))
	size := int64(binary.LittleEndian.Uint32(span[12:]))
	if offset+size > int64(len(r.directory)) || size > int64(2*len(path)+2048) {
		return false
	}
	data := r.directory[offset : offset+size]
	var row searchTextRow
	if json.Unmarshal(data, &row) != nil || string(row.Path) != path || row.Size < 0 || row.Size > defaultMaxParseBytes || len(row.Filter) > r.filterBytes || start < 0 || row.End <= start || row.End > r.membersEnd {
		return false
	}
	// Fit the worker reservation even for invalid metadata. An unusually
	// expansive encoding can always take the ordinary path.
	if row.End-start > int64(3*len(raw)+128) {
		return false
	}
	member := make([]byte, row.End-start)
	if _, err := r.file.ReadAt(member, start); err != nil || textMemberDigest(p.input, data, member) != cacheDigest(proof[:sha256.Size]) {
		return false
	}
	row.Path = nil // the ordered result owns the original path
	p.row, p.member = row, member
	return true
}

func (r *searchTextReuse) remember(input cacheDigest, start int64, member, data []byte, offset int) {
	if r == nil || int64(len(r.next)+textProofSize) > r.maxProofBytes {
		return
	}
	digest := textMemberDigest(input, data, member)
	r.next = append(r.next, input[:]...)
	r.next = append(r.next, digest[:]...)
	r.next = binary.LittleEndian.AppendUint64(r.next, uint64(start))
	r.next = binary.LittleEndian.AppendUint32(r.next, uint32(offset))
	r.next = binary.LittleEndian.AppendUint32(r.next, uint32(len(data)))
}
