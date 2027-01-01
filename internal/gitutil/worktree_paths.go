package gitutil

import (
	"bufio"
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"

	"github.com/entireio/entire-graph/internal/commandlimit"
)

const (
	literalPathspecBatchCount = 128
	// Windows CreateProcess limits the complete command line to 32,767 UTF-16
	// code units. Go quoting can nearly double a path argument, so 15 KiB plus
	// two quote characters per path leaves over 1 KiB for Git's executable,
	// fixed flags, and a commit ID without requiring stdin pathspec support.
	literalPathspecBatchBytes        = 15 << 10
	literalPathOutputMaxPathBytes    = 4096
	nestedIgnorePathMaxBytes         = 4096
	nestedIgnoreCandidateMaxCount    = 512
	nestedIgnoreCandidateMaxAllBytes = nestedIgnoreCandidateMaxCount * nestedIgnorePathMaxBytes
)

// TreeContainsPaths returns the exact file-like members of paths present in
// treeish. That includes blobs and gitlinks, which the provider's recursive
// tree listing also carries, but not directory tree entries. Literal pathspecs
// keep metacharacters inert, and non-recursive ls-tree emits at most one record
// per requested path instead of expanding directory names. Paths are resolved
// relative to repo, matching ListFiles and the provider when --repo names a
// repository subdirectory.
func TreeContainsPaths(ctx context.Context, repo, treeish string, paths []string) (map[string]struct{}, error) {
	result := make(map[string]struct{})
	for start := 0; start < len(paths); {
		end := literalPathspecBatchEnd(paths, start)
		batch, err := treeBlobMembersBatch(ctx, repo, treeish, paths[start:end])
		if err != nil {
			return nil, err
		}
		for path := range batch {
			result[path] = struct{}{}
		}
		start = end
	}
	return result, nil
}

func treeBlobMembersBatch(
	ctx context.Context,
	repo, treeish string,
	paths []string,
) (map[string]struct{}, error) {
	if treeish == "" || strings.HasPrefix(treeish, "-") || strings.ContainsRune(treeish, 0) {
		return nil, fmt.Errorf("invalid treeish %q", treeish)
	}
	args := []string{"ls-tree", "-z", treeish, "--"}
	known := make(map[string]struct{}, len(paths))
	for _, path := range paths {
		args = append(args, ":(literal)"+path)
		known[path] = struct{}{}
	}
	cmd, cmdStop := newCmd(ctx, repo, "git", args...)
	defer cmdStop()
	var stdout bytes.Buffer
	var stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	if err := cmd.Run(); err != nil {
		message := strings.TrimSpace(stderr.String())
		if message == "" {
			message = err.Error()
		}
		return nil, fmt.Errorf("git ls-tree literal membership probe: %s", message)
	}
	data := stdout.Bytes()
	if len(data) > 0 && data[len(data)-1] != 0 {
		return nil, errors.New("git ls-tree returned malformed membership output")
	}
	result := make(map[string]struct{})
	for _, record := range bytes.Split(data, []byte{0}) {
		if len(record) == 0 {
			continue
		}
		tab := bytes.IndexByte(record, '\t')
		if tab < 0 {
			return nil, errors.New("git ls-tree returned a malformed membership record")
		}
		header := strings.Fields(string(record[:tab]))
		if len(header) != 3 {
			return nil, errors.New("git ls-tree returned a malformed membership header")
		}
		member := string(record[tab+1:])
		if _, ok := known[member]; !ok {
			return nil, fmt.Errorf("git ls-tree returned unexpected path %q", member)
		}
		if header[1] == "blob" || header[1] == "commit" {
			result[member] = struct{}{}
		}
	}
	return result, nil
}

// FirstTreeNestedIgnorePaths returns the first limit nested .gitignore or .graphignore paths
// in the same cwd-relative Git tree order consumed by the provider. Git
// ls-tree cannot filter this suffix server-side, so when a tree has fewer than
// limit nested ignore files the child necessarily emits every tree path. That
// output is consumed one bounded record at a time and never accumulated; the
// child is killed as soon as limit candidates are retained. Retained memory is
// separately bounded by candidate count, per-path bytes, and aggregate bytes.
func FirstTreeNestedIgnorePaths(ctx context.Context, repo, treeish string, limit int) ([]string, error) {
	if limit <= 0 {
		return []string{}, nil
	}
	if err := validateNestedIgnoreLimit(limit); err != nil {
		return nil, err
	}
	args := []string{
		"ls-tree", "-r", "-z", "--name-only", treeish,
	}
	return firstNestedIgnorePaths(ctx, repo, args, limit, nil)
}

// BoundedTreeNestedIgnorePaths returns every nested .gitignore or .graphignore path when their
// count fits limit and reports an error on the first path beyond it. Unlike the
// First variant, reaching limit is not success: callers use this form when
// silently omitting a policy file would change the answer.
func BoundedTreeNestedIgnorePaths(ctx context.Context, repo, treeish string, limit int) ([]string, error) {
	if limit <= 0 {
		return []string{}, nil
	}
	if err := validateNestedIgnoreLimit(limit); err != nil {
		return nil, err
	}
	args := []string{"ls-tree", "-r", "-z", "--name-only", treeish}
	return boundedNestedIgnorePaths(ctx, repo, args, limit, nil, nil)
}

// VisitTreePaths streams the path of every blob in tree, relative to the tree
// root whatever directory repo names, to visit. Only tree objects are read, so
// no blob is touched, and submodule links are skipped. Each record is bounded
// like the nested-ignore listings.
func VisitTreePaths(ctx context.Context, repo, tree string, visit func(string)) error {
	cmd, cmdStop := newCmd(ctx, repo, "git", "ls-tree", "-r", "-z", "--full-tree", tree)
	defer cmdStop()
	var malformed bool
	err := visitBoundedNULPaths(cmd, func(record string) bool {
		// "<mode> SP <type> SP <object> TAB <path>"
		meta, path, ok := strings.Cut(record, "\t")
		fields := strings.Fields(meta)
		if !ok || path == "" || len(fields) != 3 {
			malformed = true
			return false
		}
		if fields[1] == "blob" {
			visit(path)
		}
		return true
	})
	if err == nil && malformed {
		err = errors.New("git ls-tree returned a malformed record")
	}
	return err
}

// VisitTreeBlobChanges streams each path whose blob entry differs between the
// trees from and to, telling visit whether from and to each hold a blob
// (VisitTreePaths' records: file or symlink, not a submodule link) at that
// path. Applying the calls to from's paths gives to's, so a caller can derive
// what it computed from a listing of from for to with one comparison instead
// of listing to again. Only tree objects are read; rename detection is off.
func VisitTreeBlobChanges(ctx context.Context, repo, from, to string, visit func(path string, inFrom, inTo bool)) error {
	if !isObjectName(from) || !isObjectName(to) {
		return fmt.Errorf("tree comparison needs full tree object names, got %q and %q", from, to)
	}
	cmd, cmdStop := newCmd(ctx, repo, "git", "diff-tree", "-r", "-z", "--raw", "--no-renames", "--ignore-submodules=none",
		"--no-relative", "--end-of-options", from, to)
	defer cmdStop()
	blob := func(mode string) bool { return mode != "000000" && mode != "160000" }
	var meta []string
	var malformed bool
	err := visitBoundedNULPaths(cmd, func(record string) bool {
		if meta == nil {
			// ":<old mode> SP <new mode> SP <old object> SP <new object> SP <status>"
			fields := strings.Fields(strings.TrimPrefix(record, ":"))
			if !strings.HasPrefix(record, ":") || len(fields) != 5 {
				malformed = true
				return false
			}
			meta = fields
			return true
		}
		if record == "" {
			malformed = true
			return false
		}
		visit(record, blob(meta[0]), blob(meta[1]))
		meta = nil
		return true
	})
	if err == nil && (malformed || meta != nil) {
		err = errors.New("git diff-tree returned a malformed record")
	}
	return err
}

// An explicit scan root can lie below a directory ignored by its parent.
// Reopen only the literal directory chain, preserving Git's exclusions for
// files within the scope. The policy and source listings need identical flags.
func scopedWorktreeArgs(ctx context.Context, repo string, args ...string) ([]string, error) {
	if _, err := os.Lstat(filepath.Join(repo, ".git")); err == nil {
		return args, nil
	} else if !os.IsNotExist(err) {
		return nil, fmt.Errorf("inspect worktree root: %w", err)
	}
	prefix, err := repoTreePath(ctx, repo, "")
	if err != nil {
		return nil, fmt.Errorf("resolve worktree scope: %w", err)
	}
	if prefix == "" {
		return args, nil
	}
	escape := strings.NewReplacer("\\", "\\\\", "*", "\\*", "?", "\\?", "[", "\\[")
	scoped := []string{args[0]}
	for i := range prefix {
		if prefix[i] == '/' {
			scoped = append(scoped, "--exclude=!/"+escape.Replace(prefix[:i+1]))
		}
	}
	return append(scoped, args[1:]...), nil
}

// FirstWorktreeNestedIgnorePaths returns the first limit nested .gitignore or .graphignore
// paths in provider order: tracked/unignored paths first, then ignored paths
// admitted by includeIgnored. Both Git streams are filtered to policy files and
// stopped once the bounded result is complete.
func FirstWorktreeNestedIgnorePaths(
	ctx context.Context,
	repo string,
	limit int,
	includeIgnored func(string) bool,
) ([]string, error) {
	if limit <= 0 {
		return []string{}, nil
	}
	if err := validateNestedIgnoreLimit(limit); err != nil {
		return nil, err
	}
	eligibleArgs := []string{
		"ls-files", "-z", "--cached", "--others", "--exclude-standard", "--",
		":(glob)**/.gitignore", ":(glob)**/.graphignore",
	}
	eligibleArgs, err := scopedWorktreeArgs(ctx, repo, eligibleArgs...)
	if err != nil {
		return nil, err
	}
	paths, err := firstNestedIgnorePaths(ctx, repo, eligibleArgs, limit, nil)
	if err != nil || len(paths) >= limit || includeIgnored == nil {
		return paths, err
	}
	// Collapse a wholly ignored directory to its directory record. Git never
	// consults .gitignore files below such a pruned directory, while a policy
	// whose own pathname is ignored inside a traversed directory is still emitted
	// and can govern listed siblings.
	ignoredArgs := []string{
		"ls-files", "-z", "--others", "--ignored", "--exclude-standard",
		"--directory", "--no-empty-directory", "--",
		":(glob)**/.gitignore", ":(glob)**/.graphignore",
	}
	ignoredArgs, err = scopedWorktreeArgs(ctx, repo, ignoredArgs...)
	if err != nil {
		return nil, err
	}
	ignored, err := firstNestedIgnorePaths(ctx, repo, ignoredArgs, limit-len(paths), includeIgnored)
	if err != nil {
		return nil, err
	}
	return append(paths, ignored...), nil
}

// BoundedWorktreeNestedIgnorePaths is the policy-complete counterpart to
// FirstWorktreeNestedIgnorePaths: it scans until EOF or one admitted path beyond
// limit, including the optional ignored stream, so a cap cannot become a silent
// skip.
func BoundedWorktreeNestedIgnorePaths(
	ctx context.Context,
	repo string,
	limit int,
	includeIgnored func(string) bool,
) ([]string, error) {
	if limit <= 0 {
		return []string{}, nil
	}
	if err := validateNestedIgnoreLimit(limit); err != nil {
		return nil, err
	}
	eligibleArgs := []string{
		"ls-files", "-z", "--cached", "--others", "--exclude-standard", "--",
		":(glob)**/.gitignore", ":(glob)**/.graphignore",
	}
	eligibleArgs, err := scopedWorktreeArgs(ctx, repo, eligibleArgs...)
	if err != nil {
		return nil, err
	}
	paths, err := boundedNestedIgnorePaths(ctx, repo, eligibleArgs, limit, nil, nil)
	if err != nil || includeIgnored == nil {
		return paths, err
	}
	// See FirstWorktreeNestedIgnorePaths: directory collapsing prevents
	// irrelevant policies below pruned ignored trees from spending this budget.
	ignoredArgs := []string{
		"ls-files", "-z", "--others", "--ignored", "--exclude-standard",
		"--directory", "--no-empty-directory", "--",
		":(glob)**/.gitignore", ":(glob)**/.graphignore",
	}
	ignoredArgs, err = scopedWorktreeArgs(ctx, repo, ignoredArgs...)
	if err != nil {
		return nil, err
	}
	return boundedNestedIgnorePaths(ctx, repo, ignoredArgs, limit, includeIgnored, paths)
}

// VisitWorktreePaths streams Git's provider candidate listing one NUL-safe path
// at a time. When ignored is false it matches ListWorktreeFiles; when true it
// matches ListIgnoredWorktreeFiles. Returning false stops the subprocess
// successfully. The reader applies the same fixed raw count and aggregate-byte
// bound as the materialized listings before invoking the callback, and never
// buffers complete Git output.
func VisitWorktreePaths(
	ctx context.Context,
	repo string,
	ignored bool,
	visit func(string) bool,
) error {
	if visit == nil {
		return errors.New("git worktree path visitor is nil")
	}
	args := []string{"ls-files", "-z", "--others", "--exclude-standard"}
	if ignored {
		args = append(args, "--ignored")
	} else {
		args = append(args, "--cached")
	}
	args, err := scopedWorktreeArgs(ctx, repo, args...)
	if err != nil {
		return err
	}
	cmd, cmdStop := newCmd(ctx, repo, "git", args...)
	defer cmdStop()
	return visitBoundedWorktreePathOutput(cmd, visit)
}

// VisitWorktreeDirectoryEntries streams only the collapsed directory records
// from Git's --directory listing. Returning false stops Git through the same
// bounded process-tree path as VisitWorktreePaths, allowing callers to enforce
// their own root budget without first materializing every collapsed directory.
func VisitWorktreeDirectoryEntries(
	ctx context.Context,
	repo string,
	ignored bool,
	visit func(string) bool,
) error {
	if visit == nil {
		return errors.New("git worktree directory-entry visitor is nil")
	}
	args := []string{"ls-files", "-z", "--others", "--exclude-standard", "--directory"}
	if ignored {
		args = append(args, "--ignored")
	} else {
		args = append(args, "--cached")
	}
	args, err := scopedWorktreeArgs(ctx, repo, args...)
	if err != nil {
		return err
	}
	cmd, cmdStop := newCmd(ctx, repo, "git", args...)
	defer cmdStop()
	return visitWorktreeDirectoryEntryOutput(cmd, visit)
}

// visitWorktreeDirectoryEntryOutput applies the production directory filter
// and raw-record bound to an already-constructed command. Keeping the command
// injectable lets scale tests use the Go test binary as a portable producer on
// Windows, without requiring sh/awk or testing a separate parser.
func visitWorktreeDirectoryEntryOutput(cmd *exec.Cmd, visit func(string) bool) error {
	seen := make(map[string]struct{})
	var budget ignoredDirectoryListingBudget
	truncated := false
	err := visitBoundedNULPaths(cmd, func(entry string) bool {
		if !budget.admit(entry) {
			truncated = true
			return false
		}
		if !keepDirectoryEntry(entry, seen) {
			return true
		}
		return visit(entry)
	})
	if err != nil {
		return err
	}
	if truncated {
		return errIgnoredListingTruncated
	}
	return nil
}

func firstNestedIgnorePaths(
	ctx context.Context,
	repo string,
	args []string,
	limit int,
	include func(string) bool,
) ([]string, error) {
	if limit <= 0 {
		return []string{}, nil
	}
	if err := validateNestedIgnoreLimit(limit); err != nil {
		return nil, err
	}
	paths := make([]string, 0, limit)
	retainedBytes := 0
	retainedLimitExceeded := false
	cmd, cmdStop := newCmd(ctx, repo, "git", args...)
	defer cmdStop()
	err := visitBoundedNULPaths(cmd, func(path string) bool {
		if !strings.Contains(path, "/") || (!strings.HasSuffix(path, "/.gitignore") && !strings.HasSuffix(path, "/.graphignore")) {
			return true
		}
		if include != nil && !include(path) {
			return true
		}
		if len(paths) >= nestedIgnoreCandidateMaxCount ||
			len(path) > nestedIgnoreCandidateMaxAllBytes-retainedBytes {
			retainedLimitExceeded = true
			return false
		}
		paths = append(paths, path)
		retainedBytes += len(path)
		return len(paths) < limit
	})
	if err != nil {
		return nil, err
	}
	if retainedLimitExceeded {
		return nil, fmt.Errorf(
			"git nested-ignore candidates exceed %d paths or %d aggregate bytes",
			nestedIgnoreCandidateMaxCount,
			nestedIgnoreCandidateMaxAllBytes,
		)
	}
	return paths, nil
}

func boundedNestedIgnorePaths(
	ctx context.Context,
	repo string,
	args []string,
	limit int,
	include func(string) bool,
	paths []string,
) ([]string, error) {
	if len(paths) > limit || len(paths) > nestedIgnoreCandidateMaxCount {
		return nil, fmt.Errorf("git nested-ignore candidates exceed %d paths", limit)
	}
	retainedBytes := 0
	// An unmerged index emits the same pathname once per stage. Keep Git's
	// first-seen byte order, but charge each exact candidate only once across
	// both the eligible and optional ignored streams.
	seen := make(map[string]struct{}, len(paths))
	for _, retained := range paths {
		seen[retained] = struct{}{}
		retainedBytes += len(retained)
	}
	if retainedBytes > nestedIgnoreCandidateMaxAllBytes {
		return nil, fmt.Errorf(
			"git nested-ignore candidates exceed %d aggregate bytes",
			nestedIgnoreCandidateMaxAllBytes,
		)
	}
	exceeded := false
	cmd, cmdStop := newCmd(ctx, repo, "git", args...)
	defer cmdStop()
	err := visitBoundedNULPaths(cmd, func(candidate string) bool {
		if !strings.Contains(candidate, "/") || (!strings.HasSuffix(candidate, "/.gitignore") && !strings.HasSuffix(candidate, "/.graphignore")) {
			return true
		}
		if include != nil && !include(candidate) {
			return true
		}
		if _, duplicate := seen[candidate]; duplicate {
			return true
		}
		if len(paths) >= limit || len(paths) >= nestedIgnoreCandidateMaxCount ||
			len(candidate) > nestedIgnoreCandidateMaxAllBytes-retainedBytes {
			exceeded = true
			return false
		}
		seen[candidate] = struct{}{}
		paths = append(paths, candidate)
		retainedBytes += len(candidate)
		return true
	})
	if err != nil {
		return nil, err
	}
	if exceeded {
		return nil, fmt.Errorf(
			"git nested-ignore candidates exceed %d paths or %d aggregate bytes",
			limit,
			nestedIgnoreCandidateMaxAllBytes,
		)
	}
	return paths, nil
}

func validateNestedIgnoreLimit(limit int) error {
	if limit > nestedIgnoreCandidateMaxCount {
		return fmt.Errorf("git nested-ignore limit %d exceeds maximum %d", limit, nestedIgnoreCandidateMaxCount)
	}
	return nil
}

func visitBoundedNULPaths(cmd *exec.Cmd, visit func(string) bool) error {
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	launch, err := preparePathOutputCommand(cmd)
	if err != nil {
		return err
	}
	defer launch.close()
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return err
	}
	commandlimit.CloseOnCancel(cmd, stdout)
	job, err := launch.start(cmd)
	if err != nil {
		return err
	}
	defer job.close()
	reader := bufio.NewReaderSize(stdout, nestedIgnorePathMaxBytes+1)
	for {
		record, readErr := reader.ReadSlice(0)
		if errors.Is(readErr, bufio.ErrBufferFull) {
			stopPathOutputCommand(cmd, stdout, job)
			return fmt.Errorf("git returned a path longer than %d bytes", nestedIgnorePathMaxBytes)
		}
		if len(record) > 0 {
			if record[len(record)-1] != 0 {
				stopPathOutputCommand(cmd, stdout, job)
				return errors.New("git returned a non-NUL-terminated path")
			}
			if !visit(string(record[:len(record)-1])) {
				stopPathOutputCommand(cmd, stdout, job)
				return nil
			}
		}
		if readErr == nil {
			continue
		}
		if !errors.Is(readErr, io.EOF) {
			stopPathOutputCommand(cmd, stdout, job)
			return readErr
		}
		waitErr := cmd.Wait()
		if waitErr != nil {
			message := strings.TrimSpace(stderr.String())
			if message == "" {
				message = waitErr.Error()
			}
			return errors.New(message)
		}
		return nil
	}
}

// ClassifyWorktreePaths applies the same two Git listings used by the provider
// to a bounded exact path set. eligible contains tracked files and untracked
// files admitted by Git's effective excludes; ignored contains ignored
// untracked files that an explicit sem include rule may re-admit. A path in
// neither set (including Git-internal paths such as .git/config) is ineligible.
func ClassifyWorktreePaths(
	ctx context.Context,
	repo string,
	paths []string,
) (eligible, ignored map[string]struct{}, err error) {
	eligible, err = listLiteralWorktreePaths(ctx, repo, paths, false)
	if err != nil {
		return nil, nil, err
	}
	ignored, err = listLiteralWorktreePaths(ctx, repo, paths, true)
	if err != nil {
		return nil, nil, err
	}
	return eligible, ignored, nil
}

func listLiteralWorktreePaths(
	ctx context.Context,
	repo string,
	paths []string,
	ignored bool,
) (map[string]struct{}, error) {
	result := make(map[string]struct{})
	for start := 0; start < len(paths); {
		end := literalPathspecBatchEnd(paths, start)
		batch, err := listLiteralWorktreePathBatch(ctx, repo, paths[start:end], ignored)
		if err != nil {
			return nil, err
		}
		for path := range batch {
			result[path] = struct{}{}
		}
		start = end
	}
	return result, nil
}

func literalPathspecBatchEnd(paths []string, start int) int {
	end := start
	bytes := 0
	for end < len(paths) && end-start < literalPathspecBatchCount {
		pathspecBytes := len(paths[end]) + len(":(literal)")
		if end > start && bytes+pathspecBytes > literalPathspecBatchBytes {
			break
		}
		bytes += pathspecBytes
		end++
	}
	return end
}

func runBoundedPathOutput(
	cmd *exec.Cmd,
	known map[string]struct{},
) (map[string]struct{}, error) {
	// A literal pathspec naming a worktree file can still match descendants of
	// an index directory at the same path. Bound both the admitted input and
	// the streamed output, and stop Git at the first non-exact record.
	if len(known) > literalPathspecBatchCount {
		return nil, fmt.Errorf(
			"git literal path output input exceeds %d paths",
			literalPathspecBatchCount,
		)
	}
	expectedOutputBytes := 0
	for path := range known {
		if len(path) > literalPathOutputMaxPathBytes {
			return nil, fmt.Errorf(
				"git literal path output input path exceeds %d bytes",
				literalPathOutputMaxPathBytes,
			)
		}
		recordBytes := len(path) + 1
		if recordBytes > literalPathspecBatchBytes-expectedOutputBytes {
			return nil, fmt.Errorf(
				"git literal path output input exceeds %d aggregate bytes",
				literalPathspecBatchBytes,
			)
		}
		expectedOutputBytes += recordBytes
	}

	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	launch, err := preparePathOutputCommand(cmd)
	if err != nil {
		return nil, err
	}
	defer launch.close()
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	commandlimit.CloseOnCancel(cmd, stdout)
	job, err := launch.start(cmd)
	if err != nil {
		message := strings.TrimSpace(stderr.String())
		if message == "" {
			message = err.Error()
		}
		return nil, errors.New(message)
	}
	defer job.close()

	result := make(map[string]struct{}, len(known))
	outputCount := 0
	outputBytes := 0
	reader := bufio.NewReaderSize(stdout, literalPathOutputMaxPathBytes+1)
	for {
		record, readErr := reader.ReadSlice(0)
		if errors.Is(readErr, bufio.ErrBufferFull) {
			stopPathOutputCommand(cmd, stdout, job)
			return nil, fmt.Errorf(
				"git returned a path longer than %d bytes",
				literalPathOutputMaxPathBytes,
			)
		}
		if len(record) > 0 {
			if record[len(record)-1] != 0 {
				stopPathOutputCommand(cmd, stdout, job)
				return nil, errors.New("git returned a non-NUL-terminated path")
			}
			if len(record) == 1 {
				stopPathOutputCommand(cmd, stdout, job)
				return nil, errors.New("git returned an empty path")
			}
			path := string(record[:len(record)-1])
			if _, ok := known[path]; !ok {
				stopPathOutputCommand(cmd, stdout, job)
				return nil, fmt.Errorf("git returned unexpected path %q", path)
			}
			if _, duplicate := result[path]; duplicate {
				stopPathOutputCommand(cmd, stdout, job)
				return nil, fmt.Errorf("git returned duplicate path %q", path)
			}
			outputCount++
			outputBytes += len(record)
			if outputCount > len(known) || outputCount > literalPathspecBatchCount {
				stopPathOutputCommand(cmd, stdout, job)
				return nil, fmt.Errorf(
					"git returned more than %d literal paths",
					len(known),
				)
			}
			if outputBytes > expectedOutputBytes || outputBytes > literalPathspecBatchBytes {
				stopPathOutputCommand(cmd, stdout, job)
				return nil, fmt.Errorf(
					"git returned more than %d aggregate path bytes",
					expectedOutputBytes,
				)
			}
			result[path] = struct{}{}
		}
		if readErr == nil {
			continue
		}
		waitErr := cmd.Wait()
		if !errors.Is(readErr, io.EOF) {
			return nil, readErr
		}
		if waitErr != nil {
			message := strings.TrimSpace(stderr.String())
			if message == "" {
				message = waitErr.Error()
			}
			return nil, errors.New(message)
		}
		return result, nil
	}
}

// stopPathOutputCommand does not close job: the caller owns the job handle
// from the point startPathOutputCommand returns it and must close it exactly
// once, on every exit path, not only the ones that stop the command early.
func stopPathOutputCommand(cmd *exec.Cmd, stdout io.Closer, job pathOutputJob) {
	descendants := capturePathOutputDescendants(cmd)
	defer descendants.close()

	// Close the read side before terminating Git. Git for Windows can use a
	// launcher/worker process pair; killing only the process os/exec started can
	// orphan the worker with repository files still open. Closing stdout makes
	// the writer fail, allowing Git to unwind and reap its own process tree.
	if stdout != nil {
		_ = stdout.Close()
	}
	done := make(chan struct{})
	go func() {
		_ = cmd.Wait()
		close(done)
	}()

	timer := time.NewTimer(gitCommandWaitDelay)
	defer timer.Stop()
	select {
	case <-done:
		// The job (if one was created) kills every process it still contains,
		// including a worker spawned after this point-in-time descendant
		// snapshot was taken -- closing the race a snapshot alone has against a
		// launcher that forks late. Stable Windows process handles captured
		// before stdout was closed remain as a fallback for descendants that
		// predate the job or existed when no job could be created.
		job.terminate()
		descendants.terminateAndWait(gitCommandWaitDelay)
		return
	case <-timer.C:
		// A non-Git command or a Git process stuck somewhere other than its
		// bounded output still gets a hard, time-bounded fallback. WaitDelay
		// bounds inherited pipes after this direct process is gone.
		if cmd.Process != nil {
			_ = cmd.Process.Kill()
		}
		// Stop the job and the root before its captured descendants so neither
		// can create a replacement worker between the process snapshot and
		// termination.
		job.terminate()
		descendants.terminateAndWait(gitCommandWaitDelay)
		finalTimer := time.NewTimer(gitCommandWaitDelay)
		defer finalTimer.Stop()
		select {
		case <-done:
		case <-finalTimer.C:
		}
	}
}

func listLiteralWorktreePathBatch(
	ctx context.Context,
	repo string,
	paths []string,
	ignored bool,
) (map[string]struct{}, error) {
	args := []string{"ls-files", "-z", "--others", "--exclude-standard"}
	if ignored {
		args = append(args, "--ignored")
	} else {
		args = append(args, "--cached")
	}
	args = append(args, "--")
	known := make(map[string]struct{}, len(paths))
	for _, path := range paths {
		args = append(args, ":(literal)"+path)
		known[path] = struct{}{}
	}

	args, err := scopedWorktreeArgs(ctx, repo, args...)
	if err != nil {
		return nil, err
	}
	cmd, cmdStop := newCmd(ctx, repo, "git", args...)
	defer cmdStop()
	result, err := runBoundedPathOutput(cmd, known)
	if err != nil {
		return nil, fmt.Errorf("git ls-files literal worktree probe: %w", err)
	}
	return result, nil
}

// IndexHasFilesUnder reports whether rel names an index directory prefix with
// at least one tracked descendant. An exact indexed file named rel does not
// count: the provider's trackedDirSet marks directories that contain tracked
// files, not D/F-conflicting index files with the same spelling. The explicit
// literal pathspec is required: replay provenance is persisted input and
// characters such as '*', '[', and ':' must never broaden the probe. The first
// output byte proves a descendant match, at which point the process is stopped;
// a large tracked subtree is therefore neither enumerated to completion nor
// materialized in memory.
func IndexHasFilesUnder(ctx context.Context, repo, rel string) (bool, error) {
	dir := strings.TrimRight(rel, "/")
	if dir == "" {
		return false, nil
	}
	args := []string{
		"ls-files", "-z", "--cached", "--error-unmatch", "--",
		":(literal)" + dir + "/",
	}
	cmd, cmdStop := newCmd(ctx, repo, "git", args...)
	defer cmdStop()
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	launch, err := preparePathOutputCommand(cmd)
	if err != nil {
		return false, fmt.Errorf("git ls-files literal index probe: %w", err)
	}
	defer launch.close()
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return false, fmt.Errorf("git ls-files literal index probe: %w", err)
	}
	commandlimit.CloseOnCancel(cmd, stdout)
	job, err := launch.start(cmd)
	if err != nil {
		return false, fmt.Errorf("git ls-files literal index probe: %w", err)
	}
	defer job.close()
	var first [1]byte
	n, readErr := stdout.Read(first[:])
	if n > 0 {
		// No later output can change an existence answer from true to false.
		// Stopping here keeps the probe proportional to one match even when
		// rel contains a very large tracked subtree.
		stopPathOutputCommand(cmd, stdout, job)
		return true, nil
	}
	waitErr := cmd.Wait()
	if readErr != nil && !errors.Is(readErr, io.EOF) {
		return false, fmt.Errorf("git ls-files literal index probe: %w", readErr)
	}
	if waitErr != nil {
		var exitError *exec.ExitError
		if errors.As(waitErr, &exitError) && exitError.ExitCode() == 1 {
			return false, nil
		}
		message := strings.TrimSpace(stderr.String())
		if message == "" {
			message = waitErr.Error()
		}
		return false, fmt.Errorf("git ls-files literal index probe: %s", message)
	}
	return false, nil
}
