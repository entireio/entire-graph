package sem

import (
	"fmt"
	"path/filepath"
	"slices"
	"strings"
)

// DirectoryScope selects a directory in an indexed view, relative to the
// repository root. The zero value leaves the view unrestricted. An explicit
// "." also selects the whole view but still requires a nonempty inventory.
type DirectoryScope string

// ParseDirectoryScope normalizes a --in argument without consulting the
// filesystem. HEAD may contain a directory absent from the working tree.
func ParseDirectoryScope(value string) (DirectoryScope, error) {
	if strings.TrimSpace(value) == "" || !filepath.IsLocal(value) {
		return "", fmt.Errorf("--in requires a directory relative to the repository root, got %q", value)
	}
	return DirectoryScope(filepath.ToSlash(filepath.Clean(value))), nil
}

// Contains matches complete directory components in slash-separated index
// paths. A file with the same name as the directory is not beneath it.
func (dir DirectoryScope) Contains(path string) bool {
	if dir == "" || dir == "." {
		return true
	}
	rest, found := strings.CutPrefix(path, string(dir))
	return found && strings.HasPrefix(rest, "/")
}

// EmptyError reports an empty directory scope separately from a query miss.
func (dir DirectoryScope) EmptyError() error {
	return fmt.Errorf("--in: no indexed files under %q", dir)
}

// keepPaths narrows an owned inventory or Git match list in place.
func (dir DirectoryScope) keepPaths(paths []string) []string {
	if dir == "" || dir == "." {
		return paths
	}
	return slices.DeleteFunc(paths, func(path string) bool { return !dir.Contains(path) })
}
