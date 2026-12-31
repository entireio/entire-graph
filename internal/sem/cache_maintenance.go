package sem

import (
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"syscall"
	"time"
)

// CacheStagingMaxAge is the minimum age to probe for an abandoned write.
// A writer can pause for longer, so always check ownership before unlinking.
const CacheStagingMaxAge = 24 * time.Hour

// cacheMaintainedFamilies are the top-level directories this binary owns under
// a cache root and that maintenance (the staging sweep, `cache prune`) reads.
// The status line keeps its own sweep (internal/cli sweepStatuslineCache).
var cacheMaintainedFamilies = []string{"search", "records", "extraction", "stats"}

// cacheMeasuredFamilies are the families `doctor` sizes.
var cacheMeasuredFamilies = []string{"search", "records", "extraction", "stats", "statusline"}

// cacheMeasureDepth bounds how far below a family directory a size walk
// descends.
const cacheMeasureDepth = 3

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

// cacheVersionDirectoryName reports whether name is a version directory this
// binary (or an older or newer one) generates in family: search and records
// version names carry their family prefix, stats names are "v<N>". Deleting
// maintenance descends only into such directories, so a directory a person put
// beside them keeps its files.
func cacheVersionDirectoryName(family, name string) bool {
	prefix := ""
	switch family {
	case "stats":
	default:
		found := false
		for _, known := range cacheVersionFamilies {
			if known.family == family {
				prefix, found = known.prefix, true
			}
		}
		if !found {
			return false
		}
	}
	_, ok := parseCacheVersion(name, prefix)
	return ok
}

// forEachCacheVersion opens every validated version directory of every
// maintained family beneath root and hands it to visit, which must not keep
// it. Components are opened with the redirect checks cache writes use.
func forEachCacheVersion(root *os.Root, visit func(directory *os.Root)) {
	for _, family := range cacheMaintainedFamilies {
		familyDirectory, err := openExistingCacheComponent(root, family)
		if err != nil {
			continue
		}
		names, _ := cacheDirectoryNames(familyDirectory)
		for _, name := range names {
			if !cacheVersionDirectoryName(family, name) {
				continue
			}
			directory, err := openExistingCacheComponent(familyDirectory, name)
			if err != nil {
				continue
			}
			visit(directory)
			_ = directory.Close()
		}
		_ = familyDirectory.Close()
	}
}

// visitCacheVersionFiles visits the regular files at the top of a version
// directory and in its derived group directories (named by a 64-hex key).
// After a group's files have been visited, afterGroup (if set) receives its
// name.
func visitCacheVersionFiles(directory *os.Root, visit func(parent *os.Root, name string, info fs.FileInfo) bool, afterGroup func(name string)) {
	walkCacheTree(directory, 0, visit)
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
		walkCacheTree(group, 0, visit)
		_ = group.Close()
		if afterGroup != nil {
			afterGroup(name)
		}
	}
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
// from the generated version directories of every maintained family and their
// derived groups. The cache write path reaches it through
// noteCacheVersionUse, throttled across processes by the version use marker,
// so the next write after a killed run reclaims what that run left. Everything stays beneath the cache root through os.Root, links are
// never followed, only names with the exact staging shape are touched, and a
// cache inside a checkout whose Git metadata is refused is left alone.
// Best-effort: errors are ignored. It returns how many files it removed.
func sweepStaleCacheStaging(cacheDir string, now time.Time) int {
	budget := newReclaimBudget()
	return budget.sweep(cacheDir, now)
}

// Read names in small batches. Only potential files and subdirectories
// cost a file check. A permanent lock cannot crowd out useful work.
// Return false on interruption so a partial listing is never authoritative.
func (b *reclaimBudget) walk(dir *os.Root, visit func(string) bool) bool {
	f, err := dir.Open(".")
	if err != nil {
		return false
	}
	defer f.Close()
	for b.active() {
		names, err := f.Readdirnames(64)
		for _, name := range names {
			if !b.active() || !visit(name) {
				return false
			}
		}
		if err != nil {
			return errors.Is(err, io.EOF)
		}
	}
	return false
}

// A cursor is a hint, never a filename to open. Advance past inspected
// candidates on interruption and wrap at EOF. Concurrent passes may
// repeat work. Atomic replacement keeps the hint independent of locks.
func readSweepCursor(dir *os.Root, name string) int {
	f, err := OpenCacheRegularFile(dir, name)
	if err != nil {
		return 0
	}
	defer f.Close()
	var n int
	_, _ = fmt.Fscan(io.LimitReader(f, 20), &n)
	return max(0, n)
}

func saveSweepCursor(dir *os.Root, name string, n int) {
	if n == 0 {
		_ = dir.Remove(name)
		return
	}
	_ = writeCacheMetadata(dir, name, []byte(strconv.Itoa(n)))
}

// Skip only names, without a stat or open. Keep separate positions in
// each directory so a busy version or derived group cannot reset another.
func (b *reclaimBudget) scan(dir *os.Root, cursor string, match func(string) bool, visit func(string)) {
	start := readSweepCursor(dir, cursor)
	next := 0
	done := b.walk(dir, func(name string) bool {
		if !match(name) {
			return true
		}
		if next < start {
			next++
			return true
		}
		if !b.take() {
			return false
		}
		next++
		visit(name)
		return true
	})
	if done {
		next = 0
	}
	if next != start {
		saveSweepCursor(dir, cursor, next)
	}
}

func (b *reclaimBudget) sweep(cacheDir string, now time.Time) int {
	if cacheDir == "" || !b.active() {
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
	var legacy []stagingFile
	check := func(dir *os.Root, name string) {
		if !cacheStagingName(name) || !b.active() {
			return
		}
		info, err := dir.Lstat(name)
		if err != nil || now.Sub(info.ModTime()) <= CacheStagingMaxAge || !info.Mode().IsRegular() || pathMayRedirect(info) {
			return
		}
		if pid, ok := stagingOwner(name); ok {
			if !stagingOwnerLive(pid) && removeIdleStaging(dir, name, info, false, b) {
				removed++
			}
			return
		}
		// Batch old names across families. Keep the confined directory,
		// since the scan closes each root before visiting the next one.
		if pin, err := dir.OpenRoot("."); err == nil {
			legacy = append(legacy, stagingFile{dir: pin, name: name, info: info})
		}
	}
	const familyCursor = "staging-family.cursor"
	const cursor = "staging.cursor"
	start := readSweepCursor(root, familyCursor) % len(cacheMaintainedFamilies)
	for i := range cacheMaintainedFamilies {
		idx := (start + i) % len(cacheMaintainedFamilies)
		family := cacheMaintainedFamilies[idx]
		if !b.take() {
			saveSweepCursor(root, familyCursor, idx)
			break
		}
		parent, err := openExistingCacheComponent(root, family)
		if err != nil {
			continue
		}
		b.scan(parent, cursor, func(name string) bool { return cacheVersionDirectoryName(family, name) }, func(version string) {
			dir, err := openExistingCacheComponent(parent, version)
			if err != nil {
				return
			}
			defer dir.Close()
			b.scan(dir, cursor, func(name string) bool { return cacheStagingName(name) || validSHA256Hex(name) }, func(name string) {
				if !validSHA256Hex(name) {
					check(dir, name)
					return
				}
				group, err := openExistingCacheComponent(dir, name)
				if err != nil {
					return
				}
				defer group.Close()
				b.scan(group, cursor, cacheStagingName, func(file string) { check(group, file) })
			})
		})
		parent.Close()
	}
	if len(legacy) > 0 && b.active() {
		probeLegacyStaging(legacy, b)
	}
	for _, f := range legacy {
		if f.idle && removeIdleStaging(f.dir, f.name, f.info, false, b) {
			removed++
		}
		f.dir.Close()
	}
	return removed
}

type stagingFile struct {
	dir  *os.Root
	name string
	info fs.FileInfo
	idle bool
}

func stagingOwner(name string) (int, bool) {
	suffix := name[len(name)-len(".json.gz")-32:]
	word, err := strconv.ParseUint(suffix[:16], 16, 64)
	pid := int(uint32(word >> 16))
	return pid, err == nil && word>>48 == stagingOwnerTag && pid > 0
}

// PID reuse may delay reclamation. A live owner must never lose the
// name, even while a writer reopens the file or is about to rename it.
func stagingOwnerLive(pid int) bool {
	process, err := os.FindProcess(pid)
	if err != nil {
		return !errors.Is(err, syscall.Errno(87)) // Windows ERROR_INVALID_PARAMETER for an absent PID
	}
	defer process.Release()
	if runtime.GOOS == "windows" {
		return true
	}
	return !errors.Is(process.Signal(syscall.Signal(0)), os.ErrProcessDone)
}

func removeIdleStaging(dir *os.Root, name string, info fs.FileInfo, dryRun bool, b *reclaimBudget) bool {
	if !info.Mode().IsRegular() || pathMayRedirect(info) || !b.active() {
		return false
	}
	file, err := OpenCacheRegularFile(dir, name)
	if err != nil {
		return false
	}
	defer file.Close()
	if tryLockBuildLockFile(file) != nil {
		return false
	}
	// Closing the handle releases the lock.
	opened, err := file.Stat()
	if err != nil || !os.SameFile(info, opened) || !b.active() {
		return false
	}
	current, err := dir.Lstat(name)
	if err != nil || !os.SameFile(current, info) || !current.ModTime().Equal(info.ModTime()) || !b.active() {
		return false
	}
	if runtime.GOOS == "windows" {
		// Windows refuses deletion while our own handle is open.
		_ = file.Close()
	}
	return dryRun || dir.Remove(name) == nil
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
		complete := walkCacheTree(directory, cacheMeasureDepth, func(_ *os.Root, name string, info fs.FileInfo) bool {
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
	ReclaimableFiles    int    `json:"reclaimable_files"`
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
// families, their generated version directory names (cacheVersionDirectoryName)
// and file names this binary generates are touched, so a cache root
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
	forEachCacheVersion(root, func(directory *os.Root) {
		if cacheVersionHoldsLiveLock(directory) {
			result.SkippedLockedDirs++
			return
		}
		pruneCacheVersionDirectory(directory, now, options.OlderThan, stagingAge, options.DryRun, &result)
	})
	if !options.DryRun {
		PruneStaleCacheVersions(cacheDir)
	}
	result.BytesAfter = MeasureCache(cacheDir).Bytes
	return result, nil
}

func pruneCacheVersionDirectory(directory *os.Root, now time.Time, artifactAge, stagingAge time.Duration, dryRun bool, result *CachePruneResult) {
	missing := missingSearchKeys(directory)
	remove := func(parent *os.Root, name string, info fs.FileInfo) bool {
		age := now.Sub(info.ModTime())
		staging := cacheStagingName(name)
		if staging && age > stagingAge {
			if pid, ok := stagingOwner(name); ok {
				if stagingOwnerLive(pid) {
					return true
				}
			} else {
				files := []stagingFile{{dir: parent, name: name, info: info}}
				probeLegacyStaging(files, nil)
				if !files[0].idle {
					return true
				}
			}
			if !removeIdleStaging(parent, name, info, dryRun, nil) {
				return true
			}
			if age > CacheStagingMaxAge {
				result.ReclaimableFiles++
			}
		}
		if parent == directory && cacheArtifactName(name) && missing[name[:64]] {
			result.ReclaimableFiles++
		}
		switch {
		case staging && age > stagingAge:
		case !staging && cacheArtifactName(name) && age > artifactAge:
		default:
			return true
		}
		if !staging && !dryRun && parent.Remove(name) != nil {
			return true
		}
		result.RemovedFiles++
		result.RemovedBytes += info.Size()
		if staging {
			result.RemovedStagingFiles++
		}
		return true
	}
	visitCacheVersionFiles(directory, remove, func(group string) {
		if !dryRun {
			// Fails, harmlessly, unless the group is now empty.
			_ = directory.Remove(group)
		}
	})
}
