package sem

import (
	"context"
	"errors"
	"fmt"
	"path/filepath"
	"slices"

	"github.com/entireio/entire-graph/internal/gitutil"
)

// openCheckoutSource uses the same bounded blob readers, symlink handling,
// parser limits and built-in exclusions as a committed parent. Even the
// child's .graphignore comes from the selected object, never the checkout.
func openCheckoutSource(ctx context.Context, repo, commit string, limit int) (openedSource, error) {
	reader := gitutil.NewLimitedFileReader(ctx, repo, commit, int64(maxIgnoreFileBytes))
	text, present, err := readCommittedIgnoreFile(reader, graphIgnoreFileName, graphIgnoreFileName, false)
	if err = errors.Join(err, reader.Close()); err != nil {
		return openedSource{}, err
	}
	policy := &capturedIgnorePolicy{absRepo: repo, graphIgnore: capturedIgnoreFile{
		path: graphIgnoreFileName, present: present, content: []byte(text),
	}}
	return openSource(ctx, repo, commit, sourceOptions{cachePolicy: policy, maxReadBytes: limit, maxFiles: -1})
}

// addCheckouts joins listings before OnlyFiles, parsing and resolution. The
// parent remains the single ID namespace. Only the readers see child paths.
func addCheckouts(ctx context.Context, parent openedSource, view *checkoutView, maxBytes, maxFiles int) (openedSource, error) {
	combined := parent
	parts := map[string]openedSource{"": parent}
	combined.close = func() error {
		var err error
		for _, child := range parts {
			if child.close != nil {
				err = errors.Join(err, child.close())
			}
		}
		return err
	}
	// Replace the ordinary skip for requested gitlinks. An unavailable
	// child still owns its prefix, so a working-tree read can never fill it.
	combined.skipped = slices.DeleteFunc(combined.skipped, func(skip SkippedPath) bool {
		return skip.Reason == SkipSubmodule && view.selected(skip.Path)
	})
	combined.paths = slices.DeleteFunc(combined.paths, func(p string) bool {
		dir, _ := view.split(p)
		return dir != "" || view.selected(p)
	})
	for _, c := range view.roots {
		// An explicit include can reopen a file below an excluded
		// directory. Let the parent's per-path verdict decide below.
		if parent.ignores.Ignored(c.Path, true) && !parent.ignores.MayIncludeDescendant(c.Path) {
			continue
		}
		combined.checkouts = append(combined.checkouts, c)
		prefix := c.Path + "/"
		if c.Skipped != "" {
			combined.skipped = append(combined.skipped, SkippedPath{Path: c.Path, Reason: c.Kind, Detail: c.Skipped})
			continue
		}
		dir := filepath.Join(view.repo, filepath.FromSlash(c.Path))
		child, err := openCheckoutSource(ctx, dir, c.Commit, maxBytes)
		if err != nil {
			return openedSource{}, errors.Join(fmt.Errorf("open checkout %q: %w", c.Path, err), combined.close())
		}
		parts[c.Path] = child
		combined.addCheckoutListing(prefix, child)
	}
	slices.Sort(combined.paths)
	paths, warnings := capSourceFiles(combined.paths, maxFiles)
	combined.paths = paths
	combined.warnings = append(combined.warnings, warnings...)

	combined.read = func(p string) (string, bool) {
		dir, rel := view.split(p)
		if read := parts[dir].read; read != nil {
			return read(rel)
		}
		return "", false
	}
	combined.readPrefix = func(p string, n int) (string, bool) {
		dir, rel := view.split(p)
		if read := parts[dir].readPrefix; read != nil {
			return read(rel, n)
		}
		return "", false
	}
	combined.oversize = func(p string) (oversizeFile, bool) {
		dir, rel := view.split(p)
		if parts[dir].oversize == nil {
			return oversizeFile{}, false
		}
		return parts[dir].oversize(rel)
	}
	combined.prime = func(paths []string) error {
		groups := map[string][]string{}
		for _, p := range paths {
			dir, rel := view.split(p)
			groups[dir] = append(groups[dir], rel)
		}
		for dir, group := range groups {
			if prime := parts[dir].prime; prime != nil {
				if err := prime(group); err != nil {
					return err
				}
			}
		}
		return nil
	}
	return combined, nil
}

// addCheckoutListing moves child records into the parent namespace before
// the combined file limit is applied. Pathless warnings keep snapshot scope.
func (combined *openedSource) addCheckoutListing(prefix string, child openedSource) {
	for _, warning := range child.warnings {
		if warning.FilePath != "" {
			warning.FilePath = prefix + warning.FilePath
			if combined.ignores.Ignored(warning.FilePath, false) {
				continue
			}
		}
		combined.warnings = append(combined.warnings, warning)
	}
	for _, p := range child.paths {
		path := prefix + p
		if combined.ignores.Ignored(path, false) {
			continue
		}
		combined.paths = append(combined.paths, path)
		if child.emptyFiles[p] {
			combined.emptyFiles[path] = true
		}
	}
	for _, skip := range child.skipped {
		skip.Path = prefix + skip.Path
		if !combined.ignores.Ignored(skip.Path, skip.Reason == SkipSubmodule) {
			combined.skipped = append(combined.skipped, skip)
		}
	}
	for alias, target := range child.aliases {
		if combined.ignores.Ignored(prefix+alias, false) || combined.ignores.Ignored(prefix+target, false) {
			continue
		}
		if combined.aliases == nil {
			combined.aliases = make(map[string]string)
		}
		combined.aliases[prefix+alias] = prefix + target
	}
}
