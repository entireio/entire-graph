package sem

import (
	"compress/gzip"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/entireio/entire-graph/internal/gitutil"
)

// An entry is its snapshot and its evictable companions. The store's mtime
// orders an entry when present, otherwise the snapshot's own mtime does.
// Hosted groups use repo key and scope. Local groups use the worktree
// registry of the shared Git directory. Every live HEAD is protected in
// addition to the recency window, regardless of profile or policy.
//
// Readers keep their open handles. Publication and eviction share the
// directory lock. Eviction also probes the per-key build lock because the
// snapshot is written before the store takes the directory lock.
const (
	// searchStoreKeepEnv overrides searchStoreKeep. 0 or a negative value
	// turns retention off, which is the behaviour before it existed.
	searchStoreKeepEnv = "ENTIRE_GRAPH_SEARCH_STORE_KEEP"
	// Three leaves two recent ancestors in an ordinary checkout. HEAD
	// exceptions grow with the number of checkouts, not the window.
	defaultSearchStoreKeep       = 3
	searchStoreRetainBytes int64 = 1 << 30
	// searchStoreRetentionLockName is the directory-wide lock that serializes
	// a publish with an eviction pass. It is held only for one rename and one
	// pass, never for a build.
	searchStoreRetentionLockName = "search-store-retention.lock"
)

// searchStoreRetentionLockWait bounds how long a publish waits for another
// process's publish or eviction pass. Both take milliseconds, so the wait only
// matters if a holder is wedged; past it the store is published without an
// eviction pass. A var so a test can shorten it.
var searchStoreRetentionLockWait = 5 * time.Second

// Test seams. beforeSearchStorePublish runs after the store is built and
// before the publish takes the retention lock; afterSearchStorePublish runs
// right after the rename; beforeSearchStoreEvictionRemove runs after an
// eviction pass has chosen what to remove and before it removes anything.
// They let a test force the interleaving of a writer and an evictor.
// removeSearchStoreSidecar is the removal a publish's eviction pass uses, so
// a test can stand in for a platform that refuses to delete an open file.
var (
	beforeSearchStorePublish        func()
	afterSearchStorePublish         func()
	beforeSearchStoreEvictionRemove func()
	removeSearchStoreSidecar        = (*os.Root).Remove
)

// resolveSearchStoreKeep reads the override, falling back to the default for
// anything unparseable so a typo cannot silently turn retention off.
func resolveSearchStoreKeep() int {
	raw, ok := os.LookupEnv(searchStoreKeepEnv)
	if !ok {
		return defaultSearchStoreKeep
	}
	value, err := strconv.Atoi(strings.TrimSpace(raw))
	if err != nil {
		return defaultSearchStoreKeep
	}
	if value <= 0 {
		return 0
	}
	return value
}

// searchStoreRetention is one eviction pass's policy.
type searchStoreRetention struct {
	keep     int
	maxBytes int64
	// Hosted groups retain their key and scope. Local groups match
	// the registered checkout roots of a single common Git directory.
	group string
	// The publisher and writes newer than our HEAD observations are safe.
	protectNames map[string]bool
	// Hosted HEAD and the local checkout registry are mutually exclusive.
	protectTree string
	heads       map[string]bool
	localGroup  string
	warmRoot    string
	hostedRoot  string
	observed    time.Time
	// remove deletes one store; os.Root.Remove in production.
	remove func(directory *os.Root, name string) error
}

// searchStoreEviction reports what a pass did. Skipped maps a store that was
// chosen for eviction but could not be removed to the removal error.
type searchStoreEviction struct {
	Evicted []string
	Kept    []string
	Skipped map[string]error
}

type searchStoreCandidate struct {
	name    string
	size    int64
	modTime time.Time
	tree    string
	files   []string
	info    fs.FileInfo
	parent  string
	counts  fs.FileInfo
	owners  []snapshotConsumer
	reclaim bool
	release *searchSnapshotCounts
}

func searchStoreRetentionGroup(repositoryKey, repoScope string) string {
	return repositoryKey + "\x00" + repoScope
}

// searchStoreSidecarName reports whether name is a published store: a cache
// key followed by .sqlite. Temporaries (".store-*.json.gz"), gz entries, lock
// files and derived-entry directories never match.
func searchStoreSidecarName(name string) bool {
	key, ok := strings.CutSuffix(name, ".sqlite")
	return ok && validSHA256Hex(key)
}

// A directory with enough stores may need eviction. Let a slow metadata
// walk overlap the private write, but never cache a completed result.
// The unbuffered, nonblocking handoff succeeds only if the publisher has
// reached the point of running Git. Otherwise it will
// validate synchronously if necessary. Only the locked group check decides
// whether to trim.
func prepareStoreRetention(ctx context.Context, directory *os.Root, root string, wg *sync.WaitGroup) <-chan context.Context {
	keep := resolveSearchStoreKeep()
	if keep <= 0 || root == "" {
		return nil
	}
	dir, err := directory.Open(".")
	if err != nil {
		return nil
	}
	defer dir.Close()
	for keep > 0 {
		names, err := dir.Readdirnames(64)
		for _, name := range names {
			if searchStoreSidecarName(name) {
				keep--
			}
		}
		if err != nil && keep > 0 {
			return nil
		}
	}
	result := make(chan context.Context)
	wg.Go(func() {
		defer close(result)
		fresh, _ := newGitMetadataValidation(ctx, root)
		select {
		case result <- fresh:
		default:
		}
	})
	return result
}

// Resolve local HEAD exceptions before locking. A publisher that finished
// while Git ran must be included in the locked listing below.
func lockStorePublication(ctx context.Context, directory *os.Root, path string, store cacheEntry, cache *cachedSearchSnapshot, validation <-chan context.Context) (searchStoreRetention, *completeBuildLock) {
	r := searchStoreRetention{
		keep:         resolveSearchStoreKeep(),
		maxBytes:     searchStoreRetainBytes,
		group:        searchStoreRetentionGroup(cache.Snapshot.Header.RepoKey, cache.RepoScope),
		protectNames: map[string]bool{filepath.Base(store.relative): true},
		remove:       removeSearchStoreSidecar,
	}
	if r.keep <= 0 {
		return searchStoreRetention{}, nil
	}
	if _, refused := CacheDirInRefusedCheckout(filepath.Dir(filepath.Dir(path))); refused {
		return searchStoreRetention{}, acquireSearchStoreRetentionLock(ctx, directory)
	}
	root := cache.Snapshot.Header.RepoRoot
	if !strings.HasPrefix(cache.Snapshot.Header.RepoKey, "local/") {
		// Decide from the actual locked group after the rename, including
		// storeless snapshots and the published store's final size.
		r.hostedRoot = root
	} else if root != "" {
		var fresh context.Context
		if validation != nil {
			fresh = <-validation
		}
		if fresh == nil {
			fresh, _ = newGitMetadataValidation(ctx, root)
		}
		if !gitMetadataSafeForSubprocessContext(fresh, root) {
			r.keep = 0
		} else {
			owner, ok := localConsumer(root, cache.RepoScope, cache.Snapshot.Header.RepoKey)
			if !ok {
				return searchStoreRetention{}, acquireSearchStoreRetentionLock(ctx, directory)
			}
			r.localGroup = owner.Group
			r.observed = time.Now()
			heads, err := gitutil.WorktreeHeads(fresh, root)
			if err != nil {
				r.keep = 0
			} else {
				r.heads = make(map[string]bool)
				for _, tree := range heads {
					r.heads[tree] = true
				}
			}
		}
	}
	return r, acquireSearchStoreRetentionLock(ctx, directory)
}

// acquireSearchStoreRetentionLock takes the directory-wide retention lock,
// waiting at most searchStoreRetentionLockWait. It returns nil when the lock
// cannot be opened or taken (read-only cache, unsupported platform, a wedged
// holder, a cancelled context); the caller then publishes without evicting,
// because an eviction is only safe while no publish can rename under it.
func acquireSearchStoreRetentionLock(ctx context.Context, directory *os.Root) *completeBuildLock {
	file, err := openCacheLockFileIn(directory, searchStoreRetentionLockName)
	if err != nil {
		return nil
	}
	deadline := time.Now().Add(searchStoreRetentionLockWait)
	poll := completeBuildLockPollMin
	for {
		err := tryLockBuildLockFile(file)
		if err == nil {
			return &completeBuildLock{file: file}
		}
		remaining := time.Until(deadline)
		if !errors.Is(err, errBuildLockBusy) || remaining <= 0 || ctx.Err() != nil {
			_ = file.Close()
			return nil
		}
		timer := time.NewTimer(min(poll, remaining))
		select {
		case <-ctx.Done():
			timer.Stop()
			_ = file.Close()
			return nil
		case <-timer.C:
		}
		poll = min(poll*2, completeBuildLockPollMax)
	}
}

// evictSearchStoreSidecars removes the stores in the policy's group that fall
// outside it. The caller holds the retention lock. Leave unidentifiable
// artifacts alone. Only optional reclamation shares the short pass budget.
func evictSearchStoreSidecars(ctx context.Context, directory *os.Root, directoryPath string, retention searchStoreRetention) (searchStoreEviction, error) {
	budget := publicationBudget(ctx)
	candidates, err := listSearchStoreGroup(ctx, directory, directoryPath, retention, budget)
	if err != nil {
		return searchStoreEviction{}, err
	}
	// An unrecorded sibling may have checked out the retired tree.
	// Only an actual removal of a shared snapshot can need this check.
	if retention.warmRoot != "" && slices.ContainsFunc(candidates, func(c searchStoreCandidate) bool { return c.parent == "" }) {
		if !budget.take() {
			return searchStoreEviction{}, nil
		}
		if _, err := os.Lstat(filepath.Join(retention.localGroup, "worktrees")); !errors.Is(err, fs.ErrNotExist) {
			bounded, cancel := context.WithDeadline(ctx, budget.until)
			defer cancel()
			fresh, _ := newGitMetadataValidation(bounded, retention.warmRoot)
			if !gitMetadataSafeForSubprocessContext(fresh, retention.warmRoot) || !budget.active() {
				return searchStoreEviction{}, nil
			}
			heads, err := gitutil.WorktreeHeads(fresh, retention.warmRoot)
			if err != nil {
				return searchStoreEviction{}, err
			}
			retention.heads = map[string]bool{}
			for _, tree := range heads {
				retention.heads[tree] = true
			}
		}
	}
	keep, evict := planSearchStoreEviction(candidates, retention)
	result := searchStoreEviction{Kept: keep}
	if len(evict) == 0 {
		return result, nil
	}
	if retention.hostedRoot != "" {
		fresh, _ := newGitMetadataValidation(ctx, retention.hostedRoot)
		if !gitMetadataSafeForSubprocessContext(fresh, retention.hostedRoot) {
			return result, nil
		}
		_, retention.protectTree, _ = resolveCommittedHEAD(fresh, retention.hostedRoot)
	}
	if beforeSearchStoreEvictionRemove != nil {
		beforeSearchStoreEvictionRemove()
	}
	byName := make(map[string]searchStoreCandidate, len(candidates))
	for _, candidate := range candidates {
		byName[candidate.name] = candidate
	}
	for _, name := range evict {
		candidate := byName[name]
		if retention.protectTree != "" && candidate.tree == retention.protectTree {
			result.Kept = append(result.Kept, name)
			continue
		}
		var limit *reclaimBudget
		if candidate.reclaim {
			if !budget.reserve(len(candidate.files) + 6) {
				continue
			}
			limit = budget
		}
		err := removeSearchCandidate(directory, candidate, limit, retention.remove)
		switch {
		case err == nil:
			result.Evicted = append(result.Evicted, name)
		case errors.Is(err, fs.ErrNotExist):
			// Already gone: removed by hand, or by a failed rebuild's cleanup.
		default:
			// Windows refuses to delete a file another process holds open, as
			// a reader of this store does. Leave it; a later publish retries.
			if result.Skipped == nil {
				result.Skipped = make(map[string]error)
			}
			result.Skipped[name] = err
		}
	}
	return result, nil
}

type retentionHeader struct {
	RepoKey  string `json:"repo_key"`
	RepoRoot string `json:"repo_root"`
	Stats    *struct {
		Symbols   int `json:"symbols"`
		Relations int `json:"relations"`
	} `json:"stats,omitempty"`
}

func (record *searchSnapshotCounts) needsOwnership() bool {
	return record == nil || record.Retention == nil ||
		(strings.HasPrefix(record.Retention.Header.RepoKey, "local/") && len(record.Retention.Consumers) == 0)
}

// Generation markers outlive the complete entry. A late selective write
// from before a forced rebuild must never see the empty generation again.
func evictableSearchArtifact(name string) bool {
	return cacheArtifactName(name) && name[64:] != ".generation.json.gz"
}

func upgradeLegacySnapshot(ctx context.Context, dir *os.Root, key string, budget *reclaimBudget, countsInfo *fs.FileInfo, hosted bool) *searchSnapshotCounts {
	if !budget.reserve(12) {
		return nil
	}
	lock := tryCacheLock(dir, key+".build.lock")
	if lock == nil {
		return nil
	}
	defer lock.release()
	counts := key + ".counts.json"
	record := readRetentionCounts(dir, counts)
	current, err := dir.Lstat(counts)
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	unreadable := record == nil && current != nil
	if record == nil {
		record = &searchSnapshotCounts{}
	} else if !record.needsOwnership() || (hosted && record.Retention != nil) {
		// Only local passes need to refresh a missing consumer list.
		return nil
	}
	info, err := dir.Lstat(key + ".json.gz")
	if err != nil || !info.Mode().IsRegular() || pathMayRedirect(info) {
		return nil
	}
	// Check the budget between hosted entries. Once admitted, finish
	// reading the scope even if it follows a large record array. Only
	// caller cancellation interrupts that read. Local cleanup needs
	// just the prefix and keeps its deadline throughout.
	if !hosted {
		var cancel context.CancelFunc
		ctx, cancel = context.WithDeadline(ctx, budget.until)
		defer cancel()
		info = nil // A prefix read cannot verify or reject a generation.
	}
	record.Retention = recoverRetention(ctx, dir, key, record, info)
	// A damaged counts file might hide additional local claims. Hosted
	// ownership is fully determined by the persisted key and scope.
	if record.Retention == nil {
		return nil
	}
	if strings.HasPrefix(record.Retention.Header.RepoKey, "local/") {
		if saved := savedLocalClaims(dir, key, record.Retention.Tree); saved != nil {
			record.Retention = saved
		} else if unreadable {
			return nil
		}
	}
	if ctx.Err() != nil || publishCounts(dir, counts, *record) != nil {
		return nil
	}
	if hosted {
		_ = dir.Remove(key + ".identity.json")
	}
	*countsInfo, _ = dir.Lstat(counts)
	return record
}

// A projection has no snapshot under its own key. Read only the small
// metadata envelope to recover its identity.
func retentionIdentity(ctx context.Context, directory *os.Root, name string) (retentionHeader, string, string, error) {
	var header retentionHeader
	info, err := directory.Lstat(name)
	if err != nil || !info.Mode().IsRegular() || pathMayRedirect(info) {
		return header, "", "", fs.ErrInvalid
	}
	if searchStoreSidecarName(name) {
		path := filepath.Join(directory.Name(), name)
		db, err := sql.Open("sqlite", "file:"+sqliteURLPath(path)+"?immutable=1&mode=ro")
		if err != nil {
			return header, "", "", err
		}
		defer db.Close()
		var envelope searchStoreMeta
		if err := readSearchStoreMetaKey(ctx, db, "envelope", &envelope); err != nil {
			return header, "", "", err
		}
		err = readSearchStoreMetaKey(ctx, db, "header", &header)
		return header, envelope.RepoScope, envelope.Tree, err
	}
	return header, "", "", fs.ErrNotExist
}

func snapshotIdentity(ctx context.Context, directory *os.Root, name string, hosted bool) (retentionHeader, string, string, error) {
	var header retentionHeader
	file, err := OpenCacheRegularFile(directory, name)
	if err != nil {
		return header, "", "", err
	}
	defer file.Close()
	reader, err := gzip.NewReader(file)
	if err != nil {
		return header, "", "", err
	}
	defer reader.Close()
	source := retentionReader{ctx, reader}
	var tree, scope string
	if hosted {
		// Decode only the envelope, skipping the records and validating
		// the entire JSON value and gzip trailer before trusting scope.
		var identity struct {
			Tree     string `json:"tree"`
			Scope    string `json:"repo_scope"`
			Snapshot struct {
				Header retentionHeader `json:"header"`
			} `json:"snapshot"`
		}
		err = decodeCacheValue(source, &identity)
		header, scope, tree = identity.Snapshot.Header, identity.Scope, identity.Tree
	} else {
		done := func() bool { return tree != "" && header.RepoKey != "" }
		err = readRetentionFields(ctx, json.NewDecoder(source), done, map[string]any{
			"tree": &tree, "repo_scope": &scope,
			"snapshot": map[string]any{"header": &header},
		})
		// A local pass must not use a hosted scope from a partial read.
		if !strings.HasPrefix(header.RepoKey, "local/") {
			return header, "", "", fs.ErrInvalid
		}
	}
	if err == nil && scope == "" && strings.HasPrefix(header.RepoKey, "local/") && header.RepoRoot != "" {
		scope = "path:" + header.RepoRoot
	}
	return header, scope, tree, err
}

// Decode only the selected fields at their expected object paths. In
// particular, records and maps may themselves contain a field named tree.
func readRetentionFields(ctx context.Context, decoder *json.Decoder, done func() bool, fields map[string]any) error {
	token, err := decoder.Token()
	if err != nil {
		return err
	}
	if token != json.Delim('{') {
		return errors.New("expected cache object")
	}
	for decoder.More() {
		key, err := decoder.Token()
		if err != nil {
			return err
		}
		switch target := fields[strings.ToLower(key.(string))].(type) {
		case map[string]any:
			err = readRetentionFields(ctx, decoder, done, target)
		case nil:
			err = skipRetentionValue(ctx, decoder)
		default:
			err = decoder.Decode(target)
		}
		if err != nil {
			return err
		}
		if done() {
			return nil
		}
	}
	_, err = decoder.Token()
	return err
}

func skipRetentionValue(ctx context.Context, decoder *json.Decoder) error {
	depth := 0
	for {
		if err := ctx.Err(); err != nil {
			return err
		}
		token, err := decoder.Token()
		if err != nil {
			return err
		}
		switch token {
		case json.Delim('{'), json.Delim('['):
			depth++
		case json.Delim('}'), json.Delim(']'):
			depth--
		}
		if depth == 0 {
			return nil
		}
	}
}

// Check the deadline between reads even when decoding one long JSON string.
type retentionReader struct {
	ctx context.Context
	io.Reader
}

func (r retentionReader) Read(p []byte) (int, error) {
	if err := r.ctx.Err(); err != nil {
		return 0, err
	}
	return r.Reader.Read(p)
}

// A verified envelope describes the stream, not the current checkout or
// its owners. Keep it apart from counts until claims can be recovered.
type legacySnapshotVerification struct {
	Size, Modified int64
	Failed         bool
	Header         retentionHeader
	Scope, Tree    string
}

func verifyLegacySnapshot(ctx context.Context, dir *os.Root, key string, info fs.FileInfo) (retentionHeader, string, string, error) {
	marker := key + ".identity.json"
	if f, err := OpenCacheRegularFile(dir, marker); err == nil {
		data, err := io.ReadAll(io.LimitReader(f, maxRetentionBytes+1))
		f.Close()
		var saved legacySnapshotVerification
		if err == nil && len(data) <= maxRetentionBytes && json.Unmarshal(data, &saved) == nil &&
			saved.Size == info.Size() && saved.Modified == info.ModTime().UnixNano() {
			if saved.Failed {
				return retentionHeader{}, "", "", fs.ErrInvalid
			}
			if saved.Header.RepoKey != "" && saved.Scope != "" && saved.Tree != "" {
				return saved.Header, saved.Scope, saved.Tree, nil
			}
		}
	}
	h, scope, tree, err := snapshotIdentity(ctx, dir, key+".json.gz", true)
	if err == nil && (tree == "" || h.RepoKey == "" || scope == "") {
		err = fs.ErrInvalid
	}
	var pathErr *fs.PathError
	if ctx.Err() == nil && !errors.As(err, &pathErr) {
		result := legacySnapshotVerification{Size: info.Size(), Modified: info.ModTime().UnixNano(), Failed: err != nil}
		if err == nil {
			result.Header, result.Scope, result.Tree = h, scope, tree
		}
		if data, marshalErr := json.Marshal(result); marshalErr == nil && len(data) <= maxRetentionBytes {
			_ = writeCacheMetadata(dir, marker, data)
		}
	}
	return h, scope, tree, err
}

// All legacy readers use the persisted identity, never a rebound header.
// Local snapshots may predate the scope field. Their recorded path still
// identifies the checkout while it exists.
func legacyRetention(ctx context.Context, dir *os.Root, key string) *snapshotRetention {
	return recoverRetention(ctx, dir, key, nil, nil)
}

// Only a hosted pass under the key lock supplies a generation. Keep
// verification separate from counts, which can hold shared claims.
// A replacement gets another attempt and a new store always takes priority.
func recoverRetention(ctx context.Context, dir *os.Root, key string, counts *searchSnapshotCounts, generation fs.FileInfo) *snapshotRetention {
	h, scope, tree, err := retentionIdentity(ctx, dir, key+".sqlite")
	if err != nil {
		if generation == nil {
			h, scope, tree, err = snapshotIdentity(ctx, dir, key+".json.gz", false)
		} else {
			h, scope, tree, err = verifyLegacySnapshot(ctx, dir, key, generation)
		}
	}
	if err != nil || tree == "" || h.RepoKey == "" || scope == "" {
		return nil
	}
	if counts != nil && h.Stats != nil {
		if counts.Symbols == nil {
			counts.Symbols = &h.Stats.Symbols
		}
		if counts.Relations == nil {
			counts.Relations = &h.Stats.Relations
		}
	}
	h.Stats = nil
	meta := &snapshotRetention{Tree: tree, Header: h, Scope: scope}
	if strings.HasPrefix(h.RepoKey, "local/") {
		if owner, ok := localConsumer(h.RepoRoot, scope, h.RepoKey); ok {
			meta.Consumers = []snapshotConsumer{owner}
		} else if !missingCheckout(h.RepoRoot) {
			return nil
		}
	}
	return meta
}

func listSearchStoreGroup(ctx context.Context, directory *os.Root, directoryPath string, r searchStoreRetention, budget *reclaimBudget) ([]searchStoreCandidate, error) {
	if r.localGroup != "" {
		if _, refused := CacheDirInRefusedCheckout(filepath.Dir(filepath.Dir(directoryPath))); refused {
			return nil, ErrCacheInRefusedCheckout
		}
	}
	if r.warmRoot != "" {
		return listWarmSearchEntries(ctx, directory, r, budget)
	}
	return listPublishedSearchEntries(ctx, directory, r, budget)
}

// Select one page of identities, then stream names for just those keys.
// Never infer a complete group from a directory prefix.
func listWarmSearchEntries(ctx context.Context, dir *os.Root, r searchStoreRetention, b *reclaimBudget) ([]searchStoreCandidate, error) {
	type identity struct {
		record *searchSnapshotCounts
		counts fs.FileInfo
	}
	entries := map[string]identity{}
	groups := map[string][]string{}
	// Leave room for owner checks, revalidation, and the actual removals.
	page := reclaimBudget{left: b.left / 12, until: b.until}
	page.scan(dir, "reclaim.cursor", func(name string) bool {
		return cacheArtifactName(name) && (name[64:] == ".counts.json" || name[64:] == ".json.gz")
	}, func(name string) {
		key := name[:64]
		if _, ok := entries[key]; ok || !b.reserve(3) {
			return
		}
		// Capture the generation before reading it. Eviction rechecks it
		// under the key lock, including a counts file added in the meantime.
		info, _ := dir.Lstat(key + ".counts.json")
		record := readRetentionCounts(dir, key+".counts.json")
		entries[key] = identity{}
		if record.needsOwnership() {
			record = upgradeLegacySnapshot(ctx, dir, key, b, &info, false)
			if record == nil {
				return
			}
		}
		meta := record.Retention
		if meta == nil || !strings.HasPrefix(meta.Header.RepoKey, "local/") {
			return
		}
		// A primary checkout alone can never retire. Avoid a second
		// directory walk in the ordinary single-checkout case.
		if len(meta.Consumers) > 0 && !slices.ContainsFunc(meta.Consumers, func(owner snapshotConsumer) bool {
			return owner.Group == r.localGroup && owner.Admin != owner.Group
		}) {
			return
		}
		entries[key] = identity{record, info}
		groups[key] = nil
		for _, owner := range meta.Consumers {
			groups[projectionKey(key, owner.Key)] = nil
		}
	})
	if len(groups) == 0 {
		return nil, ctx.Err()
	}
	if !b.walk(dir, func(name string) bool {
		if evictableSearchArtifact(name) {
			key := name[:64]
			if files, ok := groups[key]; ok && len(files) <= reclaimFiles {
				groups[key] = append(files, name)
			}
		}
		return true
	}) {
		return nil, ctx.Err()
	}
	var candidates []searchStoreCandidate
	for key, entry := range entries {
		files := groups[key]
		if entry.record == nil || len(files) == 0 || !b.take() {
			continue
		}
		c, ok := listedSearchEntry(dir, key, files, entry.counts)
		if ok {
			candidates = appendLocalCandidates(candidates, dir, r, b, groups, key, c, entry.record, nil)
		}
	}
	return candidates, ctx.Err()
}

func listPublishedSearchEntries(ctx context.Context, directory *os.Root, r searchStoreRetention, budget *reclaimBudget) ([]searchStoreCandidate, error) {
	names, err := cacheDirectoryNames(directory)
	if err != nil {
		return nil, err
	}
	groups := map[string][]string{}
	for _, name := range names {
		if evictableSearchArtifact(name) {
			groups[name[:64]] = append(groups[name[:64]], name)
		}
	}
	// Older local projections lack a consumer list. Match their exact
	// derived key to a parent, independently of the original checkout path.
	projections := map[string][]string{}
	parents := map[string]bool{}
	if r.localGroup != "" {
		for key, files := range groups {
			if slices.Contains(files, key+".json.gz") || !slices.Contains(files, key+".sqlite") {
				continue
			}
			header, _, _, err := retentionIdentity(ctx, directory, key+".sqlite")
			if err != nil || !strings.HasPrefix(header.RepoKey, "local/") {
				continue
			}
			for parent, other := range groups {
				if slices.Contains(other, parent+".json.gz") && projectionKey(parent, header.RepoKey) == key {
					projections[parent] = append(projections[parent], header.RepoKey)
					parents[key] = true
					break
				}
			}
		}
	}
	var candidates []searchStoreCandidate
	for key, files := range groups {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		if parents[key] || len(files) == 0 {
			continue
		}
		counts, _ := directory.Lstat(key + ".counts.json")
		record := readRetentionCounts(directory, key+".counts.json")
		if record.needsOwnership() {
			switch {
			case slices.Contains(files, key+".json.gz"):
				record = upgradeLegacySnapshot(ctx, directory, key, budget, &counts, r.localGroup == "")
				if record != nil && !slices.Contains(files, key+".counts.json") {
					files = append(files, key+".counts.json")
				}
			case slices.Contains(files, key+".sqlite") && counts == nil:
				// Store-only entries still take a slot. Do not create a
				// counts file for a projection with no snapshot of its own.
				record = &searchSnapshotCounts{Retention: legacyRetention(ctx, directory, key)}
			}
		}
		if record == nil || record.Retention == nil {
			continue
		}
		meta := record.Retention
		if meta.Header.RepoKey == "" || meta.Tree == "" {
			continue
		}
		if r.localGroup == "" && searchStoreRetentionGroup(meta.Header.RepoKey, meta.Scope) != r.group {
			continue
		}
		c, ok := listedSearchEntry(directory, key, files, counts)
		if !ok {
			continue
		}
		if r.localGroup == "" {
			c.tree = meta.Tree
			candidates = append(candidates, c)
		} else {
			candidates = appendLocalCandidates(candidates, directory, r, budget, groups, key, c, record, projections[key])
		}
	}
	return candidates, nil
}

func listedSearchEntry(dir *os.Root, key string, files []string, generation fs.FileInfo) (searchStoreCandidate, bool) {
	counts := key + ".counts.json"
	name := key + ".sqlite"
	if !slices.Contains(files, name) {
		name = key + ".json.gz"
	}
	if !slices.Contains(files, name) {
		name = counts
	}
	info, err := dir.Lstat(name)
	if err != nil || !info.Mode().IsRegular() || pathMayRedirect(info) {
		return searchStoreCandidate{}, false
	}
	c := searchStoreCandidate{name: name, size: info.Size(), modTime: info.ModTime(), files: files, info: info}
	c.counts = generation
	return c, true
}

func appendLocalCandidates(candidates []searchStoreCandidate, directory *os.Root, r searchStoreRetention, budget *reclaimBudget, groups map[string][]string, key string, c searchStoreCandidate, record *searchSnapshotCounts, projections []string) []searchStoreCandidate {
	meta := record.Retention
	if meta.Tree == "" || !strings.HasPrefix(meta.Header.RepoKey, "local/") {
		return candidates
	}
	c.tree = meta.Tree
	if !c.modTime.Before(r.observed) {
		r.protectNames[c.name] = true
	}
	// Ownership is per common directory. An entry shared by independent
	// repositories occupies one slot in each. Expiry releases only this
	// group's claims. The last group unlinks the shared files.
	var retired map[string]bool
	var others []snapshotConsumer
	namespaces := map[string]bool{}
	for _, owner := range meta.Consumers {
		if owner.Group != r.localGroup {
			others = append(others, owner)
		}
		namespaces[owner.Key] = true
	}
	for _, ns := range projections {
		namespaces[ns] = true
	}
	if len(meta.Consumers) == 0 {
		if budget.take() && missingCheckout(meta.Header.RepoRoot) {
			c.reclaim = true
		} else {
			return candidates
		}
	} else {
		if len(others) == len(meta.Consumers) {
			return candidates
		}
		if len(others) > 0 {
			remaining := *meta
			remaining.Consumers = others
			updated := *record
			updated.Retention = &remaining
			c.release = &updated
			c.files = nil
			for _, other := range others {
				delete(namespaces, other.Key)
			}
		}
		c.owners = meta.Consumers
		var kept []snapshotConsumer
		retired, kept = meta.retirement(budget, func(ns string) bool {
			return len(groups[projectionKey(key, ns)]) != 0
		})
		c.reclaim = retired[""]
		if !c.reclaim && !slices.Equal(kept, meta.Consumers) && budget.reserve(7) {
			// Save only verified progress. A partial pass puts unchecked
			// owners first for next time. Revalidate under the key lock
			// without unlinking any file.
			updated, remaining := *record, *meta
			remaining.Consumers = kept
			updated.Retention = &remaining
			compact := c
			compact.files, compact.release = nil, &updated
			_ = removeSearchCandidate(directory, compact, budget, r.remove)
			return candidates
		}
	}
	for namespace := range namespaces {
		projected := projectionKey(key, namespace)
		sidecars := groups[projected]
		if len(sidecars) == 0 || slices.Contains(sidecars, projected+".json.gz") {
			continue
		}
		store := projected + ".sqlite"
		if r.protectNames[store] {
			r.protectNames[c.name] = true
		}
		if !c.reclaim && retired[namespace] && budget.take() {
			stat, err := directory.Lstat(store)
			if err == nil && stat.Mode().IsRegular() && !pathMayRedirect(stat) && stat.ModTime().Before(r.observed) {
				candidates = append(candidates, searchStoreCandidate{name: store, files: sidecars, info: stat, modTime: stat.ModTime(), parent: key, counts: c.counts, owners: c.owners, reclaim: true})
				continue
			}
		}
		c.files = append(c.files, sidecars...)
	}
	if r.warmRoot == "" || c.reclaim {
		candidates = append(candidates, c)
	}
	return candidates
}

// planSearchStoreEviction splits one group's stores into the names kept and
// the names to evict. Stores are admitted to the recency window newest first
// (ties broken by name, so every evictor orders them alike) until the count or
// the byte budget is exhausted; the first store refused closes the window, so
// what survives is always a prefix of the newest. Protected stores are kept
// wherever they sort.
func planSearchStoreEviction(candidates []searchStoreCandidate, retention searchStoreRetention) (keep, evict []string) {
	sorted := append([]searchStoreCandidate(nil), candidates...)
	sort.Slice(sorted, func(i, j int) bool {
		if !sorted[i].modTime.Equal(sorted[j].modTime) {
			return sorted[i].modTime.After(sorted[j].modTime)
		}
		return sorted[i].name < sorted[j].name
	})
	admitted, admittedBytes := 0, int64(0)
	windowOpen := true
	for _, candidate := range sorted {
		protected := retention.protectNames[candidate.name] || retention.heads[candidate.tree] || (retention.protectTree != "" && candidate.tree == retention.protectTree)
		if candidate.reclaim {
			if !protected {
				evict = append(evict, candidate.name)
			}
			continue
		}
		inWindow := false
		if windowOpen {
			if admitted == 0 || (admitted < retention.keep && admittedBytes+candidate.size <= retention.maxBytes) {
				inWindow = true
				admitted++
				admittedBytes += candidate.size
			} else {
				windowOpen = false
			}
		}

		if inWindow || protected {
			keep = append(keep, candidate.name)
		} else {
			evict = append(evict, candidate.name)
		}
	}
	return keep, evict
}
