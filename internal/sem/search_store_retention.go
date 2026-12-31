package sem

import (
	"compress/gzip"
	"context"
	"database/sql"
	"encoding/json"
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
	localGroup   string
	warm         bool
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
	name    string
	size    int64
	modTime time.Time
	tree    string
	files   []string
	info    fs.FileInfo
	parent  string
	counts  fs.FileInfo
	budget  *reclaimBudget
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
			if owner, ok := localConsumer(root, cache.RepoScope, cache.Snapshot.Header.RepoKey); ok {
				r.localGroup = owner.Group
			}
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
	budget := publicationBudget(ctx)
	candidates, err := listSearchStoreGroup(ctx, directory, directoryPath, retention, budget)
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
		if candidate.budget != nil && !budget.reserve(len(candidate.files)+3) {
			continue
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
	// Legacy entries can put repo_scope after the record arrays. Walk
	// tokens instead of buffering the entire uncompressed graph.
	var tree, scope string
	decoder := json.NewDecoder(reader)
	err = readRetentionFields(ctx, decoder, map[string]any{
		"tree": &tree, "repo_scope": &scope,
		"snapshot": map[string]any{"header": &header},
	})
	return header, scope, tree, err
}

// Decode only the selected fields at their expected object paths. In
// particular, records and maps may themselves contain a field named tree.
func readRetentionFields(ctx context.Context, decoder *json.Decoder, fields map[string]any) error {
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
			err = readRetentionFields(ctx, decoder, target)
		case nil:
			err = skipRetentionValue(ctx, decoder)
		default:
			err = decoder.Decode(target)
		}
		if err != nil {
			return err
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

func listSearchStoreGroup(ctx context.Context, directory *os.Root, directoryPath string, r searchStoreRetention, budget *reclaimBudget) ([]searchStoreCandidate, error) {
	if r.roots != nil {
		if _, refused := CacheDirInRefusedCheckout(filepath.Dir(filepath.Dir(directoryPath))); refused {
			return nil, ErrCacheInRefusedCheckout
		}
	}
	groups := make(map[string][]string)
	add := func(name string) {
		if cacheArtifactName(name) {
			groups[name[:64]] = append(groups[name[:64]], name)
		}
	}
	// Publications need the full recency order. A warm hit only needs
	// reclamation, so bound its listing too. Never evict from a prefix.
	if r.warm {
		budget.walk(directory, add)
		if budget.left == 0 || !budget.active() {
			return nil, nil
		}
	} else {
		names, err := cacheDirectoryNames(directory)
		if err != nil {
			return nil, err
		}
		for _, name := range names {
			add(name)
		}
	}
	var candidates []searchStoreCandidate
	for key, files := range groups {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		if r.warm && !budget.reserve(3) {
			break
		}
		if r.roots != nil && !slices.Contains(files, key+".json.gz") {
			continue
		}
		name := key + ".sqlite"
		if !slices.Contains(files, name) {
			name = key + ".json.gz"
		}
		info, err := directory.Lstat(name)
		if err != nil || !info.Mode().IsRegular() || pathMayRedirect(info) {
			continue
		}
		c := searchStoreCandidate{name: name, size: info.Size(), modTime: info.ModTime(), files: files, info: info}
		counts := key + ".counts.json"
		if r.warm && !budget.active() {
			break
		}
		c.counts, _ = directory.Lstat(counts)
		if r.warm && !budget.active() {
			break
		}
		meta := readSnapshotRetention(directory, counts)
		if meta == nil {
			if r.warm {
				continue
			}
			header, scope, tree, err := retentionIdentity(ctx, directory, name)
			if err != nil {
				continue
			}
			meta = &snapshotRetention{Header: header, Scope: scope, Tree: tree}
		}
		if meta.Header.RepoKey == "" || meta.Tree == "" {
			continue
		}
		c.tree = meta.Tree
		if r.roots == nil {
			if !r.warm && searchStoreRetentionGroup(meta.Header.RepoKey, meta.Scope) == r.group {
				candidates = append(candidates, c)
			}
			continue
		}
		if !strings.HasPrefix(meta.Header.RepoKey, "local/") {
			continue
		}
		if !info.ModTime().Before(r.observed) {
			r.protectNames[name] = true
		}
		if len(meta.Consumers) == 0 {
			// Legacy snapshots participate only in the ordinary window
			// of a known live checkout. Never infer a missing checkout.
			if !r.warm && r.roots[retentionCheckout(meta.Header.RepoRoot, meta.Scope)] {
				candidates = append(candidates, c)
			}
			continue
		}
		if r.localGroup == "" || slices.ContainsFunc(meta.Consumers, func(owner snapshotConsumer) bool { return owner.Group != r.localGroup }) {
			continue
		}
		seen := map[string]bool{}
		for _, owner := range meta.Consumers {
			if seen[owner.Key] {
				continue
			}
			seen[owner.Key] = true
			projected := projectionKey(key, owner.Key)
			sidecars := groups[projected]
			if len(sidecars) == 0 || slices.Contains(sidecars, projected+".json.gz") {
				continue
			}
			store := projected + ".sqlite"
			if r.protectNames[store] {
				r.protectNames[name] = true
			}
			if meta.retired(owner.Key, budget) && budget.take() {
				stat, err := directory.Lstat(store)
				if err == nil && stat.Mode().IsRegular() && !pathMayRedirect(stat) && stat.ModTime().Before(r.observed) {
					candidates = append(candidates, searchStoreCandidate{name: store, files: sidecars, info: stat, modTime: stat.ModTime(), parent: key, counts: c.counts, budget: budget})
					continue
				}
			}
			c.files = append(c.files, sidecars...)
		}
		if meta.retired("", budget) {
			c.budget = budget
		} else if r.warm {
			continue
		}
		candidates = append(candidates, c)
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
		if candidate.budget != nil {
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
