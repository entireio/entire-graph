package sem

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/binary"
	"io"
	"strings"
)

// IndexMiss explains why an indexed path did not reuse a prior extraction.
type IndexMiss struct {
	Path   string `json:"path"`
	Reason string `json:"reason"`
}

// Pack the companion's input frames together to avoid an open and a rename
// per source file. Each frame set is independently addressed by the exact
// input bytes, including the path (symbol identities are path dependent).
// The outer namespace includes the engine digest and all parser options,
// but deliberately no revision. Concurrent publishers only affect hit rate.
type indexExtraction struct {
	resolution     *IndexResolutionStats
	entry          cacheEntry
	force          bool
	retry          bool
	previous, next map[string]declarationFrames
	keys           map[string]string
	misses         map[string]string
	unavailable    string
	reused         int
	size           int
}

type declarationFrames struct {
	Input      string
	Excluded   string
	Language   string
	Rows       []byte
	Facts      []byte
	Resolution []byte
	Digest     string
}

const extractionVersion = "v2-" + IdentityRevision

// Keep in step with Plan::apply in rust/graph-core/src/incremental.rs.
// The companion bounds capture memory and the host caps serialized payloads.
const maxExtractionBytes = 192 << 20

func newIndexExtraction(ctx context.Context, dir, repo, key, version string, opts ProviderSnapshotOptions) *indexExtraction {
	namespace, err := searchSnapshotKey(repo, key, version, "", opts, ctx)
	if err != nil {
		return nil
	}
	h := sha256.New()
	writeCacheKeyString(h, "variant", namespace)
	writeCacheKeyString(h, "repository", key)
	entry, err := newCacheEntry(dir, "extraction", extractionVersion, cacheDigest(h.Sum(nil)).String())
	if err != nil {
		return nil
	}
	// Complete snapshot discovery reserves the .json.gz suffix.
	entry.relative = strings.TrimSuffix(entry.relative, ".json.gz") + ".pack"
	return &indexExtraction{entry: entry, force: opts.ForceRebuild}
}

func (c *indexExtraction) start() {
	noteCacheVersionRead(c.entry.root, "extraction", extractionVersion)
	c.next = make(map[string]declarationFrames)
	c.keys = make(map[string]string)
	c.misses = make(map[string]string)
	c.unavailable = "no compatible extraction cache"
	if c.force || c.retry {
		return
	}
	f, err := c.entry.open()
	if err != nil {
		return
	}
	defer f.Close()
	c.unavailable = "unreadable extraction cache"
	info, err := f.Stat()
	if err != nil || info.Size() <= 0 || info.Size() > 2*maxExtractionBytes {
		return
	}
	data := make([]byte, info.Size())
	if _, err = io.ReadFull(f, data); err != nil {
		return
	}
	c.previous = readExtractionPack(data)
	if c.previous != nil {
		c.unavailable = ""
	}
}

// The payloads are already wire frames. A single bounded read and slices
// into that buffer avoid a base64 round trip for every unchanged relation.
// A truncated field rejects the pack; each frame is verified before reuse.
func readExtractionPack(data []byte) map[string]declarationFrames {
	result := make(map[string]declarationFrames)
	for len(data) > 0 {
		var fields [8][]byte
		for i := range fields {
			n, k := binary.Uvarint(data)
			if k <= 0 || n > uint64(len(data)-k) {
				return nil
			}
			data = data[k:]
			fields[i], data = data[:n:n], data[n:]
		}
		path := string(fields[0])
		if path == "" || len(fields[1]) != 64 {
			return nil
		}
		frame := declarationFrames{Input: string(fields[1]), Excluded: string(fields[2]), Language: string(fields[3]), Digest: string(fields[4]), Rows: fields[5], Facts: fields[6], Resolution: fields[7]}
		// Validate before offering any dependency reuse. A damaged entry
		// means the previous inventory is incomplete, even for a deleted file.
		if frame.Excluded == "" && frame.checksum(frame.Input) != frame.Digest {
			return nil
		}
		result[path] = frame
	}
	return result
}

func writeExtractionPack(entry cacheEntry, files map[string]declarationFrames) error {
	_, err := entry.writeEncoded("extraction", false, func(w io.Writer) error {
		var buf [binary.MaxVarintLen64]byte
		for path, d := range files {
			for _, field := range [][]byte{[]byte(path), []byte(d.Input), []byte(d.Excluded), []byte(d.Language), []byte(d.Digest), d.Rows, d.Facts, d.Resolution} {
				n := binary.PutUvarint(buf[:], uint64(len(field)))
				if _, err := w.Write(buf[:n]); err != nil {
					return err
				}
				if _, err := w.Write(field); err != nil {
					return err
				}
			}
		}
		return nil
	})
	return err
}

func (d declarationFrames) checksum(key string) string {
	h := sha256.New()
	writeCacheKeyString(h, "input", key)
	writeCacheKeyString(h, "language", d.Language)
	writeCacheKeyField(h, "facts", d.Facts)
	writeCacheKeyField(h, "resolution", d.Resolution)
	h.Write(d.Rows)
	return cacheDigest(h.Sum(nil)).String()
}

func (c *indexExtraction) lookup(r providerFileResult) (declarationFrames, bool) {
	if !r.parsed || r.file == nil {
		return declarationFrames{}, false
	}
	h := sha256.New()
	writeCacheKeyString(h, "namespace", c.entry.relative)
	writeCacheKeyString(h, "path", r.path)
	writeCacheKeyString(h, "language", r.language)
	writeCacheKeyString(h, "source", r.source)
	key := cacheDigest(h.Sum(nil)).String()
	c.keys[r.path] = key
	path := rustWirePath(r.path)
	d, ok := c.previous[path]
	switch {
	case c.retry:
		c.misses[r.path] = "cached extraction rejected"
	case c.force:
		c.misses[r.path] = "forced rebuild"
	case c.unavailable != "":
		c.misses[r.path] = c.unavailable
	case !ok:
		c.misses[r.path] = "path absent from previous index"
	case d.Input != key:
		c.misses[r.path] = "content or language changed"
	case d.Excluded != "":
		c.misses[r.path] = d.Excluded
	case d.Language == "":
		c.misses[r.path] = "invalid cached extraction"
	default:
		c.next[path] = d
		c.size += len(d.Rows) + len(d.Facts) + len(d.Resolution)
		c.reused++
		return d, true
	}
	return declarationFrames{}, false
}

func (c *indexExtraction) exclude(path, reason string) {
	if key, ok := c.keys[path]; ok {
		c.next[rustWirePath(path)] = declarationFrames{Input: key, Excluded: reason}
	}
}

func (c *indexExtraction) capture(r providerFileResult, rows *bytes.Buffer) {
	if c.size+rows.Len() > maxExtractionBytes {
		c.exclude(r.path, "extraction cache size limit")
		return
	}
	key := c.keys[r.path]
	d := declarationFrames{Input: key, Language: r.language, Rows: rows.Bytes()}
	d.Digest = d.checksum(key)
	c.next[rustWirePath(r.path)] = d
	c.size += len(d.Rows)
}

// IndexResolutionStats counts files entering the per-file resolver. Global
// passes and the ordered reducer always run, including for reused files.
type IndexResolutionStats struct {
	FilesResolved      int  `json:"files_resolved"`
	ResolutionFallback bool `json:"resolution_fallback"`
}

func (c *indexExtraction) addResolution(path string, data []byte) {
	d, ok := c.next[path]
	if !ok || d.Excluded != "" {
		return
	}
	c.size -= len(d.Resolution)
	// Null means the companion exhausted its capture budget. Retaining
	// just the declarations would trigger a full fallback on every run.
	if bytes.Equal(data, []byte("null")) || len(data)+c.size > maxExtractionBytes {
		c.size -= len(d.Rows) + len(d.Facts)
		c.next[path] = declarationFrames{Input: d.Input, Excluded: "resolution cache size limit"}
		return
	}
	d.Resolution = data
	c.size += len(data)
	d.Digest = d.checksum(d.Input)
	c.next[path] = d
}

func (c *indexExtraction) addFacts(path string, facts []byte) {
	d, ok := c.next[path]
	if !ok || d.Excluded != "" || c.size+len(facts) > maxExtractionBytes {
		return
	}
	d.Facts = facts
	d.Digest = d.checksum(d.Input)
	c.next[path] = d
	c.size += len(facts)
}

func (c *indexExtraction) publish(h SnapshotHeader) {
	if c == nil || c.next == nil || partialFailuresTruncated(h.PartialFailures) {
		return
	}
	// Reparse diagnostic-producing files to preserve ordering and scope.
	for _, f := range h.PartialFailures {
		c.exclude(f.FilePath, "previous diagnostic "+f.Code)
	}
	for _, w := range h.Warnings {
		c.exclude(w.FilePath, "previous warning "+w.Code)
	}
	_ = writeExtractionPack(c.entry, c.next)
}

func (opts ProviderSnapshotOptions) recordIndexMiss(r providerFileResult, engine string) {
	if opts.IndexMisses == nil || r.reused {
		return
	}
	reason := "extraction cache unavailable"
	switch {
	case !r.parsed:
		reason = "inventory only"
		if len(r.failures) > 0 {
			reason = r.failures[0].Code
		}
	case opts.ForceRebuild:
		reason = "forced rebuild"
	case engine == "":
		reason = "rollback engine"
	case opts.indexSpool.active():
		reason = "memory-bounded build"
	case opts.extraction != nil && opts.extraction.misses[r.path] != "":
		reason = opts.extraction.misses[r.path]
	}
	*opts.IndexMisses = append(*opts.IndexMisses, IndexMiss{Path: r.path, Reason: reason})
}
