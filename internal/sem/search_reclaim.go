package sem

import (
	"context"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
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

func newReclaimBudget() reclaimBudget {
	return reclaimBudget{left: 256, until: time.Now().Add(50 * time.Millisecond)}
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
	if path == "" {
		return false
	}
	_, err := os.Lstat(path)
	return errors.Is(err, fs.ErrNotExist)
}

// Do not wait for a builder while holding the retention lock: the builder
// itself needs it to publish. Keep lock files permanently, even when idle.
// Recheck the listed identity after acquiring the lock, including when a
// previously storeless snapshot has just gained a store.
func removeSearchCandidate(dir *os.Root, c searchStoreCandidate, remove func(*os.Root, string) error) error {
	key := c.name[:64]
	file, err := openCacheLockFileIn(dir, key+".build.lock")
	if err != nil {
		return err
	}
	if err := tryLockBuildLockFile(file); err != nil {
		file.Close()
		return err
	}
	defer (&completeBuildLock{file: file}).release()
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
	// In particular, if an open store cannot be unlinked, leave its entire
	// snapshot available for the reader and retry on a future publication.
	if err := remove(dir, c.name); err != nil {
		return err
	}
	for _, name := range c.files {
		if name == c.name {
			continue
		}
		info, err := dir.Lstat(name)
		if err == nil && info.Mode().IsRegular() && !pathMayRedirect(info) {
			_ = remove(dir, name)
		}
	}
	return nil
}

// A warm index need not rebuild a store. It still has to retire entries
// left by removed worktrees. A snapshot written without SQLite also gets
// the same retention window as a paired entry.
func retainSearchSnapshot(ctx context.Context, entry cacheEntry, cache *cachedSearchSnapshot) {
	if resolveSearchStoreKeep() == 0 {
		return
	}
	dir, err := openCacheEntryDirectory(entry)
	if err != nil {
		return
	}
	defer dir.Close()
	r, lock := lockStorePublication(ctx, dir, "", "", searchStoreEntryFor(entry), cache, nil)
	if lock == nil {
		return
	}
	defer lock.release()
	if r.keep == 0 {
		return
	}
	r.protectNames[filepath.Base(entry.relative)] = true
	_, _ = evictSearchStoreSidecars(ctx, dir, dir.Name(), r)
}

// reclaimStaging uses the same age and exact name rules as cache prune.
// The enclosing directory listing is already needed for the recency sort.
func reclaimStaging(dir *os.Root, names []string, budget *reclaimBudget) {
	now := time.Now()
	for _, name := range names {
		if !cacheStagingName(name) {
			continue
		}
		if !budget.take() {
			return
		}
		info, err := dir.Lstat(name)
		if err == nil && info.Mode().IsRegular() && !pathMayRedirect(info) && now.Sub(info.ModTime()) > CacheStagingMaxAge {
			_ = dir.Remove(name)
		}
	}
}

// missingSearchKeys is report-only. Manual prune still deletes by age,
// even if automatic reclamation could remove a fresh entry.
func missingSearchKeys(directory *os.Root) map[string]bool {
	if filepath.Base(directory.Name()) != searchSnapshotCacheVersion() || resolveSearchStoreKeep() == 0 {
		return nil
	}
	keys := make(map[string]bool)
	names, _ := cacheDirectoryNames(directory)
	for _, name := range names {
		if !searchStoreSidecarName(name) && !(len(name) == 64+len(".json.gz") && cacheArtifactName(name) && strings.HasSuffix(name, ".json.gz")) {
			continue
		}
		if !searchStoreSidecarName(name) {
			if _, err := directory.Lstat(name[:64] + ".sqlite"); !errors.Is(err, fs.ErrNotExist) {
				continue
			}
		}
		info, err := directory.Lstat(name)
		if err != nil || !info.Mode().IsRegular() || pathMayRedirect(info) {
			continue
		}
		header, scope, _, err := retentionIdentity(context.Background(), directory, name)
		if err == nil && strings.HasPrefix(header.RepoKey, "local/") && missingCheckout(retentionCheckout(header.RepoRoot, scope)) {
			keys[name[:64]] = true
		}
	}
	return keys
}
