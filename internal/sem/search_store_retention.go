package sem

import (
	"compress/gzip"
	"context"
	"database/sql"
	"errors"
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

// An entry is its snapshot and all same-key artifacts. The store's mtime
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
	protectTree  string
	roots, heads map[string]bool
	observed     time.Time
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
	name      string
	size      int64
	modTime   time.Time
	tree      string
	files     []string
	info      fs.FileInfo
	otherRoot string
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

// Resolve the HEAD exceptions before locking. A publisher that finished
// while Git ran must be included in the locked listing below.
func lockStorePublication(ctx context.Context, directory *os.Root, _, _ string, store cacheEntry, cache *cachedSearchSnapshot, validation <-chan context.Context) (searchStoreRetention, *completeBuildLock) {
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
	root := cache.Snapshot.Header.RepoRoot
	if root != "" {
		var fresh context.Context
		if validation != nil {
			fresh = <-validation
		}
		if fresh == nil {
			fresh, _ = newGitMetadataValidation(ctx, root)
		}
		if !gitMetadataSafeForSubprocessContext(fresh, root) {
			r.keep = 0
		} else if strings.HasPrefix(cache.Snapshot.Header.RepoKey, "local/") {
			r.observed = time.Now()
			heads, err := gitutil.WorktreeHeads(fresh, root)
			if err != nil {
				r.keep = 0
			} else {
				r.roots = map[string]bool{retentionCheckout(root, cache.RepoScope): true}
				r.heads = make(map[string]bool)
				for path, tree := range heads {
					r.roots[path] = true
					r.heads[tree] = true
				}
			}
		} else {
			_, r.protectTree, _ = resolveCommittedHEAD(fresh, root)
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
	budget := newReclaimBudget()
	candidates, err := listSearchStoreGroup(ctx, directory, directoryPath, retention, &budget)
	if err != nil {
		return searchStoreEviction{}, err
	}
	keep, evict := planSearchStoreEviction(candidates, retention)
	result := searchStoreEviction{Kept: keep}
	if len(evict) == 0 {
		return result, nil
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
		if candidate.otherRoot != "" {
			// The root could belong to an unrelated live repository.
			// Recheck absence only when we can finish the whole key.
			if !budget.reserve(1+len(candidate.files)) || !missingCheckout(candidate.otherRoot) {
				continue
			}
		}
		err := removeSearchCandidate(directory, candidate, retention.remove)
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
}

// The SQLite envelope is small. Only legacy entries without a store need
// the gzip projection, which ignores all the graph records.
func retentionIdentity(ctx context.Context, directory *os.Root, name string) (retentionHeader, string, string, error) {
	var header retentionHeader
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
	file, err := directory.Open(name)
	if err != nil {
		return header, "", "", err
	}
	defer file.Close()
	reader, err := gzip.NewReader(file)
	if err != nil {
		return header, "", "", err
	}
	defer reader.Close()
	var envelope struct {
		Tree      string                           `json:"tree"`
		RepoScope string                           `json:"repo_scope"`
		Snapshot  struct{ Header retentionHeader } `json:"snapshot"`
	}
	err = decodeCacheValue(reader, &envelope)
	return envelope.Snapshot.Header, envelope.RepoScope, envelope.Tree, err
}

func listSearchStoreGroup(ctx context.Context, directory *os.Root, directoryPath string, r searchStoreRetention, budget *reclaimBudget) ([]searchStoreCandidate, error) {
	names, err := cacheDirectoryNames(directory)
	if err != nil {
		return nil, err
	}
	groups := make(map[string][]string)
	for _, name := range names {
		if cacheArtifactName(name) {
			groups[name[:64]] = append(groups[name[:64]], name)
		}
	}
	var candidates []searchStoreCandidate
	if r.roots != nil {
		if _, refused := CacheDirInRefusedCheckout(filepath.Dir(filepath.Dir(directoryPath))); refused {
			return nil, ErrCacheInRefusedCheckout
		}
		reclaimStaging(directory, names, budget)
	}
	for key, files := range groups {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		name := key + ".sqlite"
		info, err := directory.Lstat(name)
		if errors.Is(err, fs.ErrNotExist) {
			name = key + ".json.gz"
			info, err = directory.Lstat(name)
		}
		if err != nil || !info.Mode().IsRegular() || pathMayRedirect(info) {
			continue
		}
		header, scope, tree, err := retentionIdentity(ctx, directory, name)
		if err != nil || header.RepoKey == "" || tree == "" {
			continue
		}
		var otherRoot string
		if r.roots != nil {
			if !strings.HasPrefix(header.RepoKey, "local/") {
				continue
			}
			// A sibling that published since we sampled HEAD may have advanced
			// to another tree. Do not apply stale HEAD information to its write.
			if !info.ModTime().Before(r.observed) {
				r.protectNames[name] = true
			}
			root := retentionCheckout(header.RepoRoot, scope)
			if root == "" {
				continue
			}
			if !r.roots[root] {
				otherRoot = root
				// A shared snapshot may still back a live HEAD. A local ID
				// projection (a store with no same-key snapshot) belongs
				// only to its former namespace, even for that same tree.
				if searchStoreSidecarName(name) && !slices.Contains(files, key+".json.gz") {
					tree = ""
				}
			}
		} else if searchStoreRetentionGroup(header.RepoKey, scope) != r.group {
			continue
		}
		candidates = append(candidates, searchStoreCandidate{
			name: name, size: info.Size(), modTime: info.ModTime(), tree: tree,
			files: files, info: info, otherRoot: otherRoot,
		})
	}
	return candidates, nil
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
		if candidate.otherRoot != "" {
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
