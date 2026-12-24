package sem

import (
	"bytes"
	"compress/gzip"
	"context"
	"crypto/sha256"
	"io"
	"strings"
)

// Pack the companion's input frames together to avoid an open and a rename
// per source file. Each frame set is independently addressed by the exact
// input bytes, including the path (symbol identities are path dependent).
// The outer namespace includes the engine digest and all parser options,
// but deliberately no revision. Concurrent publishers only affect hit rate.
type indexExtraction struct {
	entry          cacheEntry
	force          bool
	previous, next map[string]declarationFrames
	keys           map[string]string
	reused         int
	size           int
}

type declarationFrames struct {
	Language string
	Rows     []byte
	Facts    []byte
	Digest   string
}

const maxExtractionBytes = 64 << 20

func newIndexExtraction(ctx context.Context, dir, repo, key, version string, opts ProviderSnapshotOptions) *indexExtraction {
	namespace, err := searchSnapshotKey(repo, key, version, "", opts, ctx)
	if err != nil {
		return nil
	}
	h := sha256.New()
	writeCacheKeyString(h, "variant", namespace)
	writeCacheKeyString(h, "repository", key)
	entry, err := newCacheEntry(dir, "extraction", "v1", cacheDigest(h.Sum(nil)).String())
	if err != nil {
		return nil
	}
	// Complete snapshot discovery reserves the .json.gz suffix.
	entry.relative = strings.TrimSuffix(entry.relative, ".json.gz") + ".pack.gz"
	return &indexExtraction{entry: entry, force: opts.ForceRebuild}
}

func (c *indexExtraction) start() {
	c.next = make(map[string]declarationFrames)
	c.keys = make(map[string]string)
	if c.force {
		return
	}
	f, err := c.entry.open()
	if err != nil {
		return
	}
	defer f.Close()
	z, err := gzip.NewReader(f)
	if err != nil {
		return
	}
	defer z.Close()
	limited := &io.LimitedReader{R: z, N: 2 * maxExtractionBytes}
	if decodeCacheValue(limited, &c.previous) != nil || limited.N == 0 {
		c.previous = nil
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
	writeCacheKeyString(h, "path", r.path)
	writeCacheKeyString(h, "language", r.language)
	writeCacheKeyString(h, "source", r.source)
	key := cacheDigest(h.Sum(nil)).String()
	if (r.language == "Vue" || r.language == "JavaScript" || r.language == "TypeScript") && mayHaveVueDeclarations(r.path, r.source) {
		return declarationFrames{}, false
	}
	c.keys[r.path] = key
	d, ok := c.previous[key]
	if !ok || d.Language == "" || d.checksum(key) != d.Digest {
		return declarationFrames{}, false
	}
	c.next[key] = d
	c.size += len(d.Rows) + len(d.Facts)
	c.reused++
	return d, true
}

func (c *indexExtraction) capture(r providerFileResult, rows *bytes.Buffer) {
	key, ok := c.keys[r.path]
	if !ok || r.reused || c.size+rows.Len() > maxExtractionBytes {
		return
	}
	d := declarationFrames{Language: r.language, Rows: rows.Bytes()}
	d.Digest = d.checksum(key)
	c.next[key] = d
	c.size += len(d.Rows) + len(d.Facts)
}

func (c *indexExtraction) addFacts(path string, facts []byte) {
	key := c.keys[path]
	d, ok := c.next[key]
	if !ok || c.size+len(facts) > maxExtractionBytes {
		return
	}
	d.Facts = facts
	d.Digest = d.checksum(key)
	c.next[key] = d
	c.size += len(facts)
}

func (c *indexExtraction) publish(h SnapshotHeader) {
	if c == nil || c.next == nil || partialFailuresTruncated(h.PartialFailures) {
		return
	}
	// Reparse diagnostic-producing files to preserve ordering and scope.
	for _, f := range h.PartialFailures {
		delete(c.next, c.keys[f.FilePath])
	}
	for _, w := range h.Warnings {
		delete(c.next, c.keys[w.FilePath])
	}
	_ = c.entry.write("extraction", c.next)
}
