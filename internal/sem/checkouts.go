package sem

import (
	"context"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/entireio/entire-graph/internal/gitutil"
	"golang.org/x/text/unicode/norm"
)

// Checkout identifies a repository within the parent namespace. A submodule
// commit is always the gitlink object, even when that object is unavailable.
// A named clone has no gitlink and is bound to its own HEAD once per command.
type Checkout struct {
	Path    string `json:"path"`
	Kind    string `json:"kind"`
	Commit  string `json:"commit,omitempty"`
	Skipped string `json:"skipped,omitempty"`
}

type checkoutView struct {
	repo, tree string
	roots      []Checkout
	byPath     map[string]Checkout
	// Preserve the same normalized names for HEAD and the worktree index.
	named, ancestors map[string]string
}

type checkoutViewKey struct{}

func checkouts(ctx context.Context) *checkoutView {
	view, _ := ctx.Value(checkoutViewKey{}).(*checkoutView)
	return view
}

// WithCheckouts binds the requested local Git trees before any cache lookup.
// Key derivation, indexing, search preselection and excerpts must all use the
// same commits. A borrowed context must never extend a different repository.
func WithCheckouts(ctx context.Context, repo string, submodules bool, nested []string) (context.Context, error) {
	abs, err := filepath.Abs(repo)
	if err != nil {
		return ctx, err
	}
	// Only an independent workspace can select children without a parent
	// tree. A missing marker inside another checkout is not sufficient.
	_, markerErr := os.Lstat(filepath.Join(abs, ".git"))
	if len(nested) != 0 && !submodules && errors.Is(markerErr, fs.ErrNotExist) && !repositoryHasGitMetadata(abs) {
		view := &checkoutView{repo: abs}
		return view.bind(ctx, false, slices.Clone(nested), nil, nil)
	}
	// A path below a checkout must not inherit names relative to its parent.
	// Preserve the ordinary non-Git and unsafe-metadata fallback when no
	// checkout has been explicitly requested.
	if markerErr != nil || !gitMetadataSafeForSubprocessContext(ctx, abs) {
		if submodules || len(nested) != 0 {
			return ctx, errors.New("checkout discovery needs a Git worktree root with safe metadata")
		}
		return ctx, nil
	}
	configured, names, err := gitutil.LocalCheckoutConfig(ctx, abs)
	if err != nil {
		// A damaged marker can leave a readable directory without a Git
		// repository. Preserve the ordinary filesystem scan in that case.
		if !submodules && len(nested) == 0 && ctx.Err() == nil {
			if _, rootErr := gitutil.RepoRoot(ctx, abs); rootErr != nil {
				return ctx, ctx.Err()
			}
		}
		return ctx, err
	}
	submodules = submodules || configured
	names = append(names, nested...)
	if !submodules && len(names) == 0 {
		return ctx, nil
	}

	commit, tree, err := resolveCommittedHEAD(ctx, abs)
	if err != nil {
		return ctx, fmt.Errorf("resolve parent for checkout discovery: %w", err)
	}
	files, links, err := gitutil.ListTreeFiles(ctx, abs, commit, nil)
	if err != nil {
		return ctx, err
	}
	view := &checkoutView{repo: abs, tree: tree}
	return view.bind(ctx, submodules, names, files, links)
}

// An empty parent tree denotes a plain workspace. Every selected child
// still has to pass the rooted directory and Git metadata checks.
func (view *checkoutView) bind(ctx context.Context, submodules bool, names, files []string, links []gitutil.TreeLink) (context.Context, error) {
	roots, err := view.selectedCheckoutRoots(submodules, names, files, links)
	if err != nil {
		return ctx, err
	}
	if len(roots) == 0 {
		return ctx, nil
	}
	slices.SortFunc(roots, compareCheckoutPaths)
	anchor, physical, err := newPathTraversalAnchor(view.repo, view.repo)
	if err != nil {
		return ctx, err
	}
	root, err := newSweepDirectoryRoot(physical)
	if err != nil {
		return ctx, err
	}
	defer root.Close()
	// Git directory pointers are resolved to physical names. Compare them
	// with the same spelling of the parent, even under a Windows short path.
	parent, err := root.Open(anchor, "", func() bool { return ctx.Err() == nil })
	if err != nil {
		return ctx, err
	}
	physical, err = canonicalOpenedPath(parent, physical, anchor)
	_ = parent.Close()
	if err != nil {
		return ctx, err
	}
	for i := range roots {
		if err := ctx.Err(); err != nil {
			return ctx, err
		}
		c := &roots[i]
		if !validCheckoutName(c.Path) || !view.localCheckout(ctx, physical, root, anchor, *c) {
			if c.Kind == SkipNestedRepository {
				return ctx, fmt.Errorf("nested repository %q is not a safe local checkout", c.Path)
			}
			c.Skipped = "not initialized or unsafe checkout"
			continue
		}
		child := filepath.Join(physical, filepath.FromSlash(c.Path))
		if c.Kind == SkipSubmodule {
			// Verify the exact object. A branch, tag or a different child HEAD
			// can never fill a missing pin. No URL or submodule command is used.
			pinned, err := gitutil.RevParse(ctx, child, c.Commit+"^{commit}")
			if err != nil || pinned != c.Commit {
				c.Skipped = "pinned commit unavailable locally"
			}
		} else {
			c.Commit, _, err = gitutil.HeadCommitAndTree(ctx, child)
			if err != nil {
				return ctx, fmt.Errorf("resolve nested repository %q HEAD: %w", c.Path, err)
			}
		}
	}
	if err := ctx.Err(); err != nil {
		return ctx, err
	}
	view.roots = roots
	view.byPath = make(map[string]Checkout, len(roots))
	for _, c := range roots {
		view.byPath[c.Path] = c
	}
	return context.WithValue(ctx, checkoutViewKey{}, view), nil
}

func compareCheckoutPaths(a, b Checkout) int { return strings.Compare(a.Path, b.Path) }

func (v *checkoutView) selected(path string) bool {
	_, ok := v.byPath[path]
	return ok
}

// split routes a parent-relative file by whole path components. The empty
// directory always means the parent, including for lookalikes such as dep2.
func (v *checkoutView) split(path string) (dir, rel string) {
	for i, ch := range path {
		if ch == '/' && v.selected(path[:i]) {
			return path[:i], path[i+1:]
		}
	}
	return "", path
}

func validCheckoutName(name string) bool {
	if name == "." || !fs.ValidPath(name) || strings.ContainsAny(name, "\\\x00:") || hasGitDirComponent(strings.ToLower(name)) {
		return false
	}
	_, err := filepath.Localize(name)
	return err == nil
}

func foldCheckoutPath(path string) string { return strings.ToLower(norm.NFC.String(path)) }

// Check both directions. A tracked file may be inside a named checkout or
// occupy one of its ancestor paths. Match whole path components only.
func (view *checkoutView) overlappingName(path string) string {
	path = foldCheckoutPath(path)
	if name := view.ancestors[path]; name != "" {
		return name
	}
	for i, ch := range path {
		if ch == '/' && view.named[path[:i]] != "" {
			return view.named[path[:i]]
		}
	}
	return view.named[path]
}

// A named clone may not shadow a tracked path, enter a gitlink by an
// alternate spelling or overlap another selected root. Check the parent
// listing once, even if a workspace names many children.
func (view *checkoutView) selectedCheckoutRoots(submodules bool, names, files []string, links []gitutil.TreeLink) ([]Checkout, error) {
	var roots []Checkout
	if submodules {
		for _, link := range links {
			if link.Submodule {
				roots = append(roots, Checkout{Path: link.Path, Kind: SkipSubmodule, Commit: link.Object})
			}
		}
	}
	if len(names) == 0 {
		return roots, nil
	}
	view.named = make(map[string]string, len(names))
	view.ancestors = make(map[string]string)
	slices.Sort(names)
	for _, name := range slices.Compact(names) {
		if !validCheckoutName(name) {
			return nil, fmt.Errorf("nested repository %q must be a clean repository-relative directory", name)
		}
		if other := view.overlappingName(name); other != "" {
			return nil, fmt.Errorf("nested repositories %q and %q overlap", name, other)
		}
		path := foldCheckoutPath(name)
		view.named[path] = name
		for i, ch := range path {
			if ch == '/' {
				view.ancestors[path[:i]] = name
			}
		}
		roots = append(roots, Checkout{Path: name, Kind: SkipNestedRepository})
	}
	for _, link := range links {
		if name := view.overlappingName(link.Path); name != "" {
			return nil, fmt.Errorf("nested repository %q overlaps a tracked link", name)
		}
	}
	for _, p := range files {
		if name := view.overlappingName(p); name != "" {
			return nil, fmt.Errorf("nested repository %q overlaps a tracked path", name)
		}
	}
	return roots, nil
}

// A gitfile may name the parent repository's modules directory or storage
// inside the workspace. It cannot turn an untracked directory into a view
// of an unrelated repository somewhere else on the same volume.
func checkoutGitDir(dir string) (string, bool) {
	marker := filepath.Join(dir, ".git")
	info, err := os.Lstat(marker)
	if err != nil || pathMayRedirect(info) {
		return "", false
	}
	if info.IsDir() {
		return marker, true
	}
	if !info.Mode().IsRegular() {
		return "", false
	}
	target, ok := readGitDirPointerAtSize(marker, info.Size())
	target = filepath.FromSlash(target)
	if !ok || !gitTargetPathValid(target) {
		return "", false
	}
	if absolute, ok := gitAbsolutePath(dir, target); ok {
		target = absolute
	} else {
		target = gitJoinRelative(dir, target)
	}
	f, resolved, err := openSameVolumePath(dir, target)
	if err != nil {
		return "", false
	}
	defer f.Close()
	targetInfo, err := f.Stat()
	return resolved, err == nil && targetInfo.IsDir()
}

func (view *checkoutView) checkoutMetadataInside(parent, child string, submodule bool) bool {
	dir, ok := checkoutGitDir(child)
	if !ok {
		return false
	}
	var parentDir, parentCommon string
	if view.tree != "" {
		parentDir, ok = checkoutGitDir(parent)
		if !ok {
			return false
		}
		parentCommon, ok = gitCommonDir(parentDir)
		if !ok {
			return false
		}
	}
	inside := func(base, target string) bool {
		rel, err := filepath.Rel(base, target)
		return err == nil && rel != "." && filepath.IsLocal(rel)
	}
	allowed := func(target string) bool {
		// A linked parent may keep initialized submodules under either
		// its private Git directory or the common repository's modules.
		if target == parentDir || target == parentCommon {
			return false
		}
		if parentDir != "" && (inside(parentDir, target) || inside(parentCommon, target)) {
			return submodule && (inside(filepath.Join(parentDir, "modules"), target) ||
				inside(filepath.Join(parentCommon, "modules"), target))
		}
		if inside(child, target) {
			return true
		}
		// Allow separate storage in this workspace, but never the .git
		// directory (or common directory) of an unselected sibling.
		rel, err := filepath.Rel(parent, target)
		return err == nil && rel != "." && filepath.IsLocal(rel) && !hasGitDirComponent(strings.ToLower(rel))
	}
	if !allowed(dir) {
		return false
	}
	common, ok := gitCommonDir(dir)
	return ok && allowed(common)
}

// The sweep opener refuses mounts, redirects and symlinks at every component.
// Require a real marker before asking Git anything in the child. Otherwise
// discovery in an empty submodule directory would walk up to the parent.
func (view *checkoutView) localCheckout(ctx context.Context, parent string, root *sweepDirectoryRoot, anchor pathTraversalAnchor, c Checkout) bool {
	opened, err := root.Open(anchor, c.Path, func() bool { return ctx.Err() == nil })
	if err != nil {
		return false
	}
	defer opened.Close()
	requested := filepath.Join(parent, filepath.FromSlash(c.Path))
	child, err := canonicalOpenedPath(opened, requested, anchor)
	if err != nil {
		return false
	}
	// An alias inside the repository must not bypass the tracked-path and
	// gitlink overlap checks made against the requested name.
	if rel, err := filepath.Rel(requested, child); err != nil || rel != "." {
		return false
	}
	if !view.checkoutMetadataInside(parent, child, c.Kind == SkipSubmodule) || !gitMetadataSafeForSubprocess(child) {
		return false
	}
	actual, err := gitutil.RepoRoot(ctx, child)
	if err != nil {
		return false
	}
	info, err := os.Stat(actual)
	held, statErr := opened.Stat()
	return err == nil && statErr == nil && os.SameFile(info, held)
}

// Child-only languages are absent from the superproject's tree. Key a
// composite by every revision, just as for an unlisted tree, without changing
// the language set memoized for the parent on its own.
func writeSnapshotRevisionsKey(ctx context.Context, hash io.Writer, repo, tree string, strict bool) error {
	view := checkouts(ctx)
	if view == nil {
		return writeLanguageRevisionsKey(ctx, hash, repo, tree, strict)
	}
	if view.repo != repo || view.tree != tree {
		return errors.New("repository changed during checkout discovery")
	}
	writeCacheKeyString(hash, "language-revisions", languageRevisionsDigest(allRevisionedLanguages()))
	for _, c := range view.roots {
		writeCacheKeyString(hash, "checkout-kind", c.Kind)
		writeCacheKeyString(hash, "checkout-path", c.Path)
		writeCacheKeyString(hash, "checkout-commit", c.Commit)
		writeCacheKeyString(hash, "checkout-skipped", c.Skipped)
	}
	return nil
}

// HasCheckouts reports whether the command's inputs extend beyond one Git tree.
func HasCheckouts(ctx context.Context) bool { return checkouts(ctx) != nil }

func (h SnapshotHeader) hasIndexedCheckout() bool {
	for _, c := range h.Checkouts {
		if c.Skipped == "" {
			return true
		}
	}
	return false
}

// ReadCheckoutFile serves CLI excerpts from the same immutable object as the
// graph. A handled but missing file must never fall back to a working copy.
func ReadCheckoutFile(ctx context.Context, repo, path string, limit int64) (content string, ok, handled bool) {
	view := checkouts(ctx)
	if view == nil {
		return "", false, false
	}
	name, rel := view.split(path)
	if name == "" {
		return "", false, false
	}
	c := view.byPath[name]
	abs, err := filepath.Abs(repo)
	if err != nil || abs != view.repo || c.Skipped != "" || !gitutil.IsCanonicalGitTreePath(rel) {
		return "", false, true
	}
	dir := filepath.Join(abs, filepath.FromSlash(c.Path))
	if !gitMetadataSafeForSubprocess(dir) {
		return "", false, true
	}
	reader := gitutil.NewLimitedFileReader(ctx, dir, c.Commit, limit)
	defer reader.Close()
	result, err := reader.ReadFile(rel)
	return result.Content, err == nil && result.Status == gitutil.LimitedFileContent, true
}
