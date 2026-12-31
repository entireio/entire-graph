package gitutil

import (
	"context"
	"errors"
	"strconv"
	"strings"
)

// RegularBlob is the identity of one regular file in a pinned tree.
type RegularBlob struct {
	ID   string
	Size int64
}

// BoundedRegularBlobs uses the same path scope and mode selection as
// ListRegularFiles. A verification cannot tolerate a malformed, incomplete or
// unbounded listing. -z preserves tabs and newlines in the path.
func BoundedRegularBlobs(ctx context.Context, repo, tree string) (map[string]RegularBlob, error) {
	if err := validateTreeish(tree); err != nil {
		return nil, err
	}
	cmd, cmdStop := newCmd(ctx, repo, "git", "ls-tree", "-r", "-l", "-z", "--end-of-options", tree)
	defer cmdStop()
	blobs := make(map[string]RegularBlob)
	var malformed bool
	err := visitBoundedWorktreePathOutput(cmd, func(record string) bool {
		malformed = !addRegularBlob(blobs, len(tree), record)
		return !malformed
	})
	if err != nil {
		return nil, err
	}
	if malformed {
		return nil, errors.New("invalid Git tree listing")
	}
	return blobs, nil
}

func addRegularBlob(blobs map[string]RegularBlob, idLength int, record string) bool {
	meta, path, found := strings.Cut(record, "\t")
	fields := strings.Fields(meta)
	if !found || len(fields) != 4 || !IsCanonicalGitTreePath(path) ||
		len(fields[2]) != idLength || strings.Trim(fields[2], "0123456789abcdef") != "" {
		return false
	}
	if fields[0] == "160000" {
		return fields[1] == "commit" && fields[3] == "-"
	}
	size, err := strconv.ParseInt(fields[3], 10, 64)
	if err != nil || size < 0 || fields[1] != "blob" {
		return false
	}
	if fields[0] == "120000" {
		return true
	}
	if !isRegularTreeMode(fields[0]) || blobs[path].ID != "" {
		return false
	}
	blobs[path] = RegularBlob{ID: fields[2], Size: size}
	return true
}

// RegularBlobsAt returns the regular-file members of paths in tree, with their
// blob IDs and sizes. Paths are relative to repo, as in TreeContainsPaths, and
// literal pathspecs keep metacharacters inert. A path that is absent, a
// directory, a symlink or a gitlink is left out.
func RegularBlobsAt(ctx context.Context, repo, tree string, paths []string) (map[string]RegularBlob, error) {
	if err := validateTreeish(tree); err != nil {
		return nil, err
	}
	known := make(map[string]struct{}, len(paths))
	for _, path := range paths {
		known[path] = struct{}{}
	}
	blobs := make(map[string]RegularBlob)
	for start := 0; start < len(paths); {
		end := literalPathspecBatchEnd(paths, start)
		args := []string{"ls-tree", "-l", "-z", "--end-of-options", tree, "--"}
		for _, path := range paths[start:end] {
			args = append(args, ":(literal)"+path)
		}
		var malformed bool
		cmd, cmdStop := newCmd(ctx, repo, "git", args...)

		err := visitBoundedWorktreePathOutput(cmd, func(record string) bool {
			meta, path, found := strings.Cut(record, "\t")
			if _, ok := known[path]; !found || !ok {
				malformed = true
				return false
			}
			// A directory named like a requested path is not a file.
			if fields := strings.Fields(meta); len(fields) == 4 && fields[1] == "tree" {
				return true
			}
			malformed = !addRegularBlob(blobs, len(tree), record)
			return !malformed
		})
		cmdStop()
		if err != nil {
			return nil, err
		}
		if malformed {
			return nil, errors.New("invalid Git tree listing")
		}
		start = end
	}
	return blobs, nil
}
