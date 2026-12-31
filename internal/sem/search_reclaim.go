package sem

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"
)

// Bound optional reclamation independently of the recency sort. A missed
// candidate can be retried on a later publish. Never infer disappearance
// from an inaccessible checkout or a relative path.
type reclaimBudget struct {
	left  int
	until time.Time
}

const (
	reclaimFiles = 256
	reclaimTime  = 50 * time.Millisecond
)

type reclaimBudgetKey struct{}

// A command pays for staging first. Start the second clock at publication,
// so time spent building the index is never charged as cleanup.
type indexReclaim struct {
	files     int
	remaining time.Duration
	pass      *reclaimBudget
}

func publicationBudget(ctx context.Context) *reclaimBudget {
	if command, _ := ctx.Value(reclaimBudgetKey{}).(*indexReclaim); command != nil {
		if command.pass == nil {
			command.pass = &reclaimBudget{left: command.files, until: time.Now().Add(command.remaining)}
		}
		return command.pass
	}
	b := newReclaimBudget()
	return &b
}

func (b *reclaimBudget) active() bool { return b == nil || time.Now().Before(b.until) }

func newReclaimBudget() reclaimBudget {
	return reclaimBudget{left: reclaimFiles, until: time.Now().Add(reclaimTime)}
}

func (b *reclaimBudget) take() bool {
	return b.reserve(1)
}

func (b *reclaimBudget) reserve(files int) bool {
	if b.left < files || !time.Now().Before(b.until) {
		return false
	}
	b.left -= files
	return true
}

func retentionCheckout(repo, scope string) string {
	if !filepath.IsAbs(repo) {
		return ""
	}
	root := filepath.Clean(repo)
	if path, ok := strings.CutPrefix(scope, "path:"); ok {
		if path != root {
			return ""
		}
		for {
			if _, err := os.Lstat(filepath.Join(root, ".git")); err == nil {
				return root
			} else if !errors.Is(err, fs.ErrNotExist) {
				return ""
			}
			parent := filepath.Dir(root)
			if parent == root {
				return ""
			}
			root = parent
		}
	}
	if prefix, ok := strings.CutPrefix(scope, "prefix:"); ok && prefix != "" {
		prefix = filepath.FromSlash(prefix)
		if !filepath.IsLocal(prefix) {
			return ""
		}
		for range strings.SplitSeq(filepath.Clean(prefix), string(filepath.Separator)) {
			root = filepath.Dir(root)
		}
		if filepath.Join(root, prefix) != filepath.Clean(repo) {
			return ""
		}
	}
	return root
}

func missingCheckout(path string) bool {
	if !filepath.IsAbs(path) {
		return false
	}
	_, err := os.Lstat(path)
	return errors.Is(err, fs.ErrNotExist)
}

// Keep ownership outside the snapshot and store identities. A linked
// checkout's administrative directory stays put across a worktree move.
// The per-key build lock serializes additions by consumers of a shared key.
type snapshotConsumer struct {
	Group string `json:"group"`
	Admin string `json:"admin"`
	Key   string `json:"key"`
}

type snapshotRetention struct {
	Tree      string             `json:"tree"`
	Scope     string             `json:"scope"`
	Header    retentionHeader    `json:"header"`
	Consumers []snapshotConsumer `json:"consumers,omitempty"`
}

func localConsumer(repo, scope, key string) (snapshotConsumer, bool) {
	root := retentionCheckout(repo, scope)
	if root == "" {
		return snapshotConsumer{}, false
	}
	admin, ok := checkoutGitDir(root)
	if !ok {
		return snapshotConsumer{}, false
	}
	group, ok := gitCommonDir(admin)
	if !ok {
		return snapshotConsumer{}, false
	}
	return snapshotConsumer{Group: group, Admin: admin, Key: key}, true
}

const maxRetentionBytes = 1 << 20

func readRetentionCounts(dir *os.Root, name string) *searchSnapshotCounts {
	counts := readCountsFile(dir, name, searchSnapshotCountsMaxBytes)
	if counts != nil && counts.External {
		return readCountsFile(dir, name[:64]+".owners.json", maxRetentionBytes)
	}
	return counts
}

func readCountsFile(dir *os.Root, name string, limit int) *searchSnapshotCounts {
	info, err := dir.Lstat(name)
	if err != nil || !info.Mode().IsRegular() || pathMayRedirect(info) {
		return nil
	}
	file, err := OpenCacheRegularFile(dir, name)
	if err != nil {
		return nil
	}
	defer file.Close()
	data, err := io.ReadAll(io.LimitReader(file, int64(limit)+1))
	var counts searchSnapshotCounts
	if err != nil || len(data) > limit || json.Unmarshal(data, &counts) != nil {
		return nil
	}
	return &counts
}

func readSnapshotRetention(dir *os.Root, name string) *snapshotRetention {
	if counts := readRetentionCounts(dir, name); counts != nil {
		return counts.Retention
	}
	return nil
}

func snapshotOwnership(dir *os.Root, name string, cache cachedSearchSnapshot, prior *searchSnapshotCounts) *snapshotRetention {
	header := cache.Snapshot.Header
	if cache.Tree == "" || header.RepoKey == "" {
		return nil
	}
	meta := &snapshotRetention{Tree: cache.Tree, Scope: cache.RepoScope, Header: retentionHeader{RepoKey: header.RepoKey, RepoRoot: header.RepoRoot}}
	if strings.HasPrefix(header.RepoKey, "local/") {
		owner, ok := localConsumer(header.RepoRoot, cache.RepoScope, header.RepoKey)
		if !ok {
			return nil
		}
		if prior != nil && prior.Retention != nil && prior.Retention.Tree == cache.Tree && prior.Retention.Scope == cache.RepoScope {
			if slices.Contains(prior.Retention.Consumers, owner) {
				return prior.Retention
			}
			// Forget retired consumers once their private projection is
			// gone. Repeated temporary worktrees must not fill the counts file.
			for _, old := range prior.Retention.Consumers {
				if old != owner && old.Group == owner.Group && old.retired() {
					projection := projectionKey(name[:64], old.Key) + ".sqlite"
					if _, err := dir.Lstat(projection); errors.Is(err, fs.ErrNotExist) {
						continue
					}
				}
				meta.Consumers = append(meta.Consumers, old)
			}
		}
		if !slices.Contains(meta.Consumers, owner) {
			meta.Consumers = append(meta.Consumers, owner)
		}
	}
	return meta
}

func tryPinSearchEntry(entry cacheEntry, key string) *completeBuildLock {
	dir, err := openCacheEntryDirectory(entry)
	if err != nil {
		return nil
	}
	defer dir.Close()
	return tryCacheLock(dir, key+".build.lock")
}

func tryCacheLock(dir *os.Root, name string) *completeBuildLock {
	f, err := openCacheLockFileIn(dir, name)
	if err != nil {
		return nil
	}
	if tryLockBuildLockFile(f) != nil {
		f.Close()
		return nil
	}
	return &completeBuildLock{file: f}
}

// Do not wait for a builder while holding the retention lock: the builder
// itself needs it to publish. Keep lock files permanently, even when idle.
// Recheck the listed identity after acquiring the lock, including when a
// previously storeless snapshot has just gained a store.
func removeSearchCandidate(dir *os.Root, c searchStoreCandidate, budget *reclaimBudget, remove func(*os.Root, string) error) error {
	key := c.name[:64]
	if c.parent != "" {
		key = c.parent
	}
	if !budget.active() {
		return context.DeadlineExceeded
	}
	lock := tryCacheLock(dir, key+".build.lock")
	if lock == nil {
		return errBuildLockBusy
	}
	defer lock.release()
	if !budget.active() {
		return context.DeadlineExceeded
	}
	if c.counts != nil {
		latest, err := dir.Lstat(key + ".counts.json")
		if err != nil || !os.SameFile(c.counts, latest) {
			return errBuildLockBusy
		}
	} else {
		if _, err := dir.Lstat(key + ".counts.json"); !errors.Is(err, fs.ErrNotExist) {
			return errBuildLockBusy
		}
	}
	current, err := dir.Lstat(c.name)
	if err != nil {
		return err
	}
	if !os.SameFile(c.info, current) || !c.modTime.Equal(current.ModTime()) {
		return errBuildLockBusy
	}
	if !searchStoreSidecarName(c.name) {
		if _, err := dir.Lstat(key + ".sqlite"); !errors.Is(err, fs.ErrNotExist) {
			return errBuildLockBusy
		}
	}
	// Keep the snapshot and its ownership record discoverable until all
	// companions are gone. In particular, try the database before its
	// snapshot, since a reader can prevent deletion on Windows.
	files := c.files
	if c.release == nil && !slices.Contains(files, c.name) {
		files = append(files, c.name)
	}
	priority := func(name string) int {
		switch name {
		case key + ".counts.json":
			return 4
		case key + ".owners.json":
			return 3
		case key + ".json.gz":
			return 2
		}
		if searchStoreSidecarName(name) {
			return 0
		}
		return 1
	}
	slices.SortStableFunc(files, func(a, b string) int { return priority(a) - priority(b) })
	for _, name := range files {
		if !budget.active() {
			return context.DeadlineExceeded
		}
		info, err := dir.Lstat(name)
		if errors.Is(err, fs.ErrNotExist) {
			continue
		}
		if err != nil {
			return err
		}
		if !info.Mode().IsRegular() || pathMayRedirect(info) {
			return errBuildLockBusy
		}
		if !budget.active() {
			return context.DeadlineExceeded
		}
		if err := remove(dir, name); err != nil {
			return err
		}
	}
	if c.release != nil {
		return publishCounts(dir, key+".counts.json", *c.release)
	}
	return nil
}

// A warm index need not rebuild a store. It still has to retire entries
// left by removed worktrees. A snapshot written without SQLite also gets
// the same retention window as a paired entry.
func retainSearchSnapshot(ctx context.Context, entry cacheEntry, cache *cachedSearchSnapshot, warm bool) {
	if resolveSearchStoreKeep() == 0 {
		return
	}
	dir, err := openCacheEntryDirectory(entry)
	if err != nil {
		return
	}
	defer dir.Close()
	if !warm {
		r, lock := lockStorePublication(ctx, dir, dir.Name(), searchStoreEntryFor(entry), cache, nil)
		defer lock.release()
		if lock != nil && r.keep > 0 {
			r.protectNames[filepath.Base(entry.relative)] = true
			_, _ = evictSearchStoreSidecars(ctx, dir, dir.Name(), r)
		}
		return
	}
	// Warm cleanup never waits behind a publication and never runs the
	// recency sort. Only recorded consumer identities can be retired.
	b := publicationBudget(ctx)
	if !b.take() {
		return
	}
	header := cache.Snapshot.Header
	owner, ok := localConsumer(header.RepoRoot, cache.RepoScope, header.RepoKey)
	if !ok || !b.take() {
		return
	}
	lock := tryCacheLock(dir, searchStoreRetentionLockName)
	if lock == nil {
		return
	}
	defer lock.release()
	r := searchStoreRetention{warmRoot: header.RepoRoot, localGroup: owner.Group, observed: time.Now(),
		roots: map[string]bool{}, protectTree: cache.Tree, protectNames: map[string]bool{
			filepath.Base(entry.relative): true, filepath.Base(searchStoreEntryFor(entry).relative): true,
		}, remove: removeSearchStoreSidecar}
	_, _ = evictSearchStoreSidecars(ctx, dir, dir.Name(), r)
}

// A projection is addressed by the parent snapshot key and the consumer's
// local namespace. It never takes a slot of its own in the recency window.
func projectionKey(key, repoKey string) string {
	entry := cacheEntry{relative: filepath.Join("search", searchSnapshotCacheVersion(), key+".json.gz")}
	return filepath.Base(localSearchStoreEntry(entry, repoKey).relative)[:64]
}

// Only a registered linked checkout can become an orphan. Neither a stale
// RepoRoot nor an unrecognized legacy identity proves exclusive ownership.
func (c snapshotConsumer) retired() bool {
	return filepath.IsAbs(c.Group) && filepath.Dir(c.Admin) == filepath.Join(c.Group, "worktrees") && missingCheckout(c.Admin)
}

// A namespace is still in use if any consumer of it survives. The empty
// namespace denotes the shared snapshot itself.
func (m *snapshotRetention) retired(namespace string, b *reclaimBudget) bool {
	found := false
	for _, owner := range m.Consumers {
		if namespace != "" && owner.Key != namespace {
			continue
		}
		if (b != nil && !b.take()) || !owner.retired() {
			return false
		}
		found = true
	}
	return found
}

// Manual prune reports eligibility separately from its age threshold.
func missingSearchKeys(ctx context.Context, directory *os.Root) map[string]bool {
	if filepath.Base(directory.Name()) != searchSnapshotCacheVersion() || resolveSearchStoreKeep() == 0 {
		return nil
	}
	keys := make(map[string]bool)
	names, _ := cacheDirectoryNames(directory)
	for _, name := range names {
		if ctx.Err() != nil {
			return nil
		}
		if !cacheArtifactName(name) || (name[64:] != ".counts.json" && name[64:] != ".json.gz") {
			continue
		}
		key := name[:64]
		meta := readSnapshotRetention(directory, key+".counts.json")
		if meta == nil {
			meta = legacyLocalRetention(ctx, directory, key)
		}
		if meta == nil || !strings.HasPrefix(meta.Header.RepoKey, "local/") {
			continue
		}
		if meta.retired("", nil) || (len(meta.Consumers) == 0 && missingCheckout(meta.Header.RepoRoot)) {
			keys[key] = true
		}
		for _, owner := range meta.Consumers {
			if meta.retired(owner.Key, nil) {
				projected := projectionKey(key, owner.Key)
				if info, err := directory.Lstat(projected + ".sqlite"); err == nil && info.Mode().IsRegular() && !pathMayRedirect(info) {
					keys[projected] = true
				}
			}
		}
	}
	return keys
}
