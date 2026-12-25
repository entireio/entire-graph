package gitutil

import (
	"context"
	"errors"
	"fmt"
	"runtime"
	"sort"
	"strings"
	"unicode/utf8"
)

// GrepTreePathsInFiles is GrepTreePaths restricted to the supplied repository-
// relative file names (relative to repo, even when repo is a subdirectory).
// Names are literal, not Git pathspecs. A nil or empty
// inventory searches nothing, rather than falling back to a whole-tree scan.
func GrepTreePathsInFiles(ctx context.Context, repo, treeish string, patterns, files []string) ([]string, error) {
	return grepTreePathsInFiles(ctx, repo, treeish, patterns, files, true, grepPathBatchBytes())
}

// GrepTreePathsIncludingBinaryInFiles is GrepTreePathsIncludingBinary restricted
// to literal file names, with the same empty-inventory contract as GrepTreePathsInFiles.
func GrepTreePathsIncludingBinaryInFiles(ctx context.Context, repo, treeish string, patterns, files []string) ([]string, error) {
	return grepTreePathsInFiles(ctx, repo, treeish, patterns, files, false, grepPathBatchBytes())
}

// GrepTreePathsCaseSensitiveIncludingBinaryInFiles is
// GrepTreePathsCaseSensitiveIncludingBinary restricted to literal file names,
// with the same empty-inventory contract as GrepTreePathsInFiles. Exact
// matching also accepts patterns that are not UTF-8, such as a byte-order
// mark, which a case-folding grep refuses in a UTF-8 locale.
func GrepTreePathsCaseSensitiveIncludingBinaryInFiles(ctx context.Context, repo, treeish string, patterns, files []string) ([]string, error) {
	if treeish == "" {
		return nil, fmt.Errorf("invalid git grep treeish %q", treeish)
	}
	return grepTreePathsInFilesMatching(ctx, repo, treeish, patterns, files, false, true, grepPathBatchBytes())
}

// GrepWorktreePathsCaseSensitiveIncludingBinaryInFiles is
// GrepTreePathsCaseSensitiveIncludingBinaryInFiles for the tracked working
// tree.
func GrepWorktreePathsCaseSensitiveIncludingBinaryInFiles(ctx context.Context, repo string, patterns, files []string) ([]string, error) {
	return grepTreePathsInFilesMatching(ctx, repo, "", patterns, files, false, true, grepPathBatchBytes())
}

// GrepWordPathsInFiles returns which of files in treeish contain word as a
// whole word, case-sensitively (`git grep -w -F`), with the batching and the
// empty-inventory contract of GrepTreePathsInFiles. Binary files are searched
// too: it is for files the caller could not read itself, such as oversized
// ones.
func GrepWordPathsInFiles(ctx context.Context, repo, treeish, word string, files []string) ([]string, error) {
	if treeish == "" {
		return nil, fmt.Errorf("invalid git grep treeish %q", treeish)
	}
	return grepTreePathsInFilesMatching(ctx, repo, treeish, []string{word}, files, false, true, grepPathBatchBytes(), "-w")
}

func grepPathBatchBytes() int {
	// Leave room for patterns, environment and Git's fixed arguments. Windows
	// has a smaller command-line limit and quotes/escapes arguments as UTF-16.
	if runtime.GOOS == "windows" {
		return 8 * 1024
	}
	return 64 * 1024
}

func grepTreePathsInFiles(ctx context.Context, repo, treeish string, patterns, files []string, textOnly bool, batchBytes int) ([]string, error) {
	if treeish == "" {
		return nil, fmt.Errorf("invalid git grep treeish %q", treeish)
	}
	return grepTreePathsInFilesMatching(ctx, repo, treeish, patterns, files, textOnly, false, batchBytes)
}

// grepTreePathsInFilesMatching is grepTreePathsInFiles with the case rule and
// extra git grep flags (such as -w) chosen by the caller. An empty treeish
// greps the tracked working tree.
func grepTreePathsInFilesMatching(ctx context.Context, repo, treeish string, patterns, files []string, textOnly, caseSensitive bool, batchBytes int, extra ...string) ([]string, error) {
	if strings.HasPrefix(treeish, "-") || strings.ContainsRune(treeish, '\x00') {
		return nil, fmt.Errorf("invalid git grep treeish %q", treeish)
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if len(files) == 0 || len(patterns) == 0 {
		return []string{}, nil
	}
	patterns = minimalGrepPatterns(patterns)
	// Sorting and deduplicating keeps batches and their result order stable even
	// when the inventory came from a map. Do not mutate the caller's inventory.
	seen := make(map[string]bool, len(files))
	paths := make([]string, 0, len(files))
	pathBytes := 0
	for _, path := range files {
		if path == "" || strings.ContainsRune(path, '\x00') {
			return nil, errors.New("git grep file name is empty or contains NUL")
		}
		if !seen[path] {
			seen[path] = true
			paths = append(paths, path)
			pathBytes += len(":(literal)") + len(path) + 1
		}
	}
	sort.Strings(paths)
	// Each batch makes Git walk the tree and compare its entries against
	// hundreds of pathspecs again. For an immutable revision an inexpensive
	// name-only listing proves which subtrees can be searched in their entirety.
	// Never infer coverage from a moving ref, nor read blob sizes to prove it.
	if pathBytes > batchBytes && isObjectName(treeish) {
		if tree, err := ListFiles(ctx, repo, treeish); err == nil {
			paths = compactGrepPaths(paths, seen, tree)
		}
	}
	matches := make([]string, 0)
	for start := 0; start < len(paths); {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		end, size := start, 0
		for end < len(paths) {
			cost := len(":(literal)") + len(paths[end]) + 1
			if end > start && size+cost > batchBytes {
				break
			}
			size += cost
			end++
		}
		batch, err := grepTreePathsWithFiles(ctx, repo, treeish, patterns, textOnly, caseSensitive, paths[start:end], nil, extra...)
		if err != nil {
			// Never return partial postings; callers can use their exhaustive fallback.
			return nil, err
		}
		matches = append(matches, batch...)
		start = end
	}
	sort.Strings(matches)
	return matches, nil
}

// minimalGrepPatterns applies only to fixed-string OR queries that list files.
// For example, "read" already selects every file that "readFile" selects.
// Retain Git's locale and case folding by requiring literal containment. Keep
// the original argv for malformed or multi-line expressions.
func minimalGrepPatterns(patterns []string) []string {
	if len(patterns) < 2 {
		return patterns
	}
	out := make([]string, 0, len(patterns))
	for i, pattern := range patterns {
		if !utf8.ValidString(pattern) || strings.ContainsAny(pattern, "\x00\n") {
			return patterns
		}
		redundant := false
		for j, other := range patterns {
			if other != "" && (len(other) < len(pattern) || j < i) && strings.Contains(pattern, other) {
				redundant = true
				break
			}
		}
		if !redundant {
			out = append(out, pattern)
		}
	}
	return out
}

// compactGrepPaths replaces contiguous runs of sorted paths with the highest
// directory containing no unselected entries. Mixed directories retain literal
// pathspecs for individual files and complete child directories. In particular
// an ignored blob never has to be opened, even when the exclusion list would
// exceed the command-line budget.
func compactGrepPaths(paths []string, selected map[string]bool, tree []string) []string {
	partial := make(map[string]bool)
	count := 0
	for _, path := range tree {
		if selected[path] {
			count++
			// Git can precompose Unicode pathspec arguments on macOS.
			// Replacing a decomposed name with a directory could select
			// its normalized twin's entire subtree. Preserve these argv.
			if printableASCII(path) {
				continue
			}
		}
		for i := strings.LastIndexByte(path, '/'); i >= 0; i = strings.LastIndexByte(path, '/') {
			path = path[:i]
			if partial[path] {
				break
			}
			partial[path] = true
		}
	}
	if count != len(paths) {
		return paths // Some arguments don't name files in this tree.
	}
	out := paths[:0]
	covered := ""
	for _, path := range paths {
		if covered != "" && strings.HasPrefix(path, covered) {
			continue
		}
		for i := 0; i < len(path); i++ {
			if path[i] == '/' && !partial[path[:i]] {
				covered = path[:i+1]
				path = path[:i]
				break
			}
		}
		out = append(out, path)
	}
	return out
}

// GrepPatternPathsInFiles returns which of files in treeish (the tracked
// working tree when treeish is empty) hold a line matching one of the
// case-sensitive POSIX extended expressions, binary files included, with the
// batching and the empty-inventory contract of GrepTreePathsInFiles.
func GrepPatternPathsInFiles(ctx context.Context, repo, treeish string, patterns, files []string) ([]string, error) {
	return grepTreePathsInFilesMatching(ctx, repo, treeish, patterns, files, false, true, grepPathBatchBytes(), "-E")
}

// GrepTextPathsCaseSensitiveInFiles returns which of files in treeish (the
// tracked working tree when treeish is empty) hold one of the fixed strings,
// compared byte for byte, leaving out files Git classifies as binary, with the
// batching and the empty-inventory contract of GrepTreePathsInFiles. Like
// GrepTreePathsCaseSensitiveIncludingBinaryInFiles it accepts patterns that
// are not UTF-8.
func GrepTextPathsCaseSensitiveInFiles(ctx context.Context, repo, treeish string, patterns, files []string) ([]string, error) {
	return grepTreePathsInFilesMatching(ctx, repo, treeish, patterns, files, true, true, grepPathBatchBytes())
}
