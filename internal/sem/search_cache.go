package sem

import (
	"compress/gzip"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"sort"
	"strings"
	"time"

	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/identity"
)

// searchSnapshotCacheVersion names the on-disk cache directory and is hashed
// into every entry key, so bumping it moves new entries to a fresh directory
// and any prior-version directory can simply be deleted wholesale — cleanup is
// "remove old version dirs" instead of per-entry reachability analysis.
// v12 retires every entry produced before the final immutable-policy,
// unconditional-worktree-bypass transaction checks, and shared nested-ignore
// resource policy were complete; v13 retires entries whose DATA_FLOWS records
// carry a single evidence entry per edge rather than every flow; v14 retires
// entries written before truncated records counted what they dropped; v15
// retires the flat selective entries written before a derived snapshot was
// nested beneath the complete entry it came from, which would otherwise sit
// unreachable inside a live version directory and defeat that cleanup rule.
// v16 retires the diagnostic-count status in favor of source-file health.
// v17 retired entries written before symbols carried the parser's name line, which renderers
// anchor on; an older entry would silently send every symbol back to the text heuristic. v18
// retires v17 entries, whose name lines came from a producer that could record a wrong POSITIVE
// line (a return-type tag, a typedef alias's neighbour, a qualifier spelled like its member):
// nothing else in the key binds the producer's code — the provider version is "dev" for every
// local build — so only the namespace can keep those lines from being served as authoritative.
// Bump it again whenever the name-line producer's rules change.
// v19 retires route edges from the old sixteen-round parameter-taint cutoff.
// v20 retires warning text that incorrectly described every command family as worktree-default.
// v21 retires malformed-route literal guesses and undisclosed signature-budget loss.
// v22 retires checkout-path keys and keys the checkout-relative scope, so shared
// entries cannot cross repository subdirectories or replay older route producers.
// v23 retires routes omitted by closure-local writes and address escapes.
// v24 retires bare routes from wrapped mounts and unbounded route masks.
// v25 retires entries before unresolved route placement and Go 1.22 method patterns.
// v26 retires entries carrying DATA_FLOWS edges matched by another language's
// expression patterns; language-routed flow extraction no longer produces them.
// v27 retires entries carrying kind=tool symbols fabricated from body text (a
// duplicate definition of the handler's name); tool boundaries now come from
// identifiers only.
// v28 follows v27 and retires entries written before a failed
// co-change history read was disclosed. The query path never serves such an entry
// (its history refresh fails, which is a miss), but `graph store` and `graph
// context` read the persisted entry and its sqlite sidecar without building, so a
// pre-disclosure entry would hand them a header without
// W_COCHANGE_HISTORY_UNAVAILABLE. The sidecar sits beside the entry under this
// version's directory, so the bump orphans stale stores as well.
// v29 retires body-laden Julia signatures and module DATA_FLOWS edges.
// v30 retires headers that report valid Go the bundled grammar cannot fully
// parse as an E_PARSE_ERROR partial failure instead of a W_GO_GRAMMAR_GAP warning.
// v31 retires entries built from an ignore file whose first bytes are a UTF-8
// byte-order mark. That mark used to stay attached to the first pattern, which
// then matched nothing, so such an entry holds files the repository asked to
// exclude. The ignore file's own bytes are in the key and they have not
// changed -- only what they mean has -- so nothing else would stop this build
// serving one.
// v32 retires DATA_FLOWS edges with evidence from only the first producer.
// v33 and v35–v47 are skipped here to avoid reusing cache keys from
// parallel development branches with different parser changes.
// v34 retires Kotlin separator errors and missing Python calls and Go value references.
// v48 retires incomplete TypeScript import and call targets.
// v49 retires entries predating Go method-set and receiver resolution.
// v50 retains JS lexical blocks for selective derivation and resolves default re-exports.
// v51 includes JSX and TSX component render calls.
// v52 retires incomplete Vue script ownership, symbols and calls.
// v53 retires incomplete Vue store declarations and member targets.
// v54 adds Vue template calls and events.
// v55 retires snapshots with missing or incorrect Jest and Vitest TESTS edges.
// v56 retires false calls to shadowed JavaScript and TypeScript imports.
// v57 includes corrected Go dispatch paths and the TESTS feature in the header.
// v58 retires snapshots missing TESTS edges from Rust #[cfg(test)] modules,
// marks every function in such a module as a test or test support, and limits
// an inner #![cfg(test)] in an inline module to that module.
// v59 retires snapshots listed before submodules, symlinks and the built-in
// directory rule were reported, and before a rule could re-include that directory.
// v60 keys every entry by the revisions of the languages in its tree and
// names the directory after the core identity revision, which replaced the
// one global identity revision.
// v62 adds provider stream order and a lexical index of masked text and
// its substring filters to complete search entries. The per-file extraction
// frames keep their existing format and namespace.
func searchSnapshotCacheVersion() string { return "search-snapshot-v62-" + identity.Core() }

type cachedSymbolByteRange struct {
	Start int `json:"start"`
	End   int `json:"end"`
}

type cachedCPPSymbol struct {
	Linkage    bool     `json:"linkage"`
	Owners     []string `json:"owners"`
	Definition string   `json:"definition"`
}

type cachedSearchSnapshot struct {
	encodeContext context.Context // Only set during explicit, verified publication.
	publication   *storePublication
	// Preserve outgoing ownership across a complete snapshot replacement.
	priorCounts *searchSnapshotCounts
	// Older entries without parser provenance remain usable for clean hits.
	ParseMetadata   bool                       `json:"parse_metadata,omitempty"`
	CPP             map[string]cachedCPPSymbol `json:"cpp,omitempty"`
	indexSpool      *indexSpool
	CacheVersion    string  `json:"cache_version"`
	ProviderVersion string  `json:"provider_version"`
	Commit          string  `json:"commit"`
	Tree            string  `json:"tree"`
	Profile         Profile `json:"profile"`
	MaxParseBytes   int     `json:"max_parse_bytes"`
	// Worktree is retained for decoding and validating older in-memory fixtures.
	// Persistent worktree caching is disabled because Git listing inputs and
	// working-tree contents cannot be pinned to one atomic cache transaction.
	Worktree bool             `json:"worktree,omitempty"`
	Snapshot ProviderSnapshot `json:"snapshot"`
	// For each sorted relation, its original position in the provider stream.
	// Files, symbols and externals are already in provider order.
	StreamOrder []int `json:"stream_order,omitempty"`
	// FileRecord.Lines, SymbolRecord.Local, and exact symbol byte ranges are
	// intentionally absent from the public wire format, but relation resolution
	// consumes them. Preserve those internal fields so a complete preindex can
	// derive an exact selective view without reparsing source files.
	FileLines map[string]int `json:"file_lines,omitempty"`
	// ByteOrderMarkedFiles are the IDs of files recorded as starting with a
	// byte-order mark (FileRecord.ByteOrderMarked); ByteOrderMarksRecorded
	// says the list is complete, so a warm query need not scan for them.
	ByteOrderMarkedFiles   []string `json:"byte_order_marked_files,omitempty"`
	ByteOrderMarksRecorded bool     `json:"byte_order_marks_recorded,omitempty"`
	// GeneratedFiles lists the IDs of files whose opening comments carry a
	// code generator's notice (FileRecord.Generated).
	GeneratedFiles   []string                         `json:"generated_files,omitempty"`
	LocalSymbolIDs   []string                         `json:"local_symbol_ids,omitempty"`
	SymbolByteRanges map[string]cachedSymbolByteRange `json:"symbol_byte_ranges,omitempty"`
	// A nested declaration may be visible in only part of its container.
	// Replaying a selective search needs the same lexical range as a cold scan.
	SymbolJSBlocks               map[string][2]uint32 `json:"symbol_js_blocks,omitempty"`
	SymbolJSObjectOwners         map[string]uint32    `json:"symbol_js_object_owners,omitempty"`
	SymbolParameterNames         map[string][]string  `json:"symbol_parameter_names,omitempty"`
	SymbolParameterNamesKnownIDs []string             `json:"symbol_parameter_names_known_ids,omitempty"`
	// Signature types travel with the same reasoning as parameter names: they
	// are AST metadata the type passes consume, so a cache hit must reproduce
	// them or a cached run would fall back to the signature-string split and
	// emit different type relations than a cold one.
	SymbolSignatureTypes map[string]cachedSignatureTypes `json:"symbol_signature_types,omitempty"`
	// BodylessSymbolIDs travels for the same reason as LocalSymbolIDs: call
	// resolution reads SymbolRecord.bodyless to tell a TypeScript overload set
	// apart from two genuinely ambiguous same-name definitions, and the selective
	// derivation reruns that resolution over cached symbols. Without it a cache
	// hit would downgrade an overloaded call that a cold run resolves exactly.
	BodylessSymbolIDs []string `json:"bodyless_symbol_ids,omitempty"`
	// TestMarkerSymbolIDs carries SymbolRecord.testMarker, so the companion
	// links a marked test reused from a cache as it links a parsed one.
	TestMarkerSymbolIDs []string `json:"test_marker_symbol_ids,omitempty"`
	// SymbolNameLines carries SymbolRecord.nameLine, the parser's line for each symbol's name
	// token, which search copies to SearchResult.SymbolNameLine. Without it a warm cache would
	// answer with the text heuristic where a cold run anchors on the parse tree.
	SymbolNameLines map[string]int `json:"symbol_name_lines,omitempty"`
	// SymbolDeclarationLines carries SymbolRecord.declarationLine, the declaration's own first
	// line for a symbol whose StartLine covers a Python decorator or a C++ template head. The type
	// card renders a declaration from that line; without it a warm cache would render the
	// decorator instead and drop an entry a cold run shows.
	SymbolDeclarationLines map[string]int `json:"symbol_declaration_lines,omitempty"`
	// DerivedFrom is the generation of the complete entry this selective view was
	// derived from, empty on a complete entry. Removing the derived directory
	// cannot stop a derivation that read the OUTGOING complete snapshot before
	// the rebuild published and then persisted after the removal: that artifact
	// carries the tree and options the key already agrees with, so nothing else
	// in this envelope separates it from a current one. Recording which INSTANCE
	// it came from does, and the generation is read before the complete snapshot
	// is, so such a writer necessarily stamps the generation being retired.
	DerivedFrom string `json:"derived_from,omitempty"`
	// RepoScope is the checkout-relative scope the snapshot was built for
	// (cacheCheckoutScope of Header.RepoRoot). The key already carries it; the
	// loader re-checks it before restamping Header.RepoRoot for another checkout,
	// so a root is only ever rewritten between two checkouts of the same scope.
	RepoScope string `json:"repo_scope,omitempty"`
}

type cachedSignatureTypes struct {
	Params  string `json:"params,omitempty"`
	Returns string `json:"returns,omitempty"`
}

// loadOrBuildSearchGraphSnapshot preserves the exact candidate-file scope even
// when a complete committed-tree snapshot is published concurrently. The
// shared loader derives an OnlyFiles view from that full snapshot and reports a
// cache hit, so cache timing cannot change the graph search receives.
//
// It used to consult loadCachedCompleteSearchSnapshot here first. That shortcut is
// gone: the shared loader now performs the same derivation itself, under the same
// committed-reader check, so a second entry point could only reintroduce the
// divergence between a warm and a cold result set that confinement removed.
func loadOrBuildSearchGraphSnapshot(
	ctx context.Context,
	repo, providerVersion string,
	options ProviderSnapshotOptions,
	cacheDir string,
	disableCache bool,
) (ProviderSnapshot, bool, error) {
	return loadOrBuildSearchSnapshot(ctx, repo, providerVersion, options, cacheDir, disableCache, nil)
}

// preloadedCompleteSnapshot is a complete snapshot already in memory together
// with the cache generation that was current BEFORE it was read.
//
// The pair is what makes such a snapshot safe to derive from. A selective view
// is stamped with the generation of the complete instance it came from, and
// that is sound only while the generation is read FIRST: a reader that then
// picks up the outgoing snapshot necessarily stamps the generation being
// retired. A snapshot handed in from an earlier call inverts that order, so it
// carries the generation it was read under and a consumer compares it against
// the current one instead of assuming they agree.
//
// generationKnown distinguishes "the marker did not exist, which is the legacy
// empty generation" from "the marker could not be read". Only the former is a
// generation; the latter must not be compared with anything.
type preloadedCompleteSnapshot struct {
	entry           cacheEntry
	snapshot        ProviderSnapshot
	generation      string
	generationKnown bool
	// Only a query that just enumerated the committed source can supply
	// this selection. A standalone preload still needs its own inventory.
	selection *searchFileSelection
	// Only query may defer materializing the records until preselection.
	// When set, snapshot contains the full header, files and fresh history.
	store *searchSelectionStore
	// byteOrderMarksRecorded says the cache recorded FileRecord.ByteOrderMarked
	// for every file of snapshot, so search need not scan for the marks.
	byteOrderMarksRecorded bool
}

func loadCachedCompleteSearchSnapshot(
	ctx context.Context,
	repo, providerVersion string,
	options ProviderSnapshotOptions,
	cacheDir string,
) (ProviderSnapshot, bool, error) {
	preloaded, hit, err := loadCachedCompleteSearchSnapshotBinding(ctx, repo, providerVersion, options, cacheDir)
	if err != nil || !hit {
		return ProviderSnapshot{}, false, err
	}
	return preloaded.snapshot, true, nil
}

// loadCachedCompleteSearchSnapshotBinding is loadCachedCompleteSearchSnapshot
// with the generation the snapshot was read under. An unreadable generation is
// reported as unknown rather than as a failed load: a complete entry is not
// derived from anything and stays perfectly usable for a complete query, and
// only the selective derivation that needs a generation has to refuse it.
func loadCachedCompleteSearchSnapshotBinding(
	ctx context.Context,
	repo, providerVersion string,
	options ProviderSnapshotOptions,
	cacheDir string,
) (preloadedCompleteSnapshot, bool, error) {
	return loadSearchPreindex(ctx, repo, providerVersion, options, cacheDir, false)
}

// loadSearchPreindex may pin an immutable store for a selective query. The
// caller closes it even on a no-hit query or a subsequent identity change.
func loadSearchPreindex(
	ctx context.Context, repo, providerVersion string, options ProviderSnapshotOptions,
	cacheDir string, deferRecords bool,
) (preloadedCompleteSnapshot, bool, error) {
	if cacheDir == "" {
		return preloadedCompleteSnapshot{}, false, nil
	}
	absRepo, err := filepath.Abs(repo)
	if err != nil {
		return preloadedCompleteSnapshot{}, false, err
	}
	if options.Worktree {
		return preloadedCompleteSnapshot{}, false, nil
	}
	capturedOptions, captureErr := ensureProviderCachePolicy(absRepo, options)
	if captureErr != nil {
		// Cache policy is stricter than sequential matcher construction because
		// it retains every input at once. An optional cache must not make an
		// otherwise valid query fail; let the caller continue to a cold build.
		return preloadedCompleteSnapshot{}, false, nil
	}
	options = capturedOptions
	// As in preindexProviderSnapshotWithPersistenceVerifier, the identity
	// and key form a single setup. Do not carry this receipt across the
	// cache read into history refresh or subsequent source preparation.
	setup, setupErr := WithGitMetadataValidationForSetup(ctx, absRepo)
	if setupErr != nil {
		return preloadedCompleteSnapshot{}, false, nil
	}
	commit, tree, headErr := resolveCommittedHEAD(setup, absRepo)
	if headErr != nil {
		return preloadedCompleteSnapshot{}, false, nil
	}
	repositoryKey := repoKey(setup, absRepo)
	fullOptions := options
	fullOptions.OnlyFiles = nil
	if fullOptions.Profile == "" {
		fullOptions.Profile = ProfileFull
	}
	fullKey, keyErr := searchSnapshotKey(absRepo, repositoryKey, providerVersion, tree, fullOptions, setup)
	if keyErr != nil {
		return preloadedCompleteSnapshot{}, false, keyErr
	}
	// Read the generation BEFORE the snapshot, for the same reason the selective
	// loader does: a reader that goes on to pick up the OUTGOING complete
	// snapshot then carries the generation being retired, so the view derived
	// from it later can be recognised as retired instead of being stamped with
	// the incoming one and becoming permanently valid.
	generation, generationErr := readCacheGeneration(cacheDir, "search", searchSnapshotCacheVersion(), fullKey)
	fullEntry, entryErr := newCacheEntry(cacheDir, "search", searchSnapshotCacheVersion(), fullKey)
	if entryErr != nil {
		return preloadedCompleteSnapshot{}, false, entryErr
	}
	if deferRecords && generationErr == nil && searchStoreEnabled() {
		if preload, ok := openSearchSelectionStore(ctx, fullEntry, absRepo, commit, repositoryKey, providerVersion, tree, fullOptions); ok {
			preload.entry = fullEntry
			preload.generation = generation
			preload.generationKnown = true
			return preload, true, nil
		}
	}
	cached, ok := loadCachedSearchSnapshot(fullEntry, absRepo, commit, repositoryKey, providerVersion, tree, fullOptions, ctx)
	if !ok {
		return preloadedCompleteSnapshot{}, false, nil
	}
	return preloadedCompleteSnapshot{
		entry:                  fullEntry,
		snapshot:               cached.Snapshot,
		generation:             generation,
		generationKnown:        generationErr == nil,
		byteOrderMarksRecorded: cached.ByteOrderMarksRecorded,
	}, true, nil
}

// loadOrBuildSearchSnapshot is the single search-snapshot cache pipeline: it
// resolves HEAD and the repository key once, serves a valid per-query cache
// entry first, otherwise derives a selective view from a complete
// committed-tree snapshot (the optional preloadedFull already in memory, then
// the on-disk complete entry) and persists it, then, for a repository small
// enough, builds and persists the complete snapshot and derives from that, and
// finally falls back to a fresh selective build. Derivation failures are soft so
// an optional cache can never break retrieval.
func loadOrBuildSearchSnapshot(
	ctx context.Context,
	repo, providerVersion string,
	options ProviderSnapshotOptions,
	cacheDir string,
	disableCache bool,
	preloadedFull *preloadedCompleteSnapshot,
) (ProviderSnapshot, bool, error) {
	return loadOrBuildSearchSnapshotPersisting(ctx, repo, providerVersion, options, cacheDir, disableCache, preloadedFull, true)
}

// loadOrBuildSearchSnapshotPersisting is loadOrBuildSearchSnapshot with the best-effort store of a
// freshly BUILT snapshot made optional. Preindex turns it off because it persists the complete
// entry itself, with its errors surfaced and its bytes verified; storing it here as well wrote the
// same gigabyte-scale artifact twice.
func loadOrBuildSearchSnapshotPersisting(
	ctx context.Context,
	repo, providerVersion string,
	options ProviderSnapshotOptions,
	cacheDir string,
	disableCache bool,
	preloadedFull *preloadedCompleteSnapshot,
	persistBuilt bool,
) (ProviderSnapshot, bool, error) {
	// A caller that brought its own note (preindex) reports the damage itself,
	// once it has persisted the entry it rebuilt.
	if options.cacheDamage != nil {
		return loadOrBuildSearchSnapshotNoting(ctx, repo, providerVersion, options, cacheDir, disableCache, preloadedFull, persistBuilt)
	}
	note := &cacheDamageNote{}
	options.cacheDamage = note
	snapshot, hit, err := loadOrBuildSearchSnapshotNoting(ctx, repo, providerVersion, options, cacheDir, disableCache, preloadedFull, persistBuilt)
	if err == nil && !hit {
		// Added after any store above, so the warning describes this call and
		// is never persisted with the entry it explains.
		snapshot = note.annotate(snapshot)
	}
	return snapshot, hit, err
}

// loadOrBuildSearchSnapshotNoting is loadOrBuildSearchSnapshotPersisting with
// options.cacheDamage set: every cache read records an entry it found present
// but unreadable there, and the caller annotates the snapshot it rebuilt.
func loadOrBuildSearchSnapshotNoting(
	ctx context.Context,
	repo, providerVersion string,
	options ProviderSnapshotOptions,
	cacheDir string,
	disableCache bool,
	preloadedFull *preloadedCompleteSnapshot,
	persistBuilt bool,
) (ProviderSnapshot, bool, error) {
	// A query may spool only a complete build published under the lock.
	// Keep every uncached path and cache read on its ordinary full loader.
	var querySpool *indexSpool
	if persistBuilt {
		querySpool, options.indexSpool = options.indexSpool, nil
	}
	if options.Profile == "" {
		options.Profile = ProfileFull
	}
	// uncached is every route that builds what options asks for without the
	// cache. None of them is a complete build published under the lock, so a
	// selection that assumed one (coldCompletePolicy.required) is refused here.
	uncached := func() (ProviderSnapshot, bool, error) {
		if options.coldComplete.required {
			return ProviderSnapshot{}, false, errColdCompleteUnavailable
		}
		snapshot, buildErr := BuildProviderSnapshotWithOptions(ctx, repo, providerVersion, options)
		return snapshot, false, buildErr
	}
	if disableCache || cacheDir == "" {
		return uncached()
	}
	absRepo, err := filepath.Abs(repo)
	if err != nil {
		return ProviderSnapshot{}, false, err
	}
	if options.Worktree {
		return uncached()
	}
	capturedOptions, captureErr := ensureProviderCachePolicy(absRepo, options)
	if captureErr != nil {
		// Capture can reject an aggregate input set that the sequential matcher
		// can safely consume. Preserve cache/no-cache behavior parity by taking
		// the existing uncached build path; ordinary input errors still surface
		// from that build.
		return uncached()
	}
	options = capturedOptions
	// Start a fresh setup after preselection. Never reuse the preindex
	// receipt here: HEAD, checkout scope or Git metadata may have changed.
	setup, setupErr := WithGitMetadataValidationForSetup(ctx, absRepo)
	if setupErr != nil {
		return uncached()
	}
	commit, tree, headErr := resolveCommittedHEAD(setup, absRepo)
	if headErr != nil {
		return uncached()
	}
	// Every uncached route has returned by now, so this query really uses the
	// cache: record that, and reclaim older version directories nothing uses.
	noteCacheVersionUse(cacheDir, "search", searchSnapshotCacheVersion())
	repositoryKey := repoKey(setup, absRepo)
	// A selective snapshot is DERIVED from the complete one for the same tree, so
	// it is addressed beneath the complete entry rather than beside it. That is
	// what lets a forced rebuild of the complete entry discard the views built
	// from it; while they were flat siblings, `index --force` refreshed the
	// complete entry and every selective query kept being served the entry it
	// had asked to be rid of.
	completeOptions := options
	completeOptions.OnlyFiles = nil
	if completeOptions.indexScope == "" {
		completeOptions.indexScope = cacheCheckoutScope(absRepo, setup)
	}
	completeKey, err := searchSnapshotKey(absRepo, repositoryKey, providerVersion, tree, completeOptions, setup)
	if err != nil {
		return ProviderSnapshot{}, false, err
	}
	// Read the generation BEFORE any complete snapshot is: a derivation that goes
	// on to read the outgoing snapshot then stamps the generation being retired,
	// which is what makes a write that lands after the invalidation unservable
	// rather than merely unlikely.
	//
	// It stamps DERIVED entries only. A complete entry is not derived from
	// anything, is the artifact a rebuild replaces rather than discards, and is
	// read by other entry points that know nothing about generations.
	derivedFrom := ""
	// generationKnown records whether the generation a derived entry must be
	// compared against was actually read. Only a marker that does not exist yet
	// means "no rebuild has retired anything"; a marker that could not be read
	// means the answer is unknown, and the empty generation it would otherwise
	// collapse to is the value every pre-`--force` derivation recorded. Serving
	// or persisting a derived entry on an unknown generation therefore undoes the
	// invalidation, so both are skipped and the query takes the build path.
	generationKnown := true
	key := completeKey
	fullEntry, err := newCacheEntry(cacheDir, "search", searchSnapshotCacheVersion(), completeKey)
	if err != nil {
		return ProviderSnapshot{}, false, err
	}
	entry := fullEntry
	if len(options.OnlyFiles) > 0 {
		generation, generationErr := readCacheGeneration(cacheDir, "search", searchSnapshotCacheVersion(), completeKey)
		if generationErr != nil {
			// Best effort, as everywhere on this query path: an optional cache
			// that cannot be trusted becomes a miss, never a failed search.
			generationKnown = false
		}
		derivedFrom = generation
		keyOptions := options
		keyOptions.indexScope = completeOptions.indexScope
		key, err = searchSnapshotKey(absRepo, repositoryKey, providerVersion, tree, keyOptions, setup)
		if err != nil {
			return ProviderSnapshot{}, false, err
		}
		entry, err = newDerivedCacheEntry(cacheDir, "search", searchSnapshotCacheVersion(), completeKey, key)
		if err != nil {
			return ProviderSnapshot{}, false, err
		}
	}
	if generationKnown {
		if cached, ok := loadCachedSearchSnapshot(entry, absRepo, commit, repositoryKey, providerVersion, tree, options, ctx); ok &&
			cached.DerivedFrom == derivedFrom {
			return cached.Snapshot, true, nil
		}
	}
	// A complete committed-tree snapshot is query independent and can serve a
	// selective search without rebuilding the same tree for every query. Keep
	// the selected file/symbol scope; relation resolution uses the complete graph
	// and may omit guesses from a selection-only build, as documented below.
	//
	// completeStoreErr is the sidecar error of a complete build below that
	// published its entry. It must reach the snapshot this call finally serves
	// even when that is not the one derived from the build.
	var completeStoreErr error
	if len(options.OnlyFiles) > 0 {
		deriveFromFull := func(full ProviderSnapshot, store *searchSelectionStore, selected *searchFileSelection) (ProviderSnapshot, bool) {
			var selective ProviderSnapshot
			var deriveErr error
			if selected != nil && selected.repoRoot == absRepo && selected.repoKey == repositoryKey &&
				selected.commit == commit && selected.tree == tree && slices.Equal(selected.files, options.OnlyFiles) {
				// Preselection just enumerated and filtered this immutable tree.
				// Only carry forward the inventory and its diagnostics, never
				// the already closed readers or a Git validation receipt.
				sc := sourceContext{absRepo: absRepo, key: repositoryKey, commit: commit, tree: tree,
					paths: selected.files, warnings: selected.warnings}
				selective, deriveErr = deriveSearchView(ctx, sc, providerVersion, options, full, store)
			} else {
				selective, deriveErr = deriveSelectiveSearchSnapshot(ctx, absRepo, providerVersion, options, full, store)
			}
			if deriveErr != nil {
				// Provenance or internal-metadata mismatches make this complete
				// snapshot unsuitable for derivation. Fall through instead of
				// letting an optional cache break retrieval.
				return ProviderSnapshot{}, false
			}
			if validateBuiltSearchSnapshot(selective, repositoryKey, providerVersion, tree, options) != nil {
				// A reopened source may have moved since this transaction was keyed.
				return ProviderSnapshot{}, false
			}
			// The view is not persisted. Writing it cost a warm query 0.5-0.7s,
			// more than deriving it again (0.2-0.3s), and only a query with this
			// exact selection could ever read it back.
			if options.onCompleteDerivation != nil {
				options.onCompleteDerivation(full.Header)
			}
			return selective, true
		}
		// A preloaded complete snapshot was read by its caller BEFORE this
		// function read the generation, which is the ordering the generation
		// depends on, run backwards. A forced rebuild that published and bumped
		// in between would otherwise let a view of the OUTGOING snapshot be
		// stamped with the INCOMING generation and validate forever after -
		// worse than the race the marker was added to close, because the
		// invalidating removal has already happened by then.
		//
		// So the preload is used only while the generation it was read under is
		// still the current one. When it is not, or when it was never known, the
		// snapshot is discarded rather than trusted: the on-disk complete entry
		// below is read AFTER the generation and can be stamped correctly, so
		// falling through costs a decode and keeps the guarantee.
		if generationKnown && preloadedFull != nil &&
			preloadedFull.generationKnown && preloadedFull.generation == derivedFrom {
			var selected *searchFileSelection
			if preloadedFull.entry.relative == fullEntry.relative {
				selected = preloadedFull.selection
			}
			if selective, ok := deriveFromFull(preloadedFull.snapshot, preloadedFull.store, selected); ok {
				return selective, true, nil
			}
		}
		if cached, ok := loadCachedSearchSnapshot(fullEntry, absRepo, commit, repositoryKey, providerVersion, tree, completeOptions, ctx); ok {
			if selective, ok := deriveFromFull(cached.Snapshot, nil, nil); ok {
				return selective, true, nil
			}
		}
		// Nothing complete to derive from. Build the complete snapshot instead of
		// this query's selection, persist it, and derive the selection from it, so
		// the NEXT query on this tree, whatever it asks, is a hit. Persisting only
		// the selective view, as before, left every other query to rebuild: on this
		// repository a cold query cost 16.2s and the next DIFFERENT query 16.5s.
		// The complete build costs a few seconds more than the selective one, once.
		//
		// Bounded by repository size (coldCompleteSnapshotMaxFiles): on a large
		// repository the complete build is the cost `index` exists to pay ahead of
		// time, and charging it to an interactive query that selected a few dozen
		// files would turn a seconds-long cold query into minutes.
		//
		// Never when the caller bounded cold parsing itself (--max-indexed-files):
		// the complete build parses every file regardless of that bound, so it
		// would turn the flag's promise into its opposite. Measured on an 838-file
		// repository at --max-indexed-files 5: 21.0s and a 2.8MB complete entry,
		// against 0.3s uncached. The default pool is not such a bound and keeps
		// the complete build, which is what makes the next different query a hit.
		if persistBuilt && generationKnown && !options.coldComplete.disabled &&
			completeSnapshotAffordableOnColdQuery(ctx, absRepo, completeOptions) {
			selective, hit, done, buildErr := func() (ProviderSnapshot, bool, bool, error) {
				// Concurrent cold queries on this tree, typically parallel agents in
				// separate processes, would each build the same complete snapshot.
				// The first to take the lock builds and publishes it; the others
				// wait, then find it below and derive from it as a cache hit.
				lock, lockErr := acquireCompleteBuildLock(ctx, cacheDir, "search", searchSnapshotCacheVersion(), completeKey)
				if lockErr != nil {
					return ProviderSnapshot{}, false, true, lockErr
				}
				defer lock.release()
				if cached, ok := loadCachedSearchSnapshot(fullEntry, absRepo, commit, repositoryKey, providerVersion, tree, completeOptions, ctx); ok {
					if selective, ok := deriveFromFull(cached.Snapshot, nil, nil); ok {
						return selective, true, true, nil
					}
				}
				// Only a complete build competes with index. A bounded
				// selection can still run while a journal is present.
				if hasPartialIndex(fullEntry) {
					return ProviderSnapshot{}, false, true, errPartialIndex
				}
				if beforeColdCompleteBuild != nil {
					beforeColdCompleteBuild()
				}
				completeOptions.streamOrder = new([]int)
				full, buildErr := buildSearchSnapshot(ctx, repo, providerVersion, completeOptions, fullEntry, repositoryKey, tree)
				if buildErr != nil && ctx.Err() != nil {
					return ProviderSnapshot{}, false, true, buildErr
				}
				if buildErr == nil && validateBuiltSearchSnapshot(full, repositoryKey, providerVersion, tree, completeOptions) == nil {
					full.Header.Commit = commit
					// Best effort, like every query-time store: an unwritable cache
					// still serves this query from the snapshot in memory. A sidecar
					// failure rides on the complete header, which is the header
					// the query reports (onCompleteDerivation); when the derivation
					// fails, the fallback below carries it instead.
					completeStoreErr, _ = writeSearchSnapshotAndStore(ctx, fullEntry, newCachedSearchSnapshot(providerVersion, commit, tree, completeOptions, full, ctx))
					full = withSearchStoreUnavailable(full, completeStoreErr)
					// The query reports the complete header (onCompleteDerivation),
					// so a rebuild of a damaged complete entry is said there too.
					full = options.cacheDamage.annotate(full)
					if selective, ok := deriveFromFull(full, nil, nil); ok {
						return selective, false, true, nil
					}
				}
				return ProviderSnapshot{}, false, false, nil
			}()
			if done {
				return selective, hit, buildErr
			}
		}
	}
	// A selection that assumed the cold-complete build is served only from a
	// complete snapshot: from the cache above, or built and published under the
	// lock (above for a selective view, below for a complete one). Building the
	// selection itself would parse every file the uncapped grep matched.
	if options.coldComplete.required && (len(options.OnlyFiles) > 0 || !persistBuilt || !generationKnown) {
		return ProviderSnapshot{}, false, refuseColdComplete(completeStoreErr)
	}
	// A complete query that missed builds exactly the artifact a concurrent cold
	// query on the same tree is building, so it takes the same lock and re-checks
	// the entry once it holds it.
	if len(options.OnlyFiles) == 0 && persistBuilt && generationKnown {
		lock, lockErr := acquireCompleteBuildLock(ctx, cacheDir, "search", searchSnapshotCacheVersion(), completeKey)
		if lockErr != nil {
			return ProviderSnapshot{}, false, lockErr
		}
		defer lock.release()
		if cached, ok := loadCachedSearchSnapshot(entry, absRepo, commit, repositoryKey, providerVersion, tree, options, ctx); ok &&
			cached.DerivedFrom == derivedFrom {
			return cached.Snapshot, true, nil
		}
		if hasPartialIndex(fullEntry) {
			return ProviderSnapshot{}, false, errPartialIndex
		}
		if beforeColdCompleteBuild != nil {
			beforeColdCompleteBuild()
		}
		if querySpool != nil {
			querySpool.entry = entry
			options.indexSpool = querySpool
		}
		options.streamOrder = new([]int)
		// A cold full lookup can seed a later worktree overlay too. Capture the
		// private facts with this snapshot, without reading or replacing an
		// existing extraction generation.
		if resolveProfile(options.Profile).name == ProfileFull && querySpool == nil {
			if capture := newIndexExtraction(ctx, cacheDir, absRepo, repositoryKey, options); capture != nil {
				capture.force, capture.initialOnly = true, true
				options.extraction = capture
				defer capture.fragments.close()
			}
		}
	}
	snapshot, err := buildSearchSnapshot(ctx, repo, providerVersion, options, entry, repositoryKey, tree)
	if err != nil && querySpool.active() && querySpool.scratchFailed && ctx.Err() == nil {
		// A scratch write failure must not make an optional cache mandatory.
		querySpool.close()
		options.indexSpool = nil
		snapshot, err = buildSearchSnapshot(ctx, repo, providerVersion, options, entry, repositoryKey, tree)
	}
	if err != nil {
		if options.coldComplete.required && ctx.Err() == nil {
			return ProviderSnapshot{}, false, errColdCompleteUnavailable
		}
		return ProviderSnapshot{}, false, err
	}
	if err := validateBuiltSearchSnapshot(snapshot, repositoryKey, providerVersion, tree, options); err != nil {
		if options.coldComplete.required {
			return ProviderSnapshot{}, false, errColdCompleteUnavailable
		}
		return ProviderSnapshot{}, false, fmt.Errorf(
			"search snapshot provenance changed while building from commit %q tree %q: %w",
			commit, tree, err,
		)
	}
	// The tree we started at is still what got built even if a same-tree
	// commit (e.g. an empty commit) landed concurrently. Re-stamp so the
	// returned snapshot reports the commit this call is serving, not whatever
	// HEAD happened to be mid-build.
	snapshot.Header.Commit = commit
	options.extraction.publish(snapshot.Header)
	// Cache persistence is best effort. Retrieval correctness never depends on
	// a writable cache directory.
	if generationKnown && persistBuilt {
		cache := newCachedSearchSnapshotFrom(providerVersion, commit, tree, derivedFrom, options, snapshot, ctx)
		if len(options.OnlyFiles) == 0 {
			// A complete entry gets its sidecar here too, as on the cold-query
			// path above: this is where a cold lookup (`def`, `neighbors`,
			// `impact`, `explain` with --head) persists, and without the
			// sidecar the NEXT lookup on this tree would pay the full gz decode
			// instead of reading the store. A sidecar failure is surfaced on
			// the snapshot this call returns; the gz entry stays best effort.
			storeErr, _ := writeSearchSnapshotAndStore(ctx, entry, cache)
			if querySpool.active() {
				snapshot, err = cache.querySnapshot(ctx)
				if err != nil {
					if ctx.Err() != nil {
						return ProviderSnapshot{}, false, ctx.Err()
					}
					return ProviderSnapshot{}, false, errLazySearchGraph
				}
			}
			snapshot = withSearchStoreUnavailable(snapshot, storeErr)
		} else {
			_ = writeSearchSnapshot(entry, cache)
		}
	}
	// A selective build that fell through from a complete build which
	// published its entry but could not serve this selection.
	return withSearchStoreUnavailable(snapshot, completeStoreErr), false, nil
}

// coldCompleteSnapshotMaxFiles is the largest repository, in source files after
// ignore rules and the file cap, for which a cold selective query builds and
// persists the complete snapshot rather than only its selection. This repository
// (~870 files) builds its complete snapshot in about 16s at GOMAXPROCS=2. A var
// so a test can lower it.
var coldCompleteSnapshotMaxFiles = 3000

// completeSnapshotAffordableOnColdQuery reports whether a complete build has few
// enough files to run on a cold query. A search has already listed exactly those
// files for preselection, with the same ignore rules and file cap, and passes
// the count in options.coldComplete.sourceFiles; listing the tree a second time
// was most of the miss cost on a large repository (a 50k-file repository's cold
// index latency went from ~1.1s to ~2.0s for an answer that is always no).
// Without a count it lists the files itself. A listing failure answers no: the
// selective build then reports it.
func completeSnapshotAffordableOnColdQuery(ctx context.Context, absRepo string, options ProviderSnapshotOptions) bool {
	if known := options.coldComplete.sourceFiles; known > 0 {
		return coldCompleteSnapshotFits(known)
	}
	source, err := prepareSource(ctx, absRepo, options)
	if err != nil {
		return false
	}
	if source.close != nil {
		defer source.close()
	}
	return coldCompleteSnapshotFits(len(source.paths))
}

// errColdCompleteUnavailable is how the snapshot loader refuses a selection that
// assumed the cold-complete build (coldCompletePolicy.required) when no complete
// snapshot can serve it: the cache generation is unreadable, the cache policy
// cannot be captured, HEAD does not resolve, or the complete build failed or did
// not validate. The search then selects again with the bounded content scan, so
// the fallback builds exactly what it built before the warm route existed.
var errColdCompleteUnavailable = errors.New("no complete snapshot for a cold-complete selection")

// coldCompleteRefusal is errColdCompleteUnavailable from a complete build that
// published its entry but whose sqlite sidecar could not be written. The search
// retries the selection, and that retry reports storeErr: nothing else will,
// since the retry finds the published entry and writes no sidecar itself.
type coldCompleteRefusal struct{ storeErr error }

func (r coldCompleteRefusal) Error() string { return errColdCompleteUnavailable.Error() }
func (r coldCompleteRefusal) Unwrap() error { return errColdCompleteUnavailable }

// refuseColdComplete is errColdCompleteUnavailable, carrying storeErr when there is one.
func refuseColdComplete(storeErr error) error {
	if storeErr == nil {
		return errColdCompleteUnavailable
	}
	return coldCompleteRefusal{storeErr: storeErr}
}

// coldCompleteSnapshotFits is the corpus-size bound on the cold-complete build. Cold
// preselection asks it too, so it takes the warm route only where that build can follow.
func coldCompleteSnapshotFits(sourceFiles int) bool {
	return sourceFiles <= coldCompleteSnapshotMaxFiles
}

// loadOrDeriveSelectiveSearchSnapshot serves a selective query from an
// already-loaded complete snapshot through the shared cache pipeline: a valid
// cached selective entry wins, a miss derives the exact selective view from
// the in-memory complete snapshot and persists it so the next identical query
// is a direct cache hit, and a derivation failure (for example a HEAD move
// since the complete snapshot was read) falls back to the ordinary selective
// load/build instead of failing the search.
func loadOrDeriveSelectiveSearchSnapshot(
	ctx context.Context,
	repo, providerVersion string,
	options ProviderSnapshotOptions,
	cacheDir string,
	disableCache bool,
	full preloadedCompleteSnapshot,
) (ProviderSnapshot, bool, error) {
	return loadOrBuildSearchSnapshot(ctx, repo, providerVersion, options, cacheDir, disableCache, &full)
}

// PreindexProviderSnapshot builds or loads the complete snapshot for exactly
// the repository's current HEAD tree. Unlike query-time selective indexing,
// this cache entry is query independent and can be prepared before an agent
// task begins. Worktree snapshots are deliberately rejected because dirty
// state cannot be represented by a durable tree-keyed cache safely.
func PreindexProviderSnapshot(
	ctx context.Context,
	repo, providerVersion string,
	options ProviderSnapshotOptions,
	cacheDir string,
) (ProviderSnapshot, bool, error) {
	return preindexProviderSnapshotWithPersistenceVerifier(
		ctx, repo, providerVersion, options, cacheDir, cacheEntry.digest,
	)
}

// Tests can evict or replace the optimistic read before we acquire its pin.
var beforeSearchHitPin func()

func searchEntryGeneration(entry cacheEntry) fs.FileInfo {
	root, err := os.OpenRoot(entry.root)
	if err != nil {
		return nil
	}
	defer root.Close()
	info, err := root.Lstat(entry.relative)
	if err != nil || !info.Mode().IsRegular() || pathMayRedirect(info) {
		return nil
	}
	return info
}

// preindexProviderSnapshotWithPersistenceVerifier takes the function that re-reads a persisted
// entry's digest as a parameter so tests can observe or fail that read.
func preindexProviderSnapshotWithPersistenceVerifier(
	ctx context.Context,
	repo, providerVersion string,
	options ProviderSnapshotOptions,
	cacheDir string,
	readPersistedDigest func(cacheEntry) (cacheDigest, error),
) (ProviderSnapshot, bool, error) {
	if options.Worktree {
		return ProviderSnapshot{}, false, errors.New("preindex requires a committed HEAD snapshot")
	}
	if cacheDir == "" {
		return ProviderSnapshot{}, false, errors.New("preindex requires a cache directory")
	}
	options.Worktree = false
	options.OnlyFiles = nil
	if options.Profile == "" {
		options.Profile = ProfileFull
	}
	absRepo, err := filepath.Abs(repo)
	if err != nil {
		return ProviderSnapshot{}, false, err
	}
	options, err = CaptureProviderCachePolicy(absRepo, options)
	if err != nil {
		return ProviderSnapshot{}, false, err
	}
	// Hashing the companion is independent of Git setup. Its once-only
	// result (including any error) is consumed by both cache keys below.
	digestDone := make(chan struct{})
	go func(digest func() ([]byte, error)) { defer close(digestDone); _, _ = digest() }(options.engineDigest)
	// Resolve HEAD, repository identity and both cache keys under one
	// setup receipt. Source preparation still validates its own Git inputs.
	setup, err := WithGitMetadataValidationForSetup(ctx, absRepo)
	<-digestDone
	if err != nil {
		return ProviderSnapshot{}, false, err
	}
	commit, tree, err := resolveCommittedHEAD(setup, absRepo)
	if err != nil {
		return ProviderSnapshot{}, false, fmt.Errorf("resolve committed HEAD for preindex: %w", err)
	}
	// A forced rebuild skips the query pipeline, which is where a use is
	// otherwise noted; noting it here covers both, and the second is a no-op.
	// It also sweeps stale staging files unconditionally (see noteIndexCacheVersionUse).
	if budget := noteIndexCacheVersionUse(cacheDir, "search", searchSnapshotCacheVersion()); budget != nil {
		ctx = context.WithValue(ctx, reclaimBudgetKey{}, budget)
	}
	repositoryKey := repoKey(setup, absRepo)
	options.indexScope = cacheCheckoutScope(absRepo, setup)
	key, err := searchSnapshotKey(absRepo, repositoryKey, providerVersion, tree, options, setup)
	if err != nil {
		return ProviderSnapshot{}, false, err
	}
	entry, err := newCacheEntry(cacheDir, "search", searchSnapshotCacheVersion(), key)
	if err != nil {
		return ProviderSnapshot{}, false, err
	}
	if options.indexSpool != nil {
		options.indexSpool.entry = entry
	}
	var snapshot ProviderSnapshot
	var cacheHit bool
	if options.IndexResolution != nil {
		*options.IndexResolution = IndexResolutionStats{}
	}
	if options.IndexMisses != nil {
		*options.IndexMisses = []IndexMiss{}
	}
	if options.IndexTimings != nil {
		*options.IndexTimings = IndexTimings{}
	}
	// Explicit indexes share the extraction protocol. The core revision
	// isolates the pack, its journal and the store base across upgrades.
	options.extraction = newIndexExtraction(setup, cacheDir, absRepo, repositoryKey, options)
	pub := newStorePublication(options)
	if options.IndexStore != nil {
		defer func() { *options.IndexStore = pub.stats }()
	}
	pub.stats.Mode = "skipped"
	if !searchStoreEnabled() {
		pub.stats.Mode = "disabled"
	}
	if options.IndexFilesReused != nil {
		*options.IndexFilesReused = 0
	}
	var pin *completeBuildLock
	var hitCtx context.Context
	damage := &cacheDamageNote{}
	options.cacheDamage = damage
	load := func() bool {
		// Neither a digest nor a validated store survives a generation change.
		hitCtx = withEntryDigestMemo(ctx)
		cached, ok := loadCachedSearchSnapshot(entry, absRepo, commit, repositoryKey, providerVersion, tree, options, hitCtx)
		if !ok || cached.DerivedFrom != "" {
			return false
		}
		snapshot = cached.Snapshot
		return true
	}
	if !options.ForceRebuild {
		// The lock file survives eviction. Check the snapshot itself across
		// the optimistic load, including when a busy key prevents pinning.
		before := searchEntryGeneration(entry)
		if before != nil && load() {
			if beforeSearchHitPin != nil {
				beforeSearchHitPin()
			}
			pin = tryPinSearchEntry(entry, key)
			after := searchEntryGeneration(entry)
			cacheHit = after != nil && os.SameFile(before, after) &&
				before.Size() == after.Size() && before.ModTime().Equal(after.ModTime())
		}
	}
	if !cacheHit {
		if pin == nil {
			lock, lockErr := acquireCompleteBuildLock(ctx, cacheDir, "search", searchSnapshotCacheVersion(), key)
			if lockErr != nil {
				return ProviderSnapshot{}, false, lockErr
			}
			pin = lock
		}
		// A replacement is a fresh load under the lock. A missing or
		// invalid generation follows the normal verified build path.
		cacheHit = !options.ForceRebuild && pin != nil && load()
	}
	defer pin.release()
	if !cacheHit {
		if options.extraction != nil {
			defer func() { options.extraction.fragments.close() }()
			partial := beginPartialIndex(entry, options.ForceRebuild)
			defer partial.close()
			// Cancellation and abrupt process death preserve progress. All
			// other exits, including verification errors, retire our journal.
			defer func() {
				if ctx.Err() == nil {
					partial.remove()
				}
			}()
			options.extraction.partial = partial
		}
		options.streamOrder = new([]int)
		snapshot, err = buildSearchSnapshot(ctx, absRepo, providerVersion, options, entry, repositoryKey, tree)
		// A damaged frame or a companion that does not implement reuse
		// cannot prevent a normal index. Never retry cancellation.
		if err != nil && ctx.Err() == nil && options.extraction != nil && options.extraction.reused > 0 {
			damage.record(fmt.Errorf("cached extraction rejected: %w", err))
			options.extraction.partial.remove()
			options.extraction.fragments.close()
			options.extraction = &indexExtraction{
				entry: options.extraction.entry, routedProfile: options.extraction.routedProfile, retry: true,
			}
			if options.IndexTimings != nil {
				*options.IndexTimings = IndexTimings{}
			}
			if options.IndexMisses != nil {
				*options.IndexMisses = []IndexMiss{}
			}
			snapshot, err = buildSearchSnapshot(ctx, absRepo, providerVersion, options, entry, repositoryKey, tree)
		}
	}
	if err != nil {
		return ProviderSnapshot{}, false, err
	}
	if err := validateBuiltSearchSnapshot(snapshot, repositoryKey, providerVersion, tree, options); err != nil {
		return ProviderSnapshot{}, false, fmt.Errorf(
			"preindex snapshot provenance mismatch for commit %q tree %q: %w",
			commit, tree, err,
		)
	}
	// Query-time caching is deliberately best effort, but an explicit preindex
	// command promises a durable artifact: persist it here with any error
	// surfaced, then prove the entry a later query will open holds exactly those
	// bytes.
	if cacheHit {
		// A hit is returned only after the persisted entry has been fully decoded
		// and validated, so reading the same artifact again cannot strengthen the
		// durability guarantee. The store sidecar, though, may be missing when
		// the entry was persisted by a run with the store disabled; the explicit
		// prebuild is the documented remedy for that, so it repairs the sidecar
		// rather than no-op on the hit.
		//
		// A repair failure does not fail the index: the sidecar is on by
		// default, so an operator who never asked for it must not see `index`
		// start failing on, say, a full disk. The complete entry is durable and
		// every lookup falls back to it. The failure is surfaced as a header
		// warning instead, never dropped.
		if options.IndexFilesReused != nil {
			*options.IndexFilesReused = snapshot.Header.Stats.Files
		}
		// Only a pinned hit can change ownership or repair the store.
		// A busy hit still has the same validated read as any other hit.
		var newGroup bool
		if pin != nil {
			newGroup, _ = updateSearchSnapshotCounts(entry, cachedSearchSnapshot{Snapshot: snapshot, Tree: tree, RepoScope: options.indexScope}, hitCtx)
		} else if err := ctx.Err(); err != nil {
			return ProviderSnapshot{}, false, err
		}
		repairStart := time.Now()
		if searchStoreEnabled() {
			pub.stats.Mode = "cache_hit"
		}
		repairErr := repairSearchStoreSidecarForEntry(hitCtx, entry, tree, absRepo, repositoryKey, pub, pin != nil)
		if repairErr != nil {
			pub.stats = IndexStoreStats{Mode: "failed"}
		}
		if t := options.IndexTimings; t != nil {
			t.StorePublication = time.Since(repairStart).Seconds() * 1000
		}
		if err := repairErr; err != nil {
			if ctx.Err() != nil {
				return ProviderSnapshot{}, false, ctx.Err()
			}
			snapshot = withSearchStoreUnavailable(snapshot, err)
		}
		if pin == nil {
			return snapshot, true, nil
		}
		// All repairs have landed. A retired projection needs to probe
		// this same parent key during the warm reclamation pass.
		pin.release()
		if strings.HasPrefix(repositoryKey, "local/") || !searchStoreEnabled() {
			// A first claim publishes an entry into a new repository's
			// window, even if its local ID prefix needs no private store.
			retainSearchSnapshot(ctx, entry, &cachedSearchSnapshot{Snapshot: snapshot, Tree: tree, RepoScope: options.indexScope}, !newGroup)
		}
		return snapshot, true, nil
	}
	if stats := options.IndexResolution; stats != nil {
		*stats = IndexResolutionStats{FilesResolved: snapshot.Header.Stats.ParsedFiles, ResolutionFallback: true}
		if options.extraction != nil && options.extraction.resolution != nil {
			*stats = *options.extraction.resolution
		}
	}
	if options.extraction != nil && options.IndexFilesReused != nil {
		*options.IndexFilesReused = options.extraction.reused
	}
	// An empty commit can move HEAD without changing the validated tree.
	snapshot.Header.Commit = commit
	if partialFailuresRunDependent(snapshot.Header.PartialFailures) {
		// Keep any earlier entry intact on a transient host failure.
		return damage.annotate(withSnapshotNotCached(snapshot)), false, nil
	}
	serializeStart := time.Now()
	cache := newCachedSearchSnapshot(providerVersion, commit, tree, options, snapshot, ctx)
	cache.publication = pub
	storeErr, err := persistVerifiedSearchSnapshot(ctx, entry, cache, readPersistedDigest, options.IndexTimings)
	if err != nil {
		return ProviderSnapshot{}, false, fmt.Errorf("persist preindex snapshot: %w", err)
	}
	if storeErr != nil {
		pub.stats = IndexStoreStats{Mode: "failed"}
	}
	if storeErr != nil && ctx.Err() != nil {
		return ProviderSnapshot{}, false, ctx.Err()
	}
	options.extraction.publish(snapshot.Header)
	if t := options.IndexTimings; t != nil {
		t.Serialization = time.Since(serializeStart).Seconds()*1000 - t.StorePublication
	}
	// A sidecar that could not be written does not fail the index, for the
	// reason given on the hit path above; it is a header warning instead.
	snapshot = damage.annotate(withSearchStoreUnavailable(snapshot, storeErr))
	if options.ForceRebuild {
		// Refreshing the complete entry is not what --force promises. A selective
		// search is served from its OWN entry before the complete one is ever
		// consulted, so an entry that survives here keeps answering the query the
		// rebuild was asked to correct — silently, and for as long as the tree is
		// unchanged. Discarding the views derived from this entry is therefore
		// part of the rebuild, not a cleanup, and a failure to do it is reported
		// rather than swallowed: an invalidation that did not happen leaves the
		// command claiming a rebuild it did not deliver.
		//
		// The order is what makes this a rule rather than a race. The fresh
		// complete entry is published first, so a derivation that reads the
		// generation minted next necessarily reads the NEW snapshot. Then the
		// generation is bumped, which is the moment every artifact derived from
		// the outgoing one stops being servable — including one whose write is
		// still in flight and lands after the removal below, carrying the
		// generation it read before any of this began. The removal is then only
		// reclaiming the space that entries can no longer be served from.
		if err := bumpCacheGeneration(cacheDir, "search", searchSnapshotCacheVersion(), key); err != nil {
			return ProviderSnapshot{}, false, fmt.Errorf("retire snapshots derived from the rebuilt preindex entry: %w", err)
		}
		if err := removeDerivedCacheEntries(cacheDir, "search", searchSnapshotCacheVersion(), key); err != nil {
			return ProviderSnapshot{}, false, fmt.Errorf("invalidate snapshots derived from the rebuilt preindex entry: %w", err)
		}
	}
	return snapshot, cacheHit, nil
}

// persistVerifiedSearchSnapshot writes a preindex entry and proves it landed.
//
// It replaces decoding the whole entry back. That read-back held a second, fully materialized
// snapshot beside the one just written (about 1.2 GB of a 4.7 GB peak on node's include tree) to
// answer two questions: did the write happen, and can a reader open what is there. The first is
// now answered by the write's own error, since this path no longer goes through the best-effort
// store that discarded it. The second is answered by re-reading the file through the same
// confined open every reader uses and comparing its SHA-256 with the digest of the bytes handed
// to it. Equal digests mean the stored bytes are exactly the encoding of a cache envelope built
// from a snapshot validateBuiltSearchSnapshot already accepted. A truncated, corrupted,
// unreadable, or missing file, or one replaced after the rename, cannot match.
//
// A mismatch is retried once, because a concurrent `index` of the same tree may legitimately
// have replaced the entry between rename and re-read; a second mismatch is reported.
func persistVerifiedSearchSnapshot(
	ctx context.Context,
	entry cacheEntry,
	cache cachedSearchSnapshot,
	readPersistedDigest func(cacheEntry) (cacheDigest, error),
	timings *IndexTimings,
) (storeErr, err error) {
	if err := refuseTruncatedSnapshot(cache); err != nil {
		return nil, err
	}
	cache.encodeContext = ctx
	cache.priorCounts = snapshotClaims(ctx, entry, cache)
	var verifyErr error
	for attempt := 0; attempt < 2; attempt++ {
		written, err := entry.writeDigest("snapshot", cache)
		if err != nil {
			return nil, err
		}
		stored, err := readPersistedDigest(entry)
		switch {
		case err != nil:
			verifyErr = fmt.Errorf("re-read persisted entry: %w", err)
		case stored != written:
			verifyErr = errors.New("persisted entry does not match the bytes written")
		default:
			// The entry landed and verified, so its counts may describe it now
			// (writeSearchSnapshotCounts); best effort.
			_ = writeSearchSnapshotCounts(entry, cache)
			// The explicit prebuild is exactly where a reader expects the
			// sidecar to exist. Its failure does not fail the persist, as in
			// writeSearchSnapshotAndStore; it is returned as storeErr.
			start := time.Now()
			storeErr = writeSearchStoreSidecar(ctx, entry, written.String(), &cache)
			if !searchStoreEnabled() || storeErr != nil {
				retainSearchSnapshot(ctx, entry, &cache, false)
			}
			if timings != nil {
				timings.StorePublication = time.Since(start).Seconds() * 1000
			}
			return storeErr, nil
		}
	}
	return nil, verifyErr
}

// validateBuiltSearchSnapshot closes the transaction between cache keying and
// snapshot construction. Git tree identity alone is enough for source bytes,
// but schema, repository identity, provider version, and profile select the
// shape of the graph. A concurrent serializer, config, or option change must
// therefore fail before the snapshot is returned or stored.
// Commit is deliberately excluded: different commits with the same tree have
// identical graph content and are re-stamped to the commit captured by the
// caller after this validation succeeds.
func validateBuiltSearchSnapshot(
	snapshot ProviderSnapshot,
	repositoryKey, providerVersion, tree string,
	options ProviderSnapshotOptions,
) error {
	header := snapshot.Header
	if header.SchemaVersion != SchemaVersion ||
		header.Tree != tree ||
		header.RepoKey != repositoryKey ||
		header.Provider != ProviderName ||
		header.ProviderVersion != providerVersion ||
		header.Profile != string(options.Profile) {
		return fmt.Errorf(
			"got schema %q repo %q tree %q provider %q version %q profile %q; want schema %q repo %q tree %q provider %q version %q profile %q",
			header.SchemaVersion, header.RepoKey, header.Tree, header.Provider, header.ProviderVersion, header.Profile,
			SchemaVersion, repositoryKey, tree, ProviderName, providerVersion, options.Profile,
		)
	}
	return nil
}

func newCachedSearchSnapshot(providerVersion, commit, tree string, options ProviderSnapshotOptions, snapshot ProviderSnapshot, contexts ...context.Context) cachedSearchSnapshot {
	return newCachedSearchSnapshotFrom(providerVersion, commit, tree, "", options, snapshot, contexts...)
}

func newCachedSearchSnapshotFrom(providerVersion, commit, tree, derivedFrom string, options ProviderSnapshotOptions, snapshot ProviderSnapshot, contexts ...context.Context) cachedSearchSnapshot {
	var cache cachedSearchSnapshot
	if options.indexSpool.active() {
		// The spooled symbols have already contributed all private fields.
		cache = options.indexSpool.meta
		cache.indexSpool = options.indexSpool
	} else if options.streamOrder != nil {
		cache.StreamOrder = *options.streamOrder
	}
	cache.ParseMetadata = len(options.OnlyFiles) == 0 && !options.Worktree
	cache.DerivedFrom = derivedFrom
	cache.CacheVersion = searchSnapshotCacheVersion()
	cache.ProviderVersion = providerVersion
	cache.Commit = commit
	cache.Tree = tree
	cache.Profile = options.Profile
	cache.MaxParseBytes = options.MaxParseBytes
	cache.Worktree = options.Worktree
	cache.RepoScope = options.indexScope
	if cache.RepoScope == "" {
		cache.RepoScope = cacheCheckoutScope(snapshot.Header.RepoRoot, contexts...)
	}
	cache.Snapshot = snapshot
	cache.ByteOrderMarksRecorded = true
	for _, file := range snapshot.Files {
		if file.ByteOrderMarked {
			cache.ByteOrderMarkedFiles = append(cache.ByteOrderMarkedFiles, file.ID)
		}
		if file.Generated {
			cache.GeneratedFiles = append(cache.GeneratedFiles, file.ID)
		}
		if file.Lines == 0 {
			continue
		}
		if cache.FileLines == nil {
			cache.FileLines = make(map[string]int)
		}
		cache.FileLines[file.ID] = file.Lines
	}
	for _, symbol := range snapshot.Symbols {
		cache.addSymbolMetadata(symbol)
	}
	return cache
}

// Uncontained JS methods may belong to an exported object literal. Record
// zero explicitly so a missing entry in an older cache prevents parse reuse.
func needsJSObjectOwner(symbol *SymbolRecord) bool {
	return symbol.Kind == "method" && symbol.ContainerID == "" && (symbol.Language == "JavaScript" || symbol.Language == "TypeScript")
}

func (cache *cachedSearchSnapshot) addSymbolMetadata(symbol SymbolRecord) {
	if needsJSObjectOwner(&symbol) || symbol.jsObjectOwner != 0 {
		if cache.SymbolJSObjectOwners == nil {
			cache.SymbolJSObjectOwners = make(map[string]uint32)
		}
		cache.SymbolJSObjectOwners[symbol.ID] = symbol.jsObjectOwner
	}
	if symbol.cLinkage || len(symbol.cPlusPlusOwners) > 0 || symbol.cPlusPlusDefinitionName != "" {
		if cache.CPP == nil {
			cache.CPP = make(map[string]cachedCPPSymbol)
		}
		cache.CPP[symbol.ID] = cachedCPPSymbol{symbol.cLinkage, symbol.cPlusPlusOwners, symbol.cPlusPlusDefinitionName}
	}
	if symbol.Local {
		cache.LocalSymbolIDs = append(cache.LocalSymbolIDs, symbol.ID)
	}
	if symbol.testMarker {
		cache.TestMarkerSymbolIDs = append(cache.TestMarkerSymbolIDs, symbol.ID)
	}
	if symbol.bodyless {
		cache.BodylessSymbolIDs = append(cache.BodylessSymbolIDs, symbol.ID)
	}
	if symbol.nameLine > 0 {
		if cache.SymbolNameLines == nil {
			cache.SymbolNameLines = make(map[string]int)
		}
		cache.SymbolNameLines[symbol.ID] = symbol.nameLine
	}
	if symbol.declarationLine > 0 {
		if cache.SymbolDeclarationLines == nil {
			cache.SymbolDeclarationLines = make(map[string]int)
		}
		cache.SymbolDeclarationLines[symbol.ID] = symbol.declarationLine
	}
	if symbol.sourceEndByte > symbol.sourceStartByte {
		if cache.SymbolByteRanges == nil {
			cache.SymbolByteRanges = make(map[string]cachedSymbolByteRange)
		}
		cache.SymbolByteRanges[symbol.ID] = cachedSymbolByteRange{
			Start: symbol.sourceStartByte,
			End:   symbol.sourceEndByte,
		}
	}
	if block := symbol.jsBlock; block.end > block.start {
		if cache.SymbolJSBlocks == nil {
			cache.SymbolJSBlocks = make(map[string][2]uint32)
		}
		cache.SymbolJSBlocks[symbol.ID] = [2]uint32{block.start, block.end}
	}
	if symbol.parameterNamesKnown {
		cache.SymbolParameterNamesKnownIDs = append(cache.SymbolParameterNamesKnownIDs, symbol.ID)
	}
	if symbol.signatureTypesKnown {
		if cache.SymbolSignatureTypes == nil {
			cache.SymbolSignatureTypes = make(map[string]cachedSignatureTypes)
		}
		cache.SymbolSignatureTypes[symbol.ID] = cachedSignatureTypes{
			Params:  symbol.paramTypeText,
			Returns: symbol.returnTypeText,
		}
	}
	if len(symbol.parameterNames) > 0 {
		if cache.SymbolParameterNames == nil {
			cache.SymbolParameterNames = make(map[string][]string)
		}
		cache.SymbolParameterNames[symbol.ID] = append([]string(nil), symbol.parameterNames...)
	}
}

func restoreCachedSearchInternals(cache *cachedSearchSnapshot) {
	marked := make(map[string]bool, len(cache.ByteOrderMarkedFiles))
	for _, id := range cache.ByteOrderMarkedFiles {
		marked[id] = true
	}
	generated := make(map[string]bool, len(cache.GeneratedFiles))
	for _, id := range cache.GeneratedFiles {
		generated[id] = true
	}
	for index := range cache.Snapshot.Files {
		cache.Snapshot.Files[index].Lines = cache.FileLines[cache.Snapshot.Files[index].ID]
		cache.Snapshot.Files[index].ByteOrderMarked = marked[cache.Snapshot.Files[index].ID]
		cache.Snapshot.Files[index].Generated = generated[cache.Snapshot.Files[index].ID]
	}

	testMarkerIDs := make(map[string]bool, len(cache.TestMarkerSymbolIDs))
	for _, id := range cache.TestMarkerSymbolIDs {
		testMarkerIDs[id] = true
	}
	localIDs := make(map[string]bool, len(cache.LocalSymbolIDs))
	for _, id := range cache.LocalSymbolIDs {
		localIDs[id] = true
	}
	bodylessIDs := make(map[string]bool, len(cache.BodylessSymbolIDs))
	for _, id := range cache.BodylessSymbolIDs {
		bodylessIDs[id] = true
	}
	parameterNamesKnownIDs := make(map[string]bool, len(cache.SymbolParameterNamesKnownIDs))
	for _, id := range cache.SymbolParameterNamesKnownIDs {
		parameterNamesKnownIDs[id] = true
	}
	for index := range cache.Snapshot.Symbols {
		symbol := &cache.Snapshot.Symbols[index]
		if cpp, ok := cache.CPP[symbol.ID]; ok {
			symbol.cLinkage, symbol.cPlusPlusOwners, symbol.cPlusPlusDefinitionName = cpp.Linkage, cpp.Owners, cpp.Definition
		}
		symbol.Local = localIDs[symbol.ID]
		symbol.testMarker = testMarkerIDs[symbol.ID]
		symbol.bodyless = bodylessIDs[symbol.ID]
		symbol.nameLine = cache.SymbolNameLines[symbol.ID]
		symbol.declarationLine = cache.SymbolDeclarationLines[symbol.ID]
		if sourceRange, ok := cache.SymbolByteRanges[symbol.ID]; ok && sourceRange.End > sourceRange.Start {
			symbol.sourceStartByte = sourceRange.Start
			symbol.sourceEndByte = sourceRange.End
		}
		if owner, ok := cache.SymbolJSObjectOwners[symbol.ID]; ok {
			symbol.jsObjectOwner = owner
		} else if needsJSObjectOwner(symbol) {
			cache.ParseMetadata = false
		}
		if block, ok := cache.SymbolJSBlocks[symbol.ID]; ok {
			symbol.jsBlock = jsBlockScope{block[0], block[1]}
		}
		symbol.parameterNames = append([]string(nil), cache.SymbolParameterNames[symbol.ID]...)
		symbol.parameterNamesKnown = parameterNamesKnownIDs[symbol.ID]
		if types, ok := cache.SymbolSignatureTypes[symbol.ID]; ok {
			symbol.paramTypeText = types.Params
			symbol.returnTypeText = types.Returns
			symbol.signatureTypesKnown = true
		}
	}
}

// stopPollStride is how often the cheap per-record loops in the selective
// derivation (and the relation producers that reuse it) poll for
// cancellation. The loops are linear in the size of the COMPLETE cached
// snapshot, so they must be interruptible, but their bodies are far cheaper
// than a context read; polling every stride keeps the uncancelled path's cost
// unchanged while bounding what a cancelled run still does to one stride.
const stopPollStride = 1024

// selectiveSearchSnapshotFromFull derives the selective view of a complete
// snapshot: the selected files, their symbols, and the complete graph's
// relations FILTERED to those that start at a selected file or symbol and end at
// a selected one or at an `external:` target. It reuses the complete snapshot's
// relation resolution instead of rerunning it. This avoids re-extracting the
// selected files' relations. Performance depends on the repository, profile and
// selected scope; the historical prototype timings are not a latency guarantee.
//
// The result is a subset of what a fresh OnlyFiles build of the same selection
// produces, and the difference is deliberate. A fresh selective build resolves
// names against the SELECTION, so where the real target lies outside it, it
// either externalizes the edge (`external:` target, no symbol to rank or quote)
// or falls back to a weaker same-named candidate that happens to be selected (a
// name_only/pattern CALLS, a representative-file IMPORTS, a SIMILAR_TO chosen
// among the selected bodies only, a name_only type edge where the complete graph
// resolved it by package). The complete graph resolved every one of those against
// the whole tree, so the filtered view keeps the complete graph's answer and
// drops the edge whose answer lies outside the selection. This is not whole-
// snapshot equality with an uncached OnlyFiles build. Tests pin both retained
// and dropped relation classes and exact ranked results for selected fixtures;
// they do not establish universal ranking parity across arbitrary queries.
func selectiveSearchSnapshotFromFull(
	ctx context.Context,
	repo, providerVersion string,
	options ProviderSnapshotOptions,
	full ProviderSnapshot,
) (ProviderSnapshot, error) {
	return deriveSelectiveSearchSnapshot(ctx, repo, providerVersion, options, full, nil)
}

// Both sources feed the same profile filters, external record construction,
// deduplication and diagnostics. A store read error discards the entire view.
func deriveSelectiveSearchSnapshot(
	ctx context.Context, repo, providerVersion string, options ProviderSnapshotOptions,
	full ProviderSnapshot, store *searchSelectionStore,
) (ProviderSnapshot, error) {
	sc, err := prepareSource(ctx, repo, options)
	if err != nil {
		return ProviderSnapshot{}, err
	}
	if sc.close != nil {
		defer sc.close()
	}
	return deriveSearchView(ctx, sc, providerVersion, options, full, store)
}

func deriveSearchView(ctx context.Context, sc sourceContext, providerVersion string, options ProviderSnapshotOptions,
	full ProviderSnapshot, store *searchSelectionStore,
) (ProviderSnapshot, error) {
	var err error
	// Tree (not commit) determines whether the cached full snapshot is a valid
	// derivation source: two different commits sharing a tree parse identically.
	if sc.tree != full.Header.Tree || sc.key != full.Header.RepoKey {
		return ProviderSnapshot{}, fmt.Errorf(
			"cached full snapshot provenance mismatch: got repo %q tree %q, want repo %q tree %q; commit is not part of the check",
			full.Header.RepoKey, full.Header.Tree, sc.key, sc.tree,
		)
	}

	// One stop predicate for the whole derivation, not only the relation
	// filter: everything below -- filtering the complete cached inventory
	// (linear in the FULL snapshot, not the selection), grouping and indexing
	// the retained records -- is work a cancelled caller must not keep paying
	// for. Each stop returns the context's error; a cancelled derivation never
	// returns a partial view.
	shouldStop := func() bool { return ctx.Err() != nil }

	spec := resolveProfile(options.Profile)
	selective := ProviderSnapshot{Header: leanHeader(sc, providerVersion, spec)}
	allowedFiles := make(map[string]bool, len(sc.paths))
	for _, filePath := range sc.paths {
		allowedFiles[filepath.ToSlash(filepath.Clean(filePath))] = true
	}
	for i, file := range full.Files {
		if i%stopPollStride == 0 && shouldStop() {
			return ProviderSnapshot{}, ctx.Err()
		}
		if allowedFiles[filepath.ToSlash(filepath.Clean(file.Path))] {
			selective.Files = append(selective.Files, file)
		}
	}
	var paths string
	var stringsForSelection snapshotStrings
	if store != nil {
		paths, err = searchSelectionPaths(allowedFiles)
		if err != nil {
			return ProviderSnapshot{}, err
		}
		stringsForSelection = newSnapshotStrings(selective.Files)
		selective.Symbols, err = store.symbols(ctx, paths, stringsForSelection)
		if err != nil {
			return ProviderSnapshot{}, err
		}
	}
	for i, symbol := range full.Symbols {
		if i%stopPollStride == 0 && shouldStop() {
			return ProviderSnapshot{}, ctx.Err()
		}
		if allowedFiles[filepath.ToSlash(filepath.Clean(symbol.FilePath))] {
			selective.Symbols = append(selective.Symbols, symbol)
		}
	}

	// Syntax-only reconstructs structural edges. Full uses the same records
	// for evidence. Fast needs neither and can skip this index altogether.
	var recordsByFile map[string][]SymbolRecord
	structuralByFile := make(map[string][]structuralSymbol)
	if spec.name == ProfileSyntaxOnly || spec.includeEvidence {
		recordsByFile, err = searchSymbolGroups(ctx, selective.Symbols)
		if err != nil {
			return ProviderSnapshot{}, err
		}
	}
	if spec.name == ProfileSyntaxOnly {
		for filePath, symbols := range recordsByFile {
			if shouldStop() {
				return ProviderSnapshot{}, ctx.Err()
			}
			structuralByFile[filePath] = compactStructuralSymbols(symbols)
		}
	}

	seenRelations := make(map[uint64]struct{})
	externalsByID := make(map[string]ExternalRecord)
	relationsByType := make(map[string]int)
	var symbolsByID map[string]*SymbolRecord
	var filesByID map[string]*FileRecord
	if spec.includeEvidence {
		symbolsByID, filesByID = recordIndexes(selective.Files, recordsByFile, shouldStop)
	}
	emitRelation := func(relation RelationRecord) {
		if !spec.keeps(&relation) {
			return
		}
		if relation.WarningCodes == nil {
			relation.WarningCodes = []string{}
		}
		key := relationDedupKey(relation)
		if _, seen := seenRelations[key]; seen {
			return
		}
		seenRelations[key] = struct{}{}
		for _, id := range []string{relation.FromID, relation.ToID} {
			if strings.HasPrefix(id, "external:") {
				mergeExternalRecord(externalsByID, externalRecordFor(relation, id, symbolsByID, filesByID, nil))
			}
		}
		relationsByType[relation.Type]++
		selective.Relations = append(selective.Relations, relation)
	}
	if spec.name == ProfileSyntaxOnly {
		emitStructuralRelationsCompact(sc.key, selective.Files, structuralByFile, shouldStop, emitRelation)
	} else {
		// Filter, do not re-extract; see the function comment for what this keeps
		// and why. FILE_CHANGES_WITH needs no special case: it is a pairwise fact
		// about two files computed over history independently of the file set, so
		// keeping the pairs whose files are both selected is exactly what a fresh
		// selective build emits.
		// The membership lookup also supplies the existing ID bytes. Borrow
		// from the completed record slices, which cannot grow in this phase.
		selectedIDs := make(map[string]*string, len(selective.Files)+len(selective.Symbols))
		for i := range selective.Files {
			if i%stopPollStride == 0 && shouldStop() {
				break
			}
			id := &selective.Files[i].ID
			selectedIDs[*id] = id
		}
		for i := range selective.Symbols {
			if i%stopPollStride == 0 && shouldStop() {
				break
			}
			id := &selective.Symbols[i].ID
			selectedIDs[*id] = id
		}
		if store != nil {
			for i := range selective.Symbols {
				if i%stopPollStride == 0 && shouldStop() {
					return ProviderSnapshot{}, ctx.Err()
				}
				symbol := &selective.Symbols[i]
				if symbol.ContainerID != "" {
					if id := selectedIDs[symbol.ContainerID]; id != nil {
						symbol.ContainerID = *id
					}
				}
			}
			if err := store.relations(ctx, paths, selectedIDs, stringsForSelection, emitRelation); err != nil {
				return ProviderSnapshot{}, err
			}
		}
		// With a store these are only the freshly computed co-change pairs.
		for _, relation := range full.Relations {
			if shouldStop() {
				break
			}
			if bindSelectedRelation(&relation, selectedIDs) {
				emitRelation(relation)
			}
		}
	}
	// The structural path and the loops above stop without a reason; the
	// context supplies it.
	if err := ctx.Err(); err != nil {
		return ProviderSnapshot{}, err
	}

	externalIDs := make([]string, 0, len(externalsByID))
	for id := range externalsByID {
		externalIDs = append(externalIDs, id)
	}
	sort.Strings(externalIDs)
	for _, id := range externalIDs {
		selective.Externals = append(selective.Externals, externalsByID[id])
	}
	sortSnapshotRelations(selective.Relations)

	warnings := append([]ProviderWarning{}, sc.warnings...)
	// Per-file warnings come next, where a build of the view places them, kept
	// only for the files the view retains.
	for _, warning := range full.Header.Warnings {
		if warning.Code == GoGrammarGapCode && allowedFiles[filepath.ToSlash(filepath.Clean(warning.FilePath))] {
			warnings = append(warnings, warning)
		}
	}
	// The co-change edges filtered above came from the complete graph, so the view
	// is missing them for the same reason it was, and a build of the view would say
	// so in the same place.
	if spec.name != ProfileSyntaxOnly && spec.emits("FILE_CHANGES_WITH") {
		for _, warning := range full.Header.Warnings {
			if warning.Code == CochangeHistoryUnavailableCode {
				warnings = append(warnings, warning)
				break
			}
		}
	}
	// The complete build already folded its relation-phase failures into these
	// records (mergePartialFailures), so filtering them by file is the selective
	// view's whole failure set: the filter itself resolves nothing and cannot fail.
	failures := filterSearchPartialFailures(full.Header.PartialFailures, allowedFiles)
	languageSet := make(map[string]struct{})
	completenessLanguages := make(map[string]LanguageCompleteness)
	for _, file := range selective.Files {
		languageSet[file.Language] = struct{}{}
		completeness := completenessLanguages[file.Language]
		completeness.Files++
		completenessLanguages[file.Language] = completeness
	}
	for _, symbol := range selective.Symbols {
		completeness := completenessLanguages[symbol.Language]
		completeness.Symbols++
		completenessLanguages[symbol.Language] = completeness
	}
	unparsedFiles := make(map[string]bool)
	for _, failure := range failures {
		if failure.Code == "E_FILE_TOO_LARGE" || failure.Code == "E_MINIFIED" {
			unparsedFiles[filepath.ToSlash(filepath.Clean(failure.FilePath))] = true
		}
	}
	parsedFiles := 0
	for _, file := range selective.Files {
		if !unparsedFiles[filepath.ToSlash(filepath.Clean(file.Path))] {
			parsedFiles++
		}
	}
	selective.Header.Languages = sortedKeys(languageSet)
	selective.Header.LanguageTiers = languageTiers(languageSet)
	selective.Header.Warnings = withWarningEffectScopes(warnings)
	selective.Header.PartialFailures = withFailureEffectScopes(failures)
	selective.Header.Stats = ProviderStats{
		Files:           len(selective.Files),
		ParsedFiles:     parsedFiles,
		Symbols:         len(selective.Symbols),
		Relations:       len(selective.Relations),
		PartialFailures: len(failures),
	}
	selective.Header.Completeness = CompletenessReport{
		Languages: completenessLanguages,
		Relations: relationsByType,
		Health:    calculateGraphHealth(selective.Files, failures, selective.Header.Stats),
	}
	degradeForIgnorePolicy(&selective.Header.Completeness, selective.Header.Warnings)
	selective.Header.Stats.CompletenessLevel = selective.Header.Completeness.Health.Status
	selective.Header.TotalsInSummary = false
	return selective, nil
}

// bindSelectedRelation reuses selected IDs and applies the same filter
// to the complete graph: the relation must start at a selected file or symbol and
// end at a selected one or at an `external:` target. An edge into an unselected
// symbol is dropped rather than kept dangling, because a fresh selective build
// never names an unselected symbol either.
func bindSelectedRelation(relation *RelationRecord, selectedIDs map[string]*string) bool {
	from := selectedIDs[relation.FromID]
	if from == nil {
		return false
	}
	if to := selectedIDs[relation.ToID]; to != nil {
		relation.ToID = *to
	} else if !strings.HasPrefix(relation.ToID, "external:") {
		return false
	}
	relation.FromID = *from
	return true
}

// filterSearchPartialFailures keeps the complete build's failures that belong to
// the selection, plus the repository-wide ones that name no file. The complete
// build already merged each file's relation-phase failure into its parse-phase
// record (mergePartialFailures, provider.go), so the selective view reports the
// same single record, carrying both phases' effects, that a full build does.
func filterSearchPartialFailures(failures []PartialFailure, allowedFiles map[string]bool) []PartialFailure {
	filtered := make([]PartialFailure, 0, len(failures))
	for _, failure := range failures {
		if failure.FilePath == "" || allowedFiles[filepath.ToSlash(filepath.Clean(failure.FilePath))] {
			filtered = append(filtered, failure)
		}
	}
	return filtered
}

// LoadOrBuildProviderSnapshot reuses the tree-keyed, option-keyed compressed
// provider snapshot cache shared with search after verifying worktree inputs.
func LoadOrBuildProviderSnapshot(
	ctx context.Context,
	repo, providerVersion string,
	options ProviderSnapshotOptions,
	cacheDir string,
	disableCache bool,
) (ProviderSnapshot, bool, error) {
	snapshot, _, hit, err := LoadFocusedProviderSnapshot(ctx, repo, providerVersion, options, cacheDir, disableCache, SnapshotFocus{})
	return snapshot, hit, err
}

// searchSnapshotKey is deliberately tree-only, not commit-keyed: parsing is a
// pure function of tree content, so any commit whose tree matches an existing
// entry can reuse it (e.g. --allow-empty commits, amends, rebases that don't
// touch content). Commit is provenance metadata carried on the cached value
// and re-stamped to the serving HEAD on load; it never influences the key.
// History-derived FILE_CHANGES_WITH edges are refreshed on each full-profile
// cache load against the serving checkout, rather than reused across histories.
// searchSnapshotKey addresses an entry for the schema THIS build serializes
// under; searchSnapshotKeyForSchema carries the reasoning.
func searchSnapshotKey(absRepo, repositoryKey, providerVersion, tree string, options ProviderSnapshotOptions, contexts ...context.Context) (string, error) {
	return searchSnapshotKeyForSchema(SchemaVersion, absRepo, repositoryKey, providerVersion, tree, options, contexts...)
}

// searchSnapshotKeyForSchema takes the schema version explicitly so a test can
// address the entry a build at another schema would have written. Production
// reaches it only through searchSnapshotKey, which supplies SchemaVersion.
//
// The schema belongs in the ADDRESS and not only in the read-time check: two
// builds at different schema versions otherwise share one artifact path, so each
// one's store overwrites the other's and neither ever gets a warm cache. The
// validity check catches the wrong answer; it cannot stop the mutual eviction
// that produced it, because by then the entry has already been replaced.
func searchSnapshotKeyForSchema(schemaVersion, absRepo, repositoryKey, providerVersion, tree string, options ProviderSnapshotOptions, contexts ...context.Context) (string, error) {
	return searchSnapshotKeyForVersions(searchSnapshotCacheVersion(), schemaVersion, absRepo, repositoryKey, providerVersion, tree, options, contexts...)
}

// searchSnapshotKeyForVersions also takes the cache version explicitly, so a test
// can address the entry an earlier build wrote for the same tree.
func searchSnapshotKeyForVersions(cacheVersion, schemaVersion, absRepo, repositoryKey, providerVersion, tree string, options ProviderSnapshotOptions, contexts ...context.Context) (string, error) {
	ctx := context.Background()
	if len(contexts) > 0 && contexts[0] != nil {
		ctx = contexts[0]
	}
	return searchSnapshotKeyForScope(ctx, cacheVersion, schemaVersion, absRepo, repositoryKey, providerVersion, tree, options, func() string {
		if options.indexScope != "" {
			return options.indexScope
		}
		return cacheCheckoutScope(absRepo, contexts...)
	}, false)
}

// searchSnapshotKeyForScope is the key itself. scope supplies the repository-scope term at the
// point the key hashes it: cacheCheckoutScope for every reader and writer, and an already strictly
// derived term for HeadIndexEntries, which must not key on cacheCheckoutScope's path: fallback.
// strict is set by HeadIndexEntries alone, for the same reason: a tree whose languages cannot be
// listed is then an error rather than the every-language term (writeLanguageRevisionsKey).
func searchSnapshotKeyForScope(ctx context.Context, cacheVersion, schemaVersion, absRepo, repositoryKey, providerVersion, tree string, options ProviderSnapshotOptions, scope func() string, strict bool) (string, error) {
	if options.Worktree {
		return "", errors.New("working-tree snapshots cannot have persistent cache keys")
	}
	policy, err := cachePolicyForOptions(absRepo, options)
	if err != nil {
		return "", err
	}
	hash := sha256.New()
	writeCacheKeyString(hash, "cache-version", cacheVersion)
	if err := writeCacheEngine(hash, options.engineDigest); err != nil {
		return "", err
	}
	writeCacheKeyString(hash, "schema-version", schemaVersion)
	// No checkout path: the entry is content-addressed by the tree, so every
	// worktree and clone of one repository at one tree shares it, and the loader
	// restamps the path-bearing header fields for the checkout it serves
	// (loadCachedSearchSnapshot). The identity term is the repository KEY CLASS:
	// the full gh/<owner>/<name> key, which is what every stored ID embeds, but
	// one term for all local/<basename> keys, whose IDs the loader rewrites into
	// the serving checkout's namespace. See searchCacheRepositoryKeyTerm.
	writeCacheKeyString(hash, "repository-key", searchCacheRepositoryKeyTerm(repositoryKey))
	// The checkout-relative SCOPE is in the key, because a checkout path is not the
	// only thing the path-free key dropped. An explicit `--repo <subdir>` (or
	// ENTIRE_REPO_ROOT) indexes only that subtree, with subdir-relative paths,
	// while the tree term is still the whole repository's HEAD^{tree}, so without
	// this term the subtree snapshot and the root snapshot share one address and
	// each is served as the other: a root query after a subdir one reported a hit
	// with none of the root's symbols. Two worktrees or clones at the same tree and
	// the same prefix still share; that is what the path-free key is for.
	writeCacheKeyString(hash, "repository-scope", scope())
	writeCacheKeyString(hash, "provider-version", providerVersion)
	writeCacheKeyString(hash, "tree", tree)
	// The identity revisions of the tree's languages (identity_keys.go). The
	// extraction pack's namespace is this key without a tree; it must not
	// carry them, since each file's frames are keyed by their own language.
	if tree != "" {
		if err := writeSnapshotRevisionsKey(ctx, hash, absRepo, tree, strict); err != nil {
			return "", err
		}
	}
	writeCacheKeyString(hash, "profile", string(options.Profile))
	writeCacheKeyString(hash, "max-parse-bytes", fmt.Sprintf("%d", options.MaxParseBytes))
	// The resolved file cap SHAPES THE GRAPH: a run capped at N files produces a snapshot missing
	// everything past N, and without the cap in the key that truncated snapshot is served to a later
	// uncapped caller. Measured on this repo: a cap-5 build wrote 28 symbols, and the next uncapped
	// search was served those 28 instead of rebuilding to 5740 — 99.5% of the graph silently absent.
	// One capped ingest therefore poisons every later query on the same tree.
	//
	// RESOLVED, not raw: the cap that shaped the build is resolveMaxSourceFiles(options.MaxFiles),
	// which falls back to ENTIRE_GRAPH_MAX_FILES and then to the default. Hashing options.MaxFiles
	// left the env var out of the key entirely, so an ENTIRE_GRAPH_MAX_FILES=1 index and an uncapped
	// search both keyed on max-files=0 and shared an entry — the exact poisoning this term exists to
	// prevent, just reached by the other half of the same input.
	//
	// It cuts both ways, which is why the term has to be the resolved value rather than a lower
	// bound: an entry built with a HIGHER cap also survives a later LOWERED one, handing back more
	// of the tree than the caller asked to see. Neither direction announces itself.
	writeCacheKeyString(hash, "max-files", fmt.Sprintf("%d", resolveMaxSourceFiles(options.MaxFiles)))
	onlyFiles := append([]string(nil), options.OnlyFiles...)
	sort.Strings(onlyFiles)
	writeCacheKeyString(hash, "only-files", "begin")
	for _, filePath := range onlyFiles {
		writeCacheKeyString(hash, "only-file", filepath.ToSlash(filepath.Clean(filePath)))
	}
	// The repo-root .graphignore is applied implicitly, so it must key the entry
	// exactly as an explicit --ignore-file does. Without it, editing
	// .graphignore against an unchanged tree hits the old entry and the new
	// rules silently do nothing.
	// The built-in credential-store deny is applied implicitly too, after the
	// repository's own exclude files, so it keys the entry for the same reason
	// .graphignore does: it decides which files the snapshot may contain, and
	// therefore which files the ranked payload, the snippets and the context blocks
	// can quote. See builtinSecretRulesDigest.
	writeCacheKeyString(hash, "builtin-secret-rules", builtinSecretRulesDigest())
	policy.writeCacheKey(hash)
	return hex.EncodeToString(hash.Sum(nil)), nil
}

// validCachedSearchSnapshot deliberately does not compare commit: the cache is
// tree-keyed, so an entry built at a different commit sharing this tree is a
// valid hit. Callers that serve a cached snapshot re-stamp the commit to the
// serving HEAD via restampCachedSearchSnapshotCommit before returning it;
// other call sites (e.g. PreindexProviderSnapshot's persisted-entry check)
// use this function only as a persistence check and never hand the cached
// value back to a caller, so they have no re-stamping to do.
func validCachedSearchSnapshot(cache cachedSearchSnapshot, repositoryKey, providerVersion, tree string, options ProviderSnapshotOptions) bool {
	return cache.CacheVersion == searchSnapshotCacheVersion() &&
		// The stored header records the schema its records were serialized under, and
		// nothing else here separates two schemas: searchSnapshotCacheVersion tracks
		// the caching machinery, and providerVersion is the constant "dev" for every
		// local build and "v0.0.0-ci" for every non-tag CI build. Without this clause
		// a binary at schema N serves a snapshot built at schema N-1 as its own.
		cache.Snapshot.Header.SchemaVersion == SchemaVersion &&
		cache.ProviderVersion == providerVersion &&
		cache.Tree == tree &&
		cache.Profile == options.Profile &&
		cache.MaxParseBytes == options.MaxParseBytes &&
		cache.Snapshot.Header.RepoKey == repositoryKey &&
		// Both identity gates remain required: RepoKey is the namespace every stored
		// ID embeds, so an entry is served only after loadCachedSearchSnapshot has
		// rebound it to the serving checkout's key, while Worktree prevents a
		// retired working-tree entry from ever serving a committed-tree request.
		cache.Worktree == options.Worktree &&
		cache.Snapshot.Header.Tree == tree &&
		cache.Snapshot.Header.Provider == ProviderName &&
		cache.Snapshot.Header.ProviderVersion == providerVersion &&
		cache.Snapshot.Header.Profile == string(options.Profile)
}

// restampCachedSearchSnapshotCommit rewrites a loaded cache entry's commit
// provenance to the commit we are actually serving. Tree determines the
// parsed graph, so a same-tree cache hit from a different (empty, amended,
// rebased) commit is exactly correct content-wise; commit is provenance
// metadata layered on top and must reflect the serving HEAD, never the
// possibly-stale commit recorded when the entry was built. This is not just
// provenance cosmetics: query time also reads Header.Commit back out as the
// git treeish for content reads (see openSearchContentReader in search.go),
// so serving a stale commit here could point those reads at a dangling or
// wrong revision.
func restampCachedSearchSnapshotCommit(cache cachedSearchSnapshot, commit string) cachedSearchSnapshot {
	cache.Commit = commit
	cache.Snapshot.Header.Commit = commit
	return cache
}

// cacheCheckoutScope is the checkout-relative scope term of the committed-tree
// cache keys: Git's --show-prefix of absRepo ("" at a checkout's top level,
// "pkg/" for a `--repo <top>/pkg` run), which is what decides the subtree a build
// lists and the coordinates its paths are written in. It is identical across
// worktrees and clones of one repository, so they keep sharing entries. When Git
// cannot answer (or may not be run on this metadata), the term falls back to the
// absolute path: that entry is then private to the directory, never shared with a
// scope it might not match.
func cacheCheckoutScope(absRepo string, contexts ...context.Context) string {
	if absRepo == "" {
		return "path:"
	}
	ctx := context.Background()
	if len(contexts) > 0 && contexts[0] != nil {
		ctx = contexts[0]
	}
	if gitMetadataSafeForSubprocessContext(ctx, absRepo) {
		if prefix, err := gitutil.RepoPrefix(ctx, absRepo); err == nil {
			return "prefix:" + filepath.ToSlash(prefix)
		}
	}
	return "path:" + filepath.Clean(absRepo)
}

// cacheCheckoutScopeStrict is cacheCheckoutScope for a caller that keeps the answer it keys: metadata
// git may not run on, or a failed `--show-prefix`, is an error rather than the path: fallback, so a
// transient failure cannot be recorded as a different entry key.
func cacheCheckoutScopeStrict(ctx context.Context, absRepo string) (string, error) {
	if !gitMetadataSafeForSubprocessContext(ctx, absRepo) {
		return "", gitMetadataRefusalError(absRepo)
	}
	prefix, err := gitutil.RepoPrefix(ctx, absRepo)
	if err != nil {
		return "", err
	}
	return "prefix:" + filepath.ToSlash(prefix), nil
}

// searchCacheRepositoryKeyTerm is the repository-identity term of a search
// snapshot key. A gh/<owner>/<name> key is globally unique and is hashed as is.
// Every local/<basename> key hashes to one term: two remote-less clones of one
// tree under different directory names parse identically except for the ID
// namespace, which rebindCachedSearchSnapshot rewrites, so they can share an
// entry. Sharing is sound because the cache is per user and the tree hash is a
// content address: nothing in the entry is a function of anything but the tree,
// the keyed options, and the namespace being rewritten.
func searchCacheRepositoryKeyTerm(repositoryKey string) string {
	if strings.HasPrefix(repositoryKey, "local/") {
		return "local/"
	}
	return repositoryKey
}

// loadCachedSearchSnapshot reads one entry and, when it is valid for this
// request, returns it bound to the checkout serving it. A read or validation
// failure is a miss: the cache is optional on every path that consults it.
func loadCachedSearchSnapshot(
	entry cacheEntry,
	absRepo, commit, repositoryKey, providerVersion, tree string,
	options ProviderSnapshotOptions,

	contexts ...context.Context,
) (cachedSearchSnapshot, bool) {
	if options.indexSpool != nil {
		ctx := options.indexSpool.ctx
		if len(contexts) > 0 && contexts[0] != nil {
			ctx = contexts[0]
		}
		return readIndexSummary(ctx, entry, absRepo, commit, repositoryKey, providerVersion, tree, options)
	}
	cached, err := readSearchSnapshotPreferringStore(entry, repositoryKey, contexts...)
	if err != nil {
		options.cacheDamage.record(err)
		return cachedSearchSnapshot{}, false
	}
	return bindCachedSearchSnapshot(cached, storedRelationCountsOf(cached.Snapshot.Relations),
		absRepo, commit, repositoryKey, providerVersion, tree, options, contexts...)
}

// storedRelationCounts are the relation counts of a cache entry as stored,
// before the post-load chain replaces its FILE_CHANGES_WITH relations with
// fresh history. The chain takes them as inputs rather than reading
// len(Relations), so a loader that holds only part of the relations still
// reports the whole snapshot's Stats.Relations.
type storedRelationCounts struct {
	total           int
	fileChangesWith int
}

// storedRelationCountsOf counts a complete relation slice.
func storedRelationCountsOf(relations []RelationRecord) storedRelationCounts {
	counts := storedRelationCounts{total: len(relations)}
	for index := range relations {
		if relations[index].Type == "FILE_CHANGES_WITH" {
			counts.fileChangesWith++
		}
	}
	return counts
}

// bindCachedSearchSnapshot is the post-load chain every cache read applies
// once its entry is decoded: the scope check, the local/ namespace rebind, the
// validity check, the commit restamp and, on the full profile, the
// FILE_CHANGES_WITH refresh with its warning retirement. A history read that
// fails is a miss. The full load and the focused sidecar load
// (search_store_focus.go) both go through it, so neither can drift from the
// other. stored carries the entry's relation counts; Stats.Relations is
// derived from them, never from len(cached.Snapshot.Relations).
func bindCachedSearchSnapshot(
	cached cachedSearchSnapshot,
	stored storedRelationCounts,
	absRepo, commit, repositoryKey, providerVersion, tree string,
	options ProviderSnapshotOptions,
	contexts ...context.Context,
) (cachedSearchSnapshot, bool) {
	var ok bool
	cached, ok = bindSearchIdentity(cached, absRepo, commit, repositoryKey, providerVersion, tree, options, contexts...)
	if !ok {
		return cachedSearchSnapshot{}, false
	}
	if options.Profile == ProfileFull {
		ctx := context.Background()
		if len(contexts) > 0 && contexts[0] != nil {
			ctx = contexts[0]
		}
		if !gitMetadataSafeForSubprocessContext(ctx, absRepo) {
			return cachedSearchSnapshot{}, false
		}
		cochanges, historyErr := gitutil.FileCochanges(ctx, absRepo, commit, 256)
		if historyErr != nil || ctx.Err() != nil {
			// An unavailable refresh must not be presented as a hit whose
			// history edges disappeared. Fall back through the ordinary build.
			return cachedSearchSnapshot{}, false
		}
		// The pairs were read just above, so this cannot report unavailable history.
		history, _ := fileChangesWithRelations(ctx, absRepo, commit, repositoryKey, cached.Snapshot.Files, &capturedFileCochanges{pairs: cochanges})
		cached.Snapshot.Relations = spliceFileChangesWithRelations(cached.Snapshot.Relations, history)
		refreshHistoryCounts(&cached.Snapshot.Header, stored, len(history))
	}
	return cached, true
}

// Stream replay uses the same provenance checks but needs the original
// relation order and the history captured by the records transaction.
func bindSearchIdentity(cached cachedSearchSnapshot, absRepo, commit, repositoryKey, providerVersion, tree string,
	options ProviderSnapshotOptions, contexts ...context.Context) (cachedSearchSnapshot, bool) {
	// Restamp the root only between checkouts of the same scope. The key already
	// separates scopes; this keeps a hand-edited, colliding or pre-scope entry from
	// being adopted by a checkout whose subtree it does not describe. Same root
	// means same checkout, so the scope lookup is paid only on a cross-checkout hit.
	if cached.Snapshot.Header.RepoRoot != absRepo && cached.RepoScope != cacheCheckoutScope(absRepo, contexts...) {
		return cachedSearchSnapshot{}, false
	}
	cached = rebindCachedSearchSnapshot(cached, absRepo, repositoryKey)
	if !validCachedSearchSnapshot(cached, repositoryKey, providerVersion, tree, options) {
		return cachedSearchSnapshot{}, false
	}
	// The cache key is tree-only: a hit may have been built for a different
	// commit that shares this tree. The parsed graph is exactly correct, but
	// commit provenance must reflect the HEAD we are serving right now.
	return restampCachedSearchSnapshotCommit(cached, commit), true
}

// Refresh only the history contribution. A successful history read, even
// one with no pairs, retires an earlier history-unavailable warning.
func refreshHistoryCounts(header *SnapshotHeader, stored storedRelationCounts, current int) {
	header.Warnings = withoutWarningCode(header.Warnings, CochangeHistoryUnavailableCode)
	header.Stats.Relations = stored.total - stored.fileChangesWith + current
	counts := make(map[string]int, len(header.Completeness.Relations))
	for kind, count := range header.Completeness.Relations {
		if kind != "FILE_CHANGES_WITH" {
			counts[kind] = count
		}
	}
	if current > 0 {
		counts["FILE_CHANGES_WITH"] = current
	}
	header.Completeness.Relations = counts
}

// spliceFileChangesWithRelations returns relations, which are in snapshot order
// (sorted by the concatenation Type+FromID+ToID), with every FILE_CHANGES_WITH
// record replaced by history, in exactly the order re-sorting them all gives.
//
// Re-sorting every relation on every full-profile hit cost more than the
// history lookup it served. It is also unnecessary: the history records share
// one type, and no other type is a prefix of FILE_CHANGES_WITH or has it as a
// prefix, so every other record orders against them on its type alone and they
// form one contiguous block. Replacing that block with the history, sorted by
// the same key, is the full sort's answer; an unchanged block needs no work.
//
// The key is the concatenation itself, never a (Type, FromID, ToID) tuple: the
// two disagree when one ID is a prefix of another (…:Foo and …:FooBar), and the
// snapshot bytes follow the concatenation. Keys are unique (dedupeRelations
// keeps one record per edge, and history has one record per file pair), so the
// sorted order is unique too. Where the block argument does not hold, a type
// related to FILE_CHANGES_WITH by prefix or a block that is not contiguous, this
// falls back to the full re-sort.
func spliceFileChangesWithRelations(relations, history []RelationRecord) []RelationRecord {
	const historyType = "FILE_CHANGES_WITH"
	resort := func() []RelationRecord {
		refreshed := make([]RelationRecord, 0, len(relations))
		for _, relation := range relations {
			if relation.Type != historyType {
				refreshed = append(refreshed, relation)
			}
		}
		refreshed = append(refreshed, history...)
		sortSnapshotRelations(refreshed)
		return refreshed
	}
	sorted := slices.Clone(history)
	sortSnapshotRelations(sorted)
	start, end, insert := -1, -1, len(relations)
	for index := range relations {
		kind := relations[index].Type
		if kind == historyType {
			if start < 0 {
				start = index
			} else if end != index {
				return resort()
			}
			end = index + 1
			continue
		}
		if strings.HasPrefix(historyType, kind) || strings.HasPrefix(kind, historyType) {
			return resort()
		}
		if kind > historyType && insert == len(relations) {
			insert = index
		}
	}
	if start < 0 {
		start, end = insert, insert
	}
	unchanged := relations != nil && end-start == len(sorted)
	for offset := 0; unchanged && offset < len(sorted); offset++ {
		unchanged = reflect.DeepEqual(relations[start+offset], sorted[offset])
	}
	if unchanged {
		return relations
	}
	refreshed := make([]RelationRecord, 0, len(relations)-(end-start)+len(sorted))
	refreshed = append(refreshed, relations[:start]...)
	refreshed = append(refreshed, sorted...)
	return append(refreshed, relations[end:]...)
}

// withoutWarningCode returns warnings minus every warning with code, without
// mutating the input. A nil or empty input is returned unchanged.
func withoutWarningCode(warnings []ProviderWarning, code string) []ProviderWarning {
	for index, warning := range warnings {
		if warning.Code != code {
			continue
		}
		kept := append([]ProviderWarning{}, warnings[:index]...)
		for _, rest := range warnings[index+1:] {
			if rest.Code != code {
				kept = append(kept, rest)
			}
		}
		return kept
	}
	return warnings
}

// rebindCachedSearchSnapshot adopts an entry, which may have been written from
// another worktree or clone of the same tree, for the checkout at repoRoot.
//
// Header.RepoRoot is the only absolute path an entry carries: file, symbol,
// relation, evidence and failure paths are repository-relative, and
// TestSearchCacheEntryCarriesNoCheckoutPathButTheHeader pins that. It is not
// cosmetic. Search reports it as repo_root, and def, neighbors and impact open
// their git readers and quote source through it (callsite.go), so a stale root
// would read another checkout's files.
//
// A local/<basename> namespace is rewritten to the serving checkout's. Every
// repository ID is symbolID/fileID: the key, a colon, and a key-independent
// remainder, so a prefix rewrite reproduces what a cold build here would emit,
// and it preserves every ordering a snapshot relies on (all rewritten IDs share
// one prefix, and that prefix still sorts after `external:`). A gh/ key is never
// rewritten: it is in the cache key, so an entry under another one never loads.
func rebindCachedSearchSnapshot(cache cachedSearchSnapshot, repoRoot, repositoryKey string) cachedSearchSnapshot {
	cache.Snapshot.Header.RepoRoot = repoRoot
	from := cache.Snapshot.Header.RepoKey
	if from == repositoryKey || !strings.HasPrefix(from, "local/") || !strings.HasPrefix(repositoryKey, "local/") {
		return cache
	}
	rename := localIDRewriter(from, repositoryKey)
	snapshot := &cache.Snapshot
	snapshot.Header.RepoKey = repositoryKey
	for index := range snapshot.Files {
		snapshot.Files[index].ID = rename(snapshot.Files[index].ID)
	}
	for index := range snapshot.Symbols {
		symbol := &snapshot.Symbols[index]
		symbol.ID = rename(symbol.ID)
		symbol.ContainerID = rename(symbol.ContainerID)
	}
	for index := range snapshot.Relations {
		relation := &snapshot.Relations[index]
		relation.FromID = rename(relation.FromID)
		relation.ToID = rename(relation.ToID)
	}
	// External IDs are `external:` and carry no namespace; renaming them is a
	// no-op kept so the rewrite covers every ID field the snapshot has.
	for index := range snapshot.Externals {
		snapshot.Externals[index].ID = rename(snapshot.Externals[index].ID)
	}
	return cache
}

// localIDRewriter rewrites only the repository prefix, leaving external IDs alone.
func localIDRewriter(from, repositoryKey string) func(string) string {
	prefix := from + ":"
	return func(id string) string {
		if strings.HasPrefix(id, prefix) {
			return repositoryKey + ":" + id[len(prefix):]
		}
		return id
	}
}

func readSearchSnapshot(entry cacheEntry) (cachedSearchSnapshot, error) {
	return readSearchSnapshotProjection(entry, nil)
}

func readSearchSnapshotProjection(entry cacheEntry, summary *indexProjection) (cachedSearchSnapshot, error) {
	file, err := entry.open()
	if err != nil {
		return cachedSearchSnapshot{}, err
	}
	defer file.Close()
	reader, err := gzip.NewReader(file)
	if err != nil {
		return cachedSearchSnapshot{}, err
	}
	defer reader.Close()
	var cache cachedSearchSnapshot
	if summary != nil {
		if err := decodeIndexProjection(reader, &cache, summary); err != nil {
			return cachedSearchSnapshot{}, err
		}
		restampIdentityRevision(&cache.Snapshot.Header)
		return cache, nil
	}
	if err := decodeCacheValue(reader, &cache); err != nil {
		return cachedSearchSnapshot{}, err
	}
	restoreCachedSearchInternals(&cache)
	restampIdentityRevision(&cache.Snapshot.Header)
	return cache, nil
}

// ErrTruncatedSnapshotNotCacheable is returned when a caller tries to persist a
// snapshot marked as stopped before it completed (AnalysisBudgetExceededCode).
// The search cache is keyed by tree and by the options that SHAPE the graph, so
// a stored truncation would be served to every later query on this tree as
// though it were the complete index, and its missing symbols would read as
// confident negatives. The check lives in the writers rather than at the call
// sites so that a new call site cannot reintroduce the hole.
var ErrTruncatedSnapshotNotCacheable = errors.New("refusing to cache a truncated snapshot (E_ANALYSIS_BUDGET_EXCEEDED)")

// CacheEntryRebuiltCode is the run warning on a snapshot that was rebuilt
// because its cache entry was present but could not be read: truncated,
// corrupted, or unreadable. The answer is the rebuilt one and is complete; the
// warning says why the call took a build's time instead of a hit's.
const CacheEntryRebuiltCode = "W_CACHE_ENTRY_REBUILT"

// SnapshotNotCachedCode is the run warning `index` adds when the snapshot it
// built carries a run-dependent failure (snapshotRunDependent) and was
// therefore not persisted: the next run parses the tree again instead of
// replaying this run's timeout.
const SnapshotNotCachedCode = "W_SNAPSHOT_NOT_CACHED"

// cacheDamageNote holds the first error of a search cache entry that was
// present but could not be read. A missing entry is an ordinary miss.
type cacheDamageNote struct {
	err error
}

func (note *cacheDamageNote) record(err error) {
	if note == nil || note.err != nil || err == nil || errors.Is(err, fs.ErrNotExist) {
		return
	}
	note.err = err
}

// annotate returns snapshot with a CacheEntryRebuiltCode warning when damage
// was recorded. The slice is fresh, as in withSearchStoreUnavailable.
func (note *cacheDamageNote) annotate(snapshot ProviderSnapshot) ProviderSnapshot {
	if note == nil || note.err == nil {
		return snapshot
	}
	for _, warning := range snapshot.Header.Warnings {
		if warning.Code == CacheEntryRebuiltCode {
			return snapshot
		}
	}
	warnings := make([]ProviderWarning, 0, len(snapshot.Header.Warnings)+1)
	warnings = append(warnings, snapshot.Header.Warnings...)
	snapshot.Header.Warnings = append(warnings, ProviderWarning{
		Code:                 CacheEntryRebuiltCode,
		Severity:             "warning",
		EffectOnCompleteness: "none: a cache entry could not be used, so this answer comes from a rebuild",
		EffectScope:          DiagnosticEffectScope(CacheEntryRebuiltCode, ""),
		Detail:               note.err.Error(),
	})
	return snapshot
}

func withSnapshotNotCached(snapshot ProviderSnapshot) ProviderSnapshot {
	warnings := make([]ProviderWarning, 0, len(snapshot.Header.Warnings)+1)
	warnings = append(warnings, snapshot.Header.Warnings...)
	snapshot.Header.Warnings = append(warnings, ProviderWarning{
		Code:                 SnapshotNotCachedCode,
		Severity:             "warning",
		EffectOnCompleteness: "none beyond the partial failures listed: a transient failure prevented caching this snapshot",
		EffectScope:          DiagnosticEffectScope(SnapshotNotCachedCode, ""),
	})
	return snapshot
}

// ErrRunDependentSnapshotNotCacheable is returned when a caller tries to persist
// a snapshot carrying a failure of the run rather than of the tree
// (snapshotRunDependent). Stored, it would be served as
// this tree's answer until --force, while the file it lost parses cleanly on
// the next run. It is refused in the same writers as a truncation.
var ErrRunDependentSnapshotNotCacheable = errors.New("refusing to cache a snapshot with a run-dependent failure")

// readSearchSnapshotPreferringStore answers from the sqlite sidecar when the
// store is enabled (ENTIRE_GRAPH_SEARCH_STORE, on unless set to 0) and the sidecar matches the
// entry, and otherwise from the gz JSON entry. The sidecar exists because the
// monolithic JSON decode is the single largest cost of a warm query; the gz
// entry remains authoritative and every sidecar problem is a silent fallback.
func readSearchSnapshotPreferringStore(entry cacheEntry, repositoryKey string, contexts ...context.Context) (cachedSearchSnapshot, error) {
	ctx := context.Background()
	if len(contexts) > 0 && contexts[0] != nil {
		ctx = contexts[0]
	}
	// Prefer the projection so a warm index validates its rows during the
	// normal full load. A broken projection still leaves the shared store.
	if strings.HasPrefix(repositoryKey, "local/") {
		store := localSearchStoreEntry(entry, repositoryKey)
		if cache, ok := loadSearchStoreForEntry(ctx, entry, store); ok && cache.Snapshot.Header.RepoKey == repositoryKey {
			return cache, nil
		}
	}
	if cache, ok := loadSearchStoreForEntry(ctx, entry, searchStoreEntryFor(entry)); ok {
		return cache, nil
	}
	return readSearchSnapshot(entry)
}

func writeSearchSnapshot(entry cacheEntry, cache cachedSearchSnapshot) error {
	if err := refuseTruncatedSnapshot(cache); err != nil {
		return err
	}
	return entry.write("snapshot", cache)
}

// refuseTruncatedSnapshot is the single place the truncation refusal lives, and
// EVERY snapshot writer calls it. It is a shared helper rather than one check
// inside writeSearchSnapshot because that is exactly how the hole came back:
// writeSearchSnapshotAndStore and persistVerifiedSearchSnapshot were both
// added later and both go straight to entry.writeDigest, so a check that lived
// only in writeSearchSnapshot protected one of three paths.
// TestEverySearchSnapshotWriterRefusesATruncatedSnapshot enumerates them.
//
// It also refuses a run-dependent snapshot (ErrRunDependentSnapshotNotCacheable),
// and one holding a language its key does not cover (ErrLanguageOutsideCacheKey),
// for the same reason and through the same writers.
func refuseTruncatedSnapshot(cache cachedSearchSnapshot) error {
	if partialFailuresTruncated(cache.Snapshot.Header.PartialFailures) {
		return ErrTruncatedSnapshotNotCacheable
	}
	if partialFailuresRunDependent(cache.Snapshot.Header.PartialFailures) {
		return ErrRunDependentSnapshotNotCacheable
	}
	if cache.Snapshot.Header.hasIndexedCheckout() {
		// Composite keys include every language revision.
		return nil
	}
	return refuseUncoveredLanguages(cache.Tree, cache.Snapshot.Header.Languages)
}

// searchSnapshotCountsMaxBytes bounds a counts file read; the file is two small integers.
const searchSnapshotCountsMaxBytes = 4 << 10

// searchSnapshotCounts is a complete entry's size as `index` reports it in counts: symbol nodes
// and relations. It is stored beside the entry as raw JSON, so the status line reads it without
// decoding the entry.
type searchSnapshotCounts struct {
	External  bool               `json:"external_retention,omitempty"`
	Retention *snapshotRetention `json:"retention,omitempty"`
	Symbols   *int               `json:"symbols"`
	Relations *int               `json:"relations"`
}

// searchSnapshotCountsEntryFor is the ONE place the counts file's name is derived from its entry:
// the entry's relative path with .counts.json replacing .json.gz, as searchStoreEntryFor derives
// the sqlite sidecar. It does not end in .json.gz, so it is never taken for an entry.
func searchSnapshotCountsEntryFor(entry cacheEntry) cacheEntry {
	counts := entry
	counts.relative = strings.TrimSuffix(entry.relative, ".json.gz") + ".counts.json"
	return counts
}

// writeSearchSnapshotCounts records cache.Snapshot.Header.Stats' symbol and relation counts beside
// a COMPLETE entry, through the confined entry directory (ADR 0004). Every complete entry writer
// calls it only once the entry has landed (renamed into place, and for `index` verified), so the
// counts never describe a build that was not published; a render between the two renames sees
// the previous counts or none. A selective view must never reach it, since its stats count a
// subset. It calls refuseTruncatedSnapshot itself and writes nothing on a refusal, so a caller
// that does not refuse first (the index hit's backfill) is guarded too. It is best effort: its
// error never fails a write, an `index` or a lookup. A failed write only leaves the status line
// without a size (on Windows a render holding the old file open can make the replacing rename
// fail).
func writeSearchSnapshotCounts(entry cacheEntry, cache cachedSearchSnapshot) error {
	_, err := updateSearchSnapshotCounts(entry, cache, nil)
	return err
}

// A forced rewrite replaces both sources of the original checkout. Read
// its claims under the key lock before either rename, just as on a hit.
// Recovered records have no totals so publication always repairs the pair.
func snapshotClaims(ctx context.Context, entry cacheEntry, cache cachedSearchSnapshot) *searchSnapshotCounts {
	if !strings.HasPrefix(cache.Snapshot.Header.RepoKey, "local/") {
		return nil
	}
	dir, err := openCacheEntryDirectory(entry)
	if err != nil {
		return nil
	}
	defer dir.Close()
	key := strings.TrimSuffix(filepath.Base(entry.relative), ".json.gz")
	if _, err := dir.Lstat(key + ".json.gz"); errors.Is(err, fs.ErrNotExist) {
		if _, err := dir.Lstat(key + ".sqlite"); errors.Is(err, fs.ErrNotExist) {
			return nil
		}
	}
	return recoverSnapshotClaims(ctx, dir, key, cache.Tree)
}

func recoverSnapshotClaims(ctx context.Context, dir *os.Root, key, tree string) *searchSnapshotCounts {
	name := key + ".counts.json"
	prior := readRetentionCounts(dir, name)
	if !prior.needsOwnership() && prior.Retention.Tree == tree && strings.HasPrefix(prior.Retention.Header.RepoKey, "local/") {
		return prior
	}
	if saved := savedLocalClaims(dir, key, tree); saved != nil {
		return &searchSnapshotCounts{Retention: saved}
	}
	meta := legacyRetention(ctx, dir, key)
	if meta != nil && meta.Tree == tree && strings.HasPrefix(meta.Header.RepoKey, "local/") {
		return &searchSnapshotCounts{Retention: meta}
	}
	return nil
}

func savedLocalClaims(dir *os.Root, key, tree string) *snapshotRetention {
	// An unreadable pointer need not mean the separate list was lost.
	// A padded record may also contain intact claims. Keep reads bounded.
	for _, file := range []string{key + ".counts.json", key + ".owners.json"} {
		saved := readCountsFile(dir, file, maxRetentionBytes)
		if !saved.needsOwnership() && saved.Retention.Tree == tree && strings.HasPrefix(saved.Retention.Header.RepoKey, "local/") {
			return saved.Retention
		}
	}
	return nil
}

// Report a new repository claim separately from a change to totals or
// another checkout joining the same common directory.
func updateSearchSnapshotCounts(entry cacheEntry, cache cachedSearchSnapshot, hit context.Context) (bool, error) {
	if err := refuseTruncatedSnapshot(cache); err != nil {
		return false, err
	}
	stats := cache.Snapshot.Header.Stats
	counts := searchSnapshotCountsEntryFor(entry)
	directory, err := openCacheEntryDirectory(counts)
	if err != nil {
		return false, err
	}
	defer directory.Close()
	record := searchSnapshotCounts{Symbols: &stats.Symbols, Relations: &stats.Relations}
	name := filepath.Base(counts.relative)
	prior := cache.priorCounts
	if hit != nil && strings.HasPrefix(cache.Snapshot.Header.RepoKey, "local/") {
		prior = recoverSnapshotClaims(hit, directory, name[:64], cache.Tree)
	} else if prior == nil {
		prior = readRetentionCounts(directory, name)
	}
	var meta *snapshotRetention
	if prior != nil {
		meta = prior.Retention
	}
	header := cache.Snapshot.Header
	newGroup := false
	if strings.HasPrefix(header.RepoKey, "local/") {
		if hit != nil && meta == nil {
			return false, errors.New("cannot recover original snapshot ownership")
		}
		owner, ok := localConsumer(header.RepoRoot, cache.RepoScope, header.RepoKey)
		if !ok {
			return false, errors.New("cannot identify checkout")
		}
		if meta == nil || meta.Tree != cache.Tree {
			meta = &snapshotRetention{Tree: cache.Tree, Header: retentionHeader{RepoKey: header.RepoKey, RepoRoot: header.RepoRoot}}
		}
		updated := *meta
		updated.Scope = cache.RepoScope
		if !slices.Contains(meta.Consumers, owner) {
			newGroup = hit != nil && !slices.ContainsFunc(meta.Consumers, func(old snapshotConsumer) bool { return old.Group == owner.Group })
			updated.Consumers = append(meta.Consumers, owner)
		}
		record.Retention = &updated
	} else if cache.Tree != "" && header.RepoKey != "" {
		record.Retention = &snapshotRetention{Tree: cache.Tree, Scope: cache.RepoScope, Header: retentionHeader{RepoKey: header.RepoKey, RepoRoot: header.RepoRoot}}
	}
	if reflect.DeepEqual(prior, &record) {
		return false, nil
	}
	if err := publishCounts(directory, name, record); err != nil {
		return false, err
	}
	return newGroup, nil
}

// Counts have a fixed read limit. Keep a complete list even when many
// checkouts share an entry. Never turn a partial list into ownership.
func publishCounts(dir *os.Root, name string, record searchSnapshotCounts) error {
	record.External = false
	data, err := json.Marshal(record)
	if err != nil {
		return err
	}
	// A snapshot header names only one checkout. Keep the shared list
	// recoverable even if the small counts record is damaged. When it
	// fits, the inline record remains authoritative if the list is lost.
	shared := record.Retention != nil && len(record.Retention.Consumers) > 1
	if record.Retention != nil && len(record.Retention.Consumers) == 1 {
		// Refresh the saved list when a shared entry loses its penultimate
		// owner. The snapshot itself may still name the departed checkout.
		_, err := dir.Lstat(name[:64] + ".owners.json")
		shared = err == nil
	}
	if len(data) > searchSnapshotCountsMaxBytes || shared {
		if len(data) > maxRetentionBytes {
			return errors.New("cache ownership exceeds limit")
		}
		if err := writeCacheMetadata(dir, name[:64]+".owners.json", data); err != nil {
			return err
		}
	}
	if len(data) > searchSnapshotCountsMaxBytes {
		record.External = true
		record.Retention = nil
		data, err = json.Marshal(record)
		if err != nil {
			return err
		}
	}
	return writeCacheMetadata(dir, name, data)
}

func writeCacheMetadata(directory *os.Root, name string, data []byte) error {
	temporary, temporaryName, err := createRootTemp(directory, "counts")
	if err != nil {
		return err
	}
	defer directory.Remove(temporaryName)
	if err := temporary.Chmod(0600); err != nil {
		temporary.Close()
		return err
	}
	if _, err := temporary.Write(data); err != nil {
		temporary.Close()
		return err
	}
	if err := temporary.Close(); err != nil {
		return err
	}
	return directory.Rename(temporaryName, name)
}

// readSearchSnapshotCounts reads the counts file beside entry through the cache root, bounded at
// searchSnapshotCountsMaxBytes. Anything but a regular file holding both counts, neither negative,
// is ok=false. The path is Lstat'ed through the root and opened only when it is a regular file, as
// exists() checks an entry, because opening a FIFO there would block the render that reads it.
func readSearchSnapshotCounts(entry cacheEntry) (symbols, relations int, ok bool) {
	path := searchSnapshotCountsEntryFor(entry)
	root, err := os.OpenRoot(path.root)
	if err != nil {
		return 0, 0, false
	}
	defer root.Close()
	if info, err := root.Lstat(path.relative); err != nil || !info.Mode().IsRegular() {
		return 0, 0, false
	}
	file, err := openRootBoundedRegularFile(root, path.relative)
	if err != nil {
		return 0, 0, false
	}
	defer file.Close()
	if info, err := file.Stat(); err != nil || !info.Mode().IsRegular() {
		return 0, 0, false
	}
	data, err := io.ReadAll(io.LimitReader(file, searchSnapshotCountsMaxBytes+1))
	if err != nil || len(data) > searchSnapshotCountsMaxBytes {
		return 0, 0, false
	}
	var counts searchSnapshotCounts
	if json.Unmarshal(data, &counts) != nil || counts.Symbols == nil || counts.Relations == nil ||
		*counts.Symbols < 0 || *counts.Relations < 0 {
		return 0, 0, false
	}
	return *counts.Symbols, *counts.Relations, true
}

// writeSearchSnapshotAndStore persists a COMPLETE entry plus its sqlite
// sidecar. Derived selective views stay on writeSearchSnapshot: they are small
// per-query artifacts whose JSON decode was never the cost the store exists to
// remove, so building a store there would spend the build and the disk on
// queries that had no problem. The sidecar never fails the write: the gz entry
// is authoritative, and writeSearchStoreSidecar removes any previous sidecar
// on failure so a stale one cannot outlive the entry it mirrored (readers also
// verify the embedded digest). Its error is returned apart from the entry's,
// as storeErr, for the caller to surface (withSearchStoreUnavailable).
func writeSearchSnapshotAndStore(ctx context.Context, entry cacheEntry, cache cachedSearchSnapshot) (storeErr, err error) {
	if err := refuseTruncatedSnapshot(cache); err != nil {
		return nil, err
	}
	cache.priorCounts = snapshotClaims(ctx, entry, cache)
	digest, err := entry.writeDigest("snapshot", cache)
	if err != nil {
		return nil, err
	}
	// Best effort, and only once the entry has landed (see writeSearchSnapshotCounts).
	_ = writeSearchSnapshotCounts(entry, cache)
	storeErr = writeSearchStoreSidecar(ctx, entry, digest.String(), &cache)
	if !searchStoreEnabled() || storeErr != nil {
		retainSearchSnapshot(ctx, entry, &cache, false)
	}
	if storeErr == nil && cache.indexSpool.active() {
		cache.indexSpool.published = digest.String()
	}
	return storeErr, nil
}
