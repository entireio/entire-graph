package sem

import (
	"cmp"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"slices"
	"strings"
	"sync"
	"time"
)

// cacheVersionGracePeriod keeps an older version directory that was used
// recently. Another process running an older build may still depend on it, so
// only a directory with no recorded use for this long is reclaimed.
const cacheVersionGracePeriod = 24 * time.Hour

const (
	// cacheVersionUseMarkerName is the file a build touches inside its own
	// version directory to record that it used the cache. The directory's own
	// mtime cannot say that: it moves only when a top-level entry is added,
	// renamed or removed, so a build that is served nothing but hits leaves it
	// untouched and would look idle to a newer build sharing the cache root.
	cacheVersionUseMarkerName = "last-used.marker"
	// cacheVersionUseMarkInterval bounds how often the marker is rewritten. It
	// only has to be much shorter than the grace period; within it a use costs
	// one Lstat and no write.
	cacheVersionUseMarkInterval = time.Hour
)

// cacheVersionFamilies lists the family directories under a cache root, the
// version directory in each that this build addresses, and the prefix every
// version directory of that family carries.
var cacheVersionFamilies = []struct {
	family  string
	current string
	prefix  string
}{
	{family: "extraction", current: extractionVersion(), prefix: ""},
	{family: "search", current: searchSnapshotCacheVersion(), prefix: "search-snapshot-"},
	{family: "records", current: providerRecordsCacheVersion(), prefix: "provider-records-"},
}

// cacheVersionMaintenance throttles marking and pruning inside one process, so
// a command that reaches the cache through several entry points (a preindex
// that also runs the query pipeline, a query that also streams records) pays
// for each once, and a long-lived process repeats them once per interval.
var cacheVersionMaintenance sync.Map // string -> time.Time

func cacheVersionMaintenanceDue(key string, now time.Time) bool {
	last, loaded := cacheVersionMaintenance.LoadOrStore(key, now)
	if !loaded {
		return true
	}
	return now.Sub(last.(time.Time)) >= cacheVersionUseMarkInterval &&
		cacheVersionMaintenance.CompareAndSwap(key, last, now)
}

// noteCacheVersionRead records that this build read from its version directory
// without pruning anything. It is for the paths that resolve an existing
// artifact and never build (`graph store`, `graph context`): they are exactly
// the hit-only use a directory mtime does not show.
func noteCacheVersionRead(cacheDir, family, version string) {
	noteCacheVersionReadAt(cacheDir, family, version, time.Now())
}

// noteCacheVersionReadAt reports whether it refreshed (or created) the use
// marker, which happens at most once per cacheVersionUseMarkInterval across
// every process sharing the cache.
func noteCacheVersionReadAt(cacheDir, family, version string, now time.Time) bool {
	if cacheDir == "" {
		return false
	}
	if cacheVersionMaintenanceDue("mark\x00"+cacheDir+"\x00"+family+"\x00"+version, now) {
		return markCacheVersionUsed(cacheDir, family, version, now)
	}
	return false
}

// noteCacheVersionUse is called once a command has committed to the cache for a
// family: it records the use, then reclaims older, idle version directories.
// Both halves are best-effort and throttled per process. When recording the use
// actually refreshed the use marker, which happens at most once per
// cacheVersionUseMarkInterval across processes, it also sweeps the staging
// files killed runs left (sweepStaleCacheStaging): the marker is the
// cross-process throttle, so a one-shot command served a hit does not walk the
// cache, and the sweep writes no file of its own.
func noteCacheVersionUse(cacheDir, family, version string) {
	noteCacheVersionUseSweeping(cacheDir, family, version, false)
}

// noteIndexCacheVersionUse is noteCacheVersionUse for `index`, which sweeps
// stale staging files every time, whatever the use marker says: `index` is the
// explicit maintenance-time write that promises a clean cache, and it pays a
// full build anyway, so the walk is not a hit-path cost.
func noteIndexCacheVersionUse(cacheDir, family, version string) *reclaimBudget {
	return noteCacheVersionUseSweeping(cacheDir, family, version, true)
}

func noteCacheVersionUseSweeping(cacheDir, family, version string, alwaysSweep bool) *reclaimBudget {
	if cacheDir == "" {
		return nil
	}
	now := time.Now()
	refreshed := noteCacheVersionReadAt(cacheDir, family, version, now)
	if cacheVersionMaintenanceDue("prune\x00"+cacheDir, now) {
		PruneStaleCacheVersions(cacheDir)
	}
	if refreshed || alwaysSweep {
		budget := newReclaimBudget()
		// Reserve room for retired worktrees even when a large extraction
		// directory would otherwise consume every check before publication.
		const reserved = 96
		if alwaysSweep {
			budget.left -= reserved
		}
		budget.sweep(cacheDir, now)
		if alwaysSweep {
			budget.left += reserved
		}
		budget.paused = time.Now()
		return &budget
	}
	return nil
}

// markCacheVersionUsed touches the use marker in an existing version directory,
// at most once per cacheVersionUseMarkInterval across processes, and reports
// whether it touched or created it. It never creates the directory: a version
// with no entries yet has nothing to protect, and the write that creates it
// gives it a fresh mtime.
func markCacheVersionUsed(cacheDir, family, version string, now time.Time) bool {
	root, err := os.OpenRoot(cacheDir)
	if err != nil {
		return false
	}
	defer root.Close()
	familyDirectory, err := openExistingCacheComponent(root, family)
	if err != nil {
		return false
	}
	defer familyDirectory.Close()
	directory, err := openExistingCacheComponent(familyDirectory, version)
	if err != nil {
		return false
	}
	defer directory.Close()
	info, err := directory.Lstat(cacheVersionUseMarkerName)
	switch {
	case err == nil && info.Mode().IsRegular():
		if now.Sub(info.ModTime()) >= cacheVersionUseMarkInterval {
			return directory.Chtimes(cacheVersionUseMarkerName, now, now) == nil
		}
	case errors.Is(err, fs.ErrNotExist):
		// O_EXCL: a link planted at the marker name is refused, not followed.
		file, err := directory.OpenFile(cacheVersionUseMarkerName, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
		if err == nil {
			_ = file.Close()
			return true
		}
	}
	return false
}

// openExistingCacheComponent opens the directory name beneath parent under the
// same redirect rules cache writes apply (see cacheEntry.write), but without
// creating it: maintenance must not materialize a cache that is not there. A
// symlink, a Windows junction, or anything that is not a directory is refused.
func openExistingCacheComponent(parent *os.Root, name string) (*os.Root, error) {
	named, err := parent.Lstat(name)
	if err != nil {
		return nil, err
	}
	if err := cacheComponentRedirectError(name, named); err != nil {
		return nil, err
	}
	if !named.IsDir() {
		return nil, fmt.Errorf("cache directory component %q is not a directory", name)
	}
	held, err := parent.OpenRoot(name)
	if err != nil {
		return nil, err
	}
	if err := refuseRedirectingCacheComponent(parent, name, held); err != nil {
		_ = held.Close()
		return nil, err
	}
	return held, nil
}

// cacheVersionOrder is the comparable part of a version directory name:
// "<prefix>v<generation>-<identity revision>".
type cacheVersionOrder struct {
	generation int
	revision   int
}

// parseCacheVersion reads the two counters out of a version directory name.
// Names written before the identity revision existed are "<prefix>v<N>" and
// read as revision 0. Anything else is not a name this code can order.
func parseCacheVersion(name, prefix string) (cacheVersionOrder, bool) {
	rest, ok := strings.CutPrefix(name, prefix+"v")
	if !ok {
		return cacheVersionOrder{}, false
	}
	generationText, revisionText, hasRevision := strings.Cut(rest, "-")
	generation, ok := parseCacheVersionCounter(generationText)
	if !ok {
		return cacheVersionOrder{}, false
	}
	if !hasRevision {
		return cacheVersionOrder{generation: generation}, true
	}
	revision, ok := parseCacheVersionCounter(revisionText)
	if !ok {
		return cacheVersionOrder{}, false
	}
	return cacheVersionOrder{generation: generation, revision: revision}, true
}

func parseCacheVersionCounter(text string) (int, bool) {
	// Only canonical decimal counters are produced by Graph.
	if text == "" || len(text) > 9 || (len(text) > 1 && text[0] == '0') {
		return 0, false
	}
	value := 0
	for index := 0; index < len(text); index++ {
		if text[index] < '0' || text[index] > '9' {
			return 0, false
		}
		value = value*10 + int(text[index]-'0')
	}
	return value, true
}

// olderThan reports whether a version is provably older than current: neither
// counter is ahead and at least one is behind. Both counters only ever move
// forward on a line of development, so a name with either one ahead was written
// by a newer build or a divergent branch, and is not this build's to judge.
func (version cacheVersionOrder) olderThan(current cacheVersionOrder) bool {
	return version.generation <= current.generation && version.revision <= current.revision && version != current
}

// PruneStaleCacheVersions keeps the current version and the most recent
// previous version of each family for rollback, even before this build has
// written its first entry. Only older, idle versions can be removed.
//
// "Older and idle" is deliberately narrower than "not this build's":
//
//   - A directory whose name is not provably older (a newer version, a
//     divergent branch's, a name that does not parse) is never removed. A build
//     sharing the cache root with a newer one (an installed plugin beside a dev
//     build, a shared --cache-dir, a downgrade) must not delete the newer
//     build's live cache.
//   - Use is the later of the directory's mtime and its use marker. A build
//     that carries this code touches the marker whenever it uses the cache, so
//     a hit-only older build is seen. A build that predates the marker is seen
//     only when it writes a top-level entry, so a hit-only version older than
//     the rollback version may have to rebuild.
//   - A directory holding a lock file another process has locked is skipped:
//     that process is mid-build or mid-publish there, and unlinking a held lock
//     file breaks the lock (see acquireCompleteBuildLock).
//
// Every directory is opened beneath the cache root with the redirect checks
// cache writes use, so a symlinked or junction family or version component is
// refused rather than followed. The remaining window is a process of an older
// build that starts using its directory between these checks and the removal:
// it finds its entries gone, which every cache reader already treats as a miss.
//
// Pruning is best-effort: a cache is an optimization, so an unreadable root, a
// file that cannot be removed, or a race with another process is ignored rather
// than reported.
func PruneStaleCacheVersions(cacheDir string) {
	if cacheDir == "" {
		return
	}
	root, err := os.OpenRoot(cacheDir)
	if err != nil {
		return
	}
	defer root.Close()
	now := time.Now()
	for _, family := range cacheVersionFamilies {
		current, ok := parseCacheVersion(family.current, family.prefix)
		if !ok {
			continue
		}
		directory, err := openExistingCacheComponent(root, family.family)
		if err != nil {
			continue
		}
		pruneCacheFamily(directory, family.prefix, current, now)
		_ = directory.Close()
	}
}

func pruneCacheFamily(directory *os.Root, prefix string, current cacheVersionOrder, now time.Time) {
	names, err := cacheDirectoryNames(directory)
	if err != nil {
		return
	}
	type candidate struct {
		name    string
		version cacheVersionOrder
	}
	var older []candidate
	for _, name := range names {
		if version, ok := parseCacheVersion(name, prefix); ok && version.olderThan(current) {
			older = append(older, candidate{name, version})
		}
	}
	slices.SortFunc(older, func(a, b candidate) int {
		return cmp.Or(cmp.Compare(b.version.generation, a.version.generation),
			cmp.Compare(b.version.revision, a.version.revision))
	})

	// In descending generation order, a higher revision than any seen so
	// far identifies an incomparable branch. Keep its predecessor too.
	var rollback cacheVersionOrder
	for _, item := range older {
		if !item.version.olderThan(rollback) {
			if cacheVersionHasEntries(directory, item.name) {
				rollback = item.version
			}
			continue
		}
		if cacheVersionIdle(directory, item.name, now) {
			// Close the version handle before removal on Windows.
			_ = directory.RemoveAll(item.name)
		}
	}
}

// A failed build can leave just a lock or use marker. Such a directory
// must not displace the last populated cache. Stop at the first entry.
func cacheVersionHasEntries(family *os.Root, name string) bool {
	directory, err := openExistingCacheComponent(family, name)
	if err != nil {
		return false
	}
	defer directory.Close()
	handle, err := directory.Open(".")
	if err != nil {
		return false
	}
	defer handle.Close()
	for {
		names, err := handle.Readdirnames(32)
		for _, entry := range names {
			if entry != cacheVersionUseMarkerName && !strings.HasSuffix(entry, ".lock") {
				return true
			}
		}
		if err != nil {
			return false
		}
	}
}

func cacheDirectoryNames(directory *os.Root) ([]string, error) {
	handle, err := directory.Open(".")
	if err != nil {
		return nil, err
	}
	defer handle.Close()
	return handle.Readdirnames(-1)
}

// cacheVersionIdle reports whether the version directory name beneath family
// is a real directory with no use inside the grace period and no held lock.
// Whatever it cannot establish counts as in use.
func cacheVersionIdle(family *os.Root, name string, now time.Time) bool {
	directory, err := openExistingCacheComponent(family, name)
	if err != nil {
		return false
	}
	defer directory.Close()
	if !cacheVersionUnused(directory, now) || cacheVersionHoldsLiveLock(directory) {
		return false
	}
	// A lock scan can take time. Recheck both the directory identity and
	// activity before returning the name to the caller for removal.
	return refuseRedirectingCacheComponent(family, name, directory) == nil &&
		cacheVersionUnused(directory, now)
}

func cacheVersionUnused(directory *os.Root, now time.Time) bool {
	info, err := directory.Stat(".")
	if err != nil || now.Sub(info.ModTime()) < cacheVersionGracePeriod {
		return false
	}
	marker, err := directory.Lstat(cacheVersionUseMarkerName)
	if err != nil {
		return errors.Is(err, fs.ErrNotExist)
	}
	return marker.Mode().IsRegular() && now.Sub(marker.ModTime()) >= cacheVersionGracePeriod
}

// cacheVersionHoldsLiveLock probes every lock file in a version directory: the
// per-key build locks and the search store retention lock all live at its top
// level. Only a successful probe establishes that a leftover file is idle.
// If enumeration or any probe fails, leave the entire version alone.
func cacheVersionHoldsLiveLock(directory *os.Root) bool {
	names, err := cacheDirectoryNames(directory)
	if err != nil {
		return true
	}
	for _, name := range names {
		if !strings.HasSuffix(name, ".lock") {
			continue
		}
		info, err := directory.Lstat(name)
		if err != nil || !info.Mode().IsRegular() {
			return true
		}
		file, err := directory.OpenFile(name, os.O_RDWR, 0)
		if err != nil {
			return true
		}
		opened, err := file.Stat()
		if err != nil || !os.SameFile(info, opened) {
			_ = file.Close()
			return true
		}
		lockErr := tryLockBuildLockFile(file)
		if lockErr == nil {
			_ = unlockBuildLockFile(file)
		}
		_ = file.Close()
		if lockErr != nil {
			return true
		}
	}
	return false
}
