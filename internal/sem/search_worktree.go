package sem

import (
	"bytes"
	"context"
	"crypto/sha1"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"

	"github.com/entireio/entire-graph/internal/gitutil"
)

// Verification is optional. Bound streaming reads per request and the bytes
// retained for resolver inputs. A larger input uses the fresh provider.
const (
	maxVerificationBytes      = 512 << 20
	maxVerificationInputBytes = 4 << 20
	maxVerificationCandidates = 1 << 16
	maxOverlayEdits           = 32
)

// A proof belongs to one request. Only the committed reader may populate
// persistent entries, even on a cold miss after a successful comparison.
type verifiedWorktree struct {
	commit, tree string
	options      ProviderSnapshotOptions
	edited       map[string]string // path to verified Git object ID of the new bytes
}

// A nil comparison requires a fresh build. Only an empty edited set
// permits serving the committed graph directly.
func compareWorktree(ctx context.Context, repo string, options ProviderSnapshotOptions) *verifiedWorktree {
	abs, err := filepath.Abs(repo)
	if err != nil || options.ProjectVersion != nil {
		return nil
	}
	ctx, safe := newGitMetadataValidation(ctx, abs)
	if !safe {
		return nil
	}
	commit, tree, err := resolveCommittedHEAD(ctx, abs)
	if err != nil || (len(tree) != sha1.Size*2 && len(tree) != sha256.Size*2) {
		return nil
	}
	root, err := os.OpenRoot(abs)
	if err != nil {
		return nil
	}
	defer root.Close()
	pinned := pinnedRootIdentity(root)
	options, err = ensureProviderCachePolicy(abs, options)
	if err != nil || pinned == nil {
		return nil
	}

	// Compare the provider's effective inventories before any query-specific
	// selection. Listing success alone cannot establish equivalence: root
	// .gitignore, for example, can hide a tracked file only in the worktree.
	blobs, err := gitutil.BoundedRegularBlobs(ctx, abs, tree)
	if err != nil {
		return nil
	}
	paths := sortedKeysOf(blobs)
	ignores, err := options.cachePolicy.matcher()
	if err != nil {
		return nil
	}
	vendor, err := headVendorIgnoreRules(ctx, abs, commit, paths, ignores)
	if err != nil {
		return nil
	}
	ignores.nested = vendor.byDir
	headLedger := &repoIgnoreLedger{listingLimit: options.MaxFiles}
	paths = filterIgnoredPaths(filterVendoredPaths(paths, anyReincludes{vendor, ignores}), ignores, headLedger)
	// A committed symlink can resolve an import (see resolveTreeLinks), so a
	// link retargeted or removed in the worktree must decline reuse.
	if !worktreeLinksMatch(ctx, abs, tree, root) {
		return nil
	}
	if _, warnings := capSourceFiles(paths, options.MaxFiles); len(warnings) != 0 {
		return nil
	}
	matches := func() bool {
		wt, err := loadWorktreeIgnoreMatcher(abs, options.IgnoreFiles, options.IncludeFiles)
		if err != nil {
			return false
		}
		ledger := &repoIgnoreLedger{listingLimit: options.MaxFiles}
		// A filesystem fallback cannot establish Git's complete include set.
		gitListed := false
		listed, warnings, mounts, err := worktreeSourceListingWithLister(ctx, abs, &wt, len(options.IncludeFiles) > 0, ledger,
			func(ctx context.Context, repo string) ([]string, error) {
				paths, err := gitutil.ListWorktreeFiles(ctx, repo)
				gitListed = err == nil
				return paths, err
			})
		return err == nil && gitListed && len(warnings) == 0 && len(mounts) == 0 && slices.Equal(listed, paths) &&
			reflect.DeepEqual(ledger.report(), headLedger.report())
	}
	if !matches() {
		return nil
	}

	check := blobComparison{route: newLanguageRouter(), ctx: ctx, root: root, blobs: blobs, remaining: maxVerificationBytes,
		seen: make(map[string]os.FileInfo), buf: make([]byte, 64<<10), edited: make(map[string]string)}
	var goFiles, rustFiles, cargoFiles, dartFiles []string
	for _, path := range paths {
		if jsImporterExtension(filepath.Ext(path)) {
			var source bytes.Buffer
			if blobs[path].Size > maxVerificationInputBytes || !check.source(path, &source) ||
				!check.scriptInputs(path, source.String()) {
				return nil
			}
		} else if !check.source(path, nil) {
			return nil
		}
		// Like buildManifestImportResolver, include listed manifests even
		// when a custom [lib] path puts all Rust files outside the package.
		if filepath.Base(path) == "Cargo.toml" {
			cargoFiles = append(cargoFiles, path)
		}
		switch strings.ToLower(filepath.Ext(path)) {
		case ".go":
			goFiles = append(goFiles, path)
		case ".rs":
			rustFiles = append(rustFiles, path)
		case ".dart":
			dartFiles = append(dartFiles, path)
		}
	}
	// A relative import or re-export can reach an excluded file. All listed
	// scripts were scanned, so the first such edge in any chain suffices to
	// decline reuse. Never open excluded source to extend the inventory.
	for path := range check.candidates {
		if _, listed := check.seen[filepath.FromSlash(path)]; listed {
			continue
		}
		if _, tracked := blobs[path]; tracked || !check.optional(path) {
			return nil
		}
	}
	// Policy files can themselves be ignored. Include nested rules that
	// govern vendored-directory discovery even outside the filtered listing.
	for path := range blobs {
		if (filepath.Base(path) == ".gitignore" || filepath.Base(path) == graphIgnoreFileName) && !check.optional(path) {
			return nil
		}
	}
	if !check.optional(".gitignore") || !check.optional(graphIgnoreFileName) ||
		!check.manifests(goFiles, rustFiles, cargoFiles, dartFiles) {
		return nil
	}

	// Repeat discovery after reading. Recheck the files, policy, checkout
	// identity and revision as well so an observed change is a fresh build.
	if options.afterWorktreeHash != nil {
		options.afterWorktreeHash()
	}
	if !matches() || !check.stable() {
		return nil
	}
	current, err := captureIgnorePolicy(abs, options.IgnoreFiles, options.IncludeFiles)
	if err != nil || !reflect.DeepEqual(current, options.cachePolicy) {
		return nil
	}
	info, err := os.Stat(abs)
	if err != nil || !os.SameFile(pinned, info) {
		return nil
	}
	now, nowTree, err := resolveCommittedHEAD(ctx, abs)
	if err != nil || now != commit || nowTree != tree {
		return nil
	}
	options.Worktree = false
	return &verifiedWorktree{commit, tree, options, check.edited}
}

type blobComparison struct {
	route          languageRouter
	ctx            context.Context
	root           *os.Root
	blobs          map[string]gitutil.RegularBlob
	remaining      int64
	seen           map[string]os.FileInfo
	buf            []byte
	candidates     map[string]struct{}
	candidateBytes int
	edited         map[string]string
	editBytes      int64
}

// Hash the exact bytes, including Git's object header. The object ID format
// belongs to the repository. No index timestamps, filters or conversions.
func (c *blobComparison) matches(path string, capture *bytes.Buffer) bool {
	return c.compareBlob(path, capture, false)
}

// Only ordinary, supported source files may differ. Optional inputs (policy,
// manifests and otherwise excluded dependencies) always require exact bytes.
func (c *blobComparison) source(path string, capture *bytes.Buffer) bool {
	return c.compareBlob(path, capture, c.route.supports(path))
}

func (c *blobComparison) compareBlob(path string, capture *bytes.Buffer, editable bool) bool {
	blob, ok := c.blobs[path]
	if !ok || blob.Size > c.remaining || c.ctx.Err() != nil {
		return false
	}
	name := filepath.FromSlash(path)
	limit := blob.Size
	if editable {
		limit = min(c.remaining, max(limit, maxVerificationInputBytes))
	}
	file, ok := openHeadKeyInput(c.root, name, limit)
	if !ok || file == nil {
		return false
	}
	defer file.Close()
	info, err := file.Stat()
	if err != nil || info.Size() > limit || (!editable && info.Size() != blob.Size) ||
		(capture != nil && info.Size() > maxVerificationInputBytes) {
		return false
	}
	h := sha1.New()
	if len(blob.ID) == sha256.Size*2 {
		h = sha256.New()
	}
	fmt.Fprintf(h, "blob %d\x00", info.Size())
	var dst io.Writer = h
	if capture != nil {
		dst = io.MultiWriter(dst, capture)
	}
	n, err := io.CopyBuffer(dst, io.LimitReader(file, info.Size()+1), c.buf)
	if err != nil || n != info.Size() {
		return false
	}
	if id := hex.EncodeToString(h.Sum(nil)); id != blob.ID || n != blob.Size {
		c.editBytes += n + blob.Size
		if !editable || len(c.edited) >= maxOverlayEdits || c.editBytes > maxVerificationInputBytes {
			return false
		}
		c.edited[path] = id
	}
	c.seen[name] = info
	c.remaining -= n
	return true
}

func (c *blobComparison) optional(path string) bool {
	name := filepath.FromSlash(path)
	if _, ok := c.seen[name]; ok {
		_, edited := c.edited[path]
		return !edited
	}
	if _, ok := c.blobs[path]; ok {
		return c.matches(path, nil)
	}
	if _, err := c.root.Lstat(name); !os.IsNotExist(err) {
		return false
	}
	c.seen[name] = nil
	return true
}

// scriptInputs follows the same JS binding and re-export scanners as
// resolvedImportedNameModules. Check every relative candidate, even a negative
// lookup or an intermediate barrel that contributes no symbols itself.
func (c *blobComparison) scriptInputs(path, source string) bool {
	if isVuePath(path) {
		view, ok := vueScriptViewOf(source)
		if !ok {
			return true
		}
		source = view.content
	}
	if c.candidates == nil {
		c.candidates = make(map[string]struct{})
	}
	add := func(spec string) bool {
		for _, candidate := range jsLocalImportCandidates(path, strings.TrimSpace(spec)) {
			if _, seen := c.candidates[candidate]; seen {
				continue
			}
			c.candidateBytes += len(candidate)
			if len(c.candidates) >= maxVerificationCandidates || c.candidateBytes > maxVerificationInputBytes ||
				!gitutil.IsCanonicalGitTreePath(candidate) {
				return false
			}
			c.candidates[candidate] = struct{}{}
		}
		return true
	}
	for _, specs := range importedNamesFor(path, source) {
		for _, spec := range specs {
			if !add(spec) {
				return false
			}
		}
	}
	for _, match := range jsNamedReexportPattern.FindAllStringSubmatch(source, -1) {
		if !add(match[2]) {
			return false
		}
	}
	for _, spec := range javascriptStarReexportModules(source) {
		if !add(spec) {
			return false
		}
	}
	return true
}

func (c *blobComparison) manifests(goFiles, rustFiles, cargoFiles, dartFiles []string) bool {
	valid := true
	read := func(path string) (string, bool) {
		if !valid || c.ctx.Err() != nil {
			return "", false
		}
		// The tsconfig chain can lead to an arbitrary next path. Bound the
		// retained bytes independently of the streaming verification budget.
		if blob, ok := c.blobs[path]; ok {
			var content bytes.Buffer
			valid = blob.Size <= maxVerificationInputBytes && c.matches(path, &content)
			return content.String(), valid
		}
		valid = c.optional(path)
		return "", false
	}
	// The Rust import resolver probes crate roots even when excluded from
	// the source list. Their pub use aliases can redirect an included call.
	// Decline tracked exclusions and check missing paths again in stable.
	err := visitManifestInputs(c.ctx, goFiles, rustFiles, cargoFiles, dartFiles, nil, read, func(path, data string) error {
		if !valid || filepath.Base(path) != "Cargo.toml" || parseCargoPackageName(data) == "" {
			return nil
		}
		dir := cargoRustSourceRootDir(path, data)
		for _, file := range []string{"lib.rs", "main.rs", "mod.rs"} {
			root := dir + "/" + file
			if !gitutil.IsCanonicalGitTreePath(root) {
				valid = false
				break
			}
			if _, seen := c.seen[filepath.FromSlash(root)]; seen {
				continue
			}
			if _, tracked := c.blobs[root]; tracked || !c.optional(root) {
				valid = false
				break
			}
		}
		return nil
	})
	return valid && err == nil
}

func (c *blobComparison) stable() bool {
	for name, before := range c.seen {
		after, err := c.root.Lstat(name)
		if before == nil && os.IsNotExist(err) {
			continue
		}
		if before == nil || err != nil || !os.SameFile(before, after) ||
			after.Size() != before.Size() || !after.ModTime().Equal(before.ModTime()) {
			return false
		}
	}
	return c.ctx.Err() == nil
}

// worktreeLinksMatch reports whether every committed symlink is the same
// symlink in the working tree: its target hashes to the committed blob.
func worktreeLinksMatch(ctx context.Context, repo, tree string, root *os.Root) bool {
	_, links, err := gitutil.ListTreeFiles(ctx, repo, tree)
	if err != nil {
		return false
	}
	for _, link := range links {
		if link.Submodule {
			continue
		}
		target, err := root.Readlink(filepath.FromSlash(link.Path))
		if err != nil {
			// With core.symlinks=false Git checks a link out as a small
			// regular file holding the target.
			target, err = readCheckedOutLink(root, link.Path)
			if err != nil {
				return false
			}
		}
		h := sha1.New()
		if len(link.Object) == sha256.Size*2 {
			h = sha256.New()
		}
		fmt.Fprintf(h, "blob %d\x00%s", len(target), filepath.ToSlash(target))
		if hex.EncodeToString(h.Sum(nil)) != link.Object {
			return false
		}
	}
	return true
}

// maxCheckedOutLinkBytes bounds the plain file a link is checked out as.
const maxCheckedOutLinkBytes = 4096

func readCheckedOutLink(root *os.Root, path string) (string, error) {
	file, err := root.Open(filepath.FromSlash(path))
	if err != nil {
		return "", err
	}
	defer file.Close()
	info, err := file.Stat()
	if err != nil || !info.Mode().IsRegular() || info.Size() > maxCheckedOutLinkBytes {
		return "", fmt.Errorf("%s is not a checked-out link", path)
	}
	data, err := io.ReadAll(io.LimitReader(file, maxCheckedOutLinkBytes+1))
	return string(data), err
}
