package sem

import (
	"context"
	"fmt"
	"os"
	"path/filepath"

	"github.com/entireio/entire-graph/internal/gitutil"
)

// RepoFile is a file Git lists.
type RepoFile struct {
	Path string
	Size int64
}

// ListRepoFiles lists the regular files Git sees in the snapshot's view of
// repo, whether or not the index has a record for them: commit's tree, or the
// tracked and unignored files of the working tree when commit is empty. The
// commits of selected child checkouts are included in both.
//
// The checks that guard the provider's own listing run first, and a repository
// they refuse is an error with no Git process started. Credential stores are
// left out by the built-in rules. The other ignore rules are not applied: a
// caller that looks for evidence of use must see what the index was told to
// leave out.
func ListRepoFiles(ctx context.Context, repo, commit string) ([]RepoFile, error) {
	if !gitMetadataSafeForSubprocessContext(ctx, repo) {
		return nil, gitMetadataRefusalError(repo)
	}
	var secrets ignoreMatcher
	secrets.loadBuiltinSecretRules()
	var files []RepoFile
	add := func(path string, size int64) {
		if !secrets.Ignored(path, false) {
			files = append(files, RepoFile{Path: path, Size: size})
		}
	}
	addTree := func(dir, rev, prefix string) error {
		blobs, err := gitutil.ListTreeBlobs(ctx, dir, rev)
		for _, blob := range blobs {
			if !blob.Symlink {
				add(prefix+blob.Path, blob.Size)
			}
		}
		return err
	}
	if commit != "" {
		if err := addTree(repo, commit, ""); err != nil {
			return nil, err
		}
	} else {
		// Listing untracked files makes Git walk the whole tree, so the walk
		// has to be safe first: no nested gitfile, mount or redirect.
		if _, err := gitWorktreeSafeBeforeListing(ctx, repo); err != nil {
			return nil, err
		}
		listed, err := gitutil.ListWorktreeFiles(ctx, repo)
		if err != nil {
			return nil, err
		}
		for _, path := range listed {
			info, err := os.Lstat(filepath.Join(repo, filepath.FromSlash(path)))
			if err == nil && info.Mode().IsRegular() {
				add(filepath.ToSlash(path), info.Size())
			}
		}
	}
	if view := checkouts(ctx); view != nil && view.repo == repo {
		for _, checkout := range view.roots {
			if checkout.Skipped != "" {
				continue
			}
			dir := filepath.Join(repo, filepath.FromSlash(checkout.Path))
			if !gitMetadataSafeForSubprocessContext(ctx, dir) {
				return nil, gitMetadataRefusalError(dir)
			}
			if err := addTree(dir, checkout.Commit, checkout.Path+"/"); err != nil {
				return nil, fmt.Errorf("list %s: %w", checkout.Path, err)
			}
		}
	}
	return files, nil
}
