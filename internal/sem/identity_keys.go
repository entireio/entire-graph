package sem

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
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
// a file's content can move it to (keyContentLanguages), each language whose
// extractor reads part of such a file (keyEmbeddedLanguages), and the shebang
// languages whenever a path has no routing of its own. That set can only be
// too large, which costs nothing but a rebuild after a bump. In case it is
// ever too small, refuseUncoveredLanguages keeps a snapshot holding a
// language outside its key's set out of the cache.

// keyContentLanguages lists, for a language a path routes to, the languages
// the file's content can select instead (C and Objective-C headers, shared
// extensions, flavours of one file name). Languages without a revision of
// their own need no entry: the core revision covers them.
var keyContentLanguages = map[string][]string{
	"C":           {"C++", "Objective-C"},
	"C++":         {"C", "Objective-C"},
	"Objective-C": {"MATLAB"},
	"BitBake":     {"Clojure"},
	"Puppet":      {"Pascal"},
	"V":           {"Verilog"},
	"Kustomize":   {"YAML"},
}

// keyEmbeddedLanguages lists the other extractors that read each file.
// For example, .mm files use both the C++ and Objective-C extractors.
// A bump of either language can change the result even in a tree with
// only .mm files, so the file's key (fileIdentityRevision) and the tree's
// key both carry their revisions.
var keyEmbeddedLanguages = map[string][]string{
	"Rattle":        {"Rust"},
	"Vue":           {"JavaScript", "TypeScript"},
	"Svelte":        {"JavaScript", "TypeScript"},
	"Astro":         {"JavaScript", "TypeScript"},
	"EJS":           {"JavaScript"},
	"Razor":         {"C#"},
	"Blade":         {"PHP"},
	"Objective-C++": {"C++", "Objective-C"},
}

// fileIdentityRevision is the identity revision term of one file read as
// language: that language's revision, followed by the revision of each
// language its extractor embeds. It is empty when none of them has a
// revision of its own (the core revision covers the file), and equals the
// language's own revision for a language that embeds none.
func fileIdentityRevision(language string) string {
	revision, _ := identity.Language(language)
	for _, embedded := range keyEmbeddedLanguages[language] {
		if other, ok := identity.Language(embedded); ok {
			revision += "+" + embedded + ":" + other
		}
	}
	return revision
}

// addKeyLanguage adds language and every language its extractor embeds.
func addKeyLanguage(languages map[string]bool, language string) {
	languages[language] = true
	for _, embedded := range keyEmbeddedLanguages[language] {
		languages[embedded] = true
	}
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

// keyLanguagesByTree memoizes the language set of a tree under the active
// extension aliases. keyLanguageCountsByTree keeps the counts for deriving
// an ancestor's set without another listing (see deriveTreeKeyLanguages).
var (
	keyLanguagesByTree      sync.Map // tree -> map[string]bool
	keyLanguageCountsByTree sync.Map // tree -> keyLanguageCounts
)

// keyLanguageCounts counts, for each language, the paths of a tree that put
// it in the key set, and the paths no engine routes. The set is the languages
// counted at least once, plus the shebang languages when a path is unrouted.
type keyLanguageCounts struct {
	languages map[string]int
	unrouted  int
}

// add counts path's languages delta times (+1 for a path the tree holds, -1
// for one it no longer holds): every language either engine routes path to,
// each language its content can move it to, and each language those embed.
func (c keyLanguageCounts) add(path string, delta int) keyLanguageCounts {
	routed := false
	for _, router := range []func() bool{func() bool { return true }, func() bool { return false }} {
		if spec, ok := languageForPathWithEngine(path, router); ok {
			routed = true
			for _, language := range append([]string{spec.language}, keyContentLanguages[spec.language]...) {
				c.languages[language] += delta
				for _, embedded := range keyEmbeddedLanguages[language] {
					c.languages[embedded] += delta
				}
			}
		}
	}
	// The first bytes of a file with one of Oracle's suffixes can still route it.
	if !routed || nextOracleSource(path, func() bool { return true }) {
		c.unrouted += delta
	}
	return c
}

func (c keyLanguageCounts) set() map[string]bool {
	languages := map[string]bool{}
	for language, count := range c.languages {
		if count > 0 {
			languages[language] = true
		}
	}
	if c.unrouted > 0 {
		for _, language := range keyShebangLanguages() {
			addKeyLanguage(languages, language)
		}
	}
	return languages
}

func languageTreeKey(tree string) string {
	if nextSelected("data") {
		tree += "\x00next-data" // routes Oracle suffixes
	}
	if key := configuredAliases(RustEngineEnabled).key; key != "" {
		return tree + "\x00" + key
	}
	return tree
}

func storeTreeKeyLanguages(tree string, counts keyLanguageCounts) map[string]bool {
	tree = languageTreeKey(tree)
	languages := counts.set()
	keyLanguageCountsByTree.Store(tree, counts)
	keyLanguagesByTree.Store(tree, languages)
	return languages
}

// treeKeyLanguages returns the languages the tree's paths can hold. It lists
// the tree once per process; a failed listing is returned and not memoized.
func treeKeyLanguages(ctx context.Context, absRepo, tree string) (map[string]bool, error) {
	if tree == "" {
		return nil, errors.New("tree languages need a tree")
	}
	if cached, ok := keyLanguagesByTree.Load(languageTreeKey(tree)); ok {
		return cached.(map[string]bool), nil
	}
	if !gitMetadataSafeForSubprocessContext(ctx, absRepo) {
		return nil, errors.New("list tree languages: repository metadata is not safe for a Git subprocess")
	}
	counts := keyLanguageCounts{languages: map[string]int{}}
	err := gitutil.VisitTreePaths(ctx, absRepo, tree, func(path string) {
		counts = counts.add(path, 1)
	})
	if err != nil {
		return nil, fmt.Errorf("list tree languages: %w", err)
	}
	return storeTreeKeyLanguages(tree, counts), nil
}

// deriveTreeKeyLanguages memoizes tree's language set from that of from, a
// tree already counted in this process, by applying the paths one comparison
// of the two trees reports changed, instead of listing tree. The set is the one
// treeKeyLanguages would list. HeadIndexEntries keys HEAD and up to
// MaxStoreContextAncestorDistance first-parent ancestors, each close to the
// next, so it lists HEAD once and compares each ancestor with its child. When
// from is not counted or the comparison fails, nothing is stored and
// treeKeyLanguages lists tree as usual, reporting any failure of its own.
func deriveTreeKeyLanguages(ctx context.Context, absRepo, from, tree string) {
	if _, ok := keyLanguagesByTree.Load(languageTreeKey(tree)); ok {
		return
	}
	cached, ok := keyLanguageCountsByTree.Load(languageTreeKey(from))
	if !ok || !gitMetadataSafeForSubprocessContext(ctx, absRepo) {
		return
	}
	base := cached.(keyLanguageCounts)
	counts := keyLanguageCounts{languages: make(map[string]int, len(base.languages)), unrouted: base.unrouted}
	for language, count := range base.languages {
		counts.languages[language] = count
	}
	err := gitutil.VisitTreeBlobChanges(ctx, absRepo, from, tree, func(path string, inFrom, inTree bool) {
		if inFrom {
			counts = counts.add(path, -1)
		}
		if inTree {
			counts = counts.add(path, 1)
		}
	})
	if err != nil {
		return
	}
	storeTreeKeyLanguages(tree, counts)
}

// writeLanguageRevisionsKey writes the cache key term: each language of the
// tree that has its own identity revision, with that revision.
//
// When the tree cannot be listed (Git refused, or metadata unsafe to run it
// on), a strict caller gets the error: HeadIndexEntries must derive exactly
// the key a reader and writer use, or report that it cannot. Every other
// caller is a reader or writer of the entry, and for it the term then holds
// every language with a revision of its own. That is safe: a superset only
// moves the entry on any bump, so it is never served across one, and a reader
// keyed the same way finds only an entry written that way. No set is
// memoized, so refuseUncoveredLanguages has nothing to check such an entry
// against and needs nothing, and a later key for the tree lists it again.
func writeLanguageRevisionsKey(ctx context.Context, hash io.Writer, absRepo, tree string, strict bool) error {
	languages, err := treeKeyLanguages(ctx, absRepo, tree)
	if err != nil {
		if strict {
			return err
		}
		languages = allRevisionedLanguages()
	}
	writeCacheKeyString(hash, "language-revisions", languageRevisionsDigest(languages))
	return nil
}

// allRevisionedLanguages is every language with an identity revision of its
// own: the key set of a tree that could not be listed.
func allRevisionedLanguages() map[string]bool {
	languages := map[string]bool{}
	for language := range identity.Current().Languages {
		languages[language] = true
	}
	return languages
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

// refuseUncoveredLanguages checks the snapshot's languages, and the languages
// their extractors embed, against the key set computed for its tree in this
// process. Every production writer derives its
// entry's key before it writes, which records that set. A writer with no set
// for the tree keyed it with every revisioned language (an unlisted tree) or
// addressed the entry by hand (a test); neither needs the check.
func refuseUncoveredLanguages(tree string, languages []string) error {
	cached, ok := keyLanguagesByTree.Load(languageTreeKey(tree))
	if !ok {
		return nil
	}
	covered := cached.(map[string]bool)
	for _, language := range languages {
		for _, keyed := range append([]string{language}, keyEmbeddedLanguages[language]...) {
			if _, own := identity.Language(keyed); own && !covered[keyed] {
				return fmt.Errorf("%w: %s", ErrLanguageOutsideCacheKey, keyed)
			}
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
