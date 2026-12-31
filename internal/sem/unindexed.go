package sem

import (
	"context"
	"fmt"
	"os"
	"path"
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
// commits of selected child checkouts are included in both. unread names what
// Git tracks but this view cannot read: other submodules, and the files a
// sparse checkout leaves out.
//
// The checks that guard the provider's own listing run first, and a repository
// they refuse is an error with no Git process started. Git directories and
// credential stores are left out by the provider's rules, and so is a path
// through a symbolic link. The other ignore rules are not applied: a caller
// that looks for evidence of use must see what the index was told to leave out.
func ListRepoFiles(ctx context.Context, repo, commit string) (files []RepoFile, unread []string, err error) {
	if !gitMetadataSafeForSubprocessContext(ctx, repo) {
		return nil, nil, gitMetadataRefusalError(repo)
	}
	var secrets ignoreMatcher
	secrets.loadBuiltinSecretRules()
	add := func(path string, size int64) {
		if !secrets.Ignored(path, false) {
			files = append(files, RepoFile{Path: path, Size: size})
		}
	}
	view := checkouts(ctx)
	if view != nil && view.repo != repo {
		view = nil
	}
	submodule := func(path string) {
		if view != nil {
			if checkout, ok := view.byPath[path]; ok && checkout.Skipped == "" {
				return
			}
		}
		unread = append(unread, path)
	}
	addTree := func(dir, rev, prefix string) error {
		_, links, err := gitutil.ListTreeFiles(ctx, dir, rev, nil)
		if err != nil {
			return err
		}
		skip := make(map[string]bool, len(links))
		for _, link := range links {
			skip[link.Path] = true
			if link.Submodule {
				submodule(prefix + link.Path)
			}
		}
		blobs, err := gitutil.ListTreeBlobs(ctx, dir, rev)
		for _, blob := range blobs {
			if !skip[blob.Path] {
				add(prefix+blob.Path, blob.Size)
			}
		}
		return err
	}
	if commit != "" {
		if err := addTree(repo, commit, ""); err != nil {
			return nil, nil, err
		}
	} else if err := listWorktreeRepoFiles(ctx, repo, add, submodule, &unread); err != nil {
		return nil, nil, err
	}
	if view != nil {
		for _, checkout := range view.roots {
			if checkout.Skipped != "" {
				continue
			}
			dir := filepath.Join(repo, filepath.FromSlash(checkout.Path))
			if !gitMetadataSafeForSubprocessContext(ctx, dir) {
				return nil, nil, gitMetadataRefusalError(dir)
			}
			if err := addTree(dir, checkout.Commit, checkout.Path+"/"); err != nil {
				return nil, nil, fmt.Errorf("list %s: %w", checkout.Path, err)
			}
		}
	}
	return files, unread, nil
}

func listWorktreeRepoFiles(ctx context.Context, repo string, add func(string, int64), submodule func(string), unread *[]string) error {
	// Listing untracked files makes Git walk the whole tree, so the walk has to
	// be safe first: no nested gitfile, mount or redirect.
	if _, err := gitWorktreeSafeBeforeListing(ctx, repo); err != nil {
		return err
	}
	listed, err := gitutil.ListWorktreeFiles(ctx, repo)
	if err != nil {
		return err
	}
	gitDirs := newGitDirExcluder(ctx, repo)
	gitDirs.unlistedRoots, gitDirs.gitAnsweredRoots = gitSweepRootsFromGit(ctx, repo, gitDirs)
	gitDirs.observeListedPaths(listed, nil)
	if err := gitDirs.listedObservationError(); err != nil {
		return err
	}
	linked := map[string]bool{".": false}
	var throughLink func(dir string) bool
	throughLink = func(dir string) bool {
		through, known := linked[dir]
		if !known {
			info, err := os.Lstat(filepath.Join(repo, filepath.FromSlash(dir)))
			through = err == nil && !info.IsDir() || throughLink(path.Dir(dir))
			linked[dir] = through
		}
		return through
	}
	var missing []string
	for _, entry := range listed {
		rel := filepath.ToSlash(entry)
		if gitDirs.excluded(rel) || throughLink(path.Dir(rel)) {
			continue
		}
		switch info, err := os.Lstat(filepath.Join(repo, entry)); {
		case err != nil:
			missing = append(missing, rel)
		case info.Mode().IsRegular():
			add(rel, info.Size())
		case info.IsDir():
			submodule(rel)
		}
	}
	// A file deleted from the working tree is gone from this view. One a sparse
	// checkout leaves out is still part of the repository.
	sparse, err := gitutil.IndexFlaggedPaths(ctx, repo, missing)
	*unread = append(*unread, sparse...)
	return err
}
