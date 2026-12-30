package sem

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/binary"
	"encoding/json"
	"io"
	"strings"

	"github.com/entireio/entire-graph/internal/identity"
)

// IndexMiss explains why an indexed path did not reuse a prior extraction.
type IndexMiss struct {
	Path   string `json:"path"`
	Reason string `json:"reason"`
}

// Pack the companion's input frames together to avoid an open and a rename
// per source file. Each frame set is independently addressed by the exact
// input bytes, including the path (symbol identities are path dependent).
// The outer namespace includes the engine term (writeCacheEngine), all parser
// options and the core identity revision, but deliberately no provider version
// and no language revision: each file's key carries its own revision.
// Concurrent publishers only affect hit rate.
type indexExtraction struct {
	fragments  resolutionSpool
	partial    *partialIndex
	resolution *IndexResolutionStats
	entry      cacheEntry
	// The routed protocol requires complete file facts for both relation
	// profiles. The empty profile denotes the production protocol.
	routedProfile  Profile
	spoolLimit     int
	force          bool
	retry          bool
	previous, next map[string]declarationFrames
	keys           map[string]string
	misses         map[string]string
	unavailable    string
	reused         int
	size           int
	// The companion's verdict for each .m file; part of that file's key.
	mVerdicts map[string]mVerdict
}

type declarationFrames struct {
	Input    string
	Excluded string
	Language string
	// Revision is the identity revision term of Language when the frames
	// were captured (its own revision and those of the languages its
	// extractor embeds), empty for a language the core revision alone covers. The
	// input key carries the revision of the language the host routed the
	// file to; this also covers a file the companion reads as another one.
	Revision   string
	Rows       []byte
	Facts      []byte
	Resolution []byte
	span       *resolutionSpan
	Digest     string
}

// extractionVersion names the pack directory after the core identity
// revision. A language revision keys each file's frames instead (see lookup),
// so bumping one language keeps the cached frames of every other.
// v3 adds that key and records each frame's language revision.
func extractionVersion() string { return "v3-" + identity.Core() }

// Freeze the original extraction key prefix so search-only format changes
// keep existing frames. extractionVersion governs changes to the frames.
const extractionNamespacePrefix = "search-snapshot-v60-"

// Keep in step with Plan::apply in rust/graph-core/src/incremental.rs.
// The companion bounds capture memory and the host caps serialized payloads.
const maxExtractionBytes = 192 << 20

func newIndexExtraction(ctx context.Context, dir, repo, key string, opts ProviderSnapshotOptions) *indexExtraction {
	// No provider version either: the frames are the engine's output, which
	// the engine term and the revisions identify (see writeCacheEngine), so a
	// release upgrade keeps the frames of every language whose revision held.
	namespace, err := searchSnapshotKeyForVersions(extractionNamespacePrefix+identity.Core(), SchemaVersion, repo, key, "", "", opts, ctx)
	if err != nil {
		return nil
	}
	h := sha256.New()
	writeCacheKeyString(h, "variant", namespace)
	writeCacheKeyString(h, "repository", key)
	entry, err := newCacheEntry(dir, "extraction", extractionVersion(), cacheDigest(h.Sum(nil)).String())
	if err != nil {
		return nil
	}
	// Complete snapshot discovery reserves the .json.gz suffix.
	entry.relative = strings.TrimSuffix(entry.relative, ".json.gz") + ".pack"
	c := &indexExtraction{entry: entry, force: opts.ForceRebuild}
	if nextRequested() {
		c.routedProfile = resolveProfile(opts.Profile).name
	}
	return c
}

// Spilled indexes have less headroom than ordinary builds. Reserve space
// for the two maps, variable-size inputs, the previous pack and the
// companion's copies. A very tight budget still takes the streaming path.
func (c *indexExtraction) boundForSpool(files int, growth int64) bool {
	if c.routedProfile == "" || growth < 16<<20 || int64(files) > growth/(8<<10) {
		return false
	}
	c.spoolLimit = int(min(growth/16, 32<<20))
	// The resumable journal has its own full-size read and write buffers.
	// Spooling can use the complete pack alone without retaining both.
	c.partial = nil
	return true
}

func (c *indexExtraction) limit() int {
	if c.spoolLimit > 0 {
		return c.spoolLimit
	}
	return maxExtractionBytes
}

func (c *indexExtraction) start() {
	noteCacheVersionRead(c.entry.root, "extraction", extractionVersion())
	c.next = make(map[string]declarationFrames)
	c.keys = make(map[string]string)
	c.misses = make(map[string]string)
	c.unavailable = "no compatible extraction cache"
	if c.force || c.retry {
		return
	}
	if c.partial != nil {
		defer c.resume()
	}
	f, err := c.entry.open()
	if err != nil {
		return
	}
	c.unavailable = "unreadable extraction cache"
	info, err := f.Stat()
	if err != nil || info.Size() <= 0 || info.Size() > 2*int64(c.limit()) {
		_ = f.Close()
		return
	}
	if c.routedProfile == ProfileFull {
		c.previous = c.fragments.readPrevious(f, info.Size())
		if c.previous == nil {
			_ = f.Close()
		}
	} else {
		defer f.Close()
		data := make([]byte, info.Size())
		if _, err = io.ReadFull(f, data); err != nil {
			return
		}
		c.previous = readExtractionPack(data)
	}
	if c.previous != nil {
		c.unavailable = ""
	}
}

// The payloads are already wire frames. A single bounded read and slices
// into that buffer avoid a base64 round trip for every unchanged relation.
// A truncated field rejects the pack; each frame is verified before reuse.
func readExtractionPack(data []byte) map[string]declarationFrames {
	frames, used := readExtractionPrefix(data)
	if used != len(data) {
		return nil
	}
	return frames
}

// Only the in-progress journal may have a torn final frame. Complete
// extraction packs still require every byte to validate.
func readExtractionPrefix(data []byte) (map[string]declarationFrames, int) {
	total, used := len(data), 0
	result := make(map[string]declarationFrames)
	for len(data) > 0 {
		var fields [9][]byte
		for i := range fields {
			n, k := binary.Uvarint(data)
			if k <= 0 || n > uint64(len(data)-k) {
				return result, used
			}
			data = data[k:]
			fields[i], data = data[:n:n], data[n:]
		}
		path, frame, ok := checkedExtractionFrame(fields)
		if !ok {
			return result, used
		}
		result[path] = frame
		used = total - len(data)
	}
	return result, used
}

func checkedExtractionFrame(fields [9][]byte) (string, declarationFrames, bool) {
	path := string(fields[0])
	if path == "" || len(fields[1]) != 64 {
		return "", declarationFrames{}, false
	}
	frame := declarationFrames{Input: string(fields[1]), Excluded: string(fields[2]), Language: string(fields[3]), Digest: string(fields[4]), Rows: fields[5], Facts: fields[6], Resolution: fields[7], Revision: string(fields[8])}
	// Validate before offering any dependency reuse. A damaged entry
	// means the previous inventory is incomplete, even for a deleted file.
	if frame.Excluded == "" && frame.checksum(frame.Input) != frame.Digest {
		return "", declarationFrames{}, false
	}
	return path, frame, true
}

func (c *indexExtraction) writePack(files map[string]declarationFrames) error {
	_, err := c.entry.writeEncoded("extraction", false, func(w io.Writer) error {
		// Close the old handle before replacing its name, including on Windows.
		defer c.fragments.close()
		for path, d := range files {
			if err := c.fragments.load(&d); err != nil {
				return err
			}
			if err := writeExtractionFrame(w, path, d); err != nil {
				return err
			}
		}
		return nil
	})
	return err
}

func writeExtractionFrame(w io.Writer, path string, d declarationFrames) error {
	var buf [binary.MaxVarintLen64]byte
	for _, field := range [][]byte{[]byte(path), []byte(d.Input), []byte(d.Excluded), []byte(d.Language), []byte(d.Digest), d.Rows, d.Facts, d.Resolution, []byte(d.Revision)} {
		n := binary.PutUvarint(buf[:], uint64(len(field)))
		if _, err := w.Write(buf[:n]); err != nil {
			return err
		}
		if _, err := w.Write(field); err != nil {
			return err
		}
	}
	return nil
}

func (d declarationFrames) checksum(key string) string {
	h := sha256.New()
	writeCacheKeyString(h, "input", key)
	writeCacheKeyString(h, "language", d.Language)
	writeCacheKeyString(h, "language-revision", d.Revision)
	writeCacheKeyField(h, "facts", d.Facts)
	writeCacheKeyField(h, "resolution", d.Resolution)
	h.Write(d.Rows)
	return cacheDigest(h.Sum(nil)).String()
}

// Routed relation passes need a complete source projection, even for files
// with no symbols. A full index may also carry an optional resolution
// fragment. The companion validates dependencies against the new inventory.
func (c *indexExtraction) acceptsFrames(d declarationFrames) bool {
	switch c.routedProfile {
	case "":
		return true
	case ProfileSyntaxOnly:
		return len(d.Facts) == 0 && len(d.Resolution) == 0
	default:
		return len(d.Facts) > 0 && d.Facts[0] == '{' && (c.routedProfile == ProfileFull || len(d.Resolution) == 0)
	}
}

// Resolution travels as one size-delimited JSON object followed by a newline.
// Keep an unusable fragment out of the stream without discarding local facts.
func validRoutedResolution(data []byte) bool {
	return len(data) > 0 && data[0] == '{' && !bytes.ContainsAny(data, "\r\n") && json.Valid(data)
}

func (c *indexExtraction) lookup(r providerFileResult) (declarationFrames, bool) {
	if !r.parsed || r.file == nil {
		return declarationFrames{}, false
	}
	revision := fileIdentityRevision(r.language)
	key := c.inputKey(r, revision)
	c.keys[r.path] = key
	path := rustWirePath(r.path)
	d, ok := c.previous[path]
	localSize := len(d.Rows) + len(d.Facts)
	switch {
	case c.retry:
		c.misses[r.path] = "cached extraction rejected"
	case c.force:
		c.misses[r.path] = "forced rebuild"
	case c.unavailable != "":
		c.misses[r.path] = c.unavailable
	case !ok:
		c.misses[r.path] = "path absent from previous index"
	case d.Input != key && d.Revision != revision && d.Input == c.inputKey(r, d.Revision):
		c.misses[r.path] = "language identity revision changed"
	case d.Input != key:
		c.misses[r.path] = "content or language changed"
	case d.Revision != fileIdentityRevision(d.Language):
		// The companion read this file as another language, whose
		// revision changed since.
		c.misses[r.path] = "language identity revision changed"
	case d.Excluded != "":
		c.misses[r.path] = d.Excluded
	case c.size+localSize > c.limit() ||
		c.routedProfile != ProfileFull && c.size+localSize+len(d.Resolution) > c.limit():
		c.misses[r.path] = "extraction cache size limit"
	case !c.acceptsFrames(d):
		c.misses[r.path] = "incomplete or incompatible family extraction"
	case d.Language == "":
		c.misses[r.path] = "invalid cached extraction"
	default:
		// Only read a fragment after the declaration hit is certain.
		// A bad or over-budget resolution cannot invalidate the local facts.
		if c.routedProfile == ProfileFull && d.resolutionSize() != 0 &&
			(c.size+localSize+d.resolutionSize() > c.limit() ||
				c.fragments.load(&d) != nil || !validRoutedResolution(d.Resolution)) {
			d.Resolution, d.span = nil, nil
			d.Digest = d.checksum(d.Input)
		}
		stored := d
		if stored.span != nil {
			stored.Resolution = nil
		}
		c.next[path] = stored
		c.size += localSize + len(d.Resolution)
		c.reused++
		return d, true
	}
	return declarationFrames{}, false
}

// inputKey addresses one file's frames: the pack namespace (which carries
// the core revision), the path, the routed language and its identity
// revision, and the source bytes.
func (c *indexExtraction) inputKey(r providerFileResult, revision string) string {
	h := sha256.New()
	writeCacheKeyString(h, "namespace", c.entry.relative)
	writeCacheKeyString(h, "path", r.path)
	writeCacheKeyString(h, "language", r.language)
	writeCacheKeyString(h, "language-revision", revision)
	writeCacheKeyString(h, "source", r.source)
	// A .m file's language follows its repository or folder: the verdict
	// and the tier that decided it are part of its key. No other file's key
	// changes.
	if v, ok := c.mVerdicts[r.path]; ok {
		writeCacheKeyString(h, "m-verdict", v.Language+"/"+v.Tier)
	}
	return cacheDigest(h.Sum(nil)).String()
}

func (c *indexExtraction) exclude(path, reason string) {
	if key, ok := c.keys[path]; ok {
		c.next[rustWirePath(path)] = declarationFrames{Input: key, Excluded: reason}
	}
}

func (c *indexExtraction) capture(r providerFileResult, rows *bytes.Buffer) {
	limit := c.limit()
	// Facts and resolution arrive after declarations. Leave room for
	// complete entries when declarations alone could fill the small pack.
	if c.spoolLimit > 0 && c.routedProfile != ProfileSyntaxOnly {
		limit /= 2
	}
	if c.size+rows.Len() > limit {
		c.exclude(r.path, "extraction cache size limit")
		return
	}
	key := c.keys[r.path]
	d := declarationFrames{Input: key, Language: r.language, Revision: fileIdentityRevision(r.language), Rows: rows.Bytes()}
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
	c.size -= d.resolutionSize()
	d.span = nil
	// A validated hit sends no update. Explicit null revokes a stale fragment.
	// Routed indexes can always resolve the file again from its local facts.
	if c.routedProfile == ProfileFull {
		if len(data)+c.size > c.limit() || !validRoutedResolution(data) {
			data = nil
		}
	} else if bytes.Equal(data, []byte("null")) || len(data)+c.size > c.limit() {
		// The production protocol needs complete frames to avoid repeated
		// full fallbacks when the companion exhausts its capture budget.
		c.size -= len(d.Rows) + len(d.Facts)
		c.next[path] = declarationFrames{Input: d.Input, Excluded: "resolution cache size limit"}
		return
	}
	if c.routedProfile == ProfileFull && len(data) > 0 {
		d.span = c.fragments.append(c.entry, c.limit(), data)
		if d.span == nil {
			data = nil
		}
	}
	d.Resolution = data
	c.size += len(data)
	d.Digest = d.checksum(d.Input)
	if d.span != nil {
		d.Resolution = nil
	}
	c.next[path] = d
}

func (c *indexExtraction) addFacts(path string, facts []byte) {
	d, ok := c.next[path]
	if !ok || d.Excluded != "" {
		return
	}
	size := c.size - len(d.Facts) + len(facts)
	if size > c.limit() {
		if c.routedProfile != "" {
			c.size -= len(d.Rows) + len(d.Facts) + d.resolutionSize()
			c.next[path] = declarationFrames{Input: d.Input, Excluded: "extraction cache size limit"}
		}
		return
	}
	if c.fragments.load(&d) != nil {
		size -= d.resolutionSize()
		d.span = nil
	}
	d.Facts = facts
	d.Digest = d.checksum(d.Input)
	if d.span != nil {
		d.Resolution = nil
	}
	c.next[path] = d
	c.size = size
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
	_ = c.writePack(c.next)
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
	case opts.indexSpool.active() && (opts.extraction == nil || opts.extraction.spoolLimit == 0):
		reason = "memory-bounded build"
	case opts.extraction != nil && opts.extraction.misses[r.path] != "":
		reason = opts.extraction.misses[r.path]
	}
	*opts.IndexMisses = append(*opts.IndexMisses, IndexMiss{Path: r.path, Reason: reason})
}
