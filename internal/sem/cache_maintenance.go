package sem

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"time"
)

// CacheStagingMaxAge is the age past which a staging file (the
// `.<prefix>-<random>.json.gz` a writer fills before renaming it into place)
// is an orphan of a killed run. A live writer keeps writing its staging file
// and renames it within its own lifetime, so a file this long untouched is
// never one a running build still owns.
const CacheStagingMaxAge = 24 * time.Hour

// cacheMaintainedFamilies are the top-level directories this binary owns under
// a cache root and that maintenance (the staging sweep, `cache prune`) reads.
// The status line keeps its own sweep (internal/cli sweepStatuslineCache).
var cacheMaintainedFamilies = []string{"search", "records", "stats"}

// cacheMeasuredFamilies are the families `doctor` sizes.
var cacheMeasuredFamilies = []string{"search", "records", "stats", "statusline"}

// cacheTreeDepth bounds how far below a family directory maintenance descends:
// version directory, derived group directory, file.
const cacheTreeDepth = 2

// cacheStagingSweepEvery is how often, across every process sharing a cache
// root, the write path walks it for stale staging files.
const cacheStagingSweepEvery = time.Hour

// cacheStagingSweepStamp is the file in the cache root whose mtime records the
// last sweep. A fresh one-shot process reads one Lstat and walks nothing.
const cacheStagingSweepStamp = ".staging-swept"

// cacheMeasureMaxEntries bounds a size walk, so `doctor` on a damaged or
// enormous cache stays bounded. A walk that reaches it reports Truncated.
const cacheMeasureMaxEntries = 1_000_000

// cacheStagingName reports whether name has the exact shape createRootTemp
// gives a staging file: "." + prefix + "-" + 32 lowercase hex + ".json.gz".
func cacheStagingName(name string) bool {
	rest, ok := strings.CutPrefix(name, ".")
	if !ok {
		return false
	}
	rest, ok = strings.CutSuffix(rest, ".json.gz")
	if !ok {
		return false
	}
	cut := strings.LastIndexByte(rest, '-')
	if cut <= 0 {
		return false
	}
	prefix, suffix := rest[:cut], rest[cut+1:]
	return validCachePathComponent(prefix) && len(suffix) == 32 && lowercaseHex(suffix)
}

// cacheArtifactName reports whether name is an artifact this binary addresses
// by key: 64 lowercase hex followed by a suffix (`.json.gz`, `.counts.json`,
// `.generation.json.gz`, `.stream.gz`, `.sqlite`, ...). Lock files are not
// artifacts: unlinking a held lock breaks it.
func cacheArtifactName(name string) bool {
	if len(name) <= 64 || name[64] != '.' || !lowercaseHex(name[:64]) {
		return false
	}
	return !strings.HasSuffix(name, ".lock")
}

func lowercaseHex(text string) bool {
	for index := 0; index < len(text); index++ {
		c := text[index]
		if (c < '0' || c > '9') && (c < 'a' || c > 'f') {
			return false
		}
	}
	return text != ""
}

// walkCacheTree visits every regular file in directory and, depth levels
// down, in its subdirectories. Each subdirectory is opened with the redirect
// checks cache writes use; a symlink, junction or other non-regular entry is
// neither visited nor followed. visit returns false to stop the walk.
func walkCacheTree(directory *os.Root, depth int, visit func(parent *os.Root, name string, info fs.FileInfo) bool) bool {
	names, err := cacheDirectoryNames(directory)
	if err != nil {
		return true
	}
	for _, name := range names {
		info, err := directory.Lstat(name)
		if err != nil {
			continue
		}
		switch {
		case info.Mode().IsRegular():
			if !visit(directory, name, info) {
				return false
			}
		case info.IsDir() && depth > 0:
			child, err := openExistingCacheComponent(directory, name)
			if err != nil {
				continue
			}
			more := walkCacheTree(child, depth-1, visit)
			_ = child.Close()
			if !more {
				return false
			}
		}
	}
	return true
}

// CacheDirInRefusedCheckout reports the checkout a cache directory sits in
// when that checkout's Git metadata is refused by the provider's guard
// (EnsureGitMetadataSafeForSubprocess). Maintenance that deletes files skips
// or refuses such a cache, the same rule the exclude step applies. The
// checkout is the nearest ancestor holding a `.git` entry, found without Git.
func CacheDirInRefusedCheckout(cacheDir string) (string, bool) {
	abs, err := filepath.Abs(cacheDir)
	if err != nil {
		return "", false
	}
	for current := abs; ; {
		if _, err := os.Lstat(filepath.Join(current, ".git")); err == nil {
			if EnsureGitMetadataSafeForSubprocess(current) != nil {
				return current, true
			}
			return "", false
		}
		parent := filepath.Dir(current)
		if parent == current {
			return "", false
		}
		current = parent
	}
}

// sweepStaleCacheStaging removes staging files older than CacheStagingMaxAge
// from every maintained family. The cache write path reaches it through
// sweepStaleCacheStagingThrottled (see noteCacheVersionUse), so the next write
// after a killed run reclaims what that run left. Everything stays beneath the cache root through os.Root, links are
// never followed, only names with the exact staging shape are touched, and a
// cache inside a checkout whose Git metadata is refused is left alone.
// Best-effort: errors are ignored. It returns how many files it removed.
func sweepStaleCacheStaging(cacheDir string, now time.Time) int {
	if cacheDir == "" {
		return 0
	}
	if _, refused := CacheDirInRefusedCheckout(cacheDir); refused {
		return 0
	}
	root, err := os.OpenRoot(cacheDir)
	if err != nil {
		return 0
	}
	defer root.Close()
	removed := 0
	for _, family := range cacheMaintainedFamilies {
		directory, err := openExistingCacheComponent(root, family)
		if err != nil {
			continue
		}
		walkCacheTree(directory, cacheTreeDepth, func(parent *os.Root, name string, info fs.FileInfo) bool {
			if cacheStagingName(name) && now.Sub(info.ModTime()) > CacheStagingMaxAge && parent.Remove(name) == nil {
				removed++
			}
			return true
		})
		_ = directory.Close()
	}
	return removed
}

// sweepStaleCacheStagingThrottled is the write-path entry: it sweeps only when
// the root's stamp is missing or older than cacheStagingSweepEvery, and
// replaces the stamp (a fresh temporary renamed into place, so a planted link
// at the stamp name is replaced, never followed) before walking. Concurrent
// processes mostly skip; two that both sweep only race to remove the same
// files. It reports whether it walked.
func sweepStaleCacheStagingThrottled(cacheDir string, now time.Time) bool {
	if cacheDir == "" {
		return false
	}
	root, err := os.OpenRoot(cacheDir)
	if err != nil {
		return false
	}
	defer root.Close()
	if info, err := root.Lstat(cacheStagingSweepStamp); err == nil && info.Mode().IsRegular() &&
		now.Sub(info.ModTime()) < cacheStagingSweepEvery {
		return false
	}
	if _, refused := CacheDirInRefusedCheckout(cacheDir); refused {
		return false
	}
	stamp, stampName, err := createRootTemp(root, "sweep")
	if err != nil {
		return false
	}
	closeErr := stamp.Close()
	if err := root.Rename(stampName, cacheStagingSweepStamp); err != nil || closeErr != nil {
		_ = root.Remove(stampName)
		return false
	}
	sweepStaleCacheStaging(cacheDir, now)
	return true
}

// CacheUsage is what `doctor` reports about a cache root.
type CacheUsage struct {
	Dir          string           `json:"dir"`
	Exists       bool             `json:"exists"`
	Bytes        int64            `json:"bytes"`
	Files        int              `json:"files"`
	StagingFiles int              `json:"staging_files"`
	StagingBytes int64            `json:"staging_bytes"`
	Families     map[string]int64 `json:"families"`
	Truncated    bool             `json:"truncated"`
}

// MeasureCache sizes the families this binary writes under cacheDir. It only
// reads, stays beneath the root, follows no link, and stops after
// cacheMeasureMaxEntries files with Truncated set. A missing root is reported
// as Exists=false with zero sizes.
func MeasureCache(cacheDir string) CacheUsage {
	usage := CacheUsage{Dir: cacheDir, Families: map[string]int64{}}
	if cacheDir == "" {
		return usage
	}
	root, err := os.OpenRoot(cacheDir)
	if err != nil {
		return usage
	}
	defer root.Close()
	usage.Exists = true
	seen := 0
	for _, family := range cacheMeasuredFamilies {
		directory, err := openExistingCacheComponent(root, family)
		if err != nil {
			continue
		}
		var familyBytes int64
		complete := walkCacheTree(directory, cacheTreeDepth+1, func(_ *os.Root, name string, info fs.FileInfo) bool {
			if seen >= cacheMeasureMaxEntries {
				return false
			}
			seen++
			usage.Files++
			usage.Bytes += info.Size()
			familyBytes += info.Size()
			if cacheStagingName(name) {
				usage.StagingFiles++
				usage.StagingBytes += info.Size()
			}
			return true
		})
		_ = directory.Close()
		usage.Families[family] = familyBytes
		if !complete {
			usage.Truncated = true
			break
		}
	}
	return usage
}

// CachePruneOptions selects what `cache prune` removes.
type CachePruneOptions struct {
	// OlderThan is the age past which an artifact no write has touched is removed.
	OlderThan time.Duration
	// DryRun reports what would be removed without removing anything.
	DryRun bool
	// Now is the reference time; zero means time.Now().
	Now time.Time
}

// CachePruneResult reports one prune.
type CachePruneResult struct {
	Dir                 string `json:"dir"`
	DryRun              bool   `json:"dry_run"`
	RemovedFiles        int    `json:"removed_files"`
	RemovedBytes        int64  `json:"removed_bytes"`
	RemovedStagingFiles int    `json:"removed_staging_files"`
	SkippedLockedDirs   int    `json:"skipped_locked_dirs"`
	BytesBefore         int64  `json:"bytes_before"`
	BytesAfter          int64  `json:"bytes_after"`
}

// ErrCacheInRefusedCheckout is returned by PruneCache for a cache directory
// inside a checkout whose Git metadata the provider refuses.
var ErrCacheInRefusedCheckout = errors.New("cache directory is inside a checkout whose Git metadata is refused")

// PruneCache removes old cache artifacts under cacheDir:
//
//   - staging files older than the smaller of OlderThan and CacheStagingMaxAge;
//   - key-addressed artifacts (see cacheArtifactName) in a version directory or
//     a derived group directory that no write has touched for OlderThan;
//   - derived group directories left empty by that;
//   - older, idle version directories, under PruneStaleCacheVersions' rules.
//
// A version directory holding a lock another process has locked is skipped
// whole: that process is building or publishing there. Only maintained
// families and only names this binary generates are touched, so a cache root
// that also holds other files (a mistaken --cache-dir) loses none of them.
// Every directory is opened beneath the root with the redirect checks cache
// writes use; links are never followed and nothing outside the root is
// removed. A cache inside a checkout whose Git metadata is refused returns
// ErrCacheInRefusedCheckout and removes nothing. A missing root is an empty
// prune, not an error.
func PruneCache(cacheDir string, options CachePruneOptions) (CachePruneResult, error) {
	result := CachePruneResult{Dir: cacheDir, DryRun: options.DryRun}
	if cacheDir == "" {
		return result, errors.New("cache prune needs a cache directory")
	}
	if options.OlderThan <= 0 {
		return result, errors.New("cache prune needs a positive age")
	}
	if checkout, refused := CacheDirInRefusedCheckout(cacheDir); refused {
		return result, fmt.Errorf("%w: %s", ErrCacheInRefusedCheckout, checkout)
	}
	now := options.Now
	if now.IsZero() {
		now = time.Now()
	}
	stagingAge := min(options.OlderThan, CacheStagingMaxAge)
	before := MeasureCache(cacheDir)
	result.BytesBefore = before.Bytes
	if !before.Exists {
		return result, nil
	}
	root, err := os.OpenRoot(cacheDir)
	if err != nil {
		return result, err
	}
	defer root.Close()
	for _, family := range cacheMaintainedFamilies {
		familyDirectory, err := openExistingCacheComponent(root, family)
		if err != nil {
			continue
		}
		versions, _ := cacheDirectoryNames(familyDirectory)
		for _, version := range versions {
			versionDirectory, err := openExistingCacheComponent(familyDirectory, version)
			if err != nil {
				continue
			}
			if cacheVersionHoldsLiveLock(versionDirectory) {
				result.SkippedLockedDirs++
				_ = versionDirectory.Close()
				continue
			}
			pruneCacheVersionDirectory(versionDirectory, now, options.OlderThan, stagingAge, options.DryRun, &result)
			_ = versionDirectory.Close()
		}
		_ = familyDirectory.Close()
	}
	if !options.DryRun {
		PruneStaleCacheVersions(cacheDir)
	}
	result.BytesAfter = MeasureCache(cacheDir).Bytes
	return result, nil
}

func pruneCacheVersionDirectory(directory *os.Root, now time.Time, artifactAge, stagingAge time.Duration, dryRun bool, result *CachePruneResult) {
	remove := func(parent *os.Root, name string, info fs.FileInfo) bool {
		age := now.Sub(info.ModTime())
		staging := cacheStagingName(name)
		switch {
		case staging && age > stagingAge:
		case !staging && cacheArtifactName(name) && age > artifactAge:
		default:
			return true
		}
		if !dryRun && parent.Remove(name) != nil {
			return true
		}
		result.RemovedFiles++
		result.RemovedBytes += info.Size()
		if staging {
			result.RemovedStagingFiles++
		}
		return true
	}
	walkCacheTree(directory, 0, remove)
	names, err := cacheDirectoryNames(directory)
	if err != nil {
		return
	}
	for _, name := range names {
		if !validSHA256Hex(name) {
			continue
		}
		info, err := directory.Lstat(name)
		if err != nil || !info.IsDir() {
			continue
		}
		group, err := openExistingCacheComponent(directory, name)
		if err != nil {
			continue
		}
		walkCacheTree(group, 0, remove)
		_ = group.Close()
		if !dryRun {
			// Fails, harmlessly, unless the group is now empty.
			_ = directory.Remove(name)
		}
	}
}
