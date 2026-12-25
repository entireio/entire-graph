package cli

import (
	"bytes"
	"context"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/sem"
)

// resolveRepoCacheDir is resolveCacheDir for a command that works on one
// repository. Two things differ from the plain precedence:
//
//   - A relative cache path (from --cache-dir or ENTIRE_PLUGIN_DATA_DIR) is
//     resolved against the checkout's top level, not the directory the command
//     runs from nor a subdirectory named by --repo. Otherwise `index` at the root and `query --repo ..` from a
//     subfolder each make their own cache and the index never warms the query.
//   - A cache directory that lands inside the repository is added to the
//     repository's `info/exclude`, so `git status` stays clean and the
//     working-tree walk (which honours Git's standard excludes) never indexes
//     the cache's own files as source.
//
// The top level is found on the filesystem (the nearest ancestor holding a
// `.git` entry), so a cache outside the checkout costs no Git subprocess. Git
// runs only to locate info/exclude, and only after the provider's metadata
// guard accepts the checkout: metadata that could reach off the local
// filesystem gets no exclude entry rather than a Git call. Failing to write
// the entry never fails the command: the cache still works, it is only
// visible to Git.
func resolveRepoCacheDir(ctx context.Context, repo, flagValue, pluginDataDir string) string {
	dir, root, inCheckout := placeRepoCacheDir(repo, resolveCacheDir(flagValue, pluginDataDir))
	if dir == "" || !inCheckout {
		return dir
	}
	if rel, ok := cacheDirInsideRepo(root, dir); ok && !strings.ContainsAny(rel, "\n\r") &&
		sem.EnsureGitMetadataSafeForSubprocess(root) == nil {
		_ = excludeCacheDirFromRepo(ctx, root, rel)
	}
	return dir
}

// placeRepoCacheDir is the location half of resolveRepoCacheDir, with no
// side effect: a relative dir is joined to the checkout top level of repo (or
// to repo itself outside a checkout). It also returns that top level and
// whether repo is in a checkout. `doctor` and `cache prune` use it directly.
func placeRepoCacheDir(repo, dir string) (placed, root string, inCheckout bool) {
	if dir == "" || repo == "" {
		return dir, "", false
	}
	abs, err := filepath.Abs(repo)
	if err != nil {
		return dir, "", false
	}
	root, inCheckout = checkoutTopLevel(abs)
	if !inCheckout {
		root = abs
	}
	if !filepath.IsAbs(dir) {
		dir = filepath.Join(root, dir)
	}
	return filepath.Clean(dir), root, inCheckout
}

// checkoutTopLevel is the nearest ancestor of dir (dir included) holding a
// `.git` entry, looked for along the named path first and then along the
// resolved one, so a --repo that is a link into a checkout still finds it.
func checkoutTopLevel(dir string) (string, bool) {
	if top, ok := gitEntryAncestor(dir); ok {
		return top, true
	}
	resolved, err := filepath.EvalSymlinks(dir)
	if err != nil || resolved == dir {
		return "", false
	}
	return gitEntryAncestor(resolved)
}

// cacheDirInsideRepo reports the slash-separated path of dir below root, when
// dir is strictly inside root. Symlinks are resolved on both sides where they
// exist, so a cache reached through a link into the checkout is still found.
func cacheDirInsideRepo(root, dir string) (string, bool) {
	if rel, ok := strictlyBelow(root, dir); ok {
		return rel, true
	}
	realRoot, err := filepath.EvalSymlinks(root)
	if err != nil {
		return "", false
	}
	return strictlyBelow(realRoot, evalExistingPrefix(dir))
}

func strictlyBelow(root, dir string) (string, bool) {
	rel, err := filepath.Rel(root, dir)
	if err != nil || rel == "." || rel == ".." || strings.HasPrefix(rel, ".."+string(filepath.Separator)) || filepath.IsAbs(rel) {
		return "", false
	}
	rel = filepath.ToSlash(rel)
	// The repository's own metadata is already invisible to every walk.
	if rel == ".git" || strings.HasPrefix(rel, ".git/") {
		return "", false
	}
	return rel, true
}

// evalExistingPrefix resolves symlinks in the longest existing prefix of path
// and keeps the not-yet-created remainder, because the cache directory itself
// may not exist before the first write.
func evalExistingPrefix(path string) string {
	rest := ""
	current := path
	for {
		if resolved, err := filepath.EvalSymlinks(current); err == nil {
			return filepath.Join(resolved, rest)
		}
		parent := filepath.Dir(current)
		if parent == current {
			return path
		}
		rest = filepath.Join(filepath.Base(current), rest)
		current = parent
	}
}

// excludeCacheDirFromRepo appends an anchored `/<rel>/` pattern to the
// repository's info/exclude unless an equivalent line is already there.
// info/exclude is local to the clone and never committed, so this changes
// nothing a collaborator sees. An existing exclude entry that is not a regular
// file (a planted symlink, say) is left alone rather than written through.
func excludeCacheDirFromRepo(ctx context.Context, root, rel string) error {
	pattern := "/" + escapeExcludePattern(rel) + "/"
	_, _, err := appendInfoExclude(ctx, root, "# entire graph cache directory", pattern, strings.TrimSuffix(pattern, "/"))
	return err
}

// appendInfoExclude appends comment and pattern to the info/exclude of the
// repository at root unless one of equivalent is already a line there,
// reporting the file and whether it was written. An existing exclude entry that
// is not a regular file (a planted symlink, say) is left alone rather than
// written through.
func appendInfoExclude(ctx context.Context, root, comment string, pattern string, equivalent ...string) (string, bool, error) {
	path, entry, err := infoExcludeEntry(ctx, root, comment, pattern, equivalent...)
	if err != nil || entry == nil {
		return path, false, err
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return path, false, err
	}
	file, err := os.OpenFile(path, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644)
	if err != nil {
		return path, false, err
	}
	if _, err := file.Write(entry); err != nil {
		_ = file.Close()
		return path, false, err
	}
	return path, true, file.Close()
}

// infoExcludeEntry is appendInfoExclude's decision without the write: the exclude file and the
// bytes appendInfoExclude would append to it, nil when an equivalent line is already there.
func infoExcludeEntry(ctx context.Context, root, comment string, pattern string, equivalent ...string) (string, []byte, error) {
	path, err := gitutil.InfoExcludePath(ctx, root)
	if err != nil {
		return "", nil, err
	}
	if info, err := os.Lstat(path); err == nil && !info.Mode().IsRegular() {
		return path, nil, fmt.Errorf("%s is not a regular file", path)
	} else if err != nil && !os.IsNotExist(err) {
		return path, nil, err
	}
	existing, err := os.ReadFile(path)
	if err != nil && !os.IsNotExist(err) {
		return path, nil, err
	}
	for _, line := range strings.Split(string(existing), "\n") {
		line = strings.TrimRight(line, "\r")
		if line == pattern || slices.Contains(equivalent, line) {
			return path, nil, nil
		}
	}
	var entry bytes.Buffer
	if len(existing) > 0 && existing[len(existing)-1] != '\n' {
		entry.WriteByte('\n')
	}
	entry.WriteString(comment + "\n")
	entry.WriteString(pattern)
	entry.WriteByte('\n')
	return path, entry.Bytes(), nil
}

// escapeExcludePattern makes every byte of a path literal in a gitignore
// pattern: glob metacharacters and trailing spaces. The leading `/` already
// keeps a `#` or `!` from starting the line.
func escapeExcludePattern(rel string) string {
	var out strings.Builder
	for index := 0; index < len(rel); index++ {
		switch c := rel[index]; c {
		case '\\', '*', '?', '[', ']':
			out.WriteByte('\\')
			out.WriteByte(c)
		case ' ':
			if strings.TrimRight(rel[index:], " ") == "" {
				out.WriteByte('\\')
			}
			out.WriteByte(c)
		default:
			out.WriteByte(c)
		}
	}
	return out.String()
}
