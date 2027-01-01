package sem

import (
	"context"
	"errors"
	"fmt"
	"path"
	"regexp"
	"sort"
	"strings"

	"github.com/entireio/entire-graph/internal/gitutil"
)

// Reasons a committed path is left out of the graph. Every path the listing
// drops without a parser diagnostic of its own is reported under one of these,
// so a clean health status can no longer hide a dropped dependency tree.
const (
	SkipSubmodule             = "submodule"
	SkipSymlink               = "symlink"
	SkipNestedRepository      = "nested_repository"
	SkipBuiltinDirectoryRule  = "builtin_directory_rule"
	SkipUnrecognizedExtension = "unrecognized_extension"
	SkipSize                  = "size"
	SkipMinified              = "minified"
	SkipTemplate              = "template"
	SkipDialect               = "dialect"
)

// SkippedPath is one path left out of the graph and why.
type SkippedPath struct {
	Path   string `json:"path"`
	Reason string `json:"reason"`
	Detail string `json:"detail,omitempty"`
}

// SkipReport counts and lists the skipped paths of one committed snapshot.
// Each path is counted once, under its first reason. Total equals len(Paths)
// unless PathsTruncated: the list then holds the first maxReportedSkippedPaths
// paths in path order, while Total and ByReason still count every one.
type SkipReport struct {
	Total          int            `json:"total"`
	ByReason       map[string]int `json:"by_reason"`
	Paths          []SkippedPath  `json:"paths"`
	PathsTruncated bool           `json:"paths_truncated,omitempty"`
}

// anyReincludes spares a path when any of its rule sets re-includes it.
type anyReincludes []vendorIgnoreRules

func (a anyReincludes) ReincludesDescendant(rel string) bool {
	for _, rules := range a {
		if rules.ReincludesDescendant(rel) {
			return true
		}
	}
	return false
}

func (a anyReincludes) ReincludesPath(rel string) bool {
	for _, rules := range a {
		if rules.ReincludesPath(rel) {
			return true
		}
	}
	return false
}

// filterVendoredPathsRecording is filterVendoredPaths that also records each
// path the built-in directory rule dropped. A path the ignore rules exclude
// anyway, such as a credential store under vendor/, is not recorded: it was
// never a candidate, and naming it would disclose it.
func filterVendoredPathsRecording(paths []string, vendor vendorIgnoreRules, ignores ignoreMatcher, skipped []SkippedPath) ([]string, []SkippedPath) {
	paths = filterVendoredPathsVisit(paths, vendor, func(rel string) {
		if hasGitDirComponent(rel) || ignores.Ignored(rel, false) {
			return
		}
		skipped = append(skipped, SkippedPath{Path: rel, Reason: SkipBuiltinDirectoryRule,
			Detail: "built-in vendored-directory rule; re-include it with an --include-file rule or a `!dir/` negation"})
	})
	return paths, skipped
}

// resolveTreeLinks records every committed submodule and symlink, and maps a
// symlink that names a listed regular file inside the repository to that file,
// so an import through the link resolves to its target. A link that is itself
// excluded by the ignore rules is neither reported nor resolved, like any
// other excluded path.
func resolveTreeLinks(links []gitutil.TreeLink, paths []string, ignores ignoreMatcher, vendor vendorIgnoreRules, read contentReader, skipped []SkippedPath) (map[string]string, []SkippedPath) {
	if len(links) == 0 {
		return nil, skipped
	}
	listed := make(map[string]bool, len(paths))
	for _, p := range paths {
		listed[p] = true
	}
	var aliases map[string]string
	for _, link := range links {
		if ignores.Ignored(link.Path, link.Submodule) {
			continue
		}
		if link.Submodule {
			skipped = append(skipped, SkippedPath{Path: link.Path, Reason: SkipSubmodule,
				Detail: "submodule contents are not part of this repository's tree"})
			continue
		}
		if vendoredPath(link.Path, vendor) {
			skipped = append(skipped, SkippedPath{Path: link.Path, Reason: SkipBuiltinDirectoryRule,
				Detail: "built-in vendored-directory rule"})
			continue
		}
		target, ok := read(link.Path)
		resolved := ""
		if ok {
			resolved = inTreeLinkTarget(link.Path, target)
		}
		if resolved != "" && listed[resolved] {
			if aliases == nil {
				aliases = make(map[string]string)
			}
			aliases[link.Path] = resolved
			skipped = append(skipped, SkippedPath{Path: link.Path, Reason: SkipSymlink,
				Detail: "resolved to " + resolved})
			continue
		}
		skipped = append(skipped, SkippedPath{Path: link.Path, Reason: SkipSymlink,
			Detail: "target is not a listed file inside the repository"})
	}
	return aliases, skipped
}

// inTreeLinkTarget resolves a relative symlink target against the link's
// directory and returns the repository-relative path, or "" when the target is
// absolute or leaves the repository.
func inTreeLinkTarget(link, target string) string {
	// The blob is the link target byte for byte; trimming it could name a
	// different file.
	if target == "" || strings.HasPrefix(target, "/") || strings.Contains(target, "\\") ||
		strings.ContainsAny(target, "\x00\n") {
		return ""
	}
	joined := path.Clean(path.Join(path.Dir(link), target))
	if joined == "." || joined == ".." || strings.HasPrefix(joined, "../") || hasGitDirComponent(joined) {
		return ""
	}
	return joined
}

// CommittedSkipReport lists the paths the committed snapshot of commit built
// with opts leaves out: submodules, symlinks, untracked nested repositories,
// the built-in directory rule and unrecognised extensions from the listing,
// and size and minified skips from the snapshot's own partial failures. It
// fails when HEAD no longer names commit, so the report never describes a
// different revision than the index it accompanies.
func CommittedSkipReport(ctx context.Context, repo, commit string, opts ProviderSnapshotOptions, failures []PartialFailure) (SkipReport, error) {
	skipped, sc, err := committedSkips(ctx, repo, opts, failures, true)
	if sc.close != nil {
		_ = sc.close()
	}
	if err != nil {
		return SkipReport{}, err
	}
	if commit != "" && sc.commit != commit {
		return SkipReport{}, fmt.Errorf("HEAD moved from %s to %s while the skip report was listed", commit, sc.commit)
	}
	return newSkipReport(skipped, maxReportedSkippedPaths), nil
}

// maxSkippedMentions bounds how many skipped files a lookup miss names.
const maxSkippedMentions = 5

// Reasons a lookup miss names a file the skip report does not list: the graph
// read it but lost facts to a partial failure, or the repository's own ignore
// rules kept it out of the corpus.
const (
	MentionPartialFailure = "partial_failure"
	MentionRepoIgnored    = "repo_ignored"
)

// SkippedNameMentions names the files of the committed HEAD tree that contain
// name as a whole word but whose definitions a lookup could not see, for a
// lookup that found none: files the graph skipped (as the skip report lists
// them), files whose parse failed (failures, the answering snapshot's file
// partial failures: too large, minified, a parse error or timeout), and files
// the repository's own ignore rules excluded. Rules the caller passed with
// --ignore-file are not the repository's and their files are never named.
// Submodules, nested repositories and symlinks have no content of their own
// in the tree and are not searched. At most maxSkippedMentions paths are
// returned; total counts every file that matched.
func SkippedNameMentions(ctx context.Context, repo string, opts ProviderSnapshotOptions, failures []PartialFailure, name string) ([]SkippedPath, int, error) {
	return SkippedNameMentionsIn(ctx, repo, opts, failures, name, "")
}

// SkippedNameMentionsIn restricts the eligible paths before counting and
// capping the hints so an out-of-scope mention cannot displace a local one.
func SkippedNameMentionsIn(ctx context.Context, repo string, opts ProviderSnapshotOptions, failures []PartialFailure, name string, dir DirectoryScope) ([]SkippedPath, int, error) {
	word := mentionWord(name)
	if word == "" {
		return nil, 0, nil
	}
	// The cheap listing: no nested-repository walk and no shebang sniffing of
	// every unrecognised file; only the files that contain the word are
	// sniffed below.
	skipped, sc, err := committedSkips(ctx, repo, opts, failures, false)
	if sc.close != nil {
		defer sc.close()
	}
	if err != nil {
		return nil, 0, err
	}
	// Search every skipped file, not the capped list a report presents.
	byPath := make(map[string]SkippedPath)
	var files []string
	add := func(s SkippedPath) {
		if _, seen := byPath[s.Path]; seen || s.Path == "" || !dir.Contains(s.Path) {
			return
		}
		byPath[s.Path] = s
		files = append(files, s.Path)
	}
	for _, s := range newSkipReport(skipped, 0).Paths {
		switch s.Reason {
		case SkipBuiltinDirectoryRule, SkipUnrecognizedExtension, SkipSize, SkipMinified, SkipTemplate, SkipDialect:
			add(s)
		}
	}
	for _, failure := range failures {
		if DiagnosticEffectScope(failure.Code, failure.FilePath) == EffectScopeFile && PartialFailureAffectsCode(failure) {
			add(SkippedPath{Path: failure.FilePath, Reason: MentionPartialFailure, Detail: failure.Code})
		}
	}
	if committed, err := gitutil.ListRegularFiles(ctx, sc.absRepo, sc.commit); err == nil {
		admitted := make(map[string]struct{}, len(sc.paths))
		for _, path := range sc.paths {
			admitted[path] = struct{}{}
		}
		for _, path := range committed {
			if _, ok := admitted[path]; ok {
				continue
			}
			if exclusion, ok := sc.ignores.repoExclusion(path, false); ok {
				add(SkippedPath{Path: path, Reason: MentionRepoIgnored,
					Detail: "excluded by " + exclusion.Source + " rule " + exclusion.Rule})
			}
		}
	}
	if len(files) == 0 {
		return nil, 0, nil
	}
	candidates, err := gitutil.GrepTreePathsInFiles(ctx, sc.absRepo, sc.commit, []string{word}, files)
	if err != nil {
		return nil, 0, err
	}
	pattern := regexp.MustCompile(`(^|[^A-Za-z0-9_$])` + regexp.QuoteMeta(word) + `($|[^A-Za-z0-9_$])`)
	// A candidate the reader refuses (too large, minified, failed, or an
	// oversized ignored or vendored file) is checked by Git for the whole word,
	// case-sensitively, as the pattern does for the files read here: its
	// substring hit alone would name a file that only holds a longer
	// identifier. Candidates are text files already (GrepTreePathsInFiles).
	// Each read file is matched as it is read and only the verdict is kept, so
	// memory holds one file at a time however many candidates there are.
	var unread []string
	readMatched := make(map[string]bool, len(candidates))
	for _, path := range candidates {
		if content, ok := sc.read(path); ok {
			readMatched[path] = pattern.MatchString(content)
			continue
		}
		unread = append(unread, path)
	}
	wordHits := map[string]bool{}
	if len(unread) > 0 {
		hits, err := gitutil.GrepWordPathsInFiles(ctx, sc.absRepo, sc.commit, word, unread)
		if err != nil {
			return nil, 0, err
		}
		for _, path := range hits {
			wordHits[path] = true
		}
	}
	var mentions []SkippedPath
	total := 0
	for _, path := range candidates {
		mention := byPath[path]
		if matched, read := readMatched[path]; read {
			if !matched {
				continue
			}
		} else if !wordHits[path] {
			continue
		}
		if mention.Reason == SkipUnrecognizedExtension && shebangRouted(sc, path) {
			continue
		}
		total++
		if len(mentions) < maxSkippedMentions {
			mentions = append(mentions, mention)
		}
	}
	return mentions, total, nil
}

// mentionWord is the identifier a lookup names: the last identifier in a
// qualified name such as pkg.Type.Method or a::b.
func mentionWord(name string) string {
	end := len(name)
	for end > 0 && !mentionByte(name[end-1]) {
		end--
	}
	start := end
	for start > 0 && mentionByte(name[start-1]) {
		start--
	}
	return name[start:end]
}

func mentionByte(b byte) bool {
	return b == '_' || b == '$' || b >= '0' && b <= '9' || b >= 'a' && b <= 'z' || b >= 'A' && b <= 'Z' || b >= 0x80
}

func committedSkips(ctx context.Context, repo string, opts ProviderSnapshotOptions, failures []PartialFailure, complete bool) ([]SkippedPath, sourceContext, error) {
	opts.Worktree = false
	opts.OnlyFiles = nil
	sc, err := prepareSource(ctx, repo, opts)
	if err != nil {
		return nil, sourceContext{}, err
	}
	if sc.commit == "" {
		return nil, sc, errors.New("skip report needs a committed HEAD")
	}
	skipped := append([]SkippedPath(nil), sc.skipped...)
	if complete {
		// A bare repository has no working tree to hold a nested clone, and a
		// listing Git cannot give is no reason to withhold the rest of the
		// report; nested repositories are then not named.
		nested, _ := gitutil.ListUntrackedNestedRepositories(ctx, sc.absRepo)
		indexed := map[string]bool{}
		for _, c := range sc.checkouts {
			if c.Skipped == "" {
				indexed[c.Path] = true
			}
		}
		for _, dir := range nested {
			if indexed[dir] || sc.ignores.Ignored(dir, true) {
				continue
			}
			skipped = append(skipped, SkippedPath{Path: dir, Reason: SkipNestedRepository,
				Detail: "untracked nested Git repository"})
		}
	}
	rust := func() bool { return RustEngineEnabled() }
	for _, p := range sc.paths {
		spec, ok := languageForPathWithEngine(p, rust)
		if ok && nextOracleSource(p, rust) && !sc.emptyFiles[p] {
			if prefix, read := sc.sourcePrefix(p); read {
				if spec, ok = languageForSource(p, prefix, rust); !ok && !shebangRouted(sc, p) {
					skipped = append(skipped, SkippedPath{Path: p, Reason: SkipUnrecognizedExtension,
						Detail: "content is not SQL, which this suffix names for Oracle"})
				}
				if !ok {
					continue
				}
			}
		}
		if ok {
			// The companion declines a shared script suffix (.cl, .resource)
			// whose content is not that language, and indexes nothing for it.
			if RustEngineEnabled() && sharedScriptExtension(p, spec.language) && !sharedScriptIndexed(sc, p, spec.language) {
				skipped = append(skipped, SkippedPath{Path: p, Reason: SkipUnrecognizedExtension,
					Detail: "content is not " + spec.language + ", the parser registered for this suffix"})
			}
			continue
		}
		if unsupportedLanguageHint(p) != "" {
			continue
		}
		if complete && shebangRouted(sc, p) {
			continue
		}
		skipped = append(skipped, SkippedPath{Path: p, Reason: SkipUnrecognizedExtension,
			Detail: "no parser is registered for this file name"})
	}
	for _, failure := range failures {
		switch failure.Code {
		case "E_FILE_TOO_LARGE":
			skipped = append(skipped, SkippedPath{Path: failure.FilePath, Reason: SkipSize, Detail: failure.Detail})
		case "E_MINIFIED":
			skipped = append(skipped, SkippedPath{Path: failure.FilePath, Reason: SkipMinified, Detail: failure.Detail})
		case "E_TEMPLATE":
			skipped = append(skipped, SkippedPath{Path: failure.FilePath, Reason: SkipTemplate, Detail: failure.Detail})
		case UnsupportedDialectCode:
			skipped = append(skipped, SkippedPath{Path: failure.FilePath, Reason: SkipDialect, Detail: failure.Detail})
		}
	}
	return skipped, sc, nil
}

// sharedScriptIndexed mirrors the companion's content check for a shared
// script suffix, as readProviderFile does for an oversized one.
func sharedScriptIndexed(sc sourceContext, path, language string) bool {
	if content, ok := sc.read(path); ok {
		return scriptContentMatches(path, language, decodeSourceText(content))
	}
	if over, isOversize := sc.oversizeAt(path); isOversize {
		return over.Prefix == "" || scriptPrefixMatches(path, language, decodeSourcePrefix(over.Prefix), over.Bytes)
	}
	return true
}

// sourcePrefix returns the first bytes of a file, also of one above the limit
// that a reader declines to return.
func (sc sourceContext) sourcePrefix(path string) (string, bool) {
	if sc.readPrefix != nil {
		if prefix, ok := sc.readPrefix(path, shebangSniffLimit); ok {
			return prefix, true
		}
	}
	over, ok := sc.oversizeAt(path)
	return over.Prefix, ok && over.Prefix != ""
}

// shebangRouted reports whether the provider would route path by its #! line,
// as readProviderFile does for a file its name does not classify.
func shebangRouted(sc sourceContext, path string) bool {
	if sc.emptyFiles[path] {
		return false
	}
	if prefix, ok := sc.readPrefix(path, shebangSniffLimit); ok {
		_, routed := languageForShebang(decodeSourcePrefix(prefix))
		return routed
	}
	if over, isOversize := sc.oversizeAt(path); isOversize && over.Prefix != "" {
		_, routed := languageForShebang(decodeSourcePrefix(over.Prefix))
		return routed
	}
	return false
}

// maxReportedSkippedPaths bounds the path list; Total and ByReason stay exact.
const maxReportedSkippedPaths = 1000

// newSkipReport counts skipped paths once each and lists at most limit of
// them in path order; zero lists every path.
func newSkipReport(skipped []SkippedPath, limit int) SkipReport {
	sort.SliceStable(skipped, func(i, j int) bool { return skipped[i].Path < skipped[j].Path })
	report := SkipReport{ByReason: map[string]int{}, Paths: []SkippedPath{}}
	seen := make(map[string]bool, len(skipped))
	for _, s := range skipped {
		if s.Path == "" || seen[s.Path] {
			continue
		}
		seen[s.Path] = true
		report.Paths = append(report.Paths, s)
		report.ByReason[s.Reason]++
	}
	report.Total = len(report.Paths)
	if limit > 0 && len(report.Paths) > limit {
		report.Paths = report.Paths[:limit]
		report.PathsTruncated = true
	}
	return report
}
