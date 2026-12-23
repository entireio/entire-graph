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
	cmd := newCmd(ctx, repo, "git", "ls-tree", "-r", "-l", "-z", "--end-of-options", tree)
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
