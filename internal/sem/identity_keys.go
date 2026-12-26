package sem

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"sort"
	"sync"

	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/identity"
)

// Whole-repository caches (provider records, the search snapshot and what is
// derived from it) are keyed by the identity revisions of the languages their
// tree can hold, plus the core revision, which names their directory. Bumping
// one language's revision therefore moves only the entries of trees with
// that language.
//
// A key is computed before anything is parsed, so the languages come from the
// tree's paths: every language either engine routes a path to, each language
// a file's content can move it to (keyContentLanguages), and the shebang
// languages whenever a path has no routing of its own. That set can only be
// too large, which costs nothing but a rebuild after a bump. In case it is
// ever too small, refuseUncoveredLanguages keeps a snapshot holding a
// language outside its key's set out of the cache.

// keyContentLanguages lists, for a language a path routes to, the languages
// the file's content can select instead (C and Objective-C headers, shared
// extensions, flavours of one file name). Languages without a revision of
// their own need no entry: the core revision covers them.
var keyContentLanguages = map[string][]string{
	"C":         {"C++", "Objective-C"},
	"C++":       {"C", "Objective-C"},
	"BitBake":   {"Clojure"},
	"Puppet":    {"Pascal"},
	"V":         {"Verilog"},
	"Kustomize": {"YAML"},
}

// keyShebangLanguages are the languages an extensionless file can be routed
// to by its first line.
func keyShebangLanguages() []string {
	seen := map[string]struct{}{}
	for _, table := range []map[string]string{shebangInterpreterExtensions, rustShebangInterpreterExtensions} {
		for _, ext := range table {
			seen[treeSitterLanguages[ext].language] = struct{}{}
		}
	}
	return sortedKeys(seen)
}

// keyLanguagesByTree memoizes the language set of a tree. A tree id names its
// content, so the set never changes for a given build.
var keyLanguagesByTree sync.Map // tree -> map[string]bool

// treeKeyLanguages returns the languages the tree's paths can hold.
func treeKeyLanguages(ctx context.Context, absRepo, tree string) (map[string]bool, error) {
	if tree == "" {
		return nil, errors.New("tree languages need a tree")
	}
	if cached, ok := keyLanguagesByTree.Load(tree); ok {
		return cached.(map[string]bool), nil
	}
	if !gitMetadataSafeForSubprocessContext(ctx, absRepo) {
		return nil, errors.New("list tree languages: repository metadata is not safe for a Git subprocess")
	}
	languages := map[string]bool{}
	unrouted := false
	rust := func() bool { return true }
	frozen := func() bool { return false }
	err := gitutil.VisitTreePaths(ctx, absRepo, tree, func(path string) {
		routed := false
		for _, router := range []func() bool{rust, frozen} {
			if spec, ok := languageForPathWithEngine(path, router); ok {
				routed = true
				languages[spec.language] = true
				for _, other := range keyContentLanguages[spec.language] {
					languages[other] = true
				}
			}
		}
		if !routed {
			unrouted = true
		}
	})
	if err != nil {
		return nil, fmt.Errorf("list tree languages: %w", err)
	}
	if unrouted {
		for _, language := range keyShebangLanguages() {
			languages[language] = true
		}
	}
	keyLanguagesByTree.Store(tree, languages)
	return languages, nil
}

// writeLanguageRevisionsKey writes the cache key term: each language of the
// tree that has its own identity revision, with that revision. When the tree
// cannot be listed (Git refused, or metadata unsafe to run it on), the term
// holds every language with a revision of its own: a superset is always
// correct, it only moves the entry on any bump. Such a failure is not
// memoized, so a later key for the same tree lists it again.
func writeLanguageRevisionsKey(ctx context.Context, hash interface{ Write([]byte) (int, error) }, absRepo, tree string) error {
	languages, err := treeKeyLanguages(ctx, absRepo, tree)
	if err != nil {
		languages = map[string]bool{}
		for language := range identity.Current().Languages {
			languages[language] = true
		}
	}
	writeCacheKeyString(hash, "language-revisions", languageRevisionsDigest(languages))
	return nil
}

func languageRevisionsDigest(languages map[string]bool) string {
	names := make([]string, 0, len(languages))
	for language := range languages {
		names = append(names, language)
	}
	sort.Strings(names)
	h := sha256.New()
	for _, language := range names {
		if revision, ok := identity.Language(language); ok {
			writeCacheKeyString(h, language, revision)
		}
	}
	return hex.EncodeToString(h.Sum(nil))
}

// ErrLanguageOutsideCacheKey refuses to cache a snapshot holding a language
// with its own identity revision that its tree's key set does not list. Such
// an entry would survive a bump of that language.
var ErrLanguageOutsideCacheKey = errors.New("snapshot holds a language its cache key does not cover; not cached")

// refuseUncoveredLanguages checks the snapshot's languages against the key set
// computed for its tree in this process. Every production writer derives its
// entry's key before it writes, which records that set. A writer with no set
// for the tree keyed it with every revisioned language (an unlisted tree) or
// addressed the entry by hand (a test); neither needs the check.
func refuseUncoveredLanguages(tree string, languages []string) error {
	cached, ok := keyLanguagesByTree.Load(tree)
	if !ok {
		return nil
	}
	covered := cached.(map[string]bool)
	for _, language := range languages {
		if _, own := identity.Language(language); own && !covered[language] {
			return fmt.Errorf("%w: %s", ErrLanguageOutsideCacheKey, language)
		}
	}
	return nil
}

// restampIdentityRevision sets a cached header's identity revision to this
// build's. A whole-repository entry is keyed by the revisions of its tree's
// languages and the core revision, so it survives a bump of a language the
// tree does not hold and still describes exactly what this build would
// produce; only the opaque revision it recorded is stale. Every cached
// header is read through here or restamped likewise (provider records).
func restampIdentityRevision(header *SnapshotHeader) {
	if header.IdentityRevision != "" {
		header.IdentityRevision = IdentityRevision()
	}
}

func currentIdentityRevisions() IdentityRevisions {
	current := identity.Current()
	return IdentityRevisions{Core: current.Core, Languages: current.Languages}
}
