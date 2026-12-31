package gitutil

import (
	"bufio"
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"
	"unicode/utf8"

	"github.com/entireio/entire-graph/internal/commandlimit"
	"github.com/entireio/entire-graph/internal/filedigest"
)

type ChangedFile struct {
	Status  string `json:"status"`
	Path    string `json:"path"`
	OldPath string `json:"old_path,omitempty"`
	// OldMode and NewMode are the Git tree entry modes for the base and head
	// sides ("100644", "100755", "120000" for a symbolic link, "160000" for a
	// gitlink, "000000" when that side does not exist). Callers need them
	// because mode decides whether a blob is file content at all: a symlink is
	// stored as a blob whose bytes are its target path, so nothing downstream
	// can tell it apart from a one-line source file by content or name.
	OldMode string `json:"old_mode,omitempty"`
	NewMode string `json:"new_mode,omitempty"`
}

// SymlinkMode is the Git tree entry mode for a symbolic link.
const SymlinkMode = "120000"

type FileCochange struct {
	Left  string
	Right string
	Count int
}

// GrepMatch is one matched substring from a tracked-worktree fixed-string grep.
type GrepMatch struct {
	Path string
	Text string
}

// RepoRoot reports the top level of the checkout cwd sits in.
//
// Only git's own LINE TERMINATOR is removed, not every trailing space.
// `rev-parse --show-toplevel` prints the path followed by "\n", and a path
// component may legitimately END in a space — a trailing space is an ordinary
// byte in a POSIX name, so `git clone … "~/work/checkout "` is a checkout like
// any other. strings.TrimSpace takes that byte along with the terminator and
// returns the name of a DIFFERENT directory, which usually is not on disk at all;
// callers that use the result as a boundary (internal/cli.confinementRoot) then
// classify every path in the real checkout as outside it.
func RepoRoot(ctx context.Context, cwd string) (string, error) {
	out, err := run(ctx, cwd, "git", "rev-parse", "--show-toplevel")
	if err != nil {
		return "", err
	}
	return strings.TrimSuffix(out, "\n"), nil
}

// InfoExcludePath reports the absolute path of the repository's
// `info/exclude` file. Git resolves it, so a linked worktree names the file in
// the common directory that every worktree of the repository reads.
func InfoExcludePath(ctx context.Context, repo string) (string, error) {
	out, err := run(ctx, repo, "git", "rev-parse", "--git-path", "info/exclude")
	if err != nil {
		return "", err
	}
	path := strings.TrimSuffix(out, "\n")
	if !filepath.IsAbs(path) {
		path = filepath.Join(repo, path)
	}
	return filepath.Abs(path)
}

// PathIgnored reports whether an ignore rule matches path (relative to repo),
// as `git check-ignore --no-index` decides it: whether the path is tracked does
// not matter. Exit status 1 is "not ignored"; any other failure is an error.
// core.excludesFile is not read (see newCmd), so a rule that lives only there
// is not seen.
func PathIgnored(ctx context.Context, repo, path string) (bool, error) {
	_, stderr, err := runWithStderr(ctx, repo, "git", "check-ignore", "-q", "--no-index", "--", path)
	if err == nil {
		return true, nil
	}
	var exit *exec.ExitError
	if errors.As(err, &exit) && exit.ExitCode() == 1 && stderr == "" {
		return false, nil
	}
	if stderr != "" {
		return false, fmt.Errorf("git check-ignore: %s", stderr)
	}
	return false, fmt.Errorf("git check-ignore: %w", err)
}

// RepoPrefix reports cwd's path from the repository root, including Git's
// trailing slash when non-empty. Git is authoritative here: linked worktrees,
// submodules, and unusual path bytes must use the same coordinate system as
// tree object expressions. Only Git's final LF is removed.
func RepoPrefix(ctx context.Context, cwd string) (string, error) {
	out, err := run(ctx, cwd, "git", "rev-parse", "--show-prefix")
	if err != nil {
		return "", err
	}
	return strings.TrimSuffix(out, "\n"), nil
}

// RepoCommandRoot returns a cwd from which tree-root-relative paths keep the
// same coordinates. A worktree subdirectory is normalized to Git's top level;
// a worktree root or bare repository already has an empty prefix and is kept as
// provided. This matters when rev itself is a subtree OID: running tree commands
// from the original subdirectory would apply that prefix a second time.
func RepoCommandRoot(ctx context.Context, cwd string) (string, error) {
	prefix, err := RepoPrefix(ctx, cwd)
	if err != nil {
		return "", err
	}
	if prefix == "" {
		return cwd, nil
	}
	return RepoRoot(ctx, cwd)
}

// repoPrefixCache memoizes successful RepoPrefix answers per directory for
// tree-path composition. The per-blob fallbacks (ScanBlobLinesAtRev,
// OversizeBlobAtRev, ShowFile and its limited variants) otherwise pay one
// `rev-parse --show-prefix` per blob for an answer that is constant per
// directory — doubling the subprocess count of exactly the loops those
// fallbacks serve. Failures are not cached, so a cancelled or broken first
// call stays retryable. Entries are keyed by the absolute, cleaned directory,
// never the argument's spelling: a relative repo (".") names different
// directories as the process cwd changes, and a spelling-keyed entry would
// silently serve one directory's prefix for another.
// ponytail: process-lifetime cache — a directory whose enclosing repository
// layout changes mid-process would be served the old prefix; add explicit
// invalidation if a long-lived consumer ever needs that.
var repoPrefixCache sync.Map

func repoTreePath(ctx context.Context, repo, path string) (string, error) {
	key, err := filepath.Abs(repo)
	if err != nil {
		return "", err
	}
	if prefix, ok := repoPrefixCache.Load(key); ok {
		return prefix.(string) + path, nil
	}
	prefix, err := RepoPrefix(ctx, repo)
	if err != nil {
		return "", err
	}
	repoPrefixCache.Store(key, prefix)
	return prefix + path, nil
}

func RevParse(ctx context.Context, repo, rev string) (string, error) {
	// --verify --end-of-options: rev can be a caller-supplied label (e.g. a
	// diff --base/--head argument). Plain `git rev-parse --end-of-options
	// <rev>` still just ECHOES an option-shaped arg back on its own output
	// line instead of rejecting it (rev-parse's parseopt-style passthrough
	// for shell scripts) -- --verify is what turns "not a revision" into a
	// hard, single-line failure instead of a silently wrong resolution.
	out, err := run(ctx, repo, "git", "rev-parse", "--verify", "--end-of-options", rev)
	if err != nil {
		return "", err
	}
	return strings.TrimSpace(out), nil
}

// HeadCommitAndTree resolves HEAD and its root tree from one selected commit.
// Besides avoiding a second Git process on every committed cache probe, using
// one log operation prevents a concurrent HEAD update from mixing provenance
// from two different commits.
//
// It is `git log --no-walk`, not `git show -s`: show still computes HEAD's
// diff against its parent when -s suppresses printing it, and rename detection
// in that diff reads the parent's blobs. A partial clone usually lacks them, so
// with lazy fetching disabled `show -s` fails ("unable to read <oid>") on any
// HEAD that renames and edits a file. log with no diff option reads only the
// commit object. i18n.logOutputEncoding is pinned because a repository that
// sets it to UTF-16 would otherwise re-encode the hex ids and make every
// committed-tree command fail on "malformed" metadata.
func HeadCommitAndTree(ctx context.Context, repo string) (string, string, error) {
	out, err := run(ctx, repo, "git", "-c", "i18n.logOutputEncoding=UTF-8", "log", "-1", "--no-walk", "--no-show-signature", "--no-notes", "--format=%H%x00%T", "--end-of-options", "HEAD^{commit}")
	if err != nil {
		return "", "", err
	}
	commit, tree, ok := strings.Cut(strings.TrimSuffix(out, "\n"), "\x00")
	if !ok || commit == "" || tree == "" || strings.ContainsAny(commit, "\x00\r\n") || strings.ContainsAny(tree, "\x00\r\n") {
		return "", "", errors.New("git log returned malformed HEAD commit/tree metadata")
	}
	return commit, tree, nil
}

func FirstParent(ctx context.Context, repo, rev string) (string, error) {
	// --verify --end-of-options: rev is a caller-supplied revision label
	// (e.g. the `entire commit <rev>` CLI argument); guard it the same way
	// RevParse does.
	out, err := run(ctx, repo, "git", "rev-parse", "--verify", "--end-of-options", rev+"^")
	if err != nil {
		return "", fmt.Errorf("resolve first parent for %s: %w", rev, err)
	}
	return strings.TrimSpace(out), nil
}

// MergeBases lists every best common ancestor of two commits, as `git merge-base --all` orders
// them. Two histories with no common ancestor answer (nil, nil): merge-base exits 1 with no
// output for that, and it is an answer rather than a failure. Callers pass resolved commit IDs;
// --end-of-options still keeps a caller-supplied label from being read as an option.
func MergeBases(ctx context.Context, repo, a, b string) ([]string, error) {
	stdout, ok, err := runMergeBase(ctx, repo, "--all", "--end-of-options", a, b)
	if err != nil || !ok {
		return nil, err
	}
	return strings.Fields(stdout), nil
}

// runMergeBase runs `git merge-base args...`. A silent exit 1 is merge-base's "no" (no common
// ancestor, not an ancestor) and returns ok=false with no error; any other failure is an error.
func runMergeBase(ctx context.Context, repo string, args ...string) (stdout string, ok bool, err error) {
	args = append([]string{"merge-base"}, args...)
	stdout, stderr, err := runWithStderr(ctx, repo, "git", args...)
	if err != nil {
		var exitError *exec.ExitError
		if ctx.Err() == nil && errors.As(err, &exitError) && exitError.ExitCode() == 1 && stdout == "" && stderr == "" {
			return "", false, nil
		}
		msg := strings.TrimSpace(stderr)
		if msg == "" {
			msg = err.Error()
		}
		return "", false, fmt.Errorf("git %s: %s", strings.Join(args, " "), msg)
	}
	return stdout, true, nil
}

// OnFirstParentChain reports whether commit is on tip's first-parent history: tip itself, its
// first parent, that commit's first parent, and so on. A commit that reached tip only through
// a merge's other parent is not. The walk stops at history commit's own parents already
// reach, so it lists at most the first-parent commits between tip and commit's branch point.
// commit must have a parent: for a root commit the walk would cover tip's whole history.
func OnFirstParentChain(ctx context.Context, repo, tip, commit string) (bool, error) {
	// ^<commit>^@ excludes everything commit's parents reach; commit itself stays listable.
	out, err := run(ctx, repo, "git", "rev-list", "--first-parent", "--end-of-options", tip, "^"+commit+"^@")
	if err != nil {
		return false, err
	}
	for _, line := range strings.Fields(out) {
		if line == commit {
			return true, nil
		}
	}
	return false, nil
}

// BringingMerge returns the commit on tip's first-parent history that first contains commit:
// for a commit that reached tip through a merge's other parent, directly or through further
// merges, the merge on tip's first-parent history that brought it in. It is "" when no
// first-parent commit contains commit. commit must have a parent (see OnFirstParentChain).
//
// Containment is decided over the whole commit graph, not along first parents only: a branch
// merged into another branch that was then merged into tip is reached through two merges. The
// walk lists the first-parent commits between tip and commit's branch point; containment is
// monotone along them, so a binary search asks `merge-base --is-ancestor` only log2 times.
func BringingMerge(ctx context.Context, repo, tip, commit string) (string, error) {
	out, err := run(ctx, repo, "git", "rev-list", "--first-parent", "--end-of-options", tip, "^"+commit+"^@")
	if err != nil {
		return "", err
	}
	chain := strings.Fields(out) // newest first
	// Find the oldest chain entry that contains commit: entries [0, found] contain it.
	found := -1
	low, high := 0, len(chain)-1
	for low <= high {
		mid := (low + high) / 2
		contains, err := IsAncestor(ctx, repo, commit, chain[mid])
		if err != nil {
			return "", err
		}
		if contains {
			found, low = mid, mid+1
		} else {
			high = mid - 1
		}
	}
	if found < 0 {
		return "", nil
	}
	return chain[found], nil
}

// IsAncestor reports whether ancestor is reachable from descendant (or is it).
func IsAncestor(ctx context.Context, repo, ancestor, descendant string) (bool, error) {
	_, ok, err := runMergeBase(ctx, repo, "--is-ancestor", "--end-of-options", ancestor, descendant)
	return ok, err
}

// IsShallow reports whether repo is a shallow clone, whose history stops at grafted
// boundary commits.
func IsShallow(ctx context.Context, repo string) (bool, error) {
	out, err := run(ctx, repo, "git", "rev-parse", "--is-shallow-repository")
	if err != nil {
		return false, err
	}
	return strings.TrimSpace(out) == "true", nil
}

func FindCommitWithCheckpoint(ctx context.Context, repo, checkpointID string) (string, error) {
	// --all includes detached HEADs from every linked worktree because a
	// checkpoint commit can be reachable only from one of them. --ignore-missing
	// keeps an unrelated invalid worktree HEAD from breaking the whole lookup.
	// i18n.logOutputEncoding is pinned for the same reason as HeadCommitAndTree:
	// a UTF-16 setting would re-encode the hex id.
	out, err := run(ctx, repo, "git", "-c", "i18n.logOutputEncoding=UTF-8", "log", "--ignore-missing", "--all", "--format=%H", "-n", "1", "--grep=Entire-Checkpoint: "+checkpointID)
	if err != nil {
		return "", err
	}
	commit := strings.TrimSpace(out)
	if commit == "" {
		return "", fmt.Errorf("checkpoint %s has no associated commit in this repository", checkpointID)
	}
	return commit, nil
}

// validateTreeish rejects a revision that cannot be passed to git as one.
//
// It refuses an empty string and an embedded NUL, and deliberately does NOT
// refuse a leading '-'. A dash-prefixed ref is valid and resolvable -- `git
// update-ref refs/heads/-evil` then `ls-tree --end-of-options -evil` lists that
// tree -- so rejecting the shape would trade real refs for a risk
// --end-of-options already removes. That is the trade this repository has made
// wrongly before.
func validateTreeish(rev string) error {
	if rev == "" {
		return errors.New("treeish is empty")
	}
	if strings.ContainsRune(rev, 0) {
		return fmt.Errorf("invalid treeish %q: contains a NUL byte", rev)
	}
	return nil
}

// IndexNonRegularPaths returns the worktree paths whose INDEX mode is not a
// regular file, keyed by slash-separated repo-relative path. Values are stage-0
// object IDs, or empty for unmerged entries.
//
// lstat is not sufficient to answer this. With core.symlinks=false -- the
// default wherever the filesystem cannot make symlinks, which is common on
// Windows -- Git materializes a tracked mode-120000 entry as an ordinary file
// whose contents are the link target. lstat then reports a regular file, and a
// worktree listing that trusts it admits a symlink as source while the
// committed listing excludes it by mode, so one repository yields two different
// graphs on the same commit.
//
// Untracked paths have no index entry and are absent from the result, so a
// caller still judges those by lstat alone.
func IndexNonRegularPaths(ctx context.Context, repo string) (map[string]string, error) {
	return VisitIndexModes(ctx, repo, nil)
}

// VisitIndexModes returns the same non-regular entries as IndexNonRegularPaths.
// When visit is supplied, it also reports each tracked path and whether it
// is a stage-zero gitlink. Discard all results on a listing error.
func VisitIndexModes(ctx context.Context, repo string, visit func(path string, gitlink bool)) (map[string]string, error) {
	// Streamed through the same fixed count and byte bounds every other listing
	// uses. Reading the index with run() buffered all of stdout and then
	// strings.Split copied it again, so a repository near the 256 MiB raw-output
	// limit the sibling listings enforce needed several more full-size copies
	// here -- and could exhaust memory before any output was consumed -- while
	// bypassing the bound that exists to stop exactly that.
	paths := map[string]string{}
	cmd, cmdStop := newCmd(ctx, repo, "git", "ls-files", "-s", "-z")
	defer cmdStop()
	err := visitBoundedWorktreePathOutput(cmd,
		func(entry string) bool {
			if entry == "" {
				return true
			}
			// "<mode> SP <object> SP <stage> TAB <path>"
			meta, path, found := strings.Cut(entry, "\t")
			if !found || path == "" {
				return true
			}
			mode, objectStage, found := strings.Cut(meta, " ")
			if !found {
				return true
			}
			objectID, stage, valid := strings.Cut(objectStage, " ")
			if !valid {
				return true
			}
			if visit != nil {
				visit(path, mode == "160000" && stage == "0")
			}
			if isRegularTreeMode(mode) {
				return true
			}
			// Unmerged entries have no stage-0 object to compare.
			if stage != "0" {
				objectID = ""
			}
			paths[path] = objectID
			return true
		})
	if err != nil {
		return nil, err
	}
	return paths, nil
}

// maxSymlinkTargetBytes bounds what may be read as a symlink target. A target is a
// PATH, and every platform this runs on caps a path far below this; the bound exists
// because a mode-120000 index entry is not required by Git to hold one.
const maxSymlinkTargetBytes = 4096

// IndexReplacedNonRegularPaths returns the paths whose index entry is NOT a
// regular file but whose worktree file no longer holds what that entry says,
// keyed by slash-separated repo-relative path.
//
// It separates two states the index reports identically. With
// core.symlinks=false Git writes a mode-120000 entry to disk as an ordinary file
// containing the LINK TARGET, and that file is not an edit -- it is the symlink,
// spelled the only way the filesystem allows. A user who deletes the link and
// writes a real file in its place produces the same index mode and the same
// lstat verdict, but different bytes.
//
// Content is what separates them, not modification status: Git reports the
// materialized file as a typechange whenever core.symlinks is not persisted in
// the repository's own config, so diff-files calls both cases modified and
// cannot tell them apart.
//
// Only paths given in nonRegular are examined, so the cost is bounded by the
// number of tracked symlinks and gitlinks rather than by the size of the tree.
func IndexReplacedNonRegularPaths(ctx context.Context, repo string, nonRegular map[string]string) (map[string]struct{}, error) {
	replaced := map[string]struct{}{}
	var reader *BatchFileReader
	defer func() {
		if reader != nil {
			_ = reader.Close()
		}
	}()
	paths := make([]string, 0, len(nonRegular))
	for path := range nonRegular {
		paths = append(paths, path)
	}
	sort.Strings(paths)
	for _, path := range paths {
		full := filepath.Join(repo, filepath.FromSlash(path))
		info, err := os.Lstat(full)
		if errors.Is(err, os.ErrNotExist) || errors.Is(err, syscall.ENOTDIR) {
			continue
		}
		if err != nil {
			return nil, fmt.Errorf("inspect index path %q: %w", path, err)
		}
		if !info.Mode().IsRegular() {
			continue
		}
		objectID := nonRegular[path]
		if objectID == "" || info.Size() > maxSymlinkTargetBytes {
			replaced[path] = struct{}{}
			continue
		}
		if reader == nil {
			reader, err = NewBatchFileReader(ctx, repo, "HEAD")
			if err != nil {
				return nil, err
			}
		}
		// Read immutable OIDs from the bounded index listing. Path bytes never
		// enter the line protocol, including newline and stage-like names. Consume
		// and compare one bounded blob at a time instead of retaining every target.
		indexed, comparable, err := reader.readIndexTarget(objectID)
		if err != nil {
			return nil, fmt.Errorf("read index path %q: %w", path, err)
		}
		if !comparable || info.Size() != int64(len(indexed)) {
			replaced[path] = struct{}{}
			continue
		}
		// The extra byte detects growth after Lstat even when the prefix matches.
		current, err := readFileAtMost(full, len(indexed)+1)
		if err != nil {
			return nil, fmt.Errorf("read worktree index replacement %q: %w", path, err)
		}
		if string(current) != indexed {
			replaced[path] = struct{}{}
		}
	}
	if reader != nil {
		if err := reader.Close(); err != nil {
			return nil, err
		}
	}
	return replaced, nil
}

func (r *BatchFileReader) readIndexTarget(objectID string) (string, bool, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	id, kind, size, found, err := r.objectInfoLocked(objectID)
	if err != nil {
		return "", false, err
	}
	if !found {
		return "", false, fmt.Errorf("index object %s is missing", objectID)
	}
	if kind != "blob" || size > maxSymlinkTargetBytes {
		return "", false, nil
	}
	return r.readObjectContentsLocked(id, kind, size, objectID)
}

// readFileAtMost reads at most limit bytes, so a file that grew between the size
// check and the read cannot widen the allocation.
func readFileAtMost(name string, limit int) ([]byte, error) {
	file, err := os.Open(name)
	if err != nil {
		return nil, err
	}
	defer file.Close()
	buffer := make([]byte, limit)
	read, err := io.ReadFull(file, buffer)
	if err != nil && !errors.Is(err, io.ErrUnexpectedEOF) && !errors.Is(err, io.EOF) {
		return nil, err
	}
	return buffer[:read], nil
}

// ListRegularFiles lists the REGULAR files in a committed tree, excluding
// symlinks and gitlinks.
//
// ListFiles cannot answer this, and not because it forgot a filter: it passes
// --name-only, and a symlink is a blob, so no object-type test separates the
// two. Only the mode does. A tracked symlink listed as a source file has its
// TARGET PATH read as the blob's content and handed to a parser, so
// `ln -s real.go link.go` makes a committed snapshot carry a file record whose
// bytes are the string "real.go".
//
// The working-tree listing already refuses non-regular entries (see openSource's
// worktree branch, which tests fs.ModeSymlink and IsRegular). This is the
// committed-tree counterpart, so one repository stops giving two different
// answers depending on --worktree.
//
// ListFiles is deliberately left alone: its other caller enumerates paths for
// git log co-change, where a symlink costs nothing.
func ListRegularFiles(ctx context.Context, repo, rev string) ([]string, error) {
	files, _, err := ListTreeFiles(ctx, repo, rev, nil)
	return files, err
}

// TreeLink is a committed tree entry that is neither a regular file nor a
// directory: a symlink (mode 120000), whose blob holds the link target, or a
// gitlink (mode 160000), the commit a submodule is pinned to.
type TreeLink struct {
	Path   string
	Object string
	// Submodule is true for a gitlink and false for a symlink.
	Submodule bool
}

// ListTreeFiles lists the regular files of rev, as ListRegularFiles does, and
// separately the symlinks and submodules it leaves out, so a caller can report
// or resolve them instead of dropping them without a trace. If empty is
// non-nil it also records regular files known to be empty from the listing.
func ListTreeFiles(ctx context.Context, repo, rev string, empty map[string]bool) ([]string, []TreeLink, error) {
	if err := validateTreeish(rev); err != nil {
		return nil, nil, err
	}
	// --end-of-options so the revision can only be read as a revision. Git
	// parses options anywhere ahead of it otherwise, and an option-shaped token
	// such as "--help" would be obeyed rather than resolved -- yielding an empty
	// listing at exit 0, which reads downstream as "this tree has no files".
	out, err := run(ctx, repo, "git", "ls-tree", "-r", "-z", "--end-of-options", rev)
	if err != nil {
		return nil, nil, err
	}
	var files []string
	var links []TreeLink
	for _, entry := range strings.Split(out, "\x00") {
		if entry == "" {
			continue
		}
		// "<mode> SP <type> SP <object> TAB <path>". -z means the path is raw,
		// never quoted, and a TAB cannot appear in the fields before it.
		meta, path, found := strings.Cut(entry, "\t")
		if !found || path == "" {
			continue
		}
		mode, rest, found := strings.Cut(meta, " ")
		if !found {
			continue
		}
		if !isRegularTreeMode(mode) {
			if mode == "120000" || mode == "160000" {
				_, object, _ := strings.Cut(rest, " ")
				links = append(links, TreeLink{Path: path, Object: object, Submodule: mode == "160000"})
			}
			continue
		}
		files = append(files, path)
		if empty != nil {
			// The SHA-1 and SHA-256 IDs of Git's "blob 0\x00". Asking
			// ls-tree for sizes would require consulting each object.
			_, object, _ := strings.Cut(rest, " ")
			switch object {
			case "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
				"473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813":
				empty[path] = true
			}
		}
	}
	return files, links, nil
}

// isRegularTreeMode reports whether a `git ls-tree` mode is a regular file:
// 100644 or 100755. It excludes 120000 (symlink), 160000 (gitlink/submodule)
// and 040000 (tree), testing the file-type bits rather than listing the two
// permission spellings, so an unexpected mode is refused rather than admitted.
func isRegularTreeMode(mode string) bool {
	parsed, err := strconv.ParseUint(mode, 8, 32)
	if err != nil {
		return false
	}
	const (
		typeMask = 0o170000
		regular  = 0o100000
	)
	return parsed&typeMask == regular
}

func ListFiles(ctx context.Context, repo, rev string) ([]string, error) {
	if err := validateTreeish(rev); err != nil {
		return nil, err
	}
	out, err := run(ctx, repo, "git", "ls-tree", "-r", "-z", "--name-only", "--end-of-options", rev)
	if err != nil {
		return nil, err
	}
	var files []string
	for _, path := range strings.Split(out, "\x00") {
		if path != "" {
			files = append(files, path)
		}
	}
	return files, nil
}

// ListIndexFiles lists the tracked files of the working tree's git index
// (`git ls-files -z`), relative to repo. It runs one git subprocess for the
// whole listing; callers use it to decide tracked-ness without per-path git
// calls. A non-git directory returns an error.
func ListIndexFiles(ctx context.Context, repo string) ([]string, error) {
	cmd, cmdStop := newCmd(ctx, repo, "git", "ls-files", "-z")
	defer cmdStop()
	return listBoundedWorktreePaths(cmd)
}

// IndexMatchesPathspec reports whether pathspec matches at least one file in the
// working tree's git index. It accepts Git's full pathspec syntax (wildcards and
// magic such as :(glob)), which an existence check on the literal string cannot.
func IndexMatchesPathspec(ctx context.Context, repo, pathspec string) (bool, error) {
	out, err := run(ctx, repo, "git", "ls-files", "-z", "--", pathspec)
	if err != nil {
		return false, err
	}
	return out != "", nil
}

// ListWorktreeFiles lists the working tree the way Git itself sees it: tracked
// files plus untracked files that no exclude rule covers
// (`git ls-files --cached --others --exclude-standard`). Delegating the exclude
// decision to Git is the point — it applies nested .gitignore files,
// .git/info/exclude, and per-worktree excludes, none of which a hand-rolled
// reader of the repository-root .gitignore can see. Configuration-derived
// core.excludesFile is deliberately disabled because it can name an arbitrary
// off-volume or network path. Paths are relative to repo and returned in Git's
// order with duplicates removed; a non-git directory returns an error so callers
// can fall back to a filesystem walk.
func ListWorktreeFiles(ctx context.Context, repo string) ([]string, error) {
	args, err := scopedWorktreeArgs(ctx, repo, "ls-files", "-z", "--cached", "--others", "--exclude-standard")
	if err != nil {
		return nil, err
	}
	cmd, cmdStop := newCmd(ctx, repo, "git", args...)
	defer cmdStop()
	return listBoundedWorktreePaths(cmd)
}

// ChangedFromTree returns which of paths differ between tree and the working
// tree, as Git sees them: `git diff --name-only <tree> -- <paths>`. Git applies
// its own symlink rules, including core.symlinks=false checkouts, so a caller
// need not reimplement them. It takes no optional locks.
func ChangedFromTree(ctx context.Context, repo, tree string, paths []string) ([]string, error) {
	if err := validateTreeish(tree); err != nil {
		return nil, err
	}
	var changed []string
	for start := 0; start < len(paths); {
		args := []string{"--no-optional-locks", "diff", "--name-only", "-z", "--no-ext-diff", "--no-textconv", "--no-renames", tree, "--"}
		size := 0
		end := start
		for end < len(paths) && (end == start || size+len(paths[end]) < 64*1024) {
			args = append(args, ":(literal)"+paths[end])
			size += len(paths[end]) + len(":(literal)") + 1
			end++
		}
		out, err := run(ctx, repo, "git", args...)
		if err != nil {
			return nil, err
		}
		for _, path := range strings.Split(out, "\x00") {
			if path != "" {
				changed = append(changed, path)
			}
		}
		start = end
	}
	return changed, nil
}

// IndexFlaggedPaths returns which of paths carry an index bit that makes Git
// skip comparing them with the working tree: assume-unchanged (a lowercase
// `git ls-files -v` tag) or skip-worktree (S). A comparison through Git is
// not evidence for such a path.
func IndexFlaggedPaths(ctx context.Context, repo string, paths []string) ([]string, error) {
	var flagged []string
	for start := 0; start < len(paths); {
		args := []string{"--no-optional-locks", "ls-files", "-v", "-z", "--"}
		size := 0
		end := start
		for end < len(paths) && (end == start || size+len(paths[end]) < 64*1024) {
			args = append(args, ":(literal)"+paths[end])
			size += len(paths[end]) + len(":(literal)") + 1
			end++
		}
		out, err := run(ctx, repo, "git", args...)
		if err != nil {
			return nil, err
		}
		for _, entry := range strings.Split(out, "\x00") {
			tag, path, ok := strings.Cut(entry, " ")
			if !ok || len(tag) != 1 {
				continue
			}
			if c := tag[0]; c == 'S' || (c >= 'a' && c <= 'z') {
				flagged = append(flagged, path)
			}
		}
		start = end
	}
	return flagged, nil
}

// ListUntrackedNestedRepositories lists the untracked, not-ignored directories
// of the working tree that hold their own Git repository (a `.git` directory
// or file), such as a clone made inside the checkout. Git never descends into
// them, so their files are in no listing; this names them so they can be
// reported. Paths are relative to repo, without a trailing slash.
func ListUntrackedNestedRepositories(ctx context.Context, repo string) ([]string, error) {
	args, err := scopedWorktreeArgs(ctx, repo, "ls-files", "-z", "--others", "--directory", "--no-empty-directory", "--exclude-standard")
	if err != nil {
		return nil, err
	}
	cmd, cmdStop := newCmd(ctx, repo, "git", args...)
	defer cmdStop()
	entries, err := listBoundedWorktreePaths(cmd)
	if err != nil {
		return nil, err
	}
	var nested []string
	budget := maxNestedRepositoryWalkEntries
	for _, entry := range entries {
		dir, ok := strings.CutSuffix(entry, "/")
		if !ok || dir == "" {
			continue
		}
		// --directory collapses a wholly untracked directory, so a clone
		// below one (scratch/clone) is found by walking down from it.
		nested = appendNestedRepositories(nested, repo, dir, &budget)
	}
	return nested, nil
}

// maxNestedRepositoryWalkEntries bounds the directories visited below
// collapsed untracked directories while looking for nested repositories.
const maxNestedRepositoryWalkEntries = 20000

func appendNestedRepositories(nested []string, repo, dir string, budget *int) []string {
	if *budget <= 0 {
		return nested
	}
	*budget--
	abs := filepath.Join(repo, filepath.FromSlash(dir))
	if _, err := os.Lstat(filepath.Join(abs, ".git")); err == nil {
		return append(nested, dir)
	}
	children, err := os.ReadDir(abs)
	if err != nil {
		return nested
	}
	for _, child := range children {
		// Type() is from the directory entry, so a symlinked directory is
		// not followed.
		if child.Type()&fs.ModeType == fs.ModeDir {
			nested = appendNestedRepositories(nested, repo, dir+"/"+child.Name(), budget)
		}
	}
	return nested
}

// ListIgnoredWorktreeFiles lists the untracked working-tree files Git's exclude
// rules *do* cover (`git ls-files --others --ignored --exclude-standard`). It
// exists for one caller: an explicit include-file whose negations re-include
// paths the project gitignores. Nothing else should enumerate ignored content —
// that is the tree whose size is the reason the exclude rules exist.
func ListIgnoredWorktreeFiles(ctx context.Context, repo string) ([]string, error) {
	args, err := scopedWorktreeArgs(ctx, repo, "ls-files", "-z", "--others", "--ignored", "--exclude-standard")
	if err != nil {
		return nil, err
	}
	cmd, cmdStop := newCmd(ctx, repo, "git", args...)
	defer cmdStop()
	return listBoundedWorktreePaths(cmd)
}

const (
	maxWorktreeListingFields = 1_000_000
	maxWorktreeListingBytes  = 256 << 20
)

// ErrWorktreeListingTruncated reports that a provider/index path listing
// exceeded its fixed discovery bound. Callers must not reinterpret this as an
// ordinary Git failure and retry through another unbounded listing path.
var ErrWorktreeListingTruncated = errors.New("Git worktree listing exceeded a raw-output bound")

type worktreeListingBudget struct {
	fields int
	bytes  int
}

func (b *worktreeListingBudget) admit(path string) bool {
	if b.fields >= maxWorktreeListingFields {
		return false
	}
	recordBytes := len(path) + 1
	if recordBytes > maxWorktreeListingBytes-b.bytes {
		return false
	}
	b.fields++
	b.bytes += recordBytes
	return true
}

func listBoundedWorktreePaths(cmd *exec.Cmd) ([]string, error) {
	paths := make([]string, 0)
	seen := make(map[string]struct{})
	err := visitBoundedWorktreePathOutput(cmd, func(path string) bool {
		if path == "" {
			return true
		}
		if _, duplicate := seen[path]; duplicate {
			return true
		}
		seen[path] = struct{}{}
		paths = append(paths, path)
		return true
	})
	if err != nil {
		return nil, err
	}
	return paths, nil
}

// visitBoundedWorktreePathOutput applies the fixed raw count and byte budget
// before the caller sees each record. In particular, a visitor that discards
// ignored or otherwise ineligible records cannot accidentally turn a bounded
// retained set into an unbounded Git stdout stream.
func visitBoundedWorktreePathOutput(cmd *exec.Cmd, visit func(string) bool) error {
	var budget worktreeListingBudget
	return visitBoundedWorktreePathOutputWithBudget(cmd, &budget, visit)
}

func visitBoundedWorktreePathOutputWithBudget(cmd *exec.Cmd, budget *worktreeListingBudget, visit func(string) bool) error {
	truncated := false
	err := visitBoundedNULPaths(cmd, func(path string) bool {
		if !budget.admit(path) {
			truncated = true
			return false
		}
		return visit(path)
	})
	if err != nil {
		return err
	}
	if truncated {
		return ErrWorktreeListingTruncated
	}
	return nil
}

// keepDirectoryEntry keeps only trailing-slash, not-yet-seen fields from a
// streamed `git ls-files --directory` response.
func keepDirectoryEntry(field string, seen map[string]struct{}) bool {
	if field == "" || !strings.HasSuffix(field, "/") {
		return false
	}
	if _, exists := seen[field]; exists {
		return false
	}
	seen[field] = struct{}{}
	return true
}

// maxIgnoredDirectoryFields and maxIgnoredDirectoryBytes bound the total
// NUL-delimited records VisitWorktreeDirectoryEntries will read from Git
// before giving up on the listing, independent of how many of those records
// turn out to be directory entries kept by keepDirectoryEntry. The byte bound
// includes each record's NUL delimiter, so even a stream of maximum-size path
// records has a fixed aggregate I/O ceiling.
//
// `--directory` only collapses a directory when git's own listing classifies
// its ENTIRE content the same way (see keepDirectoryEntry). A directory
// ignored only by a file-pattern rule (`*.o`, `node_modules/*.log`)
// alongside other content is never collapsed, so git instead prints one
// field per matched FILE — potentially millions, entirely controlled by the
// scanned repository's own committed `.gitignore` — while the number of
// fields this loop actually KEEPS can stay at zero. Filtering as each field
// arrives (rather than buffering the whole listing) already bounds this
// call's cost to the number of directories in the ordinary case, but a
// scanned repository that arranges for zero collapsible directories among
// millions of pattern-ignored files still makes this loop read and discard
// every one of them before the caller's OWN directory budget
// (defaultSweepDirectoryBudget) ever gets a chance to apply — unbounded CPU
// and pipe I/O on every worktree query, ahead of the budget that exists
// specifically to prevent that.
//
// 2,000,000 fields and 64 MiB comfortably clear both the exact field-bound
// fixture and TestStreamNULDirectoryEntriesHandlesLargeMixedOutput's roughly
// 13 MiB, 1,000,003-field fixture (an ordinary large listing must not be
// truncated) while still turning "unbounded" into "bounded" for the
// adversarial case.
// Exceeding either limit kills the subprocess and reports the listing
// incomplete via errIgnoredListingTruncated, which the caller (gitSweepRoots)
// already treats exactly like a failed listing — falling back to the sweep's
// own budgeted, already-observed-directory derivation instead of trusting a
// partial one as if it were complete.
const (
	maxIgnoredDirectoryFields = 2_000_000
	maxIgnoredDirectoryBytes  = 64 << 20
)

// errIgnoredListingTruncated reports that the streamed directory listing stopped
// before EOF because a raw field-count or aggregate-byte bound was reached.
// It is a deliberate, fail-closed refusal to keep reading, not a process
// failure — callers should treat it exactly like any other error from this
// listing (gitSweepRoots already does, via a plain non-nil check).
var errIgnoredListingTruncated = errors.New("ignored-directory listing exceeded a raw-output bound")

type ignoredDirectoryListingBudget struct {
	fields int
	bytes  int
}

func (b *ignoredDirectoryListingBudget) admit(field string) bool {
	if b.fields >= maxIgnoredDirectoryFields {
		return false
	}
	recordBytes := len(field) + 1 // Include the NUL delimiter read from Git.
	if recordBytes > maxIgnoredDirectoryBytes-b.bytes {
		return false
	}
	b.fields++
	b.bytes += recordBytes
	return true
}

// GrepIndexMatches returns a bounded sample of matched terms per tracked
// worktree file. Fixed strings and NUL-delimited paths keep query terms and
// unusual paths from changing grep semantics.
func GrepIndexMatches(ctx context.Context, repo string, patterns []string, maxPerFile int) ([]GrepMatch, error) {
	return grepFixedStringMatches(ctx, repo, "", patterns, maxPerFile)
}

// GrepIndexPatternLines streams whole matching lines for caller-built,
// case-sensitive POSIX expressions, returning only the first match per file.
// Callers needing separate term evidence must scan each term independently.
func GrepIndexPatternLines(ctx context.Context, repo string, patterns []string, visit func(GrepMatch) error) error {
	return grepPatternLines(ctx, repo, "", patterns, 1, visit)
}

// GrepIndexPatternSample retains the legacy bounded sample for ordinary terms.
func GrepIndexPatternSample(ctx context.Context, repo string, patterns []string, visit func(GrepMatch) error) error {
	return grepPatternLines(ctx, repo, "", patterns, 32, visit)
}

func grepPatternLines(ctx context.Context, repo, treeish string, patterns []string, maxPerFile int, visit func(GrepMatch) error) error {
	return runGrepPatterns(ctx, repo, treeish, patterns, []string{"-m", strconv.Itoa(maxPerFile)}, nil, func(reader *bufio.Reader) error {
		return readGrepPatternLines(reader, func(match GrepMatch) error {
			if treeish != "" {
				prefix := treeish + ":"
				if !strings.HasPrefix(match.Path, prefix) {
					return fmt.Errorf("git grep missing treeish prefix")
				}
				match.Path = strings.TrimPrefix(match.Path, prefix)
			}
			return visit(match)
		})
	})
}

// runGrepPatterns runs one `git grep -E` for caller-built POSIX expressions,
// sent on stdin as grepPatternLinesInput renders them, and hands Git's stdout to
// read. modeArgs pick the output shape (`-m N` or `-l`); pathspecs follow `--`.
// A read error kills Git; exit status 1 with no stderr is "no match".
func runGrepPatterns(ctx context.Context, repo, treeish string, patterns, modeArgs, pathspecs []string, read func(*bufio.Reader) error) error {
	if len(patterns) == 0 {
		return nil
	}
	args := []string{"grep", "--no-recurse-submodules", "--no-line-number", "--no-column", "--no-color", "--no-full-name", "-z", "-I", "-E"}
	args = append(args, modeArgs...)
	args = append(args, "-f", "-")
	if treeish != "" {
		args = append(args, treeish)
	}
	args = append(args, "--")
	args = append(args, pathspecs...)
	cmd, cmdStop := newGitCmdWithCallerLocale(ctx, repo, args...)
	defer cmdStop()
	// Pattern data can exceed Windows command-line limits; send it on stdin.
	cmd.Stdin = strings.NewReader(grepPatternLinesInput(patterns))
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return err
	}
	commandlimit.CloseOnCancel(cmd, stdout)
	if err = cmd.Start(); err != nil {
		return err
	}
	readErr := read(bufio.NewReader(stdout))
	if readErr != nil {
		_ = cmd.Process.Kill()
	}
	waitErr := cmd.Wait()
	if readErr != nil {
		return readErr
	}
	if waitErr != nil {
		var exitError *exec.ExitError
		if errors.As(waitErr, &exitError) && exitError.ExitCode() == 1 && stderr.Len() == 0 {
			return nil
		}
		return fmt.Errorf("git grep pattern lines: %w: %s", waitErr, strings.TrimSpace(stderr.String()))
	}
	if stderr.Len() > 0 {
		return fmt.Errorf("git grep pattern lines: %s", strings.TrimSpace(stderr.String()))
	}
	return nil
}

// grepPatternLinesInput renders the `-f -` stdin for grepPatternLines.
//
// Git's multi-pattern line matcher is pathologically slow on large text
// blobs: it evaluates every pattern per line instead of scanning the buffer
// once, and in our measurements it does not stop early at `-m`. On a 17 MB
// JSON blob, three case-folded literals took 19.4s as three patterns and 0.3s
// as one alternation; twelve took >280s. A single ERE alternation selects
// exactly the same lines (a line matches iff some branch matches), so the
// patterns are sent as one line `(p1)|(p2)|...`. That is only sound when each
// pattern is a self-contained expression: a back-reference would be
// renumbered by the added groups, and unbalanced parentheses could pair up
// across branches. Such inputs keep the legacy one-pattern-per-line form.
//
// The split, CR strip and empty-line skip mirror how Git reads `-f` itself.
func grepPatternLinesInput(patterns []string) string {
	legacy := strings.Join(patterns, "\n") + "\n"
	var branches []string
	seen := map[string]bool{}
	for _, pattern := range patterns {
		for _, line := range strings.Split(pattern, "\n") {
			line = strings.TrimSuffix(line, "\r")
			if line == "" || seen[line] {
				continue
			}
			if !ereSelfContained(line) {
				return legacy
			}
			seen[line] = true
			branches = append(branches, "("+line+")")
		}
	}
	if len(branches) == 0 {
		return legacy
	}
	return strings.Join(branches, "|") + "\n"
}

// ereSelfContained reports whether an ERE can be wrapped in a group and
// alternated with others without changing what it matches: parentheses
// balance outside bracket expressions, every bracket expression and escape is
// terminated, and there is no back-reference.
func ereSelfContained(pattern string) bool {
	depth := 0
	for i := 0; i < len(pattern); i++ {
		switch pattern[i] {
		case '\\':
			i++
			if i >= len(pattern) || (pattern[i] >= '1' && pattern[i] <= '9') {
				return false
			}
		case '(':
			depth++
		case ')':
			depth--
			if depth < 0 {
				return false
			}
		case '[':
			end := ereBracketEnd(pattern, i)
			if end < 0 {
				return false
			}
			i = end
		}
	}
	return depth == 0
}

// ereBracketEnd returns the index of the ']' closing the bracket expression
// that opens at start, or -1 when it is unterminated.
func ereBracketEnd(pattern string, start int) int {
	i := start + 1
	if i < len(pattern) && pattern[i] == '^' {
		i++
	}
	if i < len(pattern) && pattern[i] == ']' {
		i++ // A leading ']' is a literal member.
	}
	for i < len(pattern) {
		switch {
		case pattern[i] == ']':
			return i
		case pattern[i] == '[' && i+1 < len(pattern) && strings.IndexByte(":=.", pattern[i+1]) >= 0:
			closer := string([]byte{pattern[i+1], ']'})
			end := strings.Index(pattern[i+2:], closer)
			if end < 0 {
				return -1
			}
			i += 2 + end + 2
		default:
			i++
		}
	}
	return -1
}

func readGrepPatternLines(reader *bufio.Reader, visit func(GrepMatch) error) error {
	for {
		path, err := reader.ReadString(0)
		if err == io.EOF && path == "" {
			return nil
		}
		if err != nil {
			return fmt.Errorf("git grep path metadata: %w", err)
		}
		line, err := reader.ReadString('\n')
		if err != nil && err != io.EOF {
			return err
		}
		if visitErr := visit(GrepMatch{Path: strings.TrimSuffix(path, "\x00"), Text: strings.TrimSuffix(line, "\n")}); visitErr != nil {
			return visitErr
		}
		if err == io.EOF {
			return nil
		}
	}
}

// GrepTreeMatches returns a bounded sample of matched fixed strings per file
// from an immutable Git tree. The returned paths are relative to repo and do
// not include Git's "<treeish>:" display prefix. Query strings are always
// passed as fixed-string patterns and paths are NUL-delimited, so neither can
// change grep or path parsing semantics.
func GrepTreeMatches(ctx context.Context, repo, treeish string, patterns []string, maxPerFile int) ([]GrepMatch, error) {
	if treeish == "" {
		return nil, errors.New("git grep treeish cannot be empty")
	}
	if strings.HasPrefix(treeish, "-") || strings.ContainsRune(treeish, '\x00') {
		return nil, fmt.Errorf("invalid git grep treeish %q", treeish)
	}
	return grepFixedStringMatches(ctx, repo, treeish, patterns, maxPerFile)
}

// GrepTreePaths returns every file in an immutable Git tree that contains at
// least one of the fixed-string patterns. Git emits each path once in
// NUL-delimited form, avoiding both matched-text fanout and ambiguity from
// unusual path bytes.
//
// It passes -I, so a blob Git itself classifies as binary (a NUL byte early
// in the content, or a `.gitattributes` binary/-diff marking) is silently
// excluded from the result even if it contains a matching pattern. That
// makes this preselection a strict superset of a text-only match, but NOT of
// every possible match in the tree -- callers that need every matching file
// regardless of Git's binary heuristic must use GrepTreePathsIncludingBinary.
func GrepTreePaths(ctx context.Context, repo, treeish string, patterns []string) ([]string, error) {
	if treeish == "" {
		return nil, errors.New("git grep treeish cannot be empty")
	}
	return grepTreePaths(ctx, repo, treeish, patterns, true, false)
}

// GrepTreePathsIncludingBinary behaves exactly like GrepTreePaths except it
// omits -I, so a file Git classifies as binary (an early NUL byte, or a
// `.gitattributes` binary/-diff marking) is still searched and can appear in
// the result. Use this when a caller's correctness requires a genuine strict
// superset of every file that contains a matching pattern, regardless of
// Git's binary heuristic -- e.g. a prefilter ahead of a parser that reads
// raw file content directly and does not care whether Git thinks the file is
// binary.
func GrepTreePathsIncludingBinary(ctx context.Context, repo, treeish string, patterns []string) ([]string, error) {
	if treeish == "" {
		return nil, errors.New("git grep treeish cannot be empty")
	}
	return grepTreePaths(ctx, repo, treeish, patterns, false, false)
}

// GrepTreePathsCaseSensitiveIncludingBinary behaves like
// GrepTreePathsIncludingBinary but matches case-sensitively. It exists for
// identifier prefilters: a case-sensitive substring match is still a strict
// superset of a case-sensitive whole-identifier check, while excluding files
// that only contain the pattern in a different case. Deliberately NOT -w:
// git grep's word-boundary mode leaves the multi-pattern fixed-string fast
// path and is orders of magnitude slower with hundreds of patterns (measured
// 5s vs 0.06s on a ~2.6k-file tree with 234 patterns).
func GrepTreePathsCaseSensitiveIncludingBinary(ctx context.Context, repo, treeish string, patterns []string) ([]string, error) {
	if treeish == "" {
		return nil, errors.New("git grep treeish cannot be empty")
	}
	return grepTreePaths(ctx, repo, treeish, patterns, false, true)
}

// GrepFixedStringPaths returns every file containing one exact, case-sensitive string. An empty
// treeish greps the working tree (what a worktree search indexes); a non-empty one greps that
// immutable tree.
//
// It exists for the repository-wide literal lookup in search: one needle, exact case, and the
// caller reads the matched files itself to get line numbers, so no output parsing beyond the
// NUL-delimited path list this package already does.
func GrepFixedStringPaths(ctx context.Context, repo, treeish, pattern string) ([]string, error) {
	return GrepFixedStringPathsExcluding(ctx, repo, treeish, pattern, nil)
}

// GrepFixedStringPathsExcluding skips a bounded subset of the supplied
// literal paths. As with GrepTreePatternFiles, callers must still filter
// the returned paths. Unrepresentable names and over-budget paths are scanned.
func GrepFixedStringPathsExcluding(ctx context.Context, repo, treeish, pattern string, exclude []string) ([]string, error) {
	if pattern == "" {
		return []string{}, nil
	}
	return grepTreePathsWithFiles(ctx, repo, treeish, []string{pattern}, false, true, nil, exclude)
}

func grepTreePaths(ctx context.Context, repo, treeish string, patterns []string, textOnly, caseSensitive bool) ([]string, error) {
	return grepTreePathsWithFiles(ctx, repo, treeish, patterns, textOnly, caseSensitive, nil, nil)
}

// files is nil for the whole tree before exclusions. Scoped callers must never pass an empty batch.
func grepTreePathsWithFiles(ctx context.Context, repo, treeish string, patterns []string, textOnly, caseSensitive bool, files, exclude []string, extra ...string) ([]string, error) {
	if strings.HasPrefix(treeish, "-") || strings.ContainsRune(treeish, '\x00') {
		return nil, fmt.Errorf("invalid git grep treeish %q", treeish)
	}
	if len(patterns) == 0 {
		return []string{}, nil
	}
	args := []string{
		"grep",
		"--no-recurse-submodules",
		"--no-line-number",
		"--no-column",
		"--no-color",
		"--no-full-name",
		"-z",
	}
	if textOnly {
		args = append(args, "-I")
	}
	if caseSensitive {
		args = append(args, "-F", "-l")
	} else {
		args = append(args, "-i", "-F", "-l")
	}
	args = append(args, extra...)
	// Windows passes arguments as UTF-16, so a pattern that is not UTF-8
	// (such as a byte-order mark) would reach Git as U+FFFD. Such patterns
	// go to Git on stdin, byte for byte, one per line.
	var stdinPatterns []string
	patternCount := 0
	for _, pattern := range patterns {
		if pattern == "" {
			continue
		}
		if !utf8.ValidString(pattern) {
			if strings.ContainsAny(pattern, "\n") {
				return nil, fmt.Errorf("git grep pattern %q spans lines", pattern)
			}
			stdinPatterns = append(stdinPatterns, pattern)
		} else {
			args = append(args, "-e", pattern)
		}
		patternCount++
	}
	if patternCount == 0 {
		return []string{}, nil
	}
	if len(stdinPatterns) > 0 {
		args = append(args, "-f", "-")
	}
	// An empty treeish means the working tree: Git is given no revision at all, and the paths it
	// prints then carry no `<treeish>:` display prefix.
	if treeish != "" {
		args = append(args, treeish)
	}
	args = append(args, "--")
	for _, path := range files {
		args = append(args, ":(literal)"+path)
	}
	args = append(args, grepExcludePathspecs(exclude)...)
	cmd, cmdStop := newGitCmdWithCallerLocale(ctx, repo, args...)
	defer cmdStop()
	if len(stdinPatterns) > 0 {
		cmd.Stdin = strings.NewReader(strings.Join(stdinPatterns, "\n") + "\n")
	}
	var stdout bytes.Buffer
	var stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	if err := cmd.Run(); err != nil {
		var exitError *exec.ExitError
		if errors.As(err, &exitError) && exitError.ExitCode() == 1 && stderr.Len() == 0 {
			return []string{}, nil
		}
		message := strings.TrimSpace(stderr.String())
		if message == "" {
			message = err.Error()
		}
		return nil, fmt.Errorf("git %s: %s", strings.Join(args, " "), message)
	}
	if stderr.Len() > 0 {
		message := strings.TrimSpace(stderr.String())
		if message == "" {
			message = "unexpected stderr output"
		}
		return nil, fmt.Errorf("git %s: %s", strings.Join(args, " "), message)
	}
	prefix := ""
	if treeish != "" {
		prefix = treeish + ":"
	}
	data := stdout.Bytes()
	paths := make([]string, 0, bytes.Count(data, []byte{0}))
	for len(data) > 0 {
		pathEnd := bytes.IndexByte(data, 0)
		if pathEnd < 0 {
			return nil, errors.New("git grep returned a non-NUL-terminated path")
		}
		displayed := string(data[:pathEnd])
		if prefix != "" && !strings.HasPrefix(displayed, prefix) {
			return nil, fmt.Errorf("git grep returned path %q without treeish prefix %q", displayed, prefix)
		}
		paths = append(paths, strings.TrimPrefix(displayed, prefix))
		data = data[pathEnd+1:]
	}
	return paths, nil
}

func grepFixedStringMatches(ctx context.Context, repo, treeish string, patterns []string, maxPerFile int) ([]GrepMatch, error) {
	if len(patterns) == 0 {
		return []GrepMatch{}, nil
	}
	if maxPerFile <= 0 {
		maxPerFile = 32
	}
	var fixed []string
	for _, pattern := range patterns {
		if pattern != "" {
			fixed = append(fixed, "-e", pattern)
		}
	}
	if len(fixed) == 0 {
		return []GrepMatch{}, nil
	}
	if alternation, ok := grepFixedStringAlternation(patterns); ok {
		matches, err := runGrepFixedStringMatches(ctx, repo, treeish, maxPerFile, []string{"-P", "-e", alternation})
		if !errors.Is(err, errGrepWithoutPCRE) {
			return matches, err
		}
		// Git without PCRE2 compiles -F with the platform regcomp instead;
		// only the legacy invocation reproduces that exactly.
	}
	return runGrepFixedStringMatches(ctx, repo, treeish, maxPerFile, append([]string{"-F"}, fixed...))
}

// errGrepWithoutPCRE reports a Git built without PCRE2, which rejects -P.
var errGrepWithoutPCRE = errors.New("git grep: built without PCRE2")

// grepFixedStringAlternation renders fixed strings as the single `-P -i`
// pattern `\Qp1\E|\Qp2\E|...`, or reports false when that is not provably
// equivalent to passing each string as `-F -i -e p`.
//
// Git's multi-pattern -o matcher is pathologically slow on large text blobs:
// every -o step evaluates every pattern. Thirteen words took 30-38s on a repo
// with a 17 MB JSON file; the one alternation below took 0.13s with
// byte-identical output (git 2.54.0, macOS).
//
// Equivalence, from git grep.c (v2.54.0) compile_regexp: in a PCRE2 build a
// -F pattern is compiled by compile_pcre2_pattern, verbatim when it has no
// regex metacharacter and wrapped in \Q...\E otherwise. With -i the options
// are PCRE2_CASELESS plus, under a UTF-8 locale, PCRE2_UTF|PCRE2_UCP; a -P
// pattern goes through the same function with the same options (literal is
// false for both once -i is set), so each \Q...\E branch folds exactly as the
// -F pattern does, including non-ASCII text such as U+212A KELVIN SIGN for k
// and U+017F LONG S for s. ASCII-only folding ([kK]...) would not, and -E -i
// uses regcomp, which folds differently again. Custom character tables are
// only built for a non-ASCII pattern, so non-ASCII input keeps the legacy form.
//
// Match selection: for -o, Git's match_next_pattern takes the leftmost match
// over all patterns and, at equal start, the longest. PCRE2 alternation takes
// the leftmost start and, there, the first branch that matches. Caseless
// PCRE2 matches one text character per pattern character, so two literals
// matching at one offset overlap as prefix and extension; ordering branches
// by length, longest first, makes the first match at an offset the longest.
// Line selection and -m counting follow, since a line matches iff a branch
// does. A backslash (a \E would end the quoting early) or newline (Git splits
// -e patterns on it) keeps the legacy form.
func grepFixedStringAlternation(patterns []string) (string, bool) {
	seen := map[string]bool{}
	var literals []string
	for _, pattern := range patterns {
		if pattern == "" || seen[pattern] {
			continue
		}
		for i := 0; i < len(pattern); i++ {
			if c := pattern[i]; c >= utf8.RuneSelf || c == '\\' || c == '\n' || c == 0 {
				return "", false
			}
		}
		seen[pattern] = true
		literals = append(literals, pattern)
	}
	if len(literals) == 0 {
		return "", false
	}
	sort.SliceStable(literals, func(i, j int) bool { return len(literals[i]) > len(literals[j]) })
	var out strings.Builder
	for i, literal := range literals {
		if i > 0 {
			out.WriteByte('|')
		}
		out.WriteString(`\Q`)
		out.WriteString(literal)
		out.WriteString(`\E`)
	}
	return out.String(), true
}

func runGrepFixedStringMatches(ctx context.Context, repo, treeish string, maxPerFile int, patternArgs []string) ([]GrepMatch, error) {
	args := []string{
		"grep",
		"--no-recurse-submodules",
		"--no-line-number",
		"--no-column",
		"--no-color",
		"--no-full-name",
		"-z", "-I", "-i", "-o", "-m", strconv.Itoa(maxPerFile),
	}
	args = append(args, patternArgs...)
	if treeish != "" {
		args = append(args, treeish)
	}
	args = append(args, "--")
	// Preserve the caller's locale here. Unlike the other git commands in this
	// package, `git grep -i` uses LC_CTYPE for non-ASCII case folding; forcing
	// the C locale would make Unicode matches disappear.
	cmd, cmdStop := newGitCmdWithCallerLocale(ctx, repo, args...)
	defer cmdStop()
	var stdout bytes.Buffer
	var stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	err := cmd.Run()
	if err != nil {
		var exitError *exec.ExitError
		if errors.As(err, &exitError) && exitError.ExitCode() == 1 && stderr.Len() == 0 {
			return []GrepMatch{}, nil
		}
		message := strings.TrimSpace(stderr.String())
		if errors.As(err, &exitError) && exitError.ExitCode() == 128 && strings.Contains(message, "not compiled with USE_LIBPCRE") {
			return nil, errGrepWithoutPCRE
		}
		if message == "" {
			message = err.Error()
		}
		return nil, fmt.Errorf("git %s: %s", strings.Join(args, " "), message)
	}
	if stderr.Len() > 0 {
		message := strings.TrimSpace(stderr.String())
		if message == "" {
			message = "unexpected stderr output"
		}
		return nil, fmt.Errorf("git %s: %s", strings.Join(args, " "), message)
	}

	data := stdout.Bytes()
	matches := make([]GrepMatch, 0)
	for len(data) > 0 {
		pathEnd := bytes.IndexByte(data, 0)
		if pathEnd < 0 {
			return nil, fmt.Errorf("git grep returned malformed path metadata")
		}
		path := string(data[:pathEnd])
		if treeish != "" {
			prefix := treeish + ":"
			if !strings.HasPrefix(path, prefix) {
				return nil, fmt.Errorf("git grep returned path %q without treeish prefix %q", path, prefix)
			}
			path = strings.TrimPrefix(path, prefix)
		}
		data = data[pathEnd+1:]
		textEnd := bytes.IndexByte(data, '\n')
		if textEnd < 0 {
			textEnd = len(data)
		}
		matches = append(matches, GrepMatch{Path: path, Text: string(data[:textEnd])})
		if textEnd == len(data) {
			data = nil
		} else {
			data = data[textEnd+1:]
		}
	}
	return matches, nil
}

// ChangedFiles lists the entries that differ between two tree-ish revisions.
//
// It asks for `--raw` rather than `--name-status` so each record carries the
// base and head tree entry modes alongside the status. Mode is not decoration:
// Git stores a symbolic link as a blob holding its target path, so without the
// mode a caller that reads blob content sees `docs/real.py` as a one-line
// Python file and has no way to know it is not source.
func ChangedFiles(ctx context.Context, repo, base, head string, paths []string) ([]ChangedFile, error) {
	args := []string{
		"diff", "--no-relative", "--ignore-submodules=none",
		"-z", "--raw", "--find-renames", base, head, "--",
	}
	args = append(args, paths...)
	out, err := run(ctx, repo, "git", args...)
	if err != nil {
		return nil, err
	}

	var files []ChangedFile
	fields := strings.Split(out, "\x00")
	for i := 0; i < len(fields); {
		metadata := fields[i]
		i++
		if metadata == "" {
			continue
		}
		// ":<oldmode> <newmode> <oldsha> <newsha> <status>" — one NUL-terminated
		// field under -z, followed by one pathname (two for R/C).
		if !strings.HasPrefix(metadata, ":") {
			return nil, fmt.Errorf("git diff returned malformed raw metadata %q", metadata)
		}
		parts := strings.Fields(strings.TrimPrefix(metadata, ":"))
		if len(parts) < 5 {
			return nil, fmt.Errorf("git diff returned malformed raw metadata %q", metadata)
		}
		oldMode, newMode, status := parts[0], parts[1], parts[4]
		switch {
		case strings.HasPrefix(status, "R") || strings.HasPrefix(status, "C"):
			if i+1 < len(fields) {
				files = append(files, ChangedFile{
					Status:  status[:1],
					OldPath: fields[i],
					Path:    fields[i+1],
					OldMode: oldMode,
					NewMode: newMode,
				})
				i += 2
			}
		default:
			if i < len(fields) {
				files = append(files, ChangedFile{
					Status:  status[:1],
					Path:    fields[i],
					OldMode: oldMode,
					NewMode: newMode,
				})
				i++
			}
		}
	}
	return files, nil
}

// FileCochanges returns repeated file pairs from the history reachable from
// revision. Callers pass an already-resolved commit so every
// history-derived relation belongs to the same immutable snapshot as its
// files and symbols.
func FileCochanges(ctx context.Context, repo, revision string, maxCommits int) ([]FileCochange, error) {
	if revision == "" {
		return nil, errors.New("git co-change revision cannot be empty")
	}
	if strings.HasPrefix(revision, "-") || strings.ContainsRune(revision, '\x00') {
		return nil, fmt.Errorf("invalid git co-change revision %q", revision)
	}
	if maxCommits <= 0 {
		maxCommits = 256
	}
	// -z makes git emit raw, NUL-terminated pathnames with no quoting at all,
	// matching the file keys produced by ListFiles (`ls-tree -z`). A plain
	// --name-only (even with core.quotePath=false) still C-quotes paths
	// containing '"', '\', tabs, or newlines, which would never match those
	// keys. The per-commit marker is emitted via --pretty=format; under -z each
	// commit's output is either the marker alone (no files, e.g. a merge) or
	// "<marker>\n<first file>" followed by NUL-separated paths.
	const marker = "--entire-graph-commit--"
	// maxFilesPerCommit bounds the O(n^2) co-change pair expansion for a single
	// commit. A commit touching more files than this is a mass change (initial
	// import, tree-wide rename/format, generated-file regeneration, large merge),
	// whose pairs are co-change noise rather than signal — and enumerating them
	// blows up memory: one 10k-file commit alone produces ~50M pair keys (multi-GB).
	// Real feature/fix commits touch a handful of related files and stay well under.
	const maxFilesPerCommit = 50
	// i18n.logOutputEncoding is pinned so a UTF-16 repository setting cannot
	// re-encode the marker and silently drop every co-change pair.
	out, err := run(
		ctx, repo, "git", "-c", "i18n.logOutputEncoding=UTF-8", "log", "--no-relative", "--ignore-submodules=none",
		"-z", "--name-only", "--pretty=format:"+marker,
		"-n", strconv.Itoa(maxCommits), revision, "--",
	)
	if err != nil {
		return nil, err
	}
	counts := map[string]int{}
	var commitFiles []string
	flush := func() {
		if len(commitFiles) < 2 {
			commitFiles = nil
			return
		}
		sort.Strings(commitFiles)
		uniq := commitFiles[:0]
		for _, path := range commitFiles {
			if len(uniq) == 0 || uniq[len(uniq)-1] != path {
				uniq = append(uniq, path)
			}
		}
		if len(uniq) > maxFilesPerCommit {
			commitFiles = nil
			return // mass-change commit: skip its O(n^2) noise pairs (the memory explosion source)
		}
		for i := 0; i < len(uniq); i++ {
			for j := i + 1; j < len(uniq); j++ {
				counts[uniq[i]+"\x00"+uniq[j]]++
			}
		}
		commitFiles = nil
	}
	for _, tok := range strings.Split(out, "\x00") {
		if tok == marker {
			flush()
			continue
		}
		if first, ok := strings.CutPrefix(tok, marker+"\n"); ok {
			flush()
			if first != "" {
				commitFiles = append(commitFiles, first)
			}
			continue
		}
		if tok != "" {
			commitFiles = append(commitFiles, tok)
		}
	}
	flush()

	pairs := make([]FileCochange, 0, len(counts))
	for key, count := range counts {
		if count < 2 {
			continue
		}
		left, right, ok := strings.Cut(key, "\x00")
		if !ok {
			continue
		}
		pairs = append(pairs, FileCochange{Left: left, Right: right, Count: count})
	}
	sort.Slice(pairs, func(i, j int) bool {
		if pairs[i].Count != pairs[j].Count {
			return pairs[i].Count > pairs[j].Count
		}
		if pairs[i].Left != pairs[j].Left {
			return pairs[i].Left < pairs[j].Left
		}
		return pairs[i].Right < pairs[j].Right
	})
	if len(pairs) > 1000 {
		pairs = pairs[:1000]
	}
	return pairs, nil
}

// ShowFile reads path relative to repo from a revision that represents the
// repository-root tree. When repo is a subdirectory, Git's authoritative cwd
// prefix is added before resolving the object.
func ShowFile(ctx context.Context, repo, rev, path string) (string, bool, error) {
	// Classify against git's stderr only, never the wrapped error that echoes
	// the argv (which includes rev+":"+path). Matching the full error text made
	// any real failure on a path containing a marker substring (e.g. "Path" in
	// src/PathHelper.go) look like a missing file, swallowing the error.
	// Peel the revision to a tree before resolving the path. Without the type
	// constraint, a missing full object ID or a blob object can produce the
	// same path-looking diagnostic as a genuinely absent file.
	treePath, err := repoTreePath(ctx, repo, path)
	if err != nil {
		return "", false, err
	}
	objectSpec := rev + "^{tree}:" + treePath
	out, stderr, err := runWithStderr(ctx, repo, "git", "show", objectSpec)
	if err != nil {
		if isMissingPathDiagnostic(stderr) {
			return "", false, nil
		}
		msg := stderr
		if msg == "" {
			msg = err.Error()
		}
		return "", false, fmt.Errorf("git show %s: %s", objectSpec, msg)
	}
	return out, true, nil
}

// ShowFileLimited is ShowFile with a size ceiling: a larger blob is always
// reported unreadable, and is normally refused before its bytes are read.
//
// The two halves of that sentence are guaranteed differently, and the difference
// is the contract. Refusing an oversized blob is UNCONDITIONAL — it holds even
// when the size probe below says nothing. Refusing it without materializing it
// holds whenever the probe answers, which is every ordinary run; when the probe
// cannot answer, the fallback read is bounded on its result rather than on its
// allocation. An earlier version of this comment promised the absolute form
// after the probe had already been made best effort, which is the sort of claim
// a caller sizing a buffer would rely on.
//
// ShowFile buffers all of git's stdout, so a caller that only wants small files
// could not express that — checking len(content) afterwards bounds the ANSWER
// once the allocation has already happened. The other bounded readers here do
// not work that way: the batch reader decides off the size in its header, and
// the on-disk reader stats before it opens. This asks Git for the object type
// and then its size first, for the same reason and with the same shape.
//
// Deciding from the size, rather than reading through an io.LimitReader and
// stopping git once the ceiling is passed, is deliberate. The reading form
// deadlocked on Windows: killing git left a grandchild holding the inherited
// stderr handle, so the copier goroutine never saw EOF and Cmd.Wait blocked in
// awaitGoroutines forever. Nothing here now depends on process-tree teardown.
// This one-shot helper pays for separate metadata probes. Callers scanning a
// range of paths should use LimitedFileReader, which batches metadata, shares
// exceptional component traversal, and sends exact blob OIDs (never repository
// paths) to its persistent content batch.
//
// The metadata probe is authoritative only when Git identifies the object. A
// blob proceeds to the size decision below; a non-blob (notably a gitlink's
// commit object) is refused before `git show` can render that object's patch.
// Anything the probe cannot establish falls through to the read, which keeps
// ShowFile's absent-vs-failed classification.
func ShowFileLimited(ctx context.Context, repo, rev, path string, maxBytes int64) (string, bool, error) {
	return showFileLimited(ctx, repo, rev, path, maxBytes, blobSizeAtRev)
}

// LimitedFileStatus classifies the outcome of ReadFileLimited without
// conflating a missing path, an oversized blob, and a non-blob tree entry.
type LimitedFileStatus uint8

const (
	LimitedFileMissing LimitedFileStatus = iota
	LimitedFileContent
	LimitedFileOversize
	LimitedFileNonBlob
	// LimitedFileUnreadable means the tree entry exists and identifies a blob,
	// but Git could not read that blob's object metadata. This is distinct from
	// LimitedFileMissing (no tree entry) and from the bounded traversal refusal
	// below; callers can report one bad object as a recoverable file-read failure.
	LimitedFileUnreadable
	// LimitedFileUnaddressable means a valid tree path could not be resolved
	// within the bounded exact-metadata traversal: a component exceeded the
	// argv ceiling, the component-process allowance was exhausted, or the
	// caller's traversal deadline elapsed. No content was read.
	LimitedFileUnaddressable
)

// LimitedFileResult is the bounded, typed result for one path at a revision.
// Content is populated only for LimitedFileContent. Bytes is the exact content
// size for LimitedFileContent and LimitedFileOversize; the latter comes from
// Git's object metadata whenever the probe succeeds, so the blob is not read.
type LimitedFileResult struct {
	Status  LimitedFileStatus
	Content string
	Bytes   int64
}

// ReadFileLimited is the typed form of ShowFileLimited. Callers that need one
// coherent snapshot across this metadata probe and other Git operations must
// pass an already-resolved immutable revision rather than a moving ref name.
// Like ShowFile, path is relative to repo and rev represents the repository
// root when repo is a subdirectory. Path must be canonical and file-like: it
// cannot be empty or NUL-bearing and cannot contain empty, ".", or ".."
// components. Invalid paths fail before Git runs.
func ReadFileLimited(ctx context.Context, repo, rev, path string, maxBytes int64) (LimitedFileResult, error) {
	return readFileLimited(ctx, repo, rev, path, maxBytes, blobSizeAtRev)
}

// showFileLimited preserves the compact historical API for callers that only
// distinguish returned content from unavailable content.
func showFileLimited(
	ctx context.Context,
	repo, rev, path string,
	maxBytes int64,
	probe func(ctx context.Context, repo, rev, path string) (int64, blobProbeStatus),
) (string, bool, error) {
	result, err := readFileLimited(ctx, repo, rev, path, maxBytes, probe)
	if err != nil {
		return "", false, err
	}
	if result.Status != LimitedFileContent {
		return "", false, nil
	}
	return result.Content, true, nil
}

// readFileLimited takes the probe as an argument so a test can exercise the
// best-effort no-answer path without relying on a transient Git failure.
func readFileLimited(
	ctx context.Context,
	repo, rev, path string,
	maxBytes int64,
	probe func(ctx context.Context, repo, rev, path string) (int64, blobProbeStatus),
) (LimitedFileResult, error) {
	// A file read must never let git-show reinterpret an empty/trailing-slash
	// path as a request to render a tree. Validate before the best-effort probe:
	// otherwise its validation error becomes "unknown" and the fallback can
	// materialize an unbounded repository-controlled directory listing.
	if err := validateLimitedFilePath(path); err != nil {
		return LimitedFileResult{}, err
	}
	// An identified non-blob is not file content. In particular, `git show` on a
	// gitlink's small commit object renders the commit's potentially enormous
	// patch, so trusting only that object's size would defeat the caller's bound.
	// Unknown outcomes — missing path, bad revision, unexpected diagnostics, or
	// an unparsable size — still fall through to ShowFile, which remains the one
	// place absent-vs-failed is decided.
	size, status := probe(ctx, repo, rev, path)
	if status == blobProbeNonBlob {
		return LimitedFileResult{Status: LimitedFileNonBlob}, nil
	}
	if status == blobProbeUnreadable {
		return LimitedFileResult{Status: LimitedFileUnreadable}, nil
	}
	if status == blobProbeUnaddressable {
		return LimitedFileResult{Status: LimitedFileUnaddressable}, nil
	}
	if status == blobProbeBlob && maxBytes > 0 && size > maxBytes {
		// Refused, not failed: a blob this caller cannot quote, exactly like a
		// missing one. No content was read to learn this.
		return LimitedFileResult{Status: LimitedFileOversize, Bytes: size}, nil
	}
	// A positively identified blob can be read with plumbing, avoiding git
	// show's worktree-path disambiguation and its commit-rendering behavior.
	// Unknown probes retain ShowFile as the historical missing-vs-error arbiter.
	var content string
	var ok bool
	var err error
	if status == blobProbeBlob {
		content, ok, err = readBlobAtRev(ctx, repo, rev, path)
	} else {
		content, ok, err = ShowFile(ctx, repo, rev, path)
	}
	if err != nil {
		return LimitedFileResult{}, err
	}
	if !ok {
		return LimitedFileResult{Status: LimitedFileMissing}, nil
	}
	if maxBytes > 0 && int64(len(content)) > maxBytes {
		// Only reachable when the probe gave no answer. The bytes are already
		// allocated, so this cannot restore the memory bound — but it keeps the
		// ANSWER identical either way, so a caller never receives content it
		// declared too large to accept.
		return LimitedFileResult{Status: LimitedFileOversize, Bytes: int64(len(content))}, nil
	}
	return LimitedFileResult{Status: LimitedFileContent, Content: content, Bytes: int64(len(content))}, nil
}

func validateLimitedFilePath(path string) error {
	if path == "" || strings.ContainsRune(path, 0) {
		return fmt.Errorf("invalid Git tree path %q", path)
	}
	for _, component := range strings.Split(path, "/") {
		if component == "" || component == "." || component == ".." {
			return fmt.Errorf("invalid Git tree path %q", path)
		}
	}
	return nil
}

// IsCanonicalGitTreePath reports whether path has the file-like, slash-separated
// form accepted by the bounded object readers. Raw Git trees can contain "." or
// ".." entries that cannot be represented safely by rev:path plumbing; callers
// enumerating such trees use this predicate to turn one entry into a partial
// read failure without poisoning a shared Git process.
func IsCanonicalGitTreePath(path string) bool {
	return validateLimitedFilePath(path) == nil
}

func readBlobAtRev(ctx context.Context, repo, rev, path string) (string, bool, error) {
	treePath, err := repoTreePath(ctx, repo, path)
	if err != nil {
		return "", false, err
	}
	objectSpec := rev + "^{tree}:" + treePath
	out, stderr, err := runWithStderr(ctx, repo, "git", "cat-file", "blob", objectSpec)
	if err != nil {
		if isMissingPathDiagnostic(stderr) {
			return "", false, nil
		}
		msg := stderr
		if msg == "" {
			msg = err.Error()
		}
		return "", false, fmt.Errorf("git cat-file blob %s: %s", objectSpec, msg)
	}
	return out, true, nil
}

// OversizeBlobAtRev reports the size, content hash and line count of the blob at
// rev:path when that blob exceeds maxBytes — the same OversizeBlob the batch
// reader records for a blob IT refuses, learned the same way, by streaming the
// blob past a digest and discarding it. The complete content is never held;
// only the bounded leading Prefix is retained.
//
// It is the companion ShowFileLimited owes its callers. The batch reader digests
// what it declines on the way past, so a caller can still record a file it could
// not parse; ShowFileLimited only refuses, so a caller taking that fallback — a
// Git path containing a newline, which `cat-file --batch` cannot carry — would
// otherwise lose the file entirely because of how it is NAMED.
//
// The second return means "this blob exists and is over maxBytes", not merely
// "found": false is also the answer for a blob at or under the ceiling, so a
// caller that refused for some other reason cannot record it as oversized. A
// missing path is (false, nil); a read that broke is (false, err).
//
// maxBytes <= 0 means no ceiling, so nothing is oversized and no git runs.
func OversizeBlobAtRev(ctx context.Context, repo, rev, path string, maxBytes int64) (OversizeBlob, bool, error) {
	if maxBytes <= 0 {
		return OversizeBlob{}, false, nil
	}
	treePath, err := repoTreePath(ctx, repo, path)
	if err != nil {
		return OversizeBlob{}, false, err
	}
	cmd, cmdStop := newCmd(ctx, repo, "git", "cat-file", "blob", rev+"^{tree}:"+treePath)
	defer cmdStop()
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return OversizeBlob{}, false, err
	}
	commandlimit.CloseOnCancel(cmd, stdout)
	if err := cmd.Start(); err != nil {
		return OversizeBlob{}, false, fmt.Errorf("git cat-file blob: %w", err)
	}
	prefix := make([]byte, 0, oversizeBlobPrefixCap)
	digest, digestErr := filedigest.Stream(io.TeeReader(stdout, prefixCaptureWriter{buf: &prefix}))
	// Drain anything the digest did not consume before waiting. git blocks on a
	// full pipe, and Wait would then block on git.
	_, _ = io.Copy(io.Discard, stdout)
	if waitErr := cmd.Wait(); waitErr != nil {
		msg := strings.TrimSpace(stderr.String())
		if isMissingPathDiagnostic(msg) {
			return OversizeBlob{}, false, nil
		}
		if msg == "" {
			msg = waitErr.Error()
		}
		return OversizeBlob{}, false, fmt.Errorf("git cat-file blob %s:%s: %s", rev, path, msg)
	}
	if digestErr != nil {
		return OversizeBlob{}, false, digestErr
	}
	if digest.Bytes <= maxBytes {
		return OversizeBlob{}, false, nil
	}
	return OversizeBlob{Bytes: digest.Bytes, Hash: digest.Hash, Lines: digest.Lines, Prefix: string(prefix)}, true, nil
}

type blobProbeStatus uint8

const (
	blobProbeUnknown blobProbeStatus = iota
	blobProbeBlob
	blobProbeNonBlob
	blobProbeUnreadable
	blobProbeUnaddressable
)

// blobSizeAtRev reports the type and, for a blob, the size of rev:path without
// reading its content. It is best effort: unknown means "no answer", never
// "absent" or "broken", so a caller can only use it to refuse, not to conclude.
func blobSizeAtRev(ctx context.Context, repo, rev, path string) (int64, blobProbeStatus) {
	treePath, err := repoTreePath(ctx, repo, path)
	if err != nil {
		return 0, blobProbeUnknown
	}
	entry, found, err := treeEntryMetadata(ctx, repo, rev, treePath)
	if err != nil || !found {
		return 0, blobProbeUnknown
	}
	if entry.result.Status == LimitedFileUnaddressable {
		return 0, blobProbeUnaddressable
	}
	if entry.result.Status == LimitedFileUnreadable {
		return 0, blobProbeUnreadable
	}
	if entry.objectType != "blob" {
		return 0, blobProbeNonBlob
	}
	return entry.result.Bytes, blobProbeBlob
}

func isMissingPathDiagnostic(stderr string) bool {
	// ShowFile runs git under the C locale, so only classify Git's specific
	// missing-path diagnostics. Broad substring checks can match a bad revision
	// or an unrelated error merely because an argv value contains the phrase.
	return strings.HasPrefix(stderr, "fatal: path '") &&
		(strings.Contains(stderr, "' does not exist in '") ||
			strings.Contains(stderr, "' exists on disk, but not in '"))
}

// BatchFileReader reads blobs from one revision through one persistent
// `git cat-file --batch-command` process. Each read issues `info` first and
// issues `contents` only for a blob, so a non-blob never enters the content
// stream. All production Git commands ignore replace refs, and keeping both
// commands in one process ensures an immutable raw OID cannot change type
// between the metadata and content responses. Oversized blobs are still
// streamed for caller digests.
// Paths are relative to repo; rev represents the repository-root tree when repo
// is a subdirectory.
type BatchFileReader struct {
	rev            string
	pathPrefix     string
	cmd            *exec.Cmd
	stopCommand    context.CancelFunc
	stdin          io.WriteCloser
	stdout         *bufio.Reader
	stderr         *bytes.Buffer
	mu             sync.Mutex
	closed         bool
	poison         error
	maxBytes       int64
	skipOversize   bool
	oversize       map[string]OversizeBlob
	oversizeScan   func(path string, chunk []byte)
	oversizePrefix func(path string) bool
}

// OversizeBlob describes a blob ReadFile refused to materialize because it
// exceeds the reader's cap. The hash and line count are computed while the blob
// is streamed past and discarded, so a caller can still record the file's
// identity and shape without ever holding its bytes.
type OversizeBlob struct {
	Bytes int64
	Hash  string
	Lines int
	// Prefix holds up to oversizeBlobPrefixCap leading bytes. Batch readers
	// populate it only for paths admitted by SetOversizePrefixSelector; the
	// one-shot OversizeBlobAtRev result also populates it because it retains no
	// aggregate registry. The bytes come from the same mandatory streaming pass
	// that computes Hash and Lines.
	Prefix string
}

// oversizeBlobPrefixCap bounds OversizeBlob.Prefix. It is comfortably above
// the largest known prefix consumer (shebang sniffing) while staying a fixed,
// small cost independent of the blob's real size.
const oversizeBlobPrefixCap = 4096

// prefixCaptureWriter retains up to oversizeBlobPrefixCap leading bytes
// written to it and discards the rest, for use as an io.TeeReader sink
// alongside a digest pass that must consume the whole stream anyway.
type prefixCaptureWriter struct {
	buf *[]byte
}

func (w prefixCaptureWriter) Write(p []byte) (int, error) {
	if room := oversizeBlobPrefixCap - len(*w.buf); room > 0 {
		if room > len(p) {
			room = len(p)
		}
		*w.buf = append(*w.buf, p[:room]...)
	}
	return len(p), nil
}

// SetOversizeScanner registers a callback invoked with successive chunks of an OVERSIZE blob as it
// streams past the reader and is discarded. It exists so a caller can decide whether a blob it will
// never hold was nonetheless relevant: the dependents scan needs to know whether an oversized file
// contained a changed name, because warning about a file that never was a candidate is noise. The
// bytes are BORROWED - the callback must not retain the slice. Chunks arrive in order and may split
// a token, so a caller matching multi-byte patterns must carry its own overlap.
func (r *BatchFileReader) SetOversizeScanner(scan func(path string, chunk []byte)) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.oversizeScan = scan
}

// SetOversizePrefixSelector opts selected oversized paths into retaining a
// bounded leading prefix alongside their digest. The default retains none:
// even a small per-blob prefix becomes unbounded aggregate memory when a tree
// contains many oversized blobs. The selector runs while the reader lock is
// held and must not call back into the reader.
func (r *BatchFileReader) SetOversizePrefixSelector(selectPath func(path string) bool) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.oversizePrefix = selectPath
}

// SetMaxBytes caps the blob size ReadFile will materialize. A larger blob is
// streamed past the reader into a digest and discarded: ReadFile reports it as
// unavailable and OversizeBlob then returns its size, content hash and line
// count. Without a cap one oversized blob costs its own size twice (the byte
// slice plus the string conversion), so the reader's memory is set by the
// largest object in the revision rather than by anything the caller chose. Zero
// or negative removes the cap.
func (r *BatchFileReader) SetMaxBytes(maxBytes int64) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.maxBytes = maxBytes
}

// SetSkipOversizeBodies makes an oversized blob be declined from its `info`
// response, without ever asking Git for its contents.
//
// The size ceiling bounds what the reader HOLDS, not what it READS: an oversized
// blob is still streamed past in full so its digest, line count and optional
// prefix can be recorded. That is the right trade for the callers that consume
// those records, and the wrong one for a caller that only wants source lines to
// quote — for it the whole object is transferred and hashed only to be thrown
// away, so one generated multi-gigabyte file in the tree turns a bounded
// navigation answer into a multi-minute stall.
//
// With this set, an oversized path reports the same "no source" outcome it
// reports today, and OversizeBlob records nothing for it: no digest is computed
// because no body is requested. Callers that need those records must leave it
// off. It is off by default, so no existing caller changes.
func (r *BatchFileReader) SetSkipOversizeBodies(skip bool) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.skipOversize = skip
}

// OversizeBlob returns what ReadFile learned about a blob it refused to
// materialize, so the caller can record the file without its content.
func (r *BatchFileReader) OversizeBlob(path string) (OversizeBlob, bool) {
	r.mu.Lock()
	defer r.mu.Unlock()
	blob, ok := r.oversize[path]
	return blob, ok
}

// TakeOversizeBlob returns an oversized record while consuming its optional
// retained Prefix. Size, hash, and line metadata remain available through
// OversizeBlob, but repeated calls return an empty Prefix. Prefix consumers use
// this form so aggregate retained prefix memory is bounded by active workers
// rather than by the number of oversized paths in the tree.
func (r *BatchFileReader) TakeOversizeBlob(path string) (OversizeBlob, bool) {
	r.mu.Lock()
	defer r.mu.Unlock()
	blob, ok := r.oversize[path]
	if !ok {
		return OversizeBlob{}, false
	}
	if blob.Prefix != "" {
		stored := blob
		stored.Prefix = ""
		r.oversize[path] = stored
	}
	return blob, true
}

func NewBatchFileReader(ctx context.Context, repo, rev string) (*BatchFileReader, error) {
	pathPrefix, err := RepoPrefix(ctx, repo)
	if err != nil {
		return nil, err
	}
	cmd, cmdStop := newCmd(ctx, repo, "git", "cat-file", "--batch-command")
	keep := false
	defer func() {
		if !keep {
			cmdStop()
		}
	}()
	stdin, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	stdoutPipe, err := cmd.StdoutPipe()
	if err != nil {
		_ = stdin.Close()
		return nil, err
	}
	commandlimit.CloseOnCancel(cmd, stdin, stdoutPipe)
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	if err := cmd.Start(); err != nil {
		_ = stdin.Close()
		return nil, fmt.Errorf("git cat-file --batch-command (requires Git 2.36 or newer): %w", err)
	}
	reader := &BatchFileReader{
		rev:         rev,
		pathPrefix:  pathPrefix,
		cmd:         cmd,
		stopCommand: cmdStop,
		stdin:       stdin,
		stdout:      bufio.NewReader(stdoutPipe),
		stderr:      &stderr,
	}
	// Start is not enough to feature-detect an option: an older Git starts and
	// then exits after parsing argv. A metadata-only missing-object request
	// verifies the protocol without reading an object body. The process already
	// has raw-object semantics through GIT_NO_REPLACE_OBJECTS.
	const probeOID = "0000000000000000000000000000000000000000"
	if _, _, _, found, probeErr := reader.objectInfoLocked(probeOID); probeErr != nil || found {
		_ = stdin.Close()
		waitErr := cmd.Wait()
		// A context expiring mid-probe kills the child, and its EOF would read
		// as version skew below. The cancellation is the cause; report it so a
		// cancelled caller sees its own deadline, not a Git-version diagnosis.
		if ctxErr := ctx.Err(); ctxErr != nil {
			return nil, fmt.Errorf("git cat-file --batch-command: %w", ctxErr)
		}
		msg := strings.TrimSpace(stderr.String())
		if msg == "" {
			if probeErr != nil {
				msg = probeErr.Error()
			} else if waitErr != nil {
				msg = waitErr.Error()
			} else {
				msg = "unexpected response to protocol probe"
			}
		}
		// The probe cannot distinguish an old Git from a dead one. When THIS
		// context ended, exec kills the child mid-probe and the read fails, so
		// blaming the Git version would report a wrong and unactionable cause --
		// telling a user to upgrade a Git that was fine. Classify by the context
		// first, and keep the probe's message for the reader.
		if ctxErr := ctx.Err(); ctxErr != nil {
			return nil, fmt.Errorf("git cat-file --batch-command probe ended: %s: %w", msg, ctxErr)
		}
		return nil, fmt.Errorf("git cat-file --batch-command unavailable (Git 2.36 or newer required): %s", msg)
	}
	keep = true
	return reader, nil
}

// IsBatchPathSafe reports whether path can be embedded in one LF-delimited
// cat-file batch-command request without splitting or normalization. A
// trailing CR is consumed by Git's line reader; internal CR bytes are preserved.
func IsBatchPathSafe(path string) bool {
	return !strings.Contains(path, "\n") && !strings.HasSuffix(path, "\r")
}

// IsPathSafe includes the repository-cwd prefix that ReadFile prepends before
// writing its request. Git reports embedded newlines in that prefix verbatim,
// so a plain caller-relative path can still be unsafe in an unusual subdir.
func (r *BatchFileReader) IsPathSafe(path string) bool {
	return IsBatchPathSafe(r.rev + ":" + r.pathPrefix + path)
}

func (r *BatchFileReader) ReadFile(path string) (string, bool, error) {
	// Once framing failed, even a path rejected locally must not obscure the
	// session's original cause. More importantly, no later call may reach stdin.
	r.mu.Lock()
	poison := r.poison
	r.mu.Unlock()
	if poison != nil {
		return "", false, poison
	}
	// Reject path forms Git interprets relative to the worktree before they enter
	// the persistent protocol. In particular, `rev:../file` terminates cat-file
	// with an "outside repository" error and would poison every later read on the
	// shared process. Repository tree listings can contain such raw components
	// even though a filesystem checkout cannot.
	if err := validateLimitedFilePath(path); err != nil {
		return "", false, err
	}
	if !r.IsPathSafe(path) {
		return "", false, fmt.Errorf("Git path cannot be represented by cat-file batch protocol")
	}
	return r.readCheckedObjectSpec(r.rev+":"+r.pathPrefix+path, path)
}

func (r *BatchFileReader) readCheckedObjectSpec(objectSpec, oversizeKey string) (string, bool, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	objectID, objectType, objectSize, found, err := r.objectInfoLocked(objectSpec)
	if err != nil || !found {
		return "", false, err
	}
	if objectType != "blob" {
		// Never issue contents for a non-blob. That response places the complete
		// object after its header, so declining only after the request would still
		// have to stream an arbitrarily large tree or commit merely to reach the next
		// response. The info response has no object body to drain.
		return "", false, nil
	}
	if r.skipOversize && r.maxBytes > 0 && objectSize > r.maxBytes {
		// The info response already carries the size, so a caller that wants no
		// digest for oversized blobs can decline here and never issue the
		// contents request whose body would have to be drained in full.
		return "", false, nil
	}
	// Pin the checked object before asking for content. Besides avoiding a second
	// path-bearing request, this keeps a moving ref from changing object type
	// between the metadata and content commands.
	return r.readObjectContentsLocked(objectID, objectType, objectSize, oversizeKey)
}

// readKnownBlobObjectID is the exact-OID path for LimitedFileReader, whose
// ls-tree metadata established that objectID was a blob at metadata time. It
// still repeats the type check in this SAME batch-command process before asking
// for contents, defending against missing/corrupt objects without ever sending
// a non-blob body request. The request contains only an immutable raw OID, never
// repository path bytes.
func (r *BatchFileReader) readKnownBlobObjectID(objectID, oversizeKey string) (string, bool, error) {
	return r.readCheckedObjectSpec(objectID, oversizeKey)
}

func (r *BatchFileReader) objectInfoLocked(objectSpec string) (string, string, int64, bool, error) {
	if r.poison != nil {
		return "", "", 0, false, r.poison
	}
	if r.closed {
		return "", "", 0, false, fmt.Errorf("git cat-file batch reader is closed")
	}
	if _, err := fmt.Fprintf(r.stdin, "info %s\n", objectSpec); err != nil {
		return "", "", 0, false, r.poisonLocked(fmt.Errorf("write git cat-file batch-command info request: %w", err))
	}
	header, err := r.stdout.ReadString('\n')
	if err != nil {
		return "", "", 0, false, r.poisonLocked(fmt.Errorf("read git cat-file batch-command info header: %w", err))
	}
	header = strings.TrimSuffix(header, "\n")
	if strings.HasSuffix(header, " missing") {
		if header != objectSpec+" missing" {
			return "", "", 0, false, r.poisonLocked(fmt.Errorf("unexpected git cat-file batch-command info missing header %q", header))
		}
		return "", "", 0, false, nil
	}
	fields := strings.Fields(header)
	if len(fields) != 3 {
		return "", "", 0, false, r.poisonLocked(fmt.Errorf("unexpected git cat-file batch-command info header %q", header))
	}
	size, err := strconv.ParseInt(fields[2], 10, 64)
	if err != nil || size < 0 {
		return "", "", 0, false, r.poisonLocked(fmt.Errorf("parse git cat-file batch-command info size %q", fields[2]))
	}
	return fields[0], fields[1], size, true, nil
}

func (r *BatchFileReader) readObjectContentsLocked(objectSpec, expectedType string, expectedSize int64, oversizeKey string) (string, bool, error) {
	if r.poison != nil {
		return "", false, r.poison
	}
	if r.closed {
		return "", false, fmt.Errorf("git cat-file batch reader is closed")
	}
	if _, err := fmt.Fprintf(r.stdin, "contents %s\n", objectSpec); err != nil {
		return "", false, r.poisonLocked(fmt.Errorf("write git cat-file batch-command contents request: %w", err))
	}
	header, err := r.stdout.ReadString('\n')
	if err != nil {
		return "", false, r.poisonLocked(fmt.Errorf("read git cat-file batch-command contents header: %w", err))
	}
	header = strings.TrimSuffix(header, "\n")
	if strings.HasSuffix(header, " missing") {
		if header != objectSpec+" missing" {
			return "", false, r.poisonLocked(fmt.Errorf("unexpected git cat-file batch-command contents missing header %q", header))
		}
		return "", false, nil
	}
	fields := strings.Fields(header)
	if len(fields) != 3 {
		return "", false, r.poisonLocked(fmt.Errorf("unexpected git cat-file batch-command contents header %q", header))
	}
	size, err := strconv.ParseInt(fields[2], 10, 64)
	if err != nil || size < 0 {
		return "", false, r.poisonLocked(fmt.Errorf("parse git cat-file size %q", fields[2]))
	}
	if fields[0] != objectSpec || fields[1] != expectedType || size != expectedSize {
		// info and contents share one process, so their resolved identity, type and
		// size must agree. Do not drain an unexpected body merely to salvage the
		// protocol: that is exactly the unbounded non-blob read this gate prevents.
		return "", false, r.poisonLocked(fmt.Errorf("git cat-file batch-command metadata changed between info and contents: info=%s %s %d contents=%s %s %d",
			objectSpec, expectedType, expectedSize, fields[0], fields[1], size))
	}
	if fields[1] != "blob" {
		return "", false, r.poisonLocked(fmt.Errorf("git cat-file batch-command returned non-blob contents after blob info: %s", fields[1]))
	}
	if r.maxBytes > 0 && size > r.maxBytes {
		var src io.Reader = io.LimitReader(r.stdout, size)
		var prefix []byte
		writers := make([]io.Writer, 0, 2)
		if selectPath := r.oversizePrefix; selectPath != nil && selectPath(oversizeKey) {
			prefix = make([]byte, 0, oversizeBlobPrefixCap)
			writers = append(writers, prefixCaptureWriter{buf: &prefix})
		}
		if scan := r.oversizeScan; scan != nil {
			// The same single pass the digest already makes: the scanner sees the bytes on their
			// way to being discarded, so relevance costs no extra read and no retained memory.
			writers = append(writers, oversizeScanWriter{path: oversizeKey, scan: scan})
		}
		if len(writers) > 0 {
			src = io.TeeReader(src, io.MultiWriter(writers...))
		}
		digest, err := filedigest.Stream(src)
		if err != nil {
			return "", false, r.poisonLocked(fmt.Errorf("stream oversized git blob: %w", err))
		}
		if digest.Bytes != size {
			return "", false, r.poisonLocked(fmt.Errorf("git cat-file blob body length %d, want %d", digest.Bytes, size))
		}
		trailing, err := r.stdout.ReadByte()
		if err != nil {
			return "", false, r.poisonLocked(fmt.Errorf("read git cat-file blob separator: %w", err))
		}
		if trailing != '\n' {
			return "", false, r.poisonLocked(fmt.Errorf("git cat-file blob missing trailing newline separator"))
		}
		if r.oversize == nil {
			r.oversize = map[string]OversizeBlob{}
		}
		r.oversize[oversizeKey] = OversizeBlob{Bytes: digest.Bytes, Hash: digest.Hash, Lines: digest.Lines, Prefix: string(prefix)}
		return "", false, nil
	}
	content := make([]byte, size)
	if _, err := io.ReadFull(r.stdout, content); err != nil {
		return "", false, r.poisonLocked(fmt.Errorf("read git cat-file blob body: %w", err))
	}
	trailing, err := r.stdout.ReadByte()
	if err != nil {
		return "", false, r.poisonLocked(fmt.Errorf("read git cat-file blob separator: %w", err))
	}
	if trailing != '\n' {
		return "", false, r.poisonLocked(fmt.Errorf("git cat-file blob missing trailing newline separator"))
	}
	return string(content), true, nil
}

// poisonLocked retires a batch-command session whose request/response boundary
// is no longer trustworthy. It preserves the first protocol error as the
// reader's stable result; later reads never write into a dead or desynchronized
// stream, and Close reaps the killed child while returning this original cause.
// r.mu must be held.
func (r *BatchFileReader) poisonLocked(err error) error {
	if r.poison != nil {
		return r.poison
	}
	r.poison = err
	if r.cmd.Process != nil {
		_ = r.cmd.Process.Kill()
	}
	return err
}

func (r *BatchFileReader) Close() error {
	r.mu.Lock()
	if r.closed {
		poison := r.poison
		r.mu.Unlock()
		return poison
	}
	r.closed = true
	if r.stopCommand != nil {
		defer r.stopCommand()
	}
	stdin := r.stdin
	poison := r.poison
	r.mu.Unlock()
	var closeErrors []error
	if err := stdin.Close(); err != nil {
		closeErrors = append(closeErrors, err)
	}
	if err := r.cmd.Wait(); err != nil {
		if poison != nil {
			// poisonLocked deliberately killed this child. The protocol cause is
			// actionable; "signal: killed" is only the cleanup mechanism.
			return poison
		}
		msg := strings.TrimSpace(r.stderr.String())
		if msg == "" {
			msg = err.Error()
		}
		closeErrors = append(closeErrors, fmt.Errorf("git cat-file --batch-command: %s", msg))
	}
	if poison != nil {
		return poison
	}
	return errors.Join(closeErrors...)
}

// LimitedFileReader performs repeated bounded reads from one immutable raw Git
// tree without spawning probes per file. Replace refs are ignored. Prime
// batches exact ls-tree metadata; ReadFile then asks a persistent content batch
// for the exact blob OIDs at or below the ceiling. Repository paths never enter
// that line-oriented protocol,
// so newline-bearing and trailing-carriage-return names cannot split or
// normalize a request. An unprimed path resolves the same metadata lazily.
type LimitedFileReader struct {
	ctx      context.Context
	repo     string
	rev      string
	maxBytes int64

	mu      sync.Mutex
	content *BatchFileReader
	primed  map[string]primedLimitedFile
	closed  bool

	componentMetadata          map[treeComponentMetadataKey]treeComponentMetadataResult
	componentMetadataProcesses int
	componentMetadataLookup    treeMetadataLookup
	deadline                   time.Time
	now                        func() time.Time
}

type primedLimitedFile struct {
	result     LimitedFileResult
	objectID   string
	objectType string
}

const (
	treeMetadataLiteralPrefix = ":(top,literal)"
	// ls-tree formats mode, type, object ID, and decimal size (or BAD) before
	// each path. SHA-256 object IDs need at most 64 bytes; 128 bytes leaves
	// generous room for every fixed field while putting a hard bound on a
	// malformed record before its path is retained.
	treeMetadataRecordOverheadMax = 128
)

// Normal paths use count- and argv-bounded metadata batches. Only a path too
// large for those batches enters component traversal. 256 leaves ample room
// for the existing 80-component compatibility case while bounding one
// adversarial reader (and therefore both sides of an Analyze call)
// independently of path depth/count.
const limitedFileComponentMetadataProcessLimit = 256

type treeComponentMetadataKey struct {
	treeOID   string
	component string
}

type treeComponentMetadataResult struct {
	entry primedLimitedFile
	found bool
}

type treeMetadataLookup func(
	context.Context,
	string,
	string,
	[]string,
) (map[string]primedLimitedFile, error)

// NewLimitedFileReader creates a lazy reader. No Git process starts until Prime
// or ReadFile, so an empty or extension-filtered range costs no subprocesses.
// rev must be immutable when metadata and content consistency matters.
func NewLimitedFileReader(ctx context.Context, repo, rev string, maxBytes int64) *LimitedFileReader {
	return &LimitedFileReader{
		ctx:                     ctx,
		repo:                    repo,
		rev:                     rev,
		maxBytes:                maxBytes,
		componentMetadataLookup: treeEntryMetadataBatch,
		now:                     time.Now,
	}
}

// SetDeadline bounds the component-by-component metadata traversal, and also
// stops Prime from starting further metadata batches once elapsed (checked
// between batches, not mid-batch: one already-started batch still runs to
// completion). A zero deadline restores the historical no-deadline behavior.
func (r *LimitedFileReader) SetDeadline(deadline time.Time) {
	r.mu.Lock()
	r.deadline = deadline
	r.mu.Unlock()
}

// Prime resolves exact tree-entry metadata for a bounded group of paths. Unlike
// cat-file, ls-tree identifies a gitlink from its tree mode even when the
// referenced commit object is absent from the superproject object database.
// Literal pathspec batches keep unusual names inert and bound argv size.
func (r *LimitedFileReader) Prime(paths []string) error {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.closed {
		return errors.New("limited Git file reader is closed")
	}
	if len(paths) == 0 {
		return nil
	}
	// Argument validity is independent of the traversal budget. Validate the
	// complete batch before an elapsed deadline can classify untouched input as
	// merely unaddressable and thereby change the API's fail-fast contract.
	for _, path := range paths {
		if err := validateLimitedFilePath(path); err != nil {
			return err
		}
	}
	if r.primed == nil {
		r.primed = make(map[string]primedLimitedFile, len(paths))
	}
	for start := 0; start < len(paths); {
		// An unbounded candidate list otherwise runs every batch to completion
		// before the caller's overBudget check ever sees it: SetDeadline only
		// bounded the exceptional component-by-component path above. Once the
		// deadline elapses, stop starting new metadata subprocesses and mark
		// every remaining path unaddressable instead, exactly like the
		// component traversal's own deadline refusal.
		if r.deadlineReached() {
			for _, path := range paths[start:] {
				if _, already := r.primed[path]; !already {
					r.primed[path] = unaddressableLimitedFile()
				}
			}
			return nil
		}
		// A rare over-limit full path is resolved one tree component at a time.
		// No command receives the whole path, while the final exact blob OID can
		// still use the persistent content batch.
		if len(treeMetadataLiteralPrefix)+len(paths[start]) > literalPathspecBatchBytes {
			entry, found, err := r.treeEntryMetadataByComponents(paths[start])
			if err != nil {
				return err
			}
			if !found {
				entry = primedLimitedFile{result: LimitedFileResult{Status: LimitedFileMissing}}
			}
			r.primed[paths[start]] = entry
			start++
			continue
		}
		end := treeMetadataBatchEnd(paths, start)
		entries, err := treeEntryMetadataBatch(r.ctx, r.repo, r.rev, paths[start:end])
		if err != nil {
			return err
		}
		for _, path := range paths[start:end] {
			r.primed[path] = primedLimitedFile{result: LimitedFileResult{Status: LimitedFileMissing}}
		}
		for path, entry := range entries {
			r.primed[path] = entry
		}
		start = end
	}
	return nil
}

func treeEntryMetadata(ctx context.Context, repo, rev, path string) (primedLimitedFile, bool, error) {
	reader := NewLimitedFileReader(ctx, repo, rev, 0)
	return reader.treeEntryMetadata(path)
}

func (r *LimitedFileReader) treeEntryMetadata(path string) (primedLimitedFile, bool, error) {
	if len(treeMetadataLiteralPrefix)+len(path) > literalPathspecBatchBytes {
		return r.treeEntryMetadataByComponents(path)
	}
	entries, err := treeEntryMetadataBatch(r.ctx, r.repo, r.rev, []string{path})
	if err != nil {
		return primedLimitedFile{}, false, err
	}
	entry, found := entries[path]
	return entry, found, nil
}

// treeEntryMetadataByComponents resolves a deep path without ever placing the
// full repository-controlled string in argv. Each intermediate entry must be a
// tree; its immutable OID becomes the root of the next exact one-component
// lookup. Resolved (tree OID, component) pairs are cached across paths, and
// uncached lookups stop at the reader's process allowance or deadline.
func (r *LimitedFileReader) treeEntryMetadataByComponents(path string) (primedLimitedFile, bool, error) {
	if err := validateLimitedFilePath(path); err != nil {
		return primedLimitedFile{}, false, err
	}
	components := strings.Split(path, "/")
	currentTree := r.rev
	for i, component := range components {
		if len(treeMetadataLiteralPrefix)+len(component) > literalPathspecBatchBytes {
			return unaddressableLimitedFile(), true, nil
		}
		metadata, addressable, err := r.componentEntryMetadata(currentTree, component)
		if err != nil {
			return primedLimitedFile{}, false, err
		}
		if !addressable {
			return unaddressableLimitedFile(), true, nil
		}
		if !metadata.found {
			return primedLimitedFile{}, false, nil
		}
		if i == len(components)-1 {
			return metadata.entry, true, nil
		}
		if metadata.entry.objectType != "tree" {
			return primedLimitedFile{}, false, nil
		}
		currentTree = metadata.entry.objectID
	}
	return primedLimitedFile{}, false, nil
}

func (r *LimitedFileReader) componentEntryMetadata(
	treeOID, component string,
) (treeComponentMetadataResult, bool, error) {
	key := treeComponentMetadataKey{treeOID: treeOID, component: component}
	if metadata, ok := r.componentMetadata[key]; ok {
		return metadata, true, nil
	}
	if r.componentMetadataProcesses >= limitedFileComponentMetadataProcessLimit || r.deadlineReached() {
		return treeComponentMetadataResult{}, false, nil
	}
	r.componentMetadataProcesses++
	entries, err := r.componentMetadataLookup(r.ctx, r.repo, treeOID, []string{component})
	if err != nil {
		return treeComponentMetadataResult{}, false, err
	}
	entry, found := entries[component]
	metadata := treeComponentMetadataResult{entry: entry, found: found}
	if r.componentMetadata == nil {
		r.componentMetadata = make(map[treeComponentMetadataKey]treeComponentMetadataResult)
	}
	r.componentMetadata[key] = metadata
	return metadata, true, nil
}

func (r *LimitedFileReader) deadlineReached() bool {
	if r.deadline.IsZero() {
		return false
	}
	now := r.now
	if now == nil {
		now = time.Now
	}
	return !now().Before(r.deadline)
}

func unaddressableLimitedFile() primedLimitedFile {
	return primedLimitedFile{result: LimitedFileResult{Status: LimitedFileUnaddressable}}
}

// treeMetadataBatchEnd keeps each ls-tree invocation prefix-free as well as
// count- and argv-bounded. Combining an ancestor tree path with one of its
// descendants makes ls-tree recursively expand the ancestor; splitting them
// preserves the command's one-record-per-exact-path memory bound.
func treeMetadataBatchEnd(paths []string, start int) int {
	end := start
	pathspecBytes := 0
	for end < len(paths) && end-start < literalPathspecBatchCount {
		next := paths[end]
		nextBytes := len(treeMetadataLiteralPrefix) + len(next)
		if end > start && pathspecBytes+nextBytes > literalPathspecBatchBytes {
			break
		}
		conflicts := false
		for _, batched := range paths[start:end] {
			if treePathsOverlap(batched, next) {
				conflicts = true
				break
			}
		}
		if conflicts {
			break
		}
		pathspecBytes += nextBytes
		end++
	}
	return end
}

func treePathsOverlap(left, right string) bool {
	return left == right ||
		strings.HasPrefix(left, right+"/") ||
		strings.HasPrefix(right, left+"/")
}

func treeEntryMetadataBatch(ctx context.Context, repo, rev string, paths []string) (result map[string]primedLimitedFile, err error) {
	// Killing Git can surface as an exit status or a truncated pipe read,
	// especially on Windows. Preserve the cancellation identity at this
	// subprocess boundary, as runWithStderr does for ordinary Git commands.
	defer func() {
		if err != nil && ctx.Err() != nil {
			err = ctx.Err()
		}
	}()
	if rev == "" || strings.HasPrefix(rev, "-") || strings.ContainsRune(rev, 0) {
		return nil, fmt.Errorf("invalid treeish %q", rev)
	}
	if len(paths) > literalPathspecBatchCount {
		return nil, fmt.Errorf("git tree metadata input exceeds %d paths", literalPathspecBatchCount)
	}
	if len(paths) == 0 {
		return map[string]primedLimitedFile{}, nil
	}
	args := []string{"ls-tree", "-z", "-l", "--full-name", rev, "--"}
	known := make(map[string]struct{}, len(paths))
	pathspecBytes := 0
	expectedOutputBytes := 0
	for _, path := range paths {
		if err := validateLimitedFilePath(path); err != nil {
			return nil, err
		}
		pathspecBytes += len(treeMetadataLiteralPrefix) + len(path)
		if pathspecBytes > literalPathspecBatchBytes {
			return nil, fmt.Errorf("git tree metadata pathspecs exceed %d bytes", literalPathspecBatchBytes)
		}
		args = append(args, treeMetadataLiteralPrefix+path)
		known[path] = struct{}{}
		expectedOutputBytes += len(path) + treeMetadataRecordOverheadMax
	}
	cmd, cmdStop := newCmd(ctx, repo, "git", args...)
	defer cmdStop()
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	launch, err := preparePathOutputCommand(cmd)
	if err != nil {
		return nil, fmt.Errorf("git ls-tree metadata: %w", err)
	}
	defer launch.close()
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return nil, fmt.Errorf("git ls-tree metadata pipe: %w", err)
	}
	commandlimit.CloseOnCancel(cmd, stdout)
	job, err := launch.start(cmd)
	if err != nil {
		message := strings.TrimSpace(stderr.String())
		if message == "" {
			message = err.Error()
		}
		// Same context-vs-signal ambiguity as the Wait path below.
		if ctxErr := ctx.Err(); ctxErr != nil {
			return nil, fmt.Errorf("git ls-tree metadata: %s: %w", message, ctxErr)
		}
		return nil, fmt.Errorf("git ls-tree metadata: %s", message)
	}
	defer job.close()

	entries := make(map[string]primedLimitedFile, len(paths))
	outputCount := 0
	outputBytes := 0
	reader := bufio.NewReaderSize(stdout, literalPathspecBatchBytes+treeMetadataRecordOverheadMax)
	for {
		record, readErr := reader.ReadSlice(0)
		if errors.Is(readErr, bufio.ErrBufferFull) {
			stopPathOutputCommand(cmd, stdout, job)
			return nil, fmt.Errorf(
				"git ls-tree returned a metadata record longer than %d bytes",
				literalPathspecBatchBytes+treeMetadataRecordOverheadMax,
			)
		}
		if len(record) == 0 && errors.Is(readErr, io.EOF) {
			waitErr := cmd.Wait()
			if waitErr != nil {
				message := strings.TrimSpace(stderr.String())
				if message == "" {
					message = waitErr.Error()
				}
				// A subprocess killed because THIS context ended reports the signal,
				// not the reason (see the note on run()): Wait returns "signal: killed"
				// and a caller that set a deadline could not distinguish its own expiry
				// from a Git failure. Carry the context's error alongside Git's message
				// so errors.Is(err, context.DeadlineExceeded) holds while stderr stays
				// readable.
				if ctxErr := ctx.Err(); ctxErr != nil {
					return nil, fmt.Errorf("git ls-tree metadata: %s: %w", message, ctxErr)
				}
				return nil, fmt.Errorf("git ls-tree metadata: %s", message)
			}
			return entries, nil
		}
		if len(record) == 0 || record[len(record)-1] != 0 {
			stopPathOutputCommand(cmd, stdout, job)
			return nil, errors.New("git ls-tree returned non-NUL-terminated metadata")
		}
		record = record[:len(record)-1]
		tab := bytes.IndexByte(record, '\t')
		if tab < 0 {
			stopPathOutputCommand(cmd, stdout, job)
			return nil, errors.New("git ls-tree returned malformed metadata")
		}
		fields := strings.Fields(string(record[:tab]))
		if len(fields) != 4 {
			stopPathOutputCommand(cmd, stdout, job)
			return nil, fmt.Errorf("git ls-tree returned malformed metadata header %q", record[:tab])
		}
		path := string(record[tab+1:])
		if _, ok := known[path]; !ok {
			stopPathOutputCommand(cmd, stdout, job)
			return nil, fmt.Errorf("git ls-tree returned unexpected path %q", path)
		}
		if _, duplicate := entries[path]; duplicate {
			stopPathOutputCommand(cmd, stdout, job)
			return nil, fmt.Errorf("git ls-tree returned duplicate path %q", path)
		}
		outputCount++
		outputBytes += len(record) + 1
		if outputCount > len(known) || outputCount > literalPathspecBatchCount {
			stopPathOutputCommand(cmd, stdout, job)
			return nil, fmt.Errorf("git ls-tree returned more than %d metadata records", len(known))
		}
		if outputBytes > expectedOutputBytes {
			stopPathOutputCommand(cmd, stdout, job)
			return nil, fmt.Errorf("git ls-tree returned more than %d metadata bytes", expectedOutputBytes)
		}
		if fields[1] != "blob" {
			entries[path] = primedLimitedFile{
				result:     LimitedFileResult{Status: LimitedFileNonBlob},
				objectID:   fields[2],
				objectType: fields[1],
			}
			continue
		}
		// With -l, Git uses the exact sentinel BAD when a listed blob object
		// cannot be inspected (for example, a tree references a missing object).
		// The tree entry is still authoritative and recoverable as one unreadable
		// file. Keep every other unexpected size a hard protocol error.
		if fields[3] == "BAD" {
			entries[path] = primedLimitedFile{
				result:     LimitedFileResult{Status: LimitedFileUnreadable},
				objectID:   fields[2],
				objectType: fields[1],
			}
			continue
		}
		size, err := strconv.ParseInt(fields[3], 10, 64)
		if err != nil || size < 0 {
			stopPathOutputCommand(cmd, stdout, job)
			return nil, fmt.Errorf("parse git ls-tree blob size %q for %q", fields[3], path)
		}
		entries[path] = primedLimitedFile{
			result:     LimitedFileResult{Status: LimitedFileContent, Bytes: size},
			objectID:   fields[2],
			objectType: fields[1],
		}
		if readErr != nil {
			stopPathOutputCommand(cmd, stdout, job)
			return nil, fmt.Errorf("read git ls-tree metadata: %w", readErr)
		}
	}
}

// ReadFile returns one typed bounded result. Oversized blobs are answered from
// metadata and are never sent to the content batch.
func (r *LimitedFileReader) ReadFile(path string) (LimitedFileResult, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.closed {
		return LimitedFileResult{}, errors.New("limited Git file reader is closed")
	}
	entry, primed := r.primed[path]
	if !primed {
		var found bool
		var err error
		entry, found, err = r.treeEntryMetadata(path)
		if err != nil {
			return LimitedFileResult{}, err
		}
		if !found {
			entry = primedLimitedFile{result: LimitedFileResult{Status: LimitedFileMissing}}
		}
		if r.primed == nil {
			r.primed = make(map[string]primedLimitedFile)
		}
		r.primed[path] = entry
	}
	result := entry.result
	if result.Status != LimitedFileContent {
		return result, nil
	}
	if r.maxBytes > 0 && result.Bytes > r.maxBytes {
		result.Status = LimitedFileOversize
		return result, nil
	}
	if r.content == nil {
		content, err := NewBatchFileReader(r.ctx, r.repo, r.rev)
		if err != nil {
			return LimitedFileResult{}, err
		}
		content.SetMaxBytes(r.maxBytes)
		r.content = content
	}
	content, ok, err := r.content.readKnownBlobObjectID(entry.objectID, path)
	if err != nil {
		return LimitedFileResult{}, err
	}
	if !ok {
		if oversize, exists := r.content.OversizeBlob(path); exists {
			return LimitedFileResult{Status: LimitedFileOversize, Bytes: oversize.Bytes}, nil
		}
		// Metadata already established an exact blob entry. A missing exact OID
		// therefore means its object became unavailable, not that the tree path
		// was absent.
		return LimitedFileResult{Status: LimitedFileUnreadable}, nil
	}
	result.Content = content
	result.Bytes = int64(len(content))
	return result, nil
}

// Close stops any lazy batches that were started.
func (r *LimitedFileReader) Close() error {
	r.mu.Lock()
	if r.closed {
		r.mu.Unlock()
		return nil
	}
	r.closed = true
	content := r.content
	r.mu.Unlock()
	if content != nil {
		return content.Close()
	}
	return nil
}

func RemoteURLs(ctx context.Context, repo string) ([]string, error) {
	out, err := run(ctx, repo, "git", "config", "--get-regexp", `^remote\..*\.url$`)
	if err != nil {
		return nil, err
	}
	return parseRemoteURLs(out), nil
}

// RemoteURLsStrict is RemoteURLs that tells "no remote is configured" apart from a failure: git
// config exits 1 with no output when nothing matches, and that is (nil, nil). Every other failure,
// including a cancelled ctx, is an error. RemoteURLs reports both as an error.
func RemoteURLsStrict(ctx context.Context, repo string) ([]string, error) {
	args := []string{"config", "--get-regexp", `^remote\..*\.url$`}
	stdout, stderr, err := runWithStderr(ctx, repo, "git", args...)
	if err != nil {
		var exitError *exec.ExitError
		if ctx.Err() == nil && errors.As(err, &exitError) && exitError.ExitCode() == 1 && stdout == "" && stderr == "" {
			return nil, nil
		}
		return nil, fmt.Errorf("git %s: %w", strings.Join(args, " "), err)
	}
	return parseRemoteURLs(stdout), nil
}

// parseRemoteURLs reads `git config --get-regexp` output: origin's URL first, then the rest in
// config order.
func parseRemoteURLs(out string) []string {
	origin := ""
	var urls []string
	for _, line := range strings.Split(strings.TrimSpace(out), "\n") {
		fields := strings.Fields(line)
		if len(fields) < 2 {
			continue
		}
		key := fields[0]
		url := fields[1]
		if key == "remote.origin.url" {
			origin = url
			continue
		}
		urls = append(urls, url)
	}
	if origin != "" {
		urls = append([]string{origin}, urls...)
	}
	return urls
}

func run(ctx context.Context, dir, name string, args ...string) (string, error) {
	stdout, stderr, err := runWithStderr(ctx, dir, name, args...)
	if err != nil {
		msg := stderr
		if msg == "" {
			msg = err.Error()
		}
		// A subprocess killed because THIS context ended reports the signal, not
		// the reason: exec.CommandContext kills the child and Wait returns
		// "signal: killed" (or the platform's equivalent), so a caller that set a
		// deadline cannot tell its own expiry from a Git failure. The context's
		// error is carried alongside Git's message rather than replacing it, so
		// errors.Is(err, context.DeadlineExceeded) holds while the argv and
		// stderr a reader needs stay in the text. Only added when the context
		// actually ended, so an ordinary Git failure is unchanged.
		if ctxErr := ctx.Err(); ctxErr != nil {
			return "", fmt.Errorf("%s %s: %s: %w", name, strings.Join(args, " "), msg, ctxErr)
		}
		return "", fmt.Errorf("%s %s: %s", name, strings.Join(args, " "), msg)
	}
	return stdout, nil
}

const (
	rawGitObjectsEnv = "GIT_NO_REPLACE_OBJECTS=1"
	// noLazyFetchEnv is the guard that keeps a partial clone offline: in Git
	// 2.45.1+ (and the 2.39.4-2.44.1 backports; git/git@7b70e9efb18c)
	// promisor-remote.c fetch_objects() checks it before spawning `git fetch`,
	// so a missing promised object is a local read failure and the promisor URL
	// is never opened. This package's floor is Git 2.36 (cat-file
	// --batch-command), and other releases -- 2.45.0 included, whose rename
	// prefetch ignores the variable -- can still start the fetch, so the
	// repository metadata preflight admits partial-clone/promisor configuration
	// only when LazyFetchGuard proves the Git honours it.
	noLazyFetchEnv = "GIT_NO_LAZY_FETCH=1"
	// noTransportProtocolEnv is a second, independent no-egress guard for every
	// transport and remote helper. It is not sufficient on its own for partial
	// clones: a Git that starts the lazy fetch can stat a local/UNC promisor URL
	// before it applies the protocol allowlist. This tool never intentionally
	// fetches, clones, or pushes, so blocking every protocol costs it nothing.
	noTransportProtocolEnv = "GIT_ALLOW_PROTOCOL="
	// Listing and object inspection are read-only. Disable optional lock and
	// index-refresh writes even when repository configuration would request one.
	noOptionalLocksEnv = "GIT_OPTIONAL_LOCKS=0"
	// Repository-local configuration is still needed for structural settings
	// such as object format, ref storage, and linked worktrees. Everything that
	// can make the read-only commands below consult a caller-selected external
	// file or executable is instead pinned at command scope. Local include
	// directives are rejected by the metadata preflight before any Git command
	// starts; global and system configuration are disabled below.
	gitPinnedConfigCount            = 7
	gitConfigFSMonitorKeyEnv        = "GIT_CONFIG_KEY_0=core.fsmonitor"
	gitConfigFSMonitorValueEnv      = "GIT_CONFIG_VALUE_0=false"
	gitConfigLogSignatureKeyEnv     = "GIT_CONFIG_KEY_1=log.showSignature"
	gitConfigLogSignatureValueEnv   = "GIT_CONFIG_VALUE_1=false"
	gitConfigExcludesFileKeyEnv     = "GIT_CONFIG_KEY_2=core.excludesFile"
	gitConfigExcludesFileValueEnv   = "GIT_CONFIG_VALUE_2="
	gitConfigAttributesFileKeyEnv   = "GIT_CONFIG_KEY_3=core.attributesFile"
	gitConfigAttributesFileValueEnv = "GIT_CONFIG_VALUE_3="
	gitConfigSubmoduleRecurseKeyEnv = "GIT_CONFIG_KEY_4=submodule.recurse"
	gitConfigSubmoduleRecurseValEnv = "GIT_CONFIG_VALUE_4=false"
	gitConfigLogMailmapKeyEnv       = "GIT_CONFIG_KEY_5=log.mailmap"
	gitConfigLogMailmapValueEnv     = "GIT_CONFIG_VALUE_5=false"
	gitConfigDiffOrderFileKeyEnv    = "GIT_CONFIG_KEY_6=diff.orderFile"
	gitCommandWaitDelay             = time.Second
	gitCommandTimeout               = 15 * time.Second
	gitScanTimeout                  = 15 * time.Minute
)

// A streaming scan shares its deadline with consumers of the pipe. Allow
// the same window as a snapshot worker, including on a cold filesystem.
// Inspect only the subcommand and the global options used by this package.
func gitCommandLimit(args []string) time.Duration {
	for len(args) > 0 {
		switch args[0] {
		case "--no-optional-locks":
			args = args[1:]
		case "-c":
			if len(args) < 2 {
				return gitCommandTimeout
			}
			args = args[2:]
		case "ls-files", "ls-tree", "grep", "check-attr", "diff-tree", "rev-list", "diff":
			return gitScanTimeout
		case "log":
			if len(args) > 1 && args[1] == "-1" {
				return gitCommandTimeout
			}
			return gitScanTimeout
		case "cat-file":
			if len(args) > 1 && args[1] == "--batch-command" {
				return gitScanTimeout
			}
			return gitCommandTimeout
		default:
			return gitCommandTimeout
		}
	}
	return gitCommandTimeout
}

// newGitCmdWithCallerLocale builds the git-grep subprocesses whose
// case-folding must retain the caller's locale, and the attribute check
// (AttributeBinaryPaths) that must read attributes as those greps do. Like every other production Git
// subprocess in this package, it disables replace refs: exact tree/object IDs
// are the immutable snapshot boundary, regardless of later refs/replace edits.
// It also disables lazy fetching. Production entrypoints admit a partial
// clone only when LazyFetchGuard proves the runtime Git honours that guard;
// the Git 2.36 compatibility floor predates it.
func newGitCmdWithCallerLocale(ctx context.Context, dir string, args ...string) (*exec.Cmd, context.CancelFunc) {
	ctx, stop := commandlimit.Bound(ctx, "git", gitCommandLimit(args))
	cmd := exec.CommandContext(ctx, "git", args...)
	commandlimit.Guard(ctx, cmd)
	cmd.Dir = dir
	// Bound Wait when Git exits but a child process inherited one of the pipes.
	// This matters especially on Windows, where killing Git does not necessarily
	// close an orphan-held stderr handle promptly.
	cmd.WaitDelay = gitCommandWaitDelay
	// Cmd.Environ observes Dir and updates PWD accordingly. Repository-selection
	// environment is stripped before the fixed guards are appended: --repo must
	// name the repository Git opens, rather than an inherited GIT_DIR or object
	// store silently replacing it.
	cmd.Env = gitSubprocessEnvironment(cmd.Environ(), dir)
	HideConsoleWindow(cmd)
	return cmd, stop
}

// gitRepositoryEnvironment contains Git's repository-local environment
// variables (`git rev-parse --local-env-vars`) plus the command guards this
// package pins below. Repository selectors are not meaningful to a provider
// subprocess because every call already receives an explicit working directory;
// inheriting one would let the caller replace the repository, index, worktree,
// object store, refs or config observed for an unrelated --repo path. Guard
// variables are removed before their fixed replacements are appended because
// subprocess safety must not depend on duplicate-key resolution semantics.
// GIT_CONFIG_KEY_n and GIT_CONFIG_VALUE_n accompany GIT_CONFIG_COUNT
// but are filtered by prefix too so the child never receives a partial injected
// configuration if Git's handling changes. GIT_TRACE* is also filtered by prefix:
// Git accepts arbitrary filesystem and socket trace targets, including UNC paths
// on Windows, so inherited tracing would violate the provider's no-egress boundary.
// Git for Windows opens GIT_REDIRECT_{STDIN,STDOUT,STDERR} before Git's main
// function, and Git probes GIT_TEXTDOMAINDIR during gettext setup before command
// dispatch, so those paths are stripped for the same reason.
var gitRepositoryEnvironment = map[string]struct{}{
	"GIT_ALTERNATE_OBJECT_DIRECTORIES": {},
	"GIT_ALLOW_PROTOCOL":               {},
	"GIT_ATTR_NOSYSTEM":                {},
	"GIT_ATTR_SOURCE":                  {},
	"GIT_COMMON_DIR":                   {},
	"GIT_CONFIG":                       {},
	"GIT_CONFIG_COUNT":                 {},
	"GIT_CONFIG_GLOBAL":                {},
	"GIT_CONFIG_NOSYSTEM":              {},
	"GIT_CONFIG_PARAMETERS":            {},
	"GIT_CONFIG_SYSTEM":                {},
	"GIT_CEILING_DIRECTORIES":          {},
	"GIT_DIR":                          {},
	"GIT_DISCOVERY_ACROSS_FILESYSTEM":  {},
	"GIT_GRAFT_FILE":                   {},
	"GIT_GLOB_PATHSPECS":               {},
	"GIT_IMPLICIT_WORK_TREE":           {},
	"GIT_ICASE_PATHSPECS":              {},
	"GIT_INDEX_FILE":                   {},
	"GIT_LITERAL_PATHSPECS":            {},
	"GIT_NAMESPACE":                    {},
	"GIT_NOGLOB_PATHSPECS":             {},
	"GIT_NO_LAZY_FETCH":                {},
	"GIT_NO_REPLACE_OBJECTS":           {},
	"GIT_OBJECT_DIRECTORY":             {},
	"GIT_OPTIONAL_LOCKS":               {},
	"GIT_PREFIX":                       {},
	"GIT_REPLACE_REF_BASE":             {},
	"GIT_SHALLOW_FILE":                 {},
	"GIT_TERMINAL_PROMPT":              {},
	"GIT_TEXTDOMAINDIR":                {},
	"GIT_WORK_TREE":                    {},
}

func sanitizedGitEnvironment(env []string) []string {
	clean := make([]string, 0, len(env))
	for _, entry := range env {
		key, _, _ := strings.Cut(entry, "=")
		canonicalKey := strings.ToUpper(key)
		if _, remove := gitRepositoryEnvironment[canonicalKey]; remove ||
			strings.HasPrefix(canonicalKey, "GIT_CONFIG_KEY_") ||
			strings.HasPrefix(canonicalKey, "GIT_CONFIG_VALUE_") ||
			strings.HasPrefix(canonicalKey, "GIT_TRACE") ||
			strings.HasPrefix(canonicalKey, "GIT_REDIRECT_") {
			continue
		}
		clean = append(clean, entry)
	}
	return clean
}

func gitSubprocessEnvironment(env []string, dir string) []string {
	safeDirectories := gitSafeDirectoryValues(dir)
	clean := append(
		sanitizedGitEnvironment(env),
		rawGitObjectsEnv,
		noLazyFetchEnv,
		noTransportProtocolEnv,
		noOptionalLocksEnv,
		"GIT_CONFIG_NOSYSTEM=1",
		"GIT_CONFIG_GLOBAL="+os.DevNull,
		"GIT_CONFIG_SYSTEM="+os.DevNull,
		"GIT_ATTR_NOSYSTEM=1",
		"GIT_TERMINAL_PROMPT=0",
		"GIT_CONFIG_COUNT="+strconv.Itoa(gitPinnedConfigCount+len(safeDirectories)),
		gitConfigFSMonitorKeyEnv,
		gitConfigFSMonitorValueEnv,
		gitConfigLogSignatureKeyEnv,
		gitConfigLogSignatureValueEnv,
		gitConfigExcludesFileKeyEnv,
		gitConfigExcludesFileValueEnv,
		gitConfigAttributesFileKeyEnv,
		gitConfigAttributesFileValueEnv,
		gitConfigSubmoduleRecurseKeyEnv,
		gitConfigSubmoduleRecurseValEnv,
		gitConfigLogMailmapKeyEnv,
		gitConfigLogMailmapValueEnv,
		gitConfigDiffOrderFileKeyEnv,
		"GIT_CONFIG_VALUE_6="+os.DevNull,
	)
	for index, directory := range safeDirectories {
		configIndex := gitPinnedConfigCount + index
		clean = append(clean,
			"GIT_CONFIG_KEY_"+strconv.Itoa(configIndex)+"=safe.directory",
			"GIT_CONFIG_VALUE_"+strconv.Itoa(configIndex)+"="+directory,
		)
	}
	return clean
}

// gitSafeDirectoryValues returns exactly the paths Git can select while
// discovering a repository from dir. safe.directory is only honored in
// protected configuration; disabling inherited global and system config would
// otherwise make an intentionally shared checkout unusable. Supplying these
// values at command scope keeps that support without using safe.directory=*,
// which would authorize repositories unrelated to the explicitly selected
// command directory.
//
// Include dir itself for a worktree root or bare repository, then each parent
// for callers that select a worktree subdirectory. Also include the physical
// path and its parents: Git compares the discovered repository's canonical path,
// so lexical ancestors alone cannot authorize a checkout reached through a
// symlink or junction. If Abs or physical-path resolution fails, retain only
// the candidates resolved so far and let Git fail closed on an ownership mismatch.
func gitSafeDirectoryValues(dir string) []string {
	directory, err := filepath.Abs(dir)
	if err != nil {
		return nil
	}
	directory = filepath.Clean(directory)
	values := make([]string, 0, 16)
	seen := make(map[string]struct{}, 16)
	appendAncestors := func(candidate string) {
		for {
			if _, exists := seen[candidate]; !exists {
				seen[candidate] = struct{}{}
				values = append(values, candidate)
			}
			parent := filepath.Dir(candidate)
			if parent == candidate {
				return
			}
			candidate = parent
		}
	}
	appendAncestors(directory)
	if physical, resolveErr := gitPhysicalDirectory(directory); resolveErr == nil {
		appendAncestors(filepath.Clean(physical))
	}
	return values
}

// newCmd builds the exec.Cmd used by subprocesses whose diagnostics must be
// stable. It pins the subprocess locale to C (LC_ALL=C overrides LANG and any
// LC_*; LANG=C is set as a belt-and-braces default) so git's stderr messages
// are always the English ones our error classification matches — e.g.
// ShowFile's absent-file detection would otherwise break under a non-English
// git locale. It also disables replace refs for every Git command, so an exact
// tree or object ID keeps raw-object semantics across separate subprocesses.
// The git-grep paths above preserve caller locale while applying the same raw
// object rule.
//
// It also disables lazy fetching for every Git command: this provider
// advertises no-egress execution, but a partial clone with a promisor remote
// configured will otherwise have Git silently contact that remote to fill in
// any object a command here asks about (ls-tree -l's per-blob size lookup is
// exactly such a command). With lazy fetch disabled, Git reports a missing
// promised object as a per-entry failure instead of fetching it — ls-tree -l
// prints its "BAD" sentinel for a blob it cannot size, which callers already
// classify as LimitedFileUnreadable rather than treating as an error.
// Production metadata preflight admits active promisor configuration only when
// LazyFetchGuard proves the runtime Git honours GIT_NO_LAZY_FETCH, because any
// other Git can inspect a local/UNC URL before applying GIT_ALLOW_PROTOCOL; see
// noLazyFetchEnv and noTransportProtocolEnv.
func newCmd(ctx context.Context, dir, name string, args ...string) (*exec.Cmd, context.CancelFunc) {
	ctx, stop := commandlimit.Bound(ctx, name, gitCommandLimit(args))
	cmd := exec.CommandContext(ctx, name, args...)
	commandlimit.Guard(ctx, cmd)
	cmd.Dir = dir
	// Bound Wait after cancellation or process exit when a descendant retains a
	// subprocess pipe. All production Git commands are constructed here or by
	// newGitCmdWithCallerLocale, so malformed-output retirement cannot hang.
	cmd.WaitDelay = gitCommandWaitDelay
	// Cmd.Environ observes Dir and updates PWD accordingly. Starting from
	// os.Environ would leave child processes with the parent's stale PWD.
	env := cmd.Environ()
	if name == "git" {
		env = gitSubprocessEnvironment(env, dir)
	}
	cmd.Env = append(env, "LC_ALL=C", "LANG=C")
	HideConsoleWindow(cmd)
	return cmd, stop
}

// runWithStderr runs a command and returns its stdout and trimmed stderr
// separately, so callers can classify failures against git's own message
// without the wrapped error text (which echoes the argv, including paths).
func runWithStderr(ctx context.Context, dir, name string, args ...string) (string, string, error) {
	cmd, cmdStop := newCmd(ctx, dir, name, args...)
	defer cmdStop()
	var stdout bytes.Buffer
	var stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	err := cmd.Run()
	if err != nil && ctx.Err() != nil {
		err = ctx.Err()
	}
	return stdout.String(), strings.TrimSpace(stderr.String()), err
}

// oversizeScanWriter adapts a chunk callback to io.Writer so it can sit in the TeeReader on the
// oversize path. Write must not retain p, and the callback is documented not to.
type oversizeScanWriter struct {
	path string
	scan func(path string, chunk []byte)
}

func (w oversizeScanWriter) Write(p []byte) (int, error) {
	w.scan(w.path, p)
	return len(p), nil
}
