package sem

import (
	"context"
	"crypto/sha1"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"maps"
	"reflect"
	"slices"
	"strings"
)

// OverlayStats is execution telemetry, never part of a graph record.
// Reuse stops at entity extraction. The complete selected corpus enters
// resolution again (including any language-specific scope scans).
type OverlayStats struct {
	FilesReparsed   int `json:"files_reparsed"`
	FilesReused     int `json:"files_reused"`
	ResolutionFiles int `json:"resolution_files"`
}

var errInvalidOverlay = errors.New("worktree inputs cannot reuse committed parse results")

// Only file-local parser products are independent of other files. All
// relations, even those with two unchanged endpoints, depend conservatively
// on the entire selected source set, history and resolver inputs. Never use
// capped evidence to reconstruct a producer. Replay all producers through
// the normal ordered, spillable reducers instead.
type bodyOverlay struct {
	// Search records alone cannot reconstruct private import sites,
	// receiver facts or lexical scopes. Read the matching index pack
	// for unchanged files, without publishing a worktree generation.
	frames          *indexExtraction
	diagnosticReads int
	// The companion's verdict for each .m file of this run, and of the head
	// tree the cached records were read from.
	mVerdicts     map[string]mVerdict
	headMVerdicts map[string]mVerdict
	proof         *verifiedWorktree
	engine        string
	head          sourceContext
	files         map[string]FileRecord
	symbols       map[string][]SymbolRecord
	failures      map[string][]PartialFailure
	warnings      map[string][]ProviderWarning
	before, after map[string]string
	stats         OverlayStats
}

func (p *verifiedWorktree) buildOverlay(ctx context.Context, repo, version, cacheDir string, opts ProviderSnapshotOptions) (ProviderSnapshot, bool) {
	if opts.ForceRebuild || len(p.edited) == 0 {
		return ProviderSnapshot{}, false
	}
	base := p.options
	base.Profile = resolveProfile(opts.Profile).name
	base.OnlyFiles = nil
	engine, err := verifiedCorePath(ctx)
	if err != nil {
		return ProviderSnapshot{}, false
	}
	abs := base.cachePolicy.absRepo
	key := repoKey(ctx, abs)
	digest, err := searchSnapshotKey(abs, key, version, p.tree, base, ctx)
	if err != nil {
		return ProviderSnapshot{}, false
	}
	entry, err := newCacheEntry(cacheDir, "search", searchSnapshotCacheVersion(), digest)
	if err != nil {
		return ProviderSnapshot{}, false
	}
	// Use a complete entry, never a focused or already-filtered projection.
	// Do not rebind a checkout-local namespace or publish on a miss.
	cache, err := readSearchSnapshotPreferringStore(entry, key, ctx)
	if err != nil || !cache.ParseMetadata || cache.DerivedFrom != "" || !validCachedSearchSnapshot(cache, key, version, p.tree, base) {
		return ProviderSnapshot{}, false
	}
	full := cache.Snapshot
	h := full.Header
	if h.IdentityRevision != IdentityRevision() || len(full.Files) != h.Stats.Files || len(full.Symbols) != h.Stats.Symbols || partialFailuresTruncated(h.PartialFailures) {
		return ProviderSnapshot{}, false
	}
	if h.RepoRoot != abs && cache.RepoScope != cacheCheckoutScope(abs, ctx) {
		return ProviderSnapshot{}, false
	}
	var frames *indexExtraction
	if base.Profile != ProfileSyntaxOnly {
		frames = newIndexExtraction(ctx, cacheDir, abs, key, base)
		if frames == nil {
			return ProviderSnapshot{}, false
		}
		frames.start()
		defer frames.fragments.close()
	}
	base.OnlyFiles = opts.OnlyFiles
	head, err := prepareSource(ctx, abs, base)
	if err != nil {
		return ProviderSnapshot{}, false
	}
	if head.close != nil {
		defer head.close()
	}
	if head.commit != p.commit || head.tree != p.tree || head.key != key {
		return ProviderSnapshot{}, false
	}

	o := bodyOverlay{
		proof: p, engine: engine, head: head, frames: frames,
		files: map[string]FileRecord{}, symbols: map[string][]SymbolRecord{},
		failures: map[string][]PartialFailure{}, warnings: map[string][]ProviderWarning{},
		before: map[string]string{}, after: map[string]string{},
	}
	for _, f := range full.Files {
		o.files[f.Path] = f
	}
	for _, s := range full.Symbols {
		// A selective build can have a different registration census.
		if len(opts.OnlyFiles) > 0 && len(s.Aliases) > 0 {
			return ProviderSnapshot{}, false
		}
		o.symbols[s.FilePath] = append(o.symbols[s.FilePath], s)
	}
	for _, f := range h.PartialFailures {
		if _, changed := p.edited[f.FilePath]; changed {
			continue
		}
		switch f.Code {
		case "E_MINIFIED", "E_FILE_TOO_LARGE": // reclassified from bytes
		case "E_PARSE_ERROR", "E_TEMPLATE", "E_UNSUPPORTED_LANGUAGE":
			// A Vue script may lack a parser yet still have an inventory
			// record. Reuse its diagnostic if phase one reuses the record.
			o.failures[f.FilePath] = append(o.failures[f.FilePath], f)
		default:
			return ProviderSnapshot{}, false // phase or completeness uncertain
		}
	}
	for _, w := range h.Warnings {
		if w.Code == GoGrammarGapCode {
			o.warnings[w.FilePath] = append(o.warnings[w.FilePath], w)
		}
	}
	opts.overlay = &o
	snapshot, err := BuildProviderSnapshotWithOptions(ctx, repo, version, opts)
	if err != nil {
		return ProviderSnapshot{}, false
	}
	// Recheck policy, inventory and raw input identities after the build,
	// including any concurrent changes during lexical preselection.
	now := compareWorktree(ctx, repo, opts)
	if now == nil || now.commit != p.commit || now.tree != p.tree || !maps.Equal(now.edited, p.edited) || !reflect.DeepEqual(now.options.cachePolicy, p.options.cachePolicy) {
		return ProviderSnapshot{}, false
	}
	o.stats.ResolutionFiles = len(snapshot.Files)
	stats := o.stats // Keep the request and its source readers out of the result.
	snapshot.Overlay = &stats
	return snapshot, true
}

func (o *bodyOverlay) bind(sc *sourceContext, engine string) bool {
	if engine != o.engine || sc.key != o.head.key || sc.tree != o.head.tree || sc.commit != o.head.commit || !slices.Equal(sc.paths, o.head.paths) {
		return false
	}
	for _, path := range sc.paths {
		id, edited := o.proof.edited[path]
		if !edited {
			continue
		}
		old, ok := o.head.read(path)
		if !ok || contentHash([]byte(old)) != o.files[path].Blob {
			return false
		}
		next, ok := sc.read(path)
		if !ok || len(next) > maxVerificationInputBytes {
			return false
		}
		h := sha1.New()
		if len(id) == sha256.Size*2 {
			h = sha256.New()
		}
		fmt.Fprintf(h, "blob %d\x00%s", len(next), next)
		if hex.EncodeToString(h.Sum(nil)) != id || !slices.Equal(importsFor(path, old), importsFor(path, next)) ||
			!reflect.DeepEqual(importedNamesFor(path, old), importedNamesFor(path, next)) {
			return false
		}
		o.before[path], o.after[path] = old, next
	}
	if len(o.after) != len(o.proof.edited) {
		return false
	}
	// Pin every resolver read, not just phase one. The resolver sees the
	// verified new bytes or the committed reader, never a mixed second read.
	sc.read = func(path string) (string, bool) {
		if src, ok := o.after[path]; ok {
			return src, true
		}
		return o.head.read(path)
	}
	sc.readPrefix = o.head.readPrefix
	sc.oversize = o.head.oversize
	sc.overlay = o
	return true
}

func (o *bodyOverlay) aliasCounts(aliases map[string][]string) map[string]int {
	if len(aliases) == 0 {
		return nil
	}
	counts := map[string]int{}
	for _, path := range o.head.paths {
		for _, s := range o.symbols[path] {
			if len(aliases[s.Name]) > 0 && registrationBindableKind(s.Kind) {
				counts[s.Name]++
			}
		}
	}
	return counts
}

func (o *bodyOverlay) reuse(r *providerFileResult, file FileRecord, content string) bool {
	// The cache cannot restore private component and store declarations.
	// Never send these records to the resolver. An unchanged file that
	// needs parsing makes accept reject the overlay and rebuild the snapshot.
	if (file.Language == "Vue" || file.Language == "JavaScript" || file.Language == "TypeScript") && mayHaveVueDeclarations(r.path, content) {
		return false
	}
	if _, edited := o.after[r.path]; edited {
		return false
	}
	cached, ok := o.files[r.path]
	if !ok || cached.Blob != file.Blob || cached.ID != file.ID {
		return false
	}
	// An unchanged .m file is read in the same language under the same
	// verdict, whatever the tier and whatever the guard made of it; under
	// another verdict, or without both, it is read again.
	if isMPath(r.path) {
		now, ok := o.mVerdicts[r.path]
		if head, okHead := o.headMVerdicts[r.path]; !ok || !okHead || now != head {
			return false
		}
	}
	// Index packs deliberately omit files with diagnostics. Their public
	// symbols cannot substitute for binding facts in either relation profile.
	if o.recheck(r.path) {
		return false
	}
	r.file, r.language, r.parsed, r.reused = &cached, cached.Language, true, true
	r.symbols = slices.Clone(o.symbols[r.path])
	r.failures, r.warnings = o.failures[r.path], o.warnings[r.path]
	return true
}

func (o *bodyOverlay) recheck(path string) bool {
	return o.frames != nil && (len(o.failures[path]) != 0 || len(o.warnings[path]) != 0)
}

func (o *bodyOverlay) accept(r providerFileResult) bool {
	if r.reused {
		o.stats.FilesReused++
		return true
	}
	next, edited := o.after[r.path]
	if !edited {
		if r.parsed && o.recheck(r.path) {
			o.stats.FilesReparsed++
			o.diagnosticReads++
			return true
		}
		for _, failure := range r.failures {
			if failure.Code == "E_FILE_READ" {
				return false
			}
		}
		return !r.parsed
	}
	if !r.parsed || r.language != o.files[r.path].Language {
		return false
	}
	o.stats.FilesReparsed++
	prior := o.symbols[r.path]
	if len(prior) != len(r.symbols) {
		return false
	}
	old := o.before[r.path]
	// Compare all declaration metadata except locations, aliases (the
	// registration reducer attaches these later) and body fingerprints.
	a, b := 0, 0
	for i, s := range r.symbols {
		prev := prior[i]
		if !reflect.DeepEqual(declaration(prev), declaration(s)) {
			return false
		}
		if !registrationBindableKind(s.Kind) || s.bodyless || s.sourceStartByte < b {
			continue
		}
		if prev.sourceStartByte < a || prev.sourceEndByte <= prev.sourceStartByte || s.sourceEndByte <= s.sourceStartByte || prev.sourceEndByte > len(old) || s.sourceEndByte > len(next) {
			return false
		}
		// This also guards module declarations, explicit exports, build tags,
		// re-exports and other text that has no standalone symbol.
		if strings.TrimSpace(old[a:prev.sourceStartByte]) != strings.TrimSpace(next[b:s.sourceStartByte]) {
			return false
		}
		a, b = prev.sourceEndByte, s.sourceEndByte
	}
	return a > 0 && strings.TrimSpace(old[a:]) == strings.TrimSpace(next[b:])
}

func declaration(s SymbolRecord) SymbolRecord {
	s.StartLine, s.EndLine, s.nameLine, s.declarationLine = 0, 0, 0, 0
	s.sourceStartByte, s.sourceEndByte = 0, 0
	s.BodyHash, s.Aliases = "", nil
	return s
}
