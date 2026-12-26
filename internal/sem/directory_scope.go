package sem

import (
	"context"
	"fmt"
	"path/filepath"
	"slices"
	"strings"
	"time"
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

// CheckFiles requires an indexed file under an explicit directory, including ".".
func (dir DirectoryScope) CheckFiles(files []FileRecord) error {
	if dir == "" {
		return nil
	}
	for _, file := range files {
		if dir.Contains(file.Path) {
			return nil
		}
	}
	return dir.emptyError()
}

func (dir DirectoryScope) emptyError() error {
	return fmt.Errorf("--in: no indexed files under %q", dir)
}

// keepPaths narrows an owned inventory or Git match list in place.
func (dir DirectoryScope) keepPaths(paths []string) []string {
	if dir == "" || dir == "." {
		return paths
	}
	return slices.DeleteFunc(paths, func(path string) bool { return !dir.Contains(path) })
}

// checkIndex validates the scope before search discards files that don't
// match the query. A listed path may have no file record (for example,
// a Go file excluded from the default build). A record without symbols
// still counts, as it does for neighbors.
func (dir DirectoryScope) checkIndex(ctx context.Context, source sourceContext, opts ProviderSnapshotOptions, index *ProviderSnapshot) error {
	if index != nil {
		return dir.CheckFiles(index.Files)
	}
	if len(source.paths) == 0 {
		return dir.emptyError()
	}

	// On a cold search, stop at the first eligible file. Use the provider's
	// reader on the already scoped view. Only ambiguous suffixes can require
	// a classification from the companion, which starts on the first parse.
	parser, err := newChangeParser(ctx, time.Time{})
	if err != nil {
		return err
	}
	defer parser.abort()
	rust := parser.binary != ""
	spec, limit := resolveProfile(opts.Profile), resolveMaxParseBytes(opts.MaxParseBytes)
	for i, path := range source.paths {
		result := readProviderFile(ctx, source, spec, limit, i, path, rust)
		if err := ctx.Err(); err != nil {
			return err
		}
		if result.file == nil {
			continue
		}
		if rust && result.mayBeUnclassified() {
			_, language, _, err := parser.parse(ctx, path, result.source)
			if err != nil {
				return err
			}
			if language == "" {
				continue
			}
		}
		return parser.finish()
	}
	if err := parser.finish(); err != nil {
		return err
	}
	return dir.emptyError()
}
