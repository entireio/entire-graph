package gitutil

import (
	"context"
	"errors"
	"path/filepath"
	"strings"
)

// WorktreeHeads reads the worktree registry of repo's common Git directory.
// Resolve all commits in repo. Never start a process in a path from the
// registry or from a cached header.
func WorktreeHeads(ctx context.Context, repo string) (map[string]string, error) {
	records, err := run(ctx, repo, "git", "worktree", "list", "--porcelain", "-z")
	if err != nil {
		return nil, err
	}
	var paths, commits []string
	for record := range strings.SplitSeq(records, "\x00\x00") {
		if record == "" {
			continue
		}
		fields := strings.Split(record, "\x00")
		if len(fields) < 2 || !strings.HasPrefix(fields[0], "worktree ") {
			return nil, errors.New("invalid worktree record")
		}
		if fields[1] == "bare" {
			continue
		}
		id, ok := strings.CutPrefix(fields[1], "HEAD ")
		if !ok || (len(id) != 40 && len(id) != 64) || strings.Trim(id, "0123456789abcdef") != "" {
			return nil, errors.New("invalid worktree HEAD")
		}
		if strings.Trim(id, "0") == "" {
			continue
		}
		paths = append(paths, filepath.Clean(strings.TrimPrefix(fields[0], "worktree ")))
		commits = append(commits, id+"^{tree}")
	}
	if len(commits) == 0 {
		return nil, errors.New("no worktree HEAD")
	}
	out, err := run(ctx, repo, "git", append([]string{"rev-parse"}, commits...)...)
	if err != nil {
		return nil, err
	}
	trees := strings.Fields(out)
	if len(trees) != len(paths) {
		return nil, errors.New("missing worktree trees")
	}
	heads := make(map[string]string, len(paths))
	for i, path := range paths {
		heads[path] = trees[i]
	}
	return heads, nil
}
