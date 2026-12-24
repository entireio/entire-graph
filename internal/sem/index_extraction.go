package sem

import (
	"bytes"
	"compress/gzip"
	"context"
	"crypto/sha256"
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
	Input    string
	Excluded string
	Language string
	Rows     []byte
	Facts    []byte
	Digest   string
}

const extractionVersion = "v1-" + IdentityRevision
const maxExtractionBytes = 64 << 20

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
	entry.relative = strings.TrimSuffix(entry.relative, ".json.gz") + ".pack.gz"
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
	z, err := gzip.NewReader(f)
	if err != nil {
		return
	}
	defer z.Close()
	limited := &io.LimitedReader{R: z, N: 2 * maxExtractionBytes}
	if decodeCacheValue(limited, &c.previous) != nil || limited.N == 0 {
		c.previous = nil
	} else {
		c.unavailable = ""
	}
}

func (d declarationFrames) checksum(key string) string {
	h := sha256.New()
	writeCacheKeyString(h, "input", key)
	writeCacheKeyString(h, "language", d.Language)
	writeCacheKeyString(h, "facts", string(d.Facts))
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
	case d.Language == "" || d.checksum(key) != d.Digest:
		c.misses[r.path] = "invalid cached extraction"
	default:
		c.next[path] = d
		c.size += len(d.Rows) + len(d.Facts)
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
	_ = c.entry.write("extraction", c.next)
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
